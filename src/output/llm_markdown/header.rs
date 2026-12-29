//! Render analysis scope separately from statistics for the displayed findings.

use super::{MarkdownReport, ReportScope};
use crate::output::unified::DebtSummary;
use std::io::{Result, Write};

pub(super) fn write_metadata(writer: &mut impl Write, report: &MarkdownReport) -> Result<()> {
    let metadata = &report.metadata;
    writeln!(writer, "# Debtmap Analysis Report\n")?;
    writeln!(writer, "## Metadata")?;
    writeln!(writer, "- Version: {}", metadata.debtmap_version)?;
    writeln!(writer, "- Generated: {}", metadata.generated_at)?;
    if let Some(root) = &metadata.project_root {
        writeln!(writer, "- Project: {}", root.display())?;
    }
    writeln!(
        writer,
        "- Total Items Analyzed: {}",
        report.scope.total_analyzed
    )?;
    writeln!(writer, "- Items Displayed: {}", report.summary.total_items)?;
    writeln!(writer, "- Location Groups: {}", report.groups.len())?;
    write_exclusions(writer, &report.scope)
}

fn write_exclusions(writer: &mut impl Write, scope: &ReportScope) -> Result<()> {
    let ReportScope {
        excluded_file_items,
        excluded_by_limit,
        excluded_critical,
        ..
    } = *scope;
    writeln!(
        writer,
        "- File-Level Findings Excluded: {excluded_file_items}"
    )?;
    writeln!(writer, "- Findings Excluded by Limit: {excluded_by_limit}")?;
    writeln!(writer, "- Critical Findings Excluded: {excluded_critical}")?;
    if excluded_file_items > 0 {
        writeln!(
            writer,
            "\n> To see file-level findings, use `--format json` without `--top` or `--tail`."
        )?;
    }
    writeln!(writer)
}

pub(super) fn write_summary(writer: &mut impl Write, summary: &DebtSummary) -> Result<()> {
    let counts = &summary.score_distribution;
    writeln!(writer, "## Summary")?;
    writeln!(writer, "- Total Debt Score: {}", summary.total_debt_score)?;
    writeln!(
        writer,
        "- Debt Density: {} per 1K LOC",
        summary.debt_density
    )?;
    writeln!(writer, "- Total LOC: {}", summary.total_loc)?;
    writeln!(writer, "- Items by Severity:")?;
    writeln!(writer, "  - Critical: {}", counts.critical)?;
    writeln!(writer, "  - High: {}", counts.high)?;
    writeln!(writer, "  - Medium: {}", counts.medium)?;
    writeln!(writer, "  - Low: {}", counts.low)?;
    writeln!(writer)
}
