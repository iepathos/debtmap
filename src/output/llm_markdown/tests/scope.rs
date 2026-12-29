//! Reconcile the original findings with the groups selected for Markdown.

use super::*;
use crate::output::unified::FileDebtItemOutput;
use crate::priority::{FileDebtItem, FileDebtMetrics};
use proptest::prelude::*;
use proptest::test_runner::TestCaseResult;

fn file_finding(index: usize, score: u16) -> UnifiedDebtItemOutput {
    let metrics = FileDebtMetrics {
        path: format!("file_{index}.rs").into(),
        ..Default::default()
    };
    let item = FileDebtItem {
        score: f64::from(score),
        ..FileDebtItem::from_metrics(metrics, None)
    };
    let file = FileDebtItemOutput::from_file_item_with_cohesion(&item, false, None);
    UnifiedDebtItemOutput::File(Box::new(file))
}

fn function_finding(line: usize, score: u16) -> UnifiedDebtItemOutput {
    let hotspot = DebtType::ComplexityHotspot {
        cyclomatic: 20,
        cognitive: 25,
    };
    let item = create_test_function_item("test.rs", "f", line, f64::from(score), hotspot);
    UnifiedDebtItemOutput::Function(Box::new(item))
}

fn mixed_output(files: &[u16], functions: &[(usize, u16)]) -> UnifiedOutput {
    let items = files
        .iter()
        .enumerate()
        .map(|(index, &score)| file_finding(index, score))
        .chain(
            functions
                .iter()
                .map(|&(line, score)| function_finding(line, score)),
        )
        .collect();
    test_output(items, 2000)
}

#[test]
fn critical_file_is_disclosed_alongside_a_low_function() {
    let report = apply_filters_and_group(mixed_output(&[120], &[(1, 8)]), None, None);
    assert_eq!(report.scope.total_analyzed, 2);
    assert_eq!(report.scope.excluded_file_items, 1);
    assert_eq!(report.scope.excluded_by_limit, 0);
    assert_eq!(report.scope.excluded_critical, 1);
    assert_eq!(report.summary.score_distribution.critical, 0);
    assert_eq!(report.summary.score_distribution.low, 1);
    assert_eq!(report.summary.total_debt_score, 8.0);
}

#[test]
fn critical_exclusions_cover_both_files_and_limited_functions() {
    let input = mixed_output(&[120], &[(1, 110), (2, 100), (3, 10)]);
    let report = apply_filters_and_group(input, Some(1), None);
    assert_eq!(report.scope.excluded_file_items, 1);
    assert_eq!(report.scope.excluded_by_limit, 2);
    assert_eq!(report.scope.excluded_critical, 2);
    assert_eq!(report.summary.score_distribution.critical, 1);
}

#[test]
fn zero_tail_excludes_all_functions() {
    let report = apply_filters_and_group(output_with_two_groups(2000), None, Some(0));
    assert!(report.groups.is_empty());
    assert_eq!(report.scope.excluded_by_limit, 3);
    assert_eq!(report.summary.total_debt_score, 0.0);
    assert_eq!(report.summary.debt_density, 0.0);
}

#[test]
fn oversized_limits_keep_all_findings_at_all_locations() {
    for (top, tail) in [(Some(10), None), (None, Some(10))] {
        let report = apply_filters_and_group(output_with_two_groups(2000), top, tail);
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.summary.total_items, 3);
        assert_eq!(report.scope.excluded_by_limit, 0);
        assert_eq!(report.summary.total_debt_score, 114.25);
    }
}

// The generator varies the line within one file and function. Rank the input
// totals independently so a missing group cannot make the summary look valid.
fn check_selected_groups(
    report: &MarkdownReport,
    functions: &[(usize, u16)],
    limit: Option<usize>,
    from_tail: bool,
) -> TestCaseResult {
    let mut by_line = HashMap::new();
    for &(line, score) in functions {
        *by_line.entry(line).or_insert(0u32) += u32::from(score);
    }
    let mut totals: Vec<_> = by_line.into_values().collect();
    totals.sort_unstable_by(|a, b| b.cmp(a));
    let count = limit.unwrap_or(totals.len()).min(totals.len());
    let start = if from_tail { totals.len() - count } else { 0 };
    let expected = totals[start..start + count].iter().copied().map(f64::from);
    prop_assert!(report.groups.iter().map(|g| g.combined_score).eq(expected));
    if count == totals.len() {
        prop_assert_eq!(report.scope.excluded_by_limit, 0);
    }
    Ok(())
}

fn check_displayed_findings(report: &MarkdownReport) -> TestCaseResult {
    let scores: Vec<_> = report
        .groups
        .iter()
        .flat_map(|group| group.items.iter().map(|item| item.score))
        .collect();
    let counts = &report.summary.score_distribution;
    let count = |range: std::ops::Range<f64>| scores.iter().filter(|s| range.contains(s)).count();
    prop_assert_eq!(counts.low, count(0.0..20.0));
    prop_assert_eq!(counts.medium, count(20.0..50.0));
    prop_assert_eq!(counts.high, count(50.0..100.0));
    prop_assert_eq!(counts.critical, count(100.0..f64::INFINITY));
    prop_assert_eq!(report.summary.total_items, scores.len());
    prop_assert_eq!(
        counts.critical + counts.high + counts.medium + counts.low,
        scores.len()
    );
    let score = scores.iter().sum::<f64>();
    prop_assert_eq!(report.summary.total_debt_score, score);
    prop_assert_eq!(report.summary.debt_density, score / 2.0);
    Ok(())
}

proptest! {
    #[test]
    fn scope_accounts_for_every_finding(
        files in prop::collection::vec(0u16..=150, 0..5),
        functions in prop::collection::vec((1usize..=8, 0u16..=150), 0..25),
        limit in prop::option::of(0usize..=10),
        from_tail in any::<bool>(),
    ) {
        let (top, tail) = if from_tail { (None, limit) } else { (limit, None) };
        let report = apply_filters_and_group(mixed_output(&files, &functions), top, tail);
        check_selected_groups(&report, &functions, limit, from_tail)?;
        check_displayed_findings(&report)?;
        let scope = &report.scope;
        let critical = files.iter().chain(functions.iter().map(|(_, score)| score))
            .filter(|&&score| score >= 100).count();
        prop_assert_eq!(scope.total_analyzed, files.len() + functions.len());
        prop_assert_eq!(scope.excluded_file_items, files.len());
        prop_assert_eq!(scope.excluded_by_limit + report.summary.total_items, functions.len());
        prop_assert_eq!(scope.excluded_critical + report.summary.score_distribution.critical, critical);
        prop_assert!(scope.excluded_critical <= scope.excluded_file_items + scope.excluded_by_limit);
    }
}
