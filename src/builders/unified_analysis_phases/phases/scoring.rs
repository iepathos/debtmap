//! Pure scoring and debt prioritization functions.
//!
//! This module provides pure functions for calculating complexity scores
//! and prioritizing debt items. Scheduling can notify a caller-owned progress
//! callback while the per-metric scoring transformation stays pure.
//!
//! # Parallelism (spec 196)
//!
//! Sequential and parallel execution schedule the same immutable scoring input
//! and pure per-metric transformation.

use crate::analysis::ContextDetector;
use crate::core::{DebtItem, FunctionMetrics, Language};
use crate::data_flow::DataFlowGraph;
use crate::debt::suppression::{SuppressionContext, parse_suppression_comments};
use crate::debt::suppression_audit::{AppliedSuppression, SuppressionAudit, SuppressionOutcome};
use crate::priority::UnifiedDebtItem;
use crate::priority::call_graph::{CallGraph, FunctionId};
use crate::priority::debt_aggregator::{DebtAggregator, FunctionId as AggregatorFunctionId};
use crate::priority::scoring::{ContextRecommendationEngine, debt_item};
use crate::risk::RiskAnalyzer;
use crate::risk::lcov::LcovData;
use foldhash::{HashMap, HashSet};
#[cfg(test)]
use foldhash::{HashMapExt, HashSetExt};
use rayon::prelude::*;
use std::path::{Path, PathBuf};

/// Configuration for scoring weights.
#[derive(Debug, Clone)]
pub struct ScoringWeights {
    pub cyclomatic: f64,
    pub cognitive: f64,
    pub coupling: f64,
    pub coverage: f64,
}

impl Default for ScoringWeights {
    fn default() -> Self {
        Self {
            cyclomatic: 1.0,
            cognitive: 1.5,
            coupling: 0.5,
            coverage: 2.0,
        }
    }
}

/// Configuration for priority calculation.
#[derive(Debug, Clone)]
pub struct PriorityConfig {
    pub threshold: f64,
}

impl Default for PriorityConfig {
    fn default() -> Self {
        Self { threshold: 10.0 }
    }
}

/// Cache of file line counts for efficient lookup (spec 195).
/// Key: file path, Value: physical line count
pub type FileLineCountCache = HashMap<PathBuf, usize>;

/// Build cache of file line counts for all unique files in metrics (spec 195).
///
/// This is an I/O operation that reads each unique file once.
/// Should be called at the I/O boundary before pure debt item construction.
///
/// # Performance
///
/// - Before: O(functions) file reads (e.g., 5000 reads for 5000 functions)
/// - After: O(files) file reads in parallel (e.g., 800 reads for 800 unique files)
///
/// # Parallelism
///
/// Uses rayon's `par_iter()` for parallel file I/O. File reads are independent
/// and benefit significantly from parallel execution on multi-core systems.
///
/// # Pure Core Pattern
///
/// This is an I/O operation at the boundary. The returned HashMap
/// enables pure lookups during debt item construction.
pub fn build_file_line_count_cache(metrics: &[FunctionMetrics]) -> FileLineCountCache {
    use crate::metrics::LocCounter;

    // Collect unique file paths into a Vec for parallel iteration
    let mut unique_files: Vec<&PathBuf> = metrics
        .iter()
        .map(|m| &m.file)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    // Sort files for deterministic I/O order (Spec 214 fix)
    unique_files.sort();

    // Read files in parallel - file I/O benefits from parallelism
    unique_files
        .par_iter()
        .filter_map(|path| {
            let loc_counter = LocCounter::default();
            loc_counter
                .count_file(path)
                .ok()
                .map(|count| ((*path).clone(), count.physical_lines))
        })
        .collect()
}

/// Cache of suppression contexts for each file (spec 215 extension).
/// Key: file path, Value: SuppressionContext for that file
pub type SuppressionContextCache = HashMap<PathBuf, SuppressionContext>;

/// Scheduling policy for the shared scoring kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScoringExecution {
    Sequential,
    Parallel,
}

/// Immutable dependencies prepared once for function scoring.
pub struct PreparedScoringInput<'a> {
    pub call_graph: &'a CallGraph,
    pub test_only_functions: &'a HashSet<FunctionId>,
    pub coverage_data: Option<&'a LcovData>,
    pub framework_exclusions: &'a HashSet<FunctionId>,
    pub function_pointer_used_functions: Option<&'a HashSet<FunctionId>>,
    pub debt_aggregator: &'a DebtAggregator,
    pub data_flow: Option<&'a DataFlowGraph>,
    pub risk_analyzer: Option<&'a RiskAnalyzer>,
    pub project_path: &'a Path,
    pub file_line_counts: &'a FileLineCountCache,
    pub suppression_contexts: &'a SuppressionContextCache,
}

/// Build cache of suppression contexts for all unique files in metrics.
///
/// This is an I/O operation that reads each unique file once to parse
/// `debtmap:ignore` annotations. Should be called at the I/O boundary
/// before pure debt item construction.
///
/// # Parallelism
///
/// Uses rayon's `par_iter()` for parallel file I/O.
///
/// # Purpose
///
/// Enables filtering of unified debt items based on function-level
/// `debtmap:ignore[types] -- reason` annotations. Without this, the
/// unified analysis pipeline would ignore suppression annotations.
pub fn build_suppression_context_cache(metrics: &[FunctionMetrics]) -> SuppressionContextCache {
    // Collect unique file paths into a Vec for parallel iteration
    let mut unique_files: Vec<&PathBuf> = metrics
        .iter()
        .map(|m| &m.file)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();

    // Sort files for deterministic I/O order (Spec 214 fix)
    unique_files.sort();

    // Read files in parallel and parse suppression comments
    unique_files
        .par_iter()
        .filter_map(|path| {
            // Read file content
            let content = std::fs::read_to_string(path).ok()?;

            let language = Language::from_path(path);

            // Parse suppression comments
            let context = parse_suppression_comments(&content, language, path);

            if context.has_directives() {
                Some(((*path).clone(), context))
            } else {
                None
            }
        })
        .collect()
}

/// Check if a unified debt item should be suppressed based on annotations.
///
/// Returns true if the item should be filtered out (suppressed).
pub fn apply_suppressions(
    items: Vec<UnifiedDebtItem>,
    suppression_cache: &SuppressionContextCache,
) -> SuppressionOutcome<UnifiedDebtItem> {
    let (emitted, applied) = items.into_iter().fold(
        (Vec::new(), Vec::new()),
        |(mut emitted, mut applied), item| {
            if let Some(record) = suppression_record(&item, suppression_cache) {
                applied.push(record);
            } else {
                emitted.push(item);
            }
            (emitted, applied)
        },
    );
    SuppressionOutcome {
        emitted,
        audit: SuppressionAudit { applied }.normalized(),
    }
}

fn suppression_record(
    item: &UnifiedDebtItem,
    suppression_cache: &SuppressionContextCache,
) -> Option<AppliedSuppression> {
    let context = suppression_cache.get(&item.location.file)?;
    let decision = context.decision_for(item.location.line, &item.debt_type)?;
    Some(AppliedSuppression {
        file: item.location.file.clone(),
        line: item.location.line,
        function: Some(item.location.function.clone()),
        debt_type: item.debt_type.display_name().to_string(),
        decision,
    })
}

/// Pure function to create function mappings from metrics.
pub fn create_function_mappings(
    metrics: &[FunctionMetrics],
) -> Vec<(AggregatorFunctionId, usize, usize)> {
    metrics
        .iter()
        .map(|m| {
            let func_id = AggregatorFunctionId::new(m.file.clone(), m.name.clone(), m.line)
                .with_column(m.column);
            (func_id, m.line, m.line + m.length)
        })
        .collect()
}

/// Pure function to setup debt aggregator.
pub fn setup_debt_aggregator(
    metrics: &[FunctionMetrics],
    debt_items: Option<&[DebtItem]>,
) -> DebtAggregator {
    let mut debt_aggregator = DebtAggregator::new();
    if let Some(items) = debt_items {
        let function_mappings = create_function_mappings(metrics);
        debt_aggregator.aggregate_debt(items.to_vec(), &function_mappings);
    }
    debt_aggregator
}

/// Pure function to transform metrics into purity map.
pub fn metrics_to_purity_map(metrics: &[FunctionMetrics]) -> foldhash::HashMap<String, bool> {
    metrics
        .iter()
        .map(|m| (m.name.clone(), m.is_pure.unwrap_or(false)))
        .collect()
}

/// Create debt items from a metric (pure transformation).
///
/// Returns a Vec of UnifiedDebtItem - one per debt type found for the function.
///
/// # Parallelism (spec 196)
///
/// Accepts shared `context_detector` and `recommendation_engine` references
/// to enable efficient parallel processing without redundant initialization.
#[allow(clippy::too_many_arguments)]
pub fn create_debt_items_from_metric(
    metric: &FunctionMetrics,
    call_graph: &CallGraph,
    coverage_data: Option<&LcovData>,
    framework_exclusions: &HashSet<FunctionId>,
    function_pointer_used_functions: Option<&HashSet<FunctionId>>,
    debt_aggregator: &DebtAggregator,
    data_flow: Option<&DataFlowGraph>,
    risk_analyzer: Option<&RiskAnalyzer>,
    project_path: &Path,
    file_line_counts: &FileLineCountCache,
    context_detector: &ContextDetector,
    recommendation_engine: &ContextRecommendationEngine,
) -> Vec<UnifiedDebtItem> {
    debt_item::create_unified_debt_item_with_aggregator_and_data_flow(
        metric,
        call_graph,
        coverage_data,
        framework_exclusions,
        function_pointer_used_functions,
        debt_aggregator,
        data_flow,
        risk_analyzer,
        project_path,
        file_line_counts,
        context_detector,
        recommendation_engine,
    )
}

/// Process multiple metrics to create debt items in parallel (spec 196).
///
/// # Parallelism
///
/// Uses rayon's `par_iter()` for automatic work-stealing parallelism.
/// Each function is processed independently with no shared mutable state.
///
/// # Shared Resources
///
/// The `context_detector` and `recommendation_engine` are created once
/// and shared across all threads via immutable references. This eliminates
/// the overhead of creating 17 compiled regexes per function.
///
/// # Thread Safety
///
/// All shared references are to `Sync` types:
/// - `ContextDetector`: Compiled regexes (read-only)
/// - `ContextRecommendationEngine`: Static recommendations (read-only)
/// - `HashMap<PathBuf, usize>`: File line counts (read-only)
///
/// # Performance
///
/// - Time complexity: O(n/p) where n = functions, p = cores
/// - Space complexity: O(n) for output, O(1) shared state
/// - Expected speedup: 2-8x on multi-core systems
#[allow(clippy::too_many_arguments)]
pub fn process_metrics_to_debt_items(
    metrics: &[FunctionMetrics],
    call_graph: &CallGraph,
    test_only_functions: &HashSet<FunctionId>,
    coverage_data: Option<&LcovData>,
    framework_exclusions: &HashSet<FunctionId>,
    function_pointer_used_functions: Option<&HashSet<FunctionId>>,
    debt_aggregator: &DebtAggregator,
    data_flow: Option<&DataFlowGraph>,
    risk_analyzer: Option<&RiskAnalyzer>,
    project_path: &Path,
    file_line_counts: &FileLineCountCache,
) -> Vec<UnifiedDebtItem> {
    let suppression_cache = build_suppression_context_cache(metrics);
    let input = PreparedScoringInput {
        call_graph,
        test_only_functions,
        coverage_data,
        framework_exclusions,
        function_pointer_used_functions,
        debt_aggregator,
        data_flow,
        risk_analyzer,
        project_path,
        file_line_counts,
        suppression_contexts: &suppression_cache,
    };
    score_metrics(metrics, &input, ScoringExecution::Parallel)
}

/// Score metrics through one deterministic kernel with configurable scheduling.
pub fn score_metrics(
    metrics: &[FunctionMetrics],
    input: &PreparedScoringInput<'_>,
    execution: ScoringExecution,
) -> Vec<UnifiedDebtItem> {
    let policy = crate::config::AnalysisPolicy::from_config(crate::config::get_config());
    score_metrics_with_policy(metrics, input, execution, &policy)
}

/// Score metrics with an explicit immutable analysis policy.
pub fn score_metrics_with_policy(
    metrics: &[FunctionMetrics],
    input: &PreparedScoringInput<'_>,
    execution: ScoringExecution,
    policy: &crate::config::AnalysisPolicy,
) -> Vec<UnifiedDebtItem> {
    score_metrics_with_policy_audited(metrics, input, execution, policy).emitted
}

pub fn score_metrics_with_policy_audited(
    metrics: &[FunctionMetrics],
    input: &PreparedScoringInput<'_>,
    execution: ScoringExecution,
    policy: &crate::config::AnalysisPolicy,
) -> SuppressionOutcome<UnifiedDebtItem> {
    score_metrics_with_progress(metrics, input, execution, policy, || {})
}

/// Notify the scheduling caller after each metric, including filtered metrics.
/// The callback may run concurrently and does not participate in scoring results.
pub(crate) fn score_metrics_with_progress(
    metrics: &[FunctionMetrics],
    input: &PreparedScoringInput<'_>,
    execution: ScoringExecution,
    policy: &crate::config::AnalysisPolicy,
    on_metric_scored: impl Fn() + Sync,
) -> SuppressionOutcome<UnifiedDebtItem> {
    let bound_coverage = input
        .coverage_data
        .map(|coverage| coverage.with_function_bounds(metrics));
    let bounded_input = PreparedScoringInput {
        coverage_data: bound_coverage.as_ref(),
        ..*input
    };
    let score = |metric| {
        let items = score_metric(metric, &bounded_input, policy);
        on_metric_scored();
        items
    };
    let items = match execution {
        ScoringExecution::Sequential => metrics.iter().flat_map(score).collect(),
        ScoringExecution::Parallel => metrics.par_iter().flat_map(score).collect(),
    };

    apply_suppressions(items, input.suppression_contexts)
}

fn score_metric(
    metric: &FunctionMetrics,
    input: &PreparedScoringInput<'_>,
    policy: &crate::config::AnalysisPolicy,
) -> Vec<UnifiedDebtItem> {
    use super::call_graph::should_process_metric;

    if !should_process_metric(metric, input.call_graph, input.test_only_functions) {
        return Vec::new();
    }

    create_debt_items_from_metric(
        metric,
        input.call_graph,
        input.coverage_data,
        input.framework_exclusions,
        input.function_pointer_used_functions,
        input.debt_aggregator,
        input.data_flow,
        input.risk_analyzer,
        input.project_path,
        input.file_line_counts,
        ContextDetector::global(),
        ContextRecommendationEngine::global(),
    )
    .into_iter()
    .filter(|item| policy.allows_debt_type(Language::from_path(&metric.file), &item.debt_type))
    .collect()
}

/// Calculate total complexity from metrics (pure).
pub fn calculate_total_complexity(metrics: &[FunctionMetrics]) -> u32 {
    metrics.iter().map(|m| m.cyclomatic + m.cognitive).sum()
}

/// Calculate average complexity (pure).
pub fn calculate_average_complexity(metrics: &[FunctionMetrics]) -> f64 {
    if metrics.is_empty() {
        return 0.0;
    }
    calculate_total_complexity(metrics) as f64 / metrics.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn create_test_metric(name: &str, cyclomatic: u32, cognitive: u32) -> FunctionMetrics {
        FunctionMetrics {
            column: None,
            name: name.to_string(),
            file: PathBuf::from("test.rs"),
            line: 1,
            length: 10,
            cyclomatic,
            cognitive,
            nesting: 0,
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
        }
    }

    fn create_metric_for_mappings(name: &str, line: usize, length: usize) -> FunctionMetrics {
        let mut metric = create_test_metric(name, 1, 0);
        metric.line = line;
        metric.length = length;
        metric
    }

    fn create_metric_with_purity(name: &str, is_pure: Option<bool>) -> FunctionMetrics {
        let mut metric = create_test_metric(name, 1, 0);
        metric.is_pure = is_pure;
        metric
    }

    #[test]
    fn scoring_kernel_binds_callee_ast_ranges_in_both_schedules() {
        use crate::priority::call_graph::{CallType, FunctionCall};
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write!(file, "SF:test.rs\nFN:1,caller\nFN:10,callee\nDA:1,0\nDA:10,0\nDA:20,1\nDA:21,1\nDA:22,1\nDA:23,1\nDA:24,1\nDA:25,1\nDA:26,1\nDA:27,1\nDA:28,1\nend_of_record\n").unwrap();
        let coverage = crate::risk::lcov::parse_lcov_file(file.path()).unwrap();
        let mut caller = create_test_metric("caller", 20, 30);
        caller.length = 1;
        let mut callee = create_test_metric("callee", 20, 30);
        callee.line = 10;
        callee.length = 1;
        let caller_id = FunctionId::new(caller.file.clone(), caller.name.clone(), caller.line);
        let callee_id = FunctionId::new(callee.file.clone(), callee.name.clone(), callee.line);
        let mut graph = CallGraph::new();
        graph.add_function(caller_id.clone(), false, false, 20, 1);
        graph.add_function(callee_id.clone(), false, false, 20, 1);
        graph.add_call(FunctionCall {
            caller: caller_id,
            callee: callee_id,
            call_type: CallType::Delegate,
        });
        let exclusions = HashSet::new();
        let aggregator = DebtAggregator::new();
        let line_counts = crate::collections::map_from([(PathBuf::from("test.rs"), 100)]);
        let suppressions = HashMap::new();
        let input = PreparedScoringInput {
            call_graph: &graph,
            test_only_functions: &exclusions,
            coverage_data: Some(&coverage),
            framework_exclusions: &exclusions,
            function_pointer_used_functions: None,
            debt_aggregator: &aggregator,
            data_flow: None,
            risk_analyzer: None,
            project_path: Path::new("."),
            file_line_counts: &line_counts,
            suppression_contexts: &suppressions,
        };
        let metrics = [caller, callee];
        let policy = crate::config::AnalysisPolicy::from_config(&Default::default());
        for schedule in [ScoringExecution::Sequential, ScoringExecution::Parallel] {
            let result = score_metrics_with_policy(&metrics, &input, schedule, &policy);
            let caller = result
                .iter()
                .find(|item| item.location.function == "caller")
                .unwrap();
            let coverage = caller.transitive_coverage.as_ref().unwrap();
            assert_eq!((coverage.direct, coverage.transitive), (0.0, 0.0));
            assert!(coverage.propagated_from.is_empty());
        }
    }

    #[test]
    fn progress_counts_filtered_metrics_without_changing_scoring_or_audit() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let graph = CallGraph::new();
        let exclusions = HashSet::new();
        let aggregator = DebtAggregator::new();
        let line_counts = crate::collections::map_from([(PathBuf::from("test.rs"), 100)]);
        let suppressions = crate::collections::map_from([(
            PathBuf::from("test.rs"),
            parse_suppression_comments(
                "// debtmap:ignore[complexity] -- audited exception\nfn suppressed() {}",
                Language::Rust,
                Path::new("test.rs"),
            ),
        )]);
        let input = PreparedScoringInput {
            call_graph: &graph,
            test_only_functions: &exclusions,
            coverage_data: None,
            framework_exclusions: &exclusions,
            function_pointer_used_functions: None,
            debt_aggregator: &aggregator,
            data_flow: None,
            risk_analyzer: None,
            project_path: Path::new("."),
            file_line_counts: &line_counts,
            suppression_contexts: &suppressions,
        };
        let policy = crate::config::AnalysisPolicy::from_config(&Default::default());
        let mut skipped = create_test_metric("test_skipped", 30, 40);
        skipped.is_test = true;
        let mut suppressed = create_test_metric("suppressed", 30, 40);
        suppressed.line = 2;
        let metrics = vec![create_test_metric("work", 30, 40), skipped, suppressed];
        let expected = score_metrics_with_policy_audited(
            &metrics,
            &input,
            ScoringExecution::Sequential,
            &policy,
        );
        assert!(!expected.emitted.is_empty());
        assert!(!expected.audit.is_empty());

        for execution in [ScoringExecution::Sequential, ScoringExecution::Parallel] {
            let completed = AtomicUsize::new(0);
            let actual = score_metrics_with_progress(&metrics, &input, execution, &policy, || {
                completed.fetch_add(1, Ordering::Relaxed);
            });
            assert_eq!(completed.load(Ordering::Relaxed), metrics.len());
            assert_eq!(actual.audit, expected.audit);
            assert_eq!(
                serde_json::to_value(actual.emitted).unwrap(),
                serde_json::to_value(&expected.emitted).unwrap(),
            );
            let empty = score_metrics_with_progress(&[], &input, execution, &policy, || {
                panic!("empty scoring must not report completed metrics");
            });
            assert!(empty.emitted.is_empty());
            assert!(empty.audit.is_empty());
        }
    }

    #[test]
    fn test_calculate_total_complexity() {
        let metrics = vec![
            create_test_metric("a", 5, 3),
            create_test_metric("b", 10, 7),
        ];

        let total = calculate_total_complexity(&metrics);
        assert_eq!(total, 25); // (5+3) + (10+7)
    }

    #[test]
    fn test_calculate_average_complexity() {
        let metrics = vec![
            create_test_metric("a", 5, 3),
            create_test_metric("b", 10, 7),
        ];

        let avg = calculate_average_complexity(&metrics);
        assert!((avg - 12.5).abs() < 0.001); // 25 / 2
    }

    #[test]
    fn test_calculate_average_complexity_empty() {
        let metrics: Vec<FunctionMetrics> = vec![];
        let avg = calculate_average_complexity(&metrics);
        assert_eq!(avg, 0.0);
    }

    #[test]
    fn test_create_function_mappings() {
        let metrics = vec![
            create_metric_for_mappings("foo", 10, 20),
            create_metric_for_mappings("bar", 50, 30),
        ];

        let mappings = create_function_mappings(&metrics);

        assert_eq!(mappings.len(), 2);
        assert_eq!(mappings[0].1, 10); // start line
        assert_eq!(mappings[0].2, 30); // end line (10 + 20)
        assert_eq!(mappings[1].1, 50);
        assert_eq!(mappings[1].2, 80); // 50 + 30
    }

    #[test]
    fn test_metrics_to_purity_map() {
        let metrics = vec![
            create_metric_with_purity("pure_fn", Some(true)),
            create_metric_with_purity("impure_fn", Some(false)),
            create_metric_with_purity("unknown_fn", None),
        ];

        let map = metrics_to_purity_map(&metrics);

        assert_eq!(map.get("pure_fn"), Some(&true));
        assert_eq!(map.get("impure_fn"), Some(&false));
        assert_eq!(map.get("unknown_fn"), Some(&false)); // None defaults to false
    }

    #[test]
    fn test_is_item_suppressed_with_allow_annotation() {
        use crate::priority::DebtType;

        // Create a suppression cache with a function allow annotation
        let file_path = PathBuf::from("test.rs");
        let content = r#"// debtmap:ignore[testing] -- I/O orchestration function
fn run() {}"#;

        let context = parse_suppression_comments(content, Language::Rust, &file_path);
        let mut cache = SuppressionContextCache::new();
        cache.insert(file_path.clone(), context);

        // Create a test item at line 2 (the function line)
        let item = create_test_unified_item(
            file_path,
            "run",
            2,
            DebtType::TestingGap {
                coverage: 0.0,
                cyclomatic: 5,
                cognitive: 10,
            },
        );

        // The item should be suppressed because it has allow[testing] annotation
        let outcome = apply_suppressions(vec![item], &cache);
        assert!(outcome.emitted.is_empty());
        assert_eq!(outcome.audit.applied.len(), 1);
    }

    #[test]
    fn test_is_item_suppressed_without_annotation() {
        use crate::priority::DebtType;

        // Empty suppression cache (no annotations)
        let cache = SuppressionContextCache::new();

        let file_path = PathBuf::from("test.rs");
        let item = create_test_unified_item(
            file_path,
            "run",
            10,
            DebtType::TestingGap {
                coverage: 0.0,
                cyclomatic: 5,
                cognitive: 10,
            },
        );

        // The item should NOT be suppressed because there's no annotation
        let outcome = apply_suppressions(vec![item], &cache);
        assert_eq!(outcome.emitted.len(), 1);
        assert!(outcome.audit.is_empty());
    }

    /// Helper function to create a minimal UnifiedDebtItem for testing
    fn create_test_unified_item(
        file: PathBuf,
        function: &str,
        line: usize,
        debt_type: crate::priority::DebtType,
    ) -> crate::priority::UnifiedDebtItem {
        use crate::priority::{
            ActionableRecommendation, ImpactMetrics, Location, UnifiedScore,
            semantic_classifier::FunctionRole,
        };

        crate::priority::UnifiedDebtItem {
            location: Location {
                file,
                function: function.to_string(),
                line,
            },
            debt_type,
            unified_score: UnifiedScore {
                complexity_factor: 5.0,
                coverage_factor: 5.0,
                dependency_factor: 5.0,
                role_multiplier: 1.0,
                final_score: 50.0,
                base_score: Some(50.0),
                exponential_factor: Some(1.0),
                risk_boost: Some(1.0),
                pre_adjustment_score: None,
                adjustment_applied: None,
                purity_factor: None,
                refactorability_factor: None,
                pattern_factor: None,
                debt_adjustment: None,
                pre_normalization_score: None,
                structural_multiplier: Some(1.0),
                has_coverage_data: false,
                contextual_risk_multiplier: None,
                pre_contextual_score: None,
                debt_type_multiplier: None,
                score_trace: Vec::new(),
            },
            function_role: FunctionRole::PureLogic,
            recommendation: ActionableRecommendation {
                primary_action: "Test".to_string(),
                rationale: "Test".to_string(),
                implementation_steps: vec![],
                related_items: vec![],
                steps: None,
                estimated_effort_hours: None,
            },
            expected_impact: ImpactMetrics {
                coverage_improvement: 0.0,
                lines_reduction: 0,
                complexity_reduction: 0.0,
                risk_reduction: 0.0,
            },
            transitive_coverage: None,
            upstream_dependencies: 0,
            downstream_dependencies: 0,
            upstream_callers: vec![],
            downstream_callees: vec![],
            upstream_production_callers: vec![],
            upstream_test_callers: vec![],
            production_blast_radius: 0,
            immediate_neighbor_count: None,
            nesting_depth: 1,
            function_length: 10,
            cyclomatic_complexity: 10,
            cognitive_complexity: 10,
            is_pure: None,
            purity_confidence: None,
            purity_level: None,
            god_object_indicators: None,
            tier: None,
            function_context: None,
            context_confidence: None,
            contextual_recommendation: None,
            pattern_analysis: None,
            file_context: None,
            context_multiplier: None,
            context_type: None,
            language_specific: None,
            detected_pattern: None,
            contextual_risk: None,
            file_line_count: None,
            responsibility_category: None,
            error_swallowing_count: None,
            error_swallowing_patterns: None,
            entropy_analysis: None,
            context_suggestion: None,
        }
    }
}
