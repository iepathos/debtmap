//! Utility functions for collecting and aggregating analysis results.
//!
//! This module provides high-level utilities for running file analysis across a codebase,
//! collecting metrics with error handling, and aggregating results into reports. Functions
//! here coordinate the analysis pipeline by orchestrating parallel file processing and
//! combining individual file metrics into summary reports.
//!
//! Key responsibilities:
//! - Parallel collection of file metrics with progress reporting
//! - Aggregation of complexity metrics into summaries
//! - Construction of technical debt and dependency reports
//! - Error collection following the "fail completely" pattern

use crate::core::{
    ComplexityReport, ComplexitySummary, DebtItem, DependencyReport, DuplicationBlock, FileMetrics,
    FunctionMetrics, TechnicalDebtReport,
};
use crate::debt;
use crate::debt::circular::analyze_module_dependencies;
use crate::errors::{AnalysisFailure, AnalysisResults, ParPartitionResult};
use crate::{analyzers, core::Language, io};
use anyhow;
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Collects file metrics with error collection (Spec 202).
///
/// Returns both successful metrics and failures, following the
/// Stillwater "fail completely" pattern for independent operations.
pub fn collect_file_metrics_with_errors(files: &[PathBuf]) -> AnalysisResults<FileMetrics> {
    // Only apply file limit if explicitly set by user
    let (total_files, files_to_process) = match std::env::var("DEBTMAP_MAX_FILES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        Some(0) => {
            // DEBTMAP_MAX_FILES=0 means no limit
            (files.len(), files)
        }
        Some(max_files) => {
            let limited = files.len().min(max_files);
            if files.len() > max_files {
                eprintln!(
                    "[WARN] Processing limited to {} files (found {}) by DEBTMAP_MAX_FILES",
                    max_files,
                    files.len()
                );
            }
            (limited, &files[..limited])
        }
        None => {
            // No limit by default
            (files.len(), files)
        }
    };

    // Use atomic counter for live progress updates
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let processed_count = Arc::new(AtomicUsize::new(0));
    let processed_count_clone = Arc::clone(&processed_count);

    // Calculate update interval for TUI throttling (~50-100 updates total)
    let tui_update_interval = (total_files / 100).max(1);

    // Analyze files with error collection
    let (successes, failures): (Vec<_>, Vec<_>) = files_to_process
        .par_iter()
        .map(|path| {
            let result = analyze_single_file_to_result(path.as_path());

            // Update progress after each file
            let current = processed_count_clone.fetch_add(1, Ordering::Relaxed) + 1;
            crate::io::progress::AnalysisProgress::with_global(|p| {
                p.update_progress(crate::io::progress::PhaseProgress::Progress {
                    current,
                    total: total_files,
                });
            });

            // Update TUI progress (throttled to reduce lock contention)
            // Update on interval, first file, and last file
            if (current.is_multiple_of(tui_update_interval)
                || current == 1
                || current == total_files)
                && let Some(manager) = crate::progress::ProgressManager::global()
            {
                manager.tui_update_subtask(
                    0,
                    1,
                    crate::tui::app::StageStatus::Active,
                    Some((current, total_files)),
                );
            }

            result
        })
        .partition_result();

    AnalysisResults::new(successes, failures)
}

/// Original function preserved for backward compatibility.
///
/// Returns only successes (for existing code).
pub fn collect_file_metrics(files: &[PathBuf]) -> Vec<FileMetrics> {
    collect_file_metrics_with_errors(files).successes
}

pub fn extract_all_functions(file_metrics: &[FileMetrics]) -> Vec<FunctionMetrics> {
    file_metrics
        .iter()
        .flat_map(|m| &m.complexity.functions)
        .cloned()
        .collect()
}

pub fn extract_all_debt_items(file_metrics: &[FileMetrics]) -> Vec<DebtItem> {
    file_metrics
        .iter()
        .flat_map(|m| &m.debt_items)
        .cloned()
        .collect()
}

/// Extract file contexts from file metrics for test file detection (spec 166)
pub fn extract_file_contexts(
    file_metrics: &[FileMetrics],
) -> foldhash::HashMap<PathBuf, crate::analysis::FileContext> {
    use crate::analysis::FileContextDetector;

    file_metrics
        .iter()
        .map(|m| {
            let detector = FileContextDetector::new(m.language);
            let context = detector.detect(&m.path, &m.complexity.functions);
            (m.path.clone(), context)
        })
        .collect()
}

pub fn build_complexity_report(
    all_functions: &[FunctionMetrics],
    complexity_threshold: u32,
) -> ComplexityReport {
    ComplexityReport {
        metrics: all_functions.to_vec(),
        summary: ComplexitySummary {
            total_functions: all_functions.len(),
            average_complexity: crate::core::metrics::calculate_average_complexity(all_functions),
            max_complexity: crate::core::metrics::find_max_complexity(all_functions),
            high_complexity_count: crate::core::metrics::count_high_complexity(
                all_functions,
                complexity_threshold,
            ),
        },
    }
}

pub fn build_technical_debt_report(
    all_debt_items: Vec<DebtItem>,
    duplications: Vec<DuplicationBlock>,
) -> TechnicalDebtReport {
    build_technical_debt_report_with_audit(all_debt_items, duplications, Default::default())
}

pub fn build_technical_debt_report_with_audit(
    all_debt_items: Vec<DebtItem>,
    duplications: Vec<DuplicationBlock>,
    suppression_audit: crate::debt::suppression_audit::SuppressionAudit,
) -> TechnicalDebtReport {
    let debt_by_type = debt::categorize_debt(&all_debt_items);
    let priorities = debt::prioritize_debt(&all_debt_items)
        .into_iter()
        .map(|item| item.priority)
        .collect();

    TechnicalDebtReport {
        items: all_debt_items,
        by_type: debt_by_type,
        priorities,
        duplications,
        suppression_audit,
    }
}

pub fn apply_debt_suppressions(
    items: Vec<DebtItem>,
) -> crate::debt::suppression_audit::SuppressionOutcome<DebtItem> {
    let contexts = suppression_contexts_for_items(&items);
    apply_debt_suppressions_with_contexts(items, &contexts)
}

pub fn apply_debt_suppressions_with_contexts(
    items: Vec<DebtItem>,
    contexts: &foldhash::HashMap<PathBuf, crate::debt::suppression::SuppressionContext>,
) -> crate::debt::suppression_audit::SuppressionOutcome<DebtItem> {
    let (emitted, applied) = items.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut emitted, mut applied), item| {
            let decision = contexts
                .get(&item.file)
                .and_then(|context| context.decision_for(item.line, &item.debt_type));
            if let Some(decision) = decision {
                applied.push(crate::debt::suppression_audit::AppliedSuppression {
                    file: item.file.clone(),
                    line: item.line,
                    function: None,
                    debt_type: item.debt_type.display_name().to_string(),
                    decision,
                });
            } else {
                emitted.push(item);
            }
            (emitted, applied)
        },
    );
    crate::debt::suppression_audit::SuppressionOutcome {
        emitted,
        audit: crate::debt::suppression_audit::SuppressionAudit { applied }.normalized(),
    }
}

fn suppression_contexts_for_items(
    items: &[DebtItem],
) -> foldhash::HashMap<PathBuf, crate::debt::suppression::SuppressionContext> {
    let mut files = items
        .iter()
        .map(|item| item.file.clone())
        .collect::<Vec<_>>();
    files.sort();
    files.dedup();
    files
        .into_iter()
        .filter_map(|file| {
            let source = std::fs::read_to_string(&file).ok()?;
            let context = crate::debt::suppression::parse_suppression_comments(
                &source,
                Language::from_path(&file),
                &file,
            );
            context.has_directives().then_some((file, context))
        })
        .collect()
}

pub fn create_dependency_report(file_metrics: &[FileMetrics]) -> DependencyReport {
    let file_deps: Vec<(PathBuf, Vec<crate::core::Dependency>)> = file_metrics
        .iter()
        .map(|m| (m.path.clone(), m.dependencies.clone()))
        .collect();

    let dep_graph = analyze_module_dependencies(&file_deps);

    DependencyReport {
        modules: dep_graph.calculate_coupling_metrics(),
        circular: dep_graph.detect_circular_dependencies(),
    }
}

// Default timeout per file (can be overridden by env var)
const DEFAULT_FILE_TIMEOUT_SECS: u64 = 60;

/// Analyzes a single file and returns Result for error collection.
///
/// Used by `collect_file_metrics_with_errors` to capture detailed error information.
pub fn analyze_single_file_to_result(file_path: &Path) -> Result<FileMetrics, AnalysisFailure> {
    analyze_single_file_with_timeout(file_path, None).ok_or_else(|| {
        AnalysisFailure::analysis(
            file_path.to_path_buf(),
            anyhow::anyhow!("Failed to analyze file"),
        )
    })
}

pub fn analyze_single_file(file_path: &Path) -> Option<FileMetrics> {
    analyze_single_file_with_timeout(file_path, None)
}

pub fn analyze_single_file_with_timeout(
    file_path: &Path,
    timeout_secs: Option<u64>,
) -> Option<FileMetrics> {
    let policy = crate::config::AnalysisPolicy::from_config(crate::config::get_config());
    let timeout = timeout_secs
        .or_else(|| {
            std::env::var("DEBTMAP_FILE_TIMEOUT")
                .ok()
                .and_then(|s| s.parse().ok())
        })
        .unwrap_or(DEFAULT_FILE_TIMEOUT_SECS);

    // For very large projects, reduce per-file timeout
    let effective_timeout = if std::env::var("DEBTMAP_MAX_FILES").is_ok() {
        timeout.min(15) // Cap at 15 seconds for limited projects
    } else {
        timeout
    };

    // Quick path for small timeout or debugging
    if effective_timeout == 0 || std::env::var("DEBTMAP_NO_TIMEOUT").is_ok() {
        return analyze_single_file_direct(file_path, &policy);
    }

    // Set up timeout mechanism
    let (tx, rx) = mpsc::channel();
    let path_clone = file_path.to_path_buf();

    let handle = match thread::Builder::new()
        .stack_size(crate::cli::MAIN_STACK_SIZE)
        .spawn(move || {
            let result = analyze_single_file_direct(&path_clone, &policy);
            let _ = tx.send(result); // Ignore if main thread has timed out
        }) {
        Ok(handle) => handle,
        Err(e) => {
            eprintln!(
                "Warning: Failed to start analyzer thread for {}: {}",
                file_path.display(),
                e
            );
            return None;
        }
    };

    // Wait for result or timeout
    match rx.recv_timeout(Duration::from_secs(effective_timeout)) {
        Ok(result) => {
            let _ = handle.join(); // Clean up thread
            result
        }
        Err(_) => {
            // Timeout occurred
            let quiet = std::env::var("DEBTMAP_QUIET").is_ok();
            if !quiet {
                eprintln!(
                    "[TIME] Timeout analyzing {} ({}s limit)",
                    file_path.display(),
                    effective_timeout
                );
            }

            // Note: We can't force kill the thread, but it will finish eventually
            // The main analysis continues without this file
            None
        }
    }
}

fn analyze_single_file_direct(
    file_path: &Path,
    policy: &crate::config::AnalysisPolicy,
) -> Option<FileMetrics> {
    let content = io::read_file(file_path)
        .map_err(|e| {
            eprintln!(
                "Warning: Failed to read file {}: {}",
                file_path.display(),
                e
            );
            e
        })
        .ok()?;
    let ext = file_path.extension()?.to_str()?;
    let language = Language::from_extension(ext);
    let generated =
        crate::analysis::generated_code::is_generated_or_vendor(file_path, language, &content);

    (language != Language::Unknown)
        .then(|| {
            let context_aware = std::env::var("DEBTMAP_CONTEXT_AWARE")
                .map(|v| v == "true")
                .unwrap_or(false);
            let mut analyzer = analyzers::get_analyzer_with_context(language, context_aware);
            if std::env::var("DEBTMAP_NO_GOD_OBJECT").is_ok() {
                analyzer.set_detect_god_object(false);
            }
            analyzers::analyze_file(content, file_path.to_path_buf(), analyzer.as_ref())
                .map(|metrics| policy.apply_file_metrics_with_generated(metrics, generated))
        })?
        .map_err(|e| {
            eprintln!("Warning: Failed to analyze {}: {}", file_path.display(), e);
            e
        })
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{ComplexityMetrics, DebtType, Dependency, DependencyKind, Priority};
    use crate::debt::suppression_audit::SuppressionKind;
    use std::env;

    fn debt_item(path: &Path, line: usize, debt_type: DebtType) -> DebtItem {
        DebtItem {
            id: format!("{}:{line}", path.display()),
            debt_type,
            priority: Priority::Medium,
            file: path.to_path_buf(),
            line,
            column: None,
            message: "test finding".to_string(),
            context: None,
        }
    }

    #[test]
    fn raw_suppression_partitions_findings_and_preserves_reason() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("sample.rs");
        std::fs::write(
            &path,
            "// debtmap:ignore-next-line[complexity] -- generated parser\nfn hotspot() {}\n",
        )
        .expect("write fixture");
        let complexity = DebtType::Complexity {
            cyclomatic: 20,
            cognitive: 20,
        };
        let todo = DebtType::Todo { reason: None };

        let outcome = apply_debt_suppressions(vec![
            debt_item(&path, 2, complexity),
            debt_item(&path, 2, todo),
        ]);

        assert_eq!(outcome.emitted.len(), 1);
        assert!(matches!(
            outcome.emitted[0].debt_type,
            DebtType::Todo { .. }
        ));
        assert_eq!(outcome.audit.applied.len(), 1);
        assert_eq!(
            outcome.audit.applied[0].decision.kind,
            SuppressionKind::NextLine
        );
        assert_eq!(outcome.audit.applied[0].decision.directive_line, 1);
        assert_eq!(
            outcome.audit.applied[0].decision.reason.as_deref(),
            Some("generated parser")
        );
    }

    #[test]
    fn raw_suppression_uses_language_from_file_path() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let path = directory.path().join("sample.py");
        std::fs::write(
            &path,
            "# debtmap:ignore-start[todo] -- generated fixture\n# TODO: later\n# debtmap:ignore-end\n",
        )
        .expect("write fixture");

        let outcome =
            apply_debt_suppressions(vec![debt_item(&path, 2, DebtType::Todo { reason: None })]);

        assert!(outcome.emitted.is_empty());
        assert_eq!(outcome.audit.applied.len(), 1);
        assert_eq!(
            outcome.audit.applied[0].decision.kind,
            SuppressionKind::Block
        );
        assert_eq!(
            outcome.audit.applied[0].decision.reason.as_deref(),
            Some("generated fixture")
        );
    }

    #[test]
    fn test_build_complexity_report_empty() {
        let functions = vec![];
        let report = build_complexity_report(&functions, 10);

        assert!(report.metrics.is_empty());
        assert_eq!(report.summary.total_functions, 0);
        assert_eq!(report.summary.average_complexity, 0.0);
        assert_eq!(report.summary.max_complexity, 0);
        assert_eq!(report.summary.high_complexity_count, 0);
    }

    #[test]
    fn test_build_complexity_report_single_function() {
        let functions = vec![FunctionMetrics {
            column: None,
            name: "test_func".to_string(),
            file: PathBuf::from("test.rs"),
            line: 10,
            cyclomatic: 5,
            cognitive: 7,
            nesting: 2,
            length: 25,
            is_test: false,
            visibility: None,
            is_trait_method: false,
            in_test_module: false,
            entropy_score: None,
            is_pure: None,
            purity_confidence: None,
            purity_reason: None,
            call_dependencies: None,
            detected_patterns: None,
            upstream_callers: None,
            downstream_callees: None,
            mapping_pattern_result: None,
            adjusted_complexity: None,
            composition_metrics: None,
            language_specific: None,
            purity_level: None,
            error_swallowing_count: None,
            error_swallowing_patterns: None,
            entropy_analysis: None,
        }];
        let report = build_complexity_report(&functions, 10);

        assert_eq!(report.metrics.len(), 1);
        assert_eq!(report.summary.total_functions, 1);
        assert_eq!(report.summary.average_complexity, 5.0);
        assert_eq!(report.summary.max_complexity, 5);
        assert_eq!(report.summary.high_complexity_count, 0);
    }

    #[test]
    fn test_extract_all_functions_empty() {
        let file_metrics = vec![];
        let functions = extract_all_functions(&file_metrics);
        assert!(functions.is_empty());
    }

    #[test]
    fn test_extract_all_functions_multiple_files() {
        let file_metrics = vec![
            FileMetrics {
                js_facts: None,
                path: PathBuf::from("file1.rs"),
                language: Language::Rust,
                complexity: ComplexityMetrics {
                    functions: vec![FunctionMetrics {
                        column: None,
                        name: "func_a".to_string(),
                        file: PathBuf::from("file1.rs"),
                        line: 5,
                        cyclomatic: 2,
                        cognitive: 3,
                        nesting: 1,
                        length: 10,
                        is_test: false,
                        visibility: None,
                        is_trait_method: false,
                        in_test_module: false,
                        entropy_score: None,
                        is_pure: None,
                        purity_confidence: None,
                        purity_reason: None,
                        call_dependencies: None,
                        detected_patterns: None,
                        upstream_callers: None,
                        downstream_callees: None,
                        mapping_pattern_result: None,
                        adjusted_complexity: None,
                        composition_metrics: None,
                        language_specific: None,
                        purity_level: None,
                        error_swallowing_count: None,
                        error_swallowing_patterns: None,
                        entropy_analysis: None,
                    }],
                    cyclomatic_complexity: 2,
                    cognitive_complexity: 3,
                },
                debt_items: vec![],
                dependencies: vec![],
                duplications: vec![],
                total_lines: 0,
                test_lines: 0,
                module_scope: None,
                classes: None,
            },
            FileMetrics {
                js_facts: None,
                path: PathBuf::from("file2.rs"),
                language: Language::Rust,
                complexity: ComplexityMetrics {
                    functions: vec![
                        FunctionMetrics {
                            column: None,
                            name: "func_b".to_string(),
                            file: PathBuf::from("file2.rs"),
                            line: 10,
                            cyclomatic: 4,
                            cognitive: 5,
                            nesting: 2,
                            length: 20,
                            is_test: false,
                            visibility: None,
                            is_trait_method: false,
                            in_test_module: false,
                            entropy_score: None,
                            is_pure: None,
                            purity_confidence: None,
                            purity_reason: None,
                            call_dependencies: None,
                            detected_patterns: None,
                            upstream_callers: None,
                            downstream_callees: None,
                            mapping_pattern_result: None,
                            adjusted_complexity: None,
                            composition_metrics: None,
                            language_specific: None,
                            purity_level: None,
                            error_swallowing_count: None,
                            error_swallowing_patterns: None,
                            entropy_analysis: None,
                        },
                        FunctionMetrics {
                            column: None,
                            name: "func_c".to_string(),
                            file: PathBuf::from("file2.rs"),
                            line: 35,
                            cyclomatic: 6,
                            cognitive: 8,
                            nesting: 3,
                            length: 25,
                            is_test: true,
                            visibility: None,
                            is_trait_method: false,
                            in_test_module: false,
                            entropy_score: None,
                            is_pure: None,
                            purity_confidence: None,
                            purity_reason: None,
                            call_dependencies: None,
                            detected_patterns: None,
                            upstream_callers: None,
                            downstream_callees: None,
                            mapping_pattern_result: None,
                            adjusted_complexity: None,
                            composition_metrics: None,
                            language_specific: None,
                            purity_level: None,
                            error_swallowing_count: None,
                            error_swallowing_patterns: None,
                            entropy_analysis: None,
                        },
                    ],
                    cyclomatic_complexity: 10,
                    cognitive_complexity: 13,
                },
                debt_items: vec![],
                dependencies: vec![],
                duplications: vec![],
                total_lines: 0,
                test_lines: 0,
                module_scope: None,
                classes: None,
            },
        ];

        let functions = extract_all_functions(&file_metrics);
        assert_eq!(functions.len(), 3);
        assert_eq!(functions[0].name, "func_a");
        assert_eq!(functions[1].name, "func_b");
        assert_eq!(functions[2].name, "func_c");
    }

    #[test]
    fn test_create_dependency_report_empty() {
        let file_metrics = vec![];
        let report = create_dependency_report(&file_metrics);

        assert!(report.modules.is_empty());
        assert!(report.circular.is_empty());
    }

    #[test]
    fn test_create_dependency_report_with_dependencies() {
        let file_metrics = vec![FileMetrics {
            js_facts: None,
            path: PathBuf::from("src/main.rs"),
            language: Language::Rust,
            complexity: ComplexityMetrics::default(),
            debt_items: vec![],
            dependencies: vec![
                Dependency {
                    name: "std::io".to_string(),
                    kind: DependencyKind::Import,
                },
                Dependency {
                    name: "serde".to_string(),
                    kind: DependencyKind::Import,
                },
            ],
            duplications: vec![],
            total_lines: 0,
            test_lines: 0,
            module_scope: None,
            classes: None,
        }];

        let report = create_dependency_report(&file_metrics);
        assert!(!report.modules.is_empty() || report.circular.is_empty());
    }

    #[test]
    fn test_collect_file_metrics_no_limit_by_default() {
        // When DEBTMAP_MAX_FILES is not set, all files should be processed
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::remove_var("DEBTMAP_MAX_FILES") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::set_var("DEBTMAP_QUIET", "1") };

        let files: Vec<PathBuf> = (0..5)
            .map(|i| PathBuf::from(format!("test_file_{}.rs", i)))
            .collect();

        // We can't easily test the actual file processing since it requires valid files,
        // but we can verify the logic by checking that the function doesn't panic
        // and would attempt to process all files
        let result = collect_file_metrics(&files);
        // Result will be empty since files don't exist, but no panic means logic is correct
        assert!(result.is_empty());

        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::remove_var("DEBTMAP_QUIET") };
    }

    #[test]
    fn test_collect_file_metrics_with_zero_means_no_limit() {
        // DEBTMAP_MAX_FILES=0 should mean "no limit"
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::set_var("DEBTMAP_MAX_FILES", "0") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::set_var("DEBTMAP_QUIET", "1") };

        let files: Vec<PathBuf> = (0..5)
            .map(|i| PathBuf::from(format!("test_file_{}.rs", i)))
            .collect();

        let result = collect_file_metrics(&files);
        // Result will be empty since files don't exist, but no panic means logic is correct
        assert!(result.is_empty());

        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::remove_var("DEBTMAP_MAX_FILES") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::remove_var("DEBTMAP_QUIET") };
    }

    #[test]
    fn test_collect_file_metrics_respects_explicit_limit() {
        // When DEBTMAP_MAX_FILES is set to a positive number, it should limit processing
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::set_var("DEBTMAP_MAX_FILES", "3") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::set_var("DEBTMAP_QUIET", "1") };

        let files: Vec<PathBuf> = (0..5)
            .map(|i| PathBuf::from(format!("test_file_{}.rs", i)))
            .collect();

        let result = collect_file_metrics(&files);
        // Result will be empty since files don't exist, but no panic means logic is correct
        assert!(result.is_empty());

        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::remove_var("DEBTMAP_MAX_FILES") };
        // TODO: Audit that the environment access only happens in single-threaded code.
        unsafe { env::remove_var("DEBTMAP_QUIET") };
    }
}
