//! Markdown must include v4 fields. The process-wide config cache makes this a
//! separate test binary so enabling `[llm_editability]` cannot race other tests.

use debtmap::config::{DebtmapConfig, install_config};
use debtmap::llm::LlmEditabilityConfig;
use debtmap::output::llm_markdown::output_llm_markdown;
use debtmap::priority::{
    ActionableRecommendation, CallGraph, DebtType, FunctionRole, ImpactMetrics, Location,
    TransitiveCoverage, UnifiedAnalysis, UnifiedDebtItem, UnifiedScore,
};
use std::path::PathBuf;

fn editability_item() -> UnifiedDebtItem {
    UnifiedDebtItem {
        location: Location {
            file: PathBuf::from("src/edit.rs"),
            function: "hard_to_edit".to_string(),
            line: 10,
        },
        debt_type: DebtType::ComplexityHotspot {
            cyclomatic: 12,
            cognitive: 18,
        },
        unified_score: UnifiedScore {
            final_score: 25.0,
            complexity_factor: 0.0,
            coverage_factor: 0.0,
            dependency_factor: 0.0,
            role_multiplier: 1.0,
            base_score: None,
            exponential_factor: None,
            risk_boost: None,
            pre_adjustment_score: None,
            adjustment_applied: None,
            purity_factor: None,
            refactorability_factor: None,
            pattern_factor: None,
            debt_adjustment: None,
            pre_normalization_score: None,
            structural_multiplier: Some(1.0),
            has_coverage_data: true,
            contextual_risk_multiplier: None,
            pre_contextual_score: None,
            debt_type_multiplier: None,
            score_trace: Vec::new(),
        },
        function_role: FunctionRole::PureLogic,
        recommendation: ActionableRecommendation::default(),
        expected_impact: ImpactMetrics {
            coverage_improvement: 0.0,
            lines_reduction: 0,
            complexity_reduction: 0.0,
            risk_reduction: 0.0,
        },
        transitive_coverage: Some(TransitiveCoverage {
            direct: 0.25,
            transitive: 0.25,
            propagated_from: Vec::new(),
            uncovered_lines: Vec::new(),
        }),
        upstream_dependencies: 1,
        downstream_dependencies: 2,
        upstream_callers: vec!["caller".to_string()],
        downstream_callees: vec!["callee".to_string()],
        upstream_production_callers: vec!["caller".to_string()],
        upstream_test_callers: Vec::new(),
        production_blast_radius: 1,
        immediate_neighbor_count: Some(2),
        nesting_depth: 4,
        function_length: 80,
        cyclomatic_complexity: 12,
        cognitive_complexity: 18,
        entropy_analysis: None,
        is_pure: Some(false),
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
        file_line_count: Some(80),
        responsibility_category: None,
        error_swallowing_count: None,
        error_swallowing_patterns: None,
        context_suggestion: None,
    }
}

#[test]
fn markdown_output_includes_llm_editability_when_enabled() {
    let config = DebtmapConfig {
        llm_editability: Some(LlmEditabilityConfig {
            enabled: true,
            ..LlmEditabilityConfig::default()
        }),
        ..DebtmapConfig::default()
    };
    install_config(config).expect("install LLM editability config before output");

    let mut analysis = UnifiedAnalysis::new(CallGraph::new());
    analysis.items.push(editability_item());

    let directory = tempfile::tempdir().unwrap();
    let output_path = directory.path().join("report.md");
    output_llm_markdown(&analysis, Some(output_path.clone())).unwrap();

    let markdown = std::fs::read_to_string(output_path).unwrap();
    assert!(
        markdown.contains("LLM Editability"),
        "markdown dropped the v4 editability section:\n{markdown}"
    );
    assert!(
        markdown.contains("CRAP:"),
        "markdown dropped the v4 CRAP field:\n{markdown}"
    );
}
