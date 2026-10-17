//! LLM-optimized markdown output (Spec 264)
//!
//! This module provides the output function for LLM-optimized markdown format,
//! designed for AI agent consumption.
//!
//! ## Location Grouping
//!
//! Items at the same location (file, function, line) are grouped together with
//! a combined score, matching the TUI list view behavior. This provides LLMs
//! with the same prioritized view that users see in the TUI.

mod header;

use crate::io::writers::llm_markdown::format;
use crate::output::unified::{
    AnalysisReceipt, DebtSummary, FunctionDebtItemOutput, OutputMetadata, Priority,
    UnifiedDebtItemOutput, UnifiedOutput, summarize_function_items,
};
use crate::priority::UnifiedAnalysis;
use crate::tui::results::detail_pages::overview::format_debt_type_name;
use anyhow::Result;
use foldhash::{HashMap, HashMapExt};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

/// A group of function debt items at the same location (file, function, line).
/// Matches TUI's LocationGroup behavior for consistent output.
#[derive(Debug)]
pub struct LocationGroup {
    /// Combined score (sum of all item scores)
    pub combined_score: f64,
    /// All function items at this location
    pub items: Vec<FunctionDebtItemOutput>,
}

impl LocationGroup {
    /// Get the representative item (first item) for location/metrics
    pub fn representative(&self) -> &FunctionDebtItemOutput {
        &self.items[0]
    }

    /// Get the highest priority among items
    pub fn max_priority(&self) -> &Priority {
        // Priority order: Critical > High > Medium > Low
        self.items
            .iter()
            .map(|i| &i.priority)
            .max_by_key(|p| match p {
                Priority::Critical => 3,
                Priority::High => 2,
                Priority::Medium => 1,
                Priority::Low => 0,
            })
            .unwrap_or(&Priority::Low)
    }
}

/// Group function items by location (file, function, line).
/// Returns groups sorted by combined score descending.
fn group_by_location(
    items: impl IntoIterator<Item = FunctionDebtItemOutput>,
) -> Vec<LocationGroup> {
    // Group by (file, function, line)
    let mut groups: HashMap<(String, Option<String>, Option<usize>), Vec<FunctionDebtItemOutput>> =
        HashMap::new();

    for item in items {
        let key = (
            item.location.file.clone(),
            item.location.function.clone(),
            item.location.line,
        );
        groups.entry(key).or_default().push(item);
    }

    // Convert to LocationGroup and compute combined scores
    let mut result: Vec<LocationGroup> = groups
        .into_values()
        .map(|items| {
            let combined_score = items.iter().map(|i| i.score).sum::<f64>();
            LocationGroup {
                combined_score,
                items,
            }
        })
        .collect();

    // Sort by combined score descending
    result.sort_by(|a, b| {
        b.combined_score
            .partial_cmp(&a.combined_score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    result
}

/// Output analysis as LLM-optimized markdown (Spec 264)
///
/// This function produces markdown designed for AI agent consumption:
/// - Hierarchical with consistent heading levels
/// - No decorative elements (emoji, boxes, separators)
/// - Scope metadata for findings omitted from the function groups
/// - Stable item IDs for reference
pub fn output_llm_markdown(analysis: &UnifiedAnalysis, output_file: Option<PathBuf>) -> Result<()> {
    output_llm_markdown_with_filters(analysis, None, None, output_file)
}

/// Output analysis as LLM-optimized markdown with filters (Spec 264)
pub fn output_llm_markdown_with_filters(
    analysis: &UnifiedAnalysis,
    top: Option<usize>,
    tail: Option<usize>,
    output_file: Option<PathBuf>,
) -> Result<()> {
    output_llm_markdown_with_format(analysis, top, tail, output_file, false)
}

/// Output analysis as LLM-optimized markdown with full options (Spec 264)
pub fn output_llm_markdown_with_format(
    analysis: &UnifiedAnalysis,
    top: Option<usize>,
    tail: Option<usize>,
    output_file: Option<PathBuf>,
    include_scoring_details: bool,
) -> Result<()> {
    output_llm_markdown_with_format_and_receipt(
        analysis,
        top,
        tail,
        output_file,
        include_scoring_details,
        None,
    )
}

pub fn output_llm_markdown_with_format_and_receipt(
    analysis: &UnifiedAnalysis,
    top: Option<usize>,
    tail: Option<usize>,
    output_file: Option<PathBuf>,
    include_scoring_details: bool,
    receipt: Option<&AnalysisReceipt>,
) -> Result<()> {
    // v3 JSON omits CRAP and LLM editability. Markdown is a full report, so
    // include those v4 fields whenever the estimate is enabled.
    let unified_output =
        crate::output::unified::convert_analysis(analysis, include_scoring_details, true);

    // Apply filtering and grouping
    let report = apply_filters_and_group(unified_output, top, tail);

    if let Some(path) = output_file {
        if let Some(parent) = path.parent() {
            crate::io::ensure_dir(parent)?;
        }
        write_grouped_markdown(&mut fs::File::create(path)?, &report, receipt)
    } else {
        write_grouped_markdown(&mut std::io::stdout().lock(), &report, receipt)
    }
}

struct MarkdownReport {
    metadata: OutputMetadata,
    scope: ReportScope,
    summary: DebtSummary,
    groups: Vec<LocationGroup>,
}

/// Counts before and after Markdown selection. Critical exclusions overlap
/// the file and limit exclusions, so they do not add to the total.
struct ReportScope {
    total_analyzed: usize,
    excluded_file_items: usize,
    excluded_by_limit: usize,
    excluded_critical: usize,
}

impl ReportScope {
    fn from_summaries(analyzed: &DebtSummary, displayed: &DebtSummary) -> Self {
        debug_assert!(
            displayed.total_items <= analyzed.by_type.function,
            "Displayed findings must be a subset of analyzed function findings"
        );
        debug_assert!(
            displayed.score_distribution.critical <= analyzed.score_distribution.critical,
            "Displayed Critical findings cannot exceed analyzed Critical findings"
        );
        Self {
            total_analyzed: analyzed.total_items,
            excluded_file_items: analyzed.by_type.file,
            excluded_by_limit: analyzed.by_type.function - displayed.total_items,
            excluded_critical: analyzed.score_distribution.critical
                - displayed.score_distribution.critical,
        }
    }
}

/// Markdown lists function locations. Limits select groups, but each finding
/// within a selected group contributes its own score and priority.
fn apply_filters_and_group(
    output: UnifiedOutput,
    top: Option<usize>,
    tail: Option<usize>,
) -> MarkdownReport {
    let functions = output.items.into_iter().filter_map(|item| match item {
        UnifiedDebtItemOutput::Function(f) => Some(*f),
        UnifiedDebtItemOutput::File(_) => None,
    });
    let groups = limit_groups(group_by_location(functions), top, tail);
    let findings = groups.iter().flat_map(|group| &group.items);
    let summary = summarize_function_items(findings, output.summary.total_loc);
    MarkdownReport {
        metadata: output.metadata,
        scope: ReportScope::from_summaries(&output.summary, &summary),
        summary,
        groups,
    }
}

fn limit_groups(
    mut groups: Vec<LocationGroup>,
    top: Option<usize>,
    tail: Option<usize>,
) -> Vec<LocationGroup> {
    if let Some(n) = top {
        groups.truncate(n);
    } else if let Some(n) = tail {
        let skip = groups.len().saturating_sub(n);
        return groups.into_iter().skip(skip).collect();
    }
    groups
}

/// Write grouped markdown output to a writer.
///
/// This produces markdown matching the TUI's LLM copy format with location grouping.
fn write_grouped_markdown<W: Write>(
    writer: &mut W,
    output: &MarkdownReport,
    receipt: Option<&AnalysisReceipt>,
) -> Result<()> {
    header::write_metadata(writer, output)?;
    header::write_summary(writer, &output.summary)?;
    if let Some(receipt) = receipt {
        write_suppression_audit(writer, &receipt.suppressions)?;
    }
    write_groups(writer, &output.groups)
}

fn write_groups(writer: &mut impl Write, groups: &[LocationGroup]) -> Result<()> {
    writeln!(writer, "## Debt Items")?;
    writeln!(writer)?;

    for (index, group) in groups.iter().enumerate() {
        write_location_group(writer, index + 1, group)?;
    }

    Ok(())
}

fn write_suppression_audit<W: Write>(
    writer: &mut W,
    audit: &crate::output::unified::SuppressionAuditReceipt,
) -> Result<()> {
    if audit.is_empty() {
        return Ok(());
    }
    writeln!(writer, "## Suppressions Applied")?;
    writeln!(writer, "- Applied findings: {}", audit.applied_count)?;
    for record in &audit.records {
        let reason = record
            .decision
            .reason
            .as_deref()
            .map(|text| format!(" — {text}"))
            .unwrap_or_default();
        writeln!(
            writer,
            "- {}:{} `{}`: {} ({:?}, directive line {}){}",
            record.file.display(),
            record.line,
            record.function.as_deref().unwrap_or("[file-scope]"),
            record.debt_type,
            record.decision.kind,
            record.decision.directive_line,
            reason
        )?;
    }
    writeln!(writer)?;
    Ok(())
}

/// Write a single location group to the output.
fn write_location_group<W: Write>(
    writer: &mut W,
    index: usize,
    group: &LocationGroup,
) -> Result<()> {
    let rep = group.representative();

    // Group header with combined score
    writeln!(writer, "### Item {}", index)?;
    writeln!(writer)?;

    // Identification section (shared across all items at this location).
    // The Type label is derived from the representative item's debt_type so
    // that god-object groups render as `Type: GodObject` rather than the
    // legacy hard-coded `Type: Function`.
    writeln!(writer, "## Identification")?;
    writeln!(
        writer,
        "- ID: {}",
        generate_item_id(&rep.location.file, rep.location.line)
    )?;
    writeln!(
        writer,
        "- Type: {}",
        format::identification_type_label(&rep.debt_type)
    )?;
    writeln!(
        writer,
        "- Location: {}:{}",
        rep.location.file,
        rep.location.line.unwrap_or(0)
    )?;
    if let Some(ref func_name) = rep.location.function {
        writeln!(writer, "- Function: {}", func_name)?;
    }
    writeln!(writer, "- Items at Location: {}", group.items.len())?;
    writeln!(writer)?;

    // Severity section with combined score
    writeln!(writer, "## Severity")?;
    writeln!(writer, "- Combined Score: {:.2}", group.combined_score)?;
    writeln!(writer, "- Max Priority: {:?}", group.max_priority())?;
    writeln!(
        writer,
        "- Tier: {}",
        crate::io::writers::llm_markdown::priority_tier(group.combined_score)
    )?;
    writeln!(writer)?;

    // Debt types at this location
    writeln!(writer, "## Debt Types")?;
    for item in &group.items {
        writeln!(
            writer,
            "- {} (score: {:.2})",
            format_debt_type_name(&item.debt_type),
            item.score
        )?;
    }
    writeln!(writer)?;

    // Metrics section (same for all items at location)
    write!(
        writer,
        "{}",
        format::metrics(&rep.metrics, rep.adjusted_complexity.as_ref())
    )?;
    writeln!(writer)?;

    // Coverage section (optional)
    if let Some(cov) = format::coverage(&rep.metrics) {
        write!(writer, "{}", cov)?;
        writeln!(writer)?;
    }

    // Dependencies section
    write!(writer, "{}", format::dependencies(&rep.dependencies))?;
    writeln!(writer)?;

    // Purity analysis section (optional)
    if let Some(pur) = format::purity(rep.purity_analysis.as_ref()) {
        write!(writer, "{}", pur)?;
        writeln!(writer)?;
    }

    // Pattern analysis section (optional)
    if let Some(pat) = format::pattern_analysis(rep.pattern_type.as_ref(), rep.pattern_confidence) {
        write!(writer, "{}", pat)?;
        writeln!(writer)?;
    }

    // Scoring breakdown (optional, show for first item with scoring details)
    if let Some(ref scoring) = rep.scoring_details
        && let Some(scr) = format::scoring(Some(scoring), &rep.function_role)
    {
        write!(writer, "{}", scr)?;
        writeln!(writer)?;
    }

    // Context section (critical for LLM agents)
    if let Some(ctx) = format::context(rep.context.as_ref()) {
        write!(writer, "{}", ctx)?;
        writeln!(writer)?;
    }

    // Git history section (optional)
    if let Some(git) = format::git_history(rep.git_history.as_ref()) {
        write!(writer, "{}", git)?;
        writeln!(writer)?;
    }

    // Contextual risk impact (optional)
    if let Some(risk) = format::contextual_risk(rep.contextual_risk.as_ref()) {
        write!(writer, "{}", risk)?;
        writeln!(writer)?;
    }

    // LLM editability (optional; present when the estimate is enabled)
    if let Some(llm) = format::llm_editability(rep.llm_editability.as_ref()) {
        write!(writer, "{}", llm)?;
        writeln!(writer)?;
    }

    writeln!(writer, "---")?;
    writeln!(writer)?;
    Ok(())
}

/// Generate a stable ID for an item based on file and line
fn generate_item_id(file: &str, line: Option<usize>) -> String {
    let file_part: String = file
        .chars()
        .map(|c| match c {
            '/' | '\\' | '.' | ' ' => '_',
            other => other,
        })
        .collect();
    match line {
        Some(l) => format!("{}_{}", file_part, l),
        None => file_part,
    }
}

#[cfg(test)]
mod tests {
    mod scope;

    use super::*;
    use crate::output::unified::{
        Dependencies, FunctionImpactOutput, FunctionMetricsOutput, UnifiedLocation,
        convert_to_unified_format, summarize_items,
    };
    use crate::priority::call_graph::CallGraph;
    use crate::priority::{DebtType, FunctionRole};
    use tempfile::TempDir;

    fn create_test_function_item(
        file: &str,
        function: &str,
        line: usize,
        score: f64,
        debt_type: DebtType,
    ) -> FunctionDebtItemOutput {
        FunctionDebtItemOutput {
            finding_id: None,
            score,
            category: "Testing".to_string(),
            priority: Priority::from_score(score),
            location: UnifiedLocation {
                file: file.to_string(),
                line: Some(line),
                function: Some(function.to_string()),
                file_context_label: None,
            },
            metrics: FunctionMetricsOutput {
                cyclomatic_complexity: 10,
                cognitive_complexity: 15,
                length: 50,
                nesting_depth: 3,
                coverage: Some(0.5),
                ..Default::default()
            },
            debt_type,
            function_role: FunctionRole::Unknown,
            purity_analysis: None,
            dependencies: Dependencies::default(),
            impact: FunctionImpactOutput {
                coverage_improvement: 0.1,
                complexity_reduction: 0.1,
                risk_reduction: 0.1,
            },
            scoring_details: None,
            adjusted_complexity: None,
            complexity_pattern: None,
            pattern_type: None,
            pattern_confidence: None,
            pattern_details: None,
            context: None,
            git_history: None,
            contextual_risk: None,
            llm_editability: None,
        }
    }

    #[test]
    fn markdown_writes_empty_analysis_with_zero_counts() -> Result<()> {
        let temp_dir = TempDir::new()?;
        let output_path = temp_dir.path().join("output.md");
        let analysis = UnifiedAnalysis::new(CallGraph::new());
        output_llm_markdown(&analysis, Some(output_path.clone()))?;

        let content = fs::read_to_string(output_path)?;
        assert!(content.contains("# Debtmap Analysis Report"));
        assert!(content.contains("## Metadata"));
        assert!(content.contains("## Summary"));
        assert!(content.contains("## Debt Items"));
        assert!(content.contains("- Total Items Analyzed: 0\n"));
        assert!(content.contains("- Items Displayed: 0\n"));
        assert!(content.contains("- Location Groups: 0\n"));
        assert!(content.contains("- File-Level Findings Excluded: 0\n"));
        assert!(content.contains("- Findings Excluded by Limit: 0\n"));
        assert!(content.contains("- Critical Findings Excluded: 0\n"));
        assert!(!content.contains("--format json"));
        Ok(())
    }

    fn two_group_findings() -> Vec<UnifiedDebtItemOutput> {
        let hotspot = DebtType::ComplexityHotspot {
            cyclomatic: 20,
            cognitive: 25,
        };
        let gap = DebtType::TestingGap {
            coverage: 0.1,
            cyclomatic: 20,
            cognitive: 25,
        };
        [
            create_test_function_item("test.rs", "single", 1, 55.0, hotspot.clone()),
            create_test_function_item("test.rs", "shared", 10, 47.25, hotspot),
            create_test_function_item("test.rs", "shared", 10, 12.0, gap),
        ]
        .into_iter()
        .map(|item| UnifiedDebtItemOutput::Function(Box::new(item)))
        .collect()
    }

    fn test_output(items: Vec<UnifiedDebtItemOutput>, total_loc: usize) -> UnifiedOutput {
        UnifiedOutput {
            summary: summarize_items(&items, total_loc),
            items,
            ..convert_to_unified_format(&UnifiedAnalysis::new(CallGraph::new()), false)
        }
    }

    fn output_with_two_groups(total_loc: usize) -> UnifiedOutput {
        test_output(two_group_findings(), total_loc)
    }

    #[test]
    fn markdown_limit_counts_each_finding_in_an_omitted_group() {
        let report = apply_filters_and_group(output_with_two_groups(2000), None, Some(1));
        let mut bytes = Vec::new();
        write_grouped_markdown(&mut bytes, &report, None).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("- Total Items Analyzed: 3\n"));
        assert!(text.contains("- Items Displayed: 1\n"));
        assert!(text.contains("- Location Groups: 1\n"));
        assert!(text.contains("- File-Level Findings Excluded: 0\n"));
        assert!(text.contains("- Findings Excluded by Limit: 2\n"));
        assert!(text.contains("- Critical Findings Excluded: 0\n"));
        assert!(!text.contains("--format json"));
    }

    #[test]
    fn markdown_top_counts_findings_separately_within_the_highest_scoring_group() {
        let report = apply_filters_and_group(output_with_two_groups(2000), Some(1), None);
        let summary = report.summary;
        assert_eq!(report.groups.len(), 1);
        assert_eq!(summary.total_items, 2);
        assert_eq!(summary.by_type.function, 2);
        assert_eq!(summary.by_category["Testing"], 2);
        assert_eq!(summary.score_distribution.high, 0);
        assert_eq!(summary.score_distribution.medium, 1);
        assert_eq!(summary.score_distribution.low, 1);
        assert_eq!(summary.total_debt_score, 59.25);
        assert_eq!(summary.total_loc, 2000);
        assert_eq!(summary.debt_density, 29.63);
    }

    #[test]
    fn markdown_tail_summarizes_only_the_lowest_scoring_group() {
        let report = apply_filters_and_group(output_with_two_groups(2000), None, Some(1));
        let summary = report.summary;
        assert_eq!(summary.total_items, 1);
        assert_eq!(summary.total_debt_score, 55.0);
        assert_eq!(summary.debt_density, 27.5);
        assert_eq!(summary.score_distribution.high, 1);
        assert_eq!(summary.score_distribution.medium, 0);
        assert_eq!(summary.score_distribution.low, 0);
    }

    #[test]
    fn markdown_empty_selection_keeps_project_loc_and_zeroes_findings() {
        let report = apply_filters_and_group(output_with_two_groups(2000), Some(0), None);
        let summary = report.summary;
        assert!(report.groups.is_empty());
        assert_eq!(summary.total_items, 0);
        assert_eq!(summary.total_debt_score, 0.0);
        assert_eq!(summary.debt_density, 0.0);
        assert_eq!(summary.total_loc, 2000);
        assert_eq!(summary.by_type.function, 0);
        assert!(summary.by_category.is_empty());
        let counts = summary.score_distribution;
        assert_eq!(
            counts.critical + counts.high + counts.medium + counts.low,
            0
        );
    }

    #[test]
    fn markdown_zero_loc_keeps_selected_scores_with_zero_density() {
        let report = apply_filters_and_group(output_with_two_groups(0), Some(1), None);
        assert_eq!(report.summary.total_debt_score, 59.25);
        assert_eq!(report.summary.debt_density, 0.0);
    }

    #[test]
    fn test_output_llm_markdown_creates_parent_directories() {
        let temp_dir = TempDir::new().unwrap();
        let nested_path = temp_dir
            .path()
            .join("nested")
            .join("subdirs")
            .join("output.md");

        let call_graph = CallGraph::new();
        let analysis = UnifiedAnalysis::new(call_graph);

        let result = output_llm_markdown(&analysis, Some(nested_path.clone()));
        assert!(
            result.is_ok(),
            "Failed to write to nested path: {:?}",
            result.err()
        );
        assert!(
            nested_path.exists(),
            "Output file was not created at nested path"
        );
    }

    #[test]
    fn test_group_by_location_single_item() {
        let items = vec![create_test_function_item(
            "test.rs",
            "test_fn",
            10,
            50.0,
            DebtType::TestingGap {
                coverage: 0.5,
                cyclomatic: 10,
                cognitive: 15,
            },
        )];

        let groups = group_by_location(items);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].items.len(), 1);
        assert_eq!(groups[0].combined_score, 50.0);
    }

    #[test]
    fn test_group_by_location_multiple_items_same_location() {
        let items = vec![
            create_test_function_item(
                "test.rs",
                "test_fn",
                10,
                30.0,
                DebtType::TestingGap {
                    coverage: 0.5,
                    cyclomatic: 10,
                    cognitive: 15,
                },
            ),
            create_test_function_item(
                "test.rs",
                "test_fn",
                10,
                20.0,
                DebtType::ComplexityHotspot {
                    cyclomatic: 25,
                    cognitive: 30,
                },
            ),
        ];

        let groups = group_by_location(items);
        assert_eq!(groups.len(), 1, "Items at same location should be grouped");
        assert_eq!(groups[0].items.len(), 2);
        assert_eq!(
            groups[0].combined_score, 50.0,
            "Combined score should be sum of individual scores"
        );
    }

    #[test]
    fn test_group_by_location_different_locations() {
        let items = vec![
            create_test_function_item(
                "test.rs",
                "test_fn",
                10,
                30.0,
                DebtType::TestingGap {
                    coverage: 0.5,
                    cyclomatic: 10,
                    cognitive: 15,
                },
            ),
            create_test_function_item(
                "other.rs",
                "other_fn",
                20,
                40.0,
                DebtType::ComplexityHotspot {
                    cyclomatic: 25,
                    cognitive: 30,
                },
            ),
        ];

        let groups = group_by_location(items);
        assert_eq!(
            groups.len(),
            2,
            "Items at different locations should be separate groups"
        );
        // Should be sorted by combined score descending
        assert_eq!(
            groups[0].combined_score, 40.0,
            "Higher score group should be first"
        );
        assert_eq!(groups[1].combined_score, 30.0);
    }

    #[test]
    fn test_group_by_location_sorts_by_combined_score() {
        let items = vec![
            create_test_function_item(
                "low.rs",
                "low_fn",
                10,
                10.0,
                DebtType::TestingGap {
                    coverage: 0.5,
                    cyclomatic: 10,
                    cognitive: 15,
                },
            ),
            create_test_function_item(
                "high.rs",
                "high_fn",
                10,
                20.0,
                DebtType::TestingGap {
                    coverage: 0.5,
                    cyclomatic: 10,
                    cognitive: 15,
                },
            ),
            create_test_function_item(
                "high.rs",
                "high_fn",
                10,
                20.0,
                DebtType::ComplexityHotspot {
                    cyclomatic: 25,
                    cognitive: 30,
                },
            ),
        ];

        let groups = group_by_location(items);
        assert_eq!(groups.len(), 2);
        // high.rs has combined score of 40, low.rs has 10
        assert_eq!(groups[0].combined_score, 40.0);
        assert_eq!(groups[1].combined_score, 10.0);
    }

    #[test]
    fn test_format_debt_type_name() {
        assert_eq!(
            format_debt_type_name(&DebtType::TestingGap {
                coverage: 0.5,
                cyclomatic: 10,
                cognitive: 15
            }),
            "Testing Gap"
        );
        assert_eq!(
            format_debt_type_name(&DebtType::ComplexityHotspot {
                cyclomatic: 25,
                cognitive: 30
            }),
            "High Complexity"
        );
        assert_eq!(
            format_debt_type_name(&DebtType::GodObject {
                methods: 50,
                fields: Some(20),
                responsibilities: 5,
                lines: 1000,
                god_object_score: 100.0
            }),
            "God Object"
        );
    }
}
