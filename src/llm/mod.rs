//! LLM editability estimate.
//!
//! Estimates, per function and per configured model, how likely an LLM is to
//! edit the function correctly, recommends the cheapest model likely to
//! succeed, and lists concrete changes that would make the function easier to
//! edit. The estimate is a heuristic meant to drive agent rules ("refactor
//! functions debtmap flags as hard for LLMs"): it ranks functions and explains
//! itself, but is not a calibrated probability.
//!
//! All inputs come from existing analysis data: size, complexity, nesting,
//! callers and callees, coverage, purity, per-language verbosity and, with
//! git history, recent LLM-co-authored churn.

mod churn;
mod config;
mod features;
mod languages;
mod profiles;
mod score;

pub use churn::{
    AgentMatcher, BUILTIN_AGENTS, ChurnConfig, ChurnSummary, FixGroup, TopicConfig, summarize,
};
pub use config::{DEFAULT_MODELS, LlmEditabilityConfig, Thresholds};
pub use features::{EditabilityFeatures, Feature, FeatureInputs};
pub use languages::{
    LanguageOverride, LanguageProfile, LanguageProfiles, language_key, profile_for,
    resolve_languages,
};
pub use profiles::{ModelProfile, ProfileSpec, Registry};
pub use score::{
    Action, ModelScore, Verdict, actions, assess, cross_scope_text, fix_burst_text, recommend,
    round1, score,
};

use crate::core::Language;
use crate::priority::UnifiedDebtItem;
use crate::risk::context::ContextDetails;
use crate::risk::context::git_history::activity::CommitActivity;
use crate::risk::crap::CoverageBasis;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Per-function editability result, as emitted in JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmEditabilityOutput {
    /// `heuristic` until calibration support exists.
    pub basis: String,
    pub language: String,
    pub features: EditabilityFeatures,
    pub models: Vec<ModelScore>,
    pub recommended_model: Option<String>,
    pub actions: Vec<Action>,
    /// Recent LLM churn; `null` without function-level git history.
    #[serde(default)]
    pub churn: Option<ChurnSummary>,
}

/// Resolved configuration, language profiles and model profiles.
#[derive(Debug, Clone)]
pub struct Evaluator {
    config: LlmEditabilityConfig,
    languages: LanguageProfiles,
    models: Vec<ModelProfile>,
    coverage_basis: CoverageBasis,
    agents: AgentMatcher,
    /// Reference time for the churn window. This is the analysis reference
    /// time (Spec 214), not the instant the evaluator was first built.
    now: DateTime<Utc>,
}

/// Reference time installed for [`evaluator`], before that evaluator is built.
static ANALYSIS_REFERENCE_TIME: OnceLock<DateTime<Utc>> = OnceLock::new();

/// Pin the process-wide churn window to the analysis reference time.
///
/// The same instant is written into the analysis receipt and passed to
/// git-history context. Call this before the first [`evaluator`] lookup;
/// an evaluator that was already built keeps the time it was given.
pub(crate) fn set_analysis_reference_time(now: DateTime<Utc>) {
    let _ = ANALYSIS_REFERENCE_TIME.set(now);
}

impl Evaluator {
    pub fn new(
        config: &LlmEditabilityConfig,
        coverage_basis: CoverageBasis,
        now: DateTime<Utc>,
    ) -> Result<Self, String> {
        config.validate()?;
        let registry = Registry::load(&config.profiles)?;
        let models = config
            .model_names()
            .iter()
            .map(|name| registry.find(name).and_then(|id| registry.resolve(&id)))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            config: config.clone(),
            languages: resolve_languages(&config.languages)?,
            models,
            coverage_basis,
            agents: AgentMatcher::new(&config.churn)?,
            now,
        })
    }

    pub fn models(&self) -> &[ModelProfile] {
        &self.models
    }

    pub fn evaluate(&self, item: &UnifiedDebtItem) -> LlmEditabilityOutput {
        let language = Language::from_path(&item.location.file);
        let profile = profile_for(&self.languages, language);
        let churn = commit_activity(item)
            .map(|a| summarize(a, &self.agents, self.now, self.config.churn.window_days));
        let features =
            EditabilityFeatures::from_item(item, &self.config, &profile, self.coverage_basis)
                .with_churn(churn);
        self.evaluate_features(features, language_key(language))
    }

    pub fn evaluate_features(
        &self,
        features: EditabilityFeatures,
        language: &str,
    ) -> LlmEditabilityOutput {
        let scores: Vec<ModelScore> = self
            .models
            .iter()
            .map(|p| assess(&features, p, &self.config))
            .collect();
        let recommended_model = recommend(&self.models, &scores);
        LlmEditabilityOutput {
            basis: "heuristic".to_string(),
            language: language.to_string(),
            actions: actions(&features, &self.models, &self.config),
            churn: features.inputs.churn.clone(),
            features: rounded(features),
            models: scores
                .into_iter()
                .map(|s| ModelScore {
                    score: round1(s.score),
                    ..s
                })
                .collect(),
            recommended_model,
        }
    }
}

fn rounded(f: EditabilityFeatures) -> EditabilityFeatures {
    let r2 = |v: f64| (v * 100.0).round() / 100.0;
    EditabilityFeatures {
        unit_tokens: f.unit_tokens.round(),
        context_tokens: f.context_tokens.round(),
        raw_context_tokens: f.raw_context_tokens.round(),
        reasoning: r2(f.reasoning),
        ripple: f.ripple,
        verification_gap: r2(f.verification_gap),
        side_effects: r2(f.side_effects),
        rework: f.rework,
        proven_edits: f.proven_edits,
        inputs: f.inputs,
    }
}

/// Function-level commit facts; `None` without them (file-level history only).
fn commit_activity(item: &UnifiedDebtItem) -> Option<&CommitActivity> {
    item.contextual_risk
        .as_ref()?
        .contexts
        .iter()
        .find_map(|c| match &c.details {
            ContextDetails::Historical { activity, .. } if !activity.commits.is_empty() => {
                Some(activity)
            }
            _ => None,
        })
}

/// Build the evaluator for a configuration, or `None` when the feature is disabled.
pub fn evaluator_for(
    config: &crate::config::DebtmapConfig,
    now: DateTime<Utc>,
) -> Result<Option<Evaluator>, String> {
    let basis = config.crap.clone().unwrap_or_default().coverage_source;
    config
        .llm_editability
        .as_ref()
        .filter(|llm| llm.enabled)
        .map(|llm| Evaluator::new(llm, basis, now))
        .transpose()
}

/// Process-wide evaluator from the configuration installed by `install_runtime_config`.
///
/// That entry point is the gate: it validates LLM settings and fails the process
/// before analysis when they are invalid. This returns `Ok(None)` when the
/// feature is disabled and `Ok(Some)` when it is enabled. An invalid
/// configuration is kept, not turned into `None`: this returns `Err` and warns
/// once, so later output does not look like the feature was switched off.
pub fn evaluator() -> Result<Option<&'static Evaluator>, &'static str> {
    static EVALUATOR: OnceLock<Result<Option<Evaluator>, String>> = OnceLock::new();
    match EVALUATOR.get_or_init(|| {
        let now = match ANALYSIS_REFERENCE_TIME.get() {
            Some(now) => *now,
            None => {
                log::debug!(
                    "LLM churn window uses the current time; analysis reference time was not set"
                );
                Utc::now()
            }
        };
        let resolved = evaluator_for(crate::config::get_config(), now);
        if let Err(ref error) = resolved {
            log::warn!("LLM editability disabled: {error}");
        }
        resolved
    }) {
        Ok(evaluator) => Ok(evaluator.as_ref()),
        Err(error) => Err(error.as_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evaluator() -> Evaluator {
        Evaluator::new(
            &LlmEditabilityConfig::default(),
            CoverageBasis::Direct,
            Utc::now(),
        )
        .unwrap()
    }

    #[test]
    fn default_config_evaluates_one_model_per_tier() {
        assert_eq!(evaluator().models().len(), 4);
    }

    #[test]
    fn unknown_model_name_fails_construction() {
        let config = LlmEditabilityConfig {
            models: vec!["no-such-model".to_string()],
            ..Default::default()
        };
        assert!(Evaluator::new(&config, CoverageBasis::Direct, Utc::now()).is_err());
    }

    #[test]
    fn named_models_resolve_through_aliases() {
        let config = LlmEditabilityConfig {
            models: vec!["claude-sonnet-4-5".to_string(), "gpt-5-mini".to_string()],
            ..Default::default()
        };
        let ids: Vec<_> = Evaluator::new(&config, CoverageBasis::Direct, Utc::now())
            .unwrap()
            .models()
            .iter()
            .map(|m| m.id.clone())
            .collect();
        assert_eq!(ids, ["claude-sonnet", "gpt-mini"]);
    }

    #[test]
    fn disabled_config_has_no_evaluator() {
        let config = crate::config::DebtmapConfig::default();
        assert!(evaluator_for(&config, Utc::now()).unwrap().is_none());
    }

    fn sample_features() -> EditabilityFeatures {
        EditabilityFeatures {
            unit_tokens: 830.0,
            context_tokens: 1750.0,
            raw_context_tokens: 2280.0,
            reasoning: 40.0,
            ripple: 12.0,
            verification_gap: 0.55,
            side_effects: 1.0,
            rework: 0.0,
            proven_edits: 0.0,
            inputs: FeatureInputs {
                lines: 120.0,
                fan_out: 8.0,
                coverage: None,
                verification_factor: 0.55,
                tokens_per_line: 9.0,
                verbosity: 1.3,
                churn: None,
            },
        }
    }

    #[test]
    fn output_serializes_scores_and_actions() {
        let output = evaluator().evaluate_features(sample_features(), "rust");
        let json = serde_json::to_value(&output).unwrap();
        assert_eq!(json["basis"], "heuristic");
        assert!(json.as_object().unwrap().contains_key("churn"));
        assert!(json["churn"].is_null());
        assert_eq!(json["features"]["rework"], 0.0);
        assert_eq!(json["models"].as_array().unwrap().len(), 4);
        assert!(json["recommended_model"].is_string() || json["recommended_model"].is_null());
        assert!(!json["actions"].as_array().unwrap().is_empty());
        assert!(json["features"].get("inputs").is_none());
        let back: LlmEditabilityOutput = serde_json::from_value(json).unwrap();
        assert_eq!(back.models.len(), 4);
    }

    #[test]
    fn output_matches_v4_llm_editability_schema() {
        let root: serde_json::Value =
            serde_json::from_str(include_str!("../../schemas/debtmap-output-v4.schema.json"))
                .unwrap();
        let schema = &root["$defs"]["functionItem"]["properties"]["llm_editability"];
        let value =
            serde_json::to_value(evaluator().evaluate_features(sample_features(), "rust")).unwrap();
        let validator = jsonschema::validator_for(schema).unwrap();
        let errors: Vec<_> = validator
            .iter_errors(&value)
            .map(|error| error.to_string())
            .collect();
        assert!(errors.is_empty(), "{errors:?}\n{value}");
    }

    /// One LLM edit, dated `at`. The default churn window is 14 days.
    fn item_edited_by_llm_at(at: DateTime<Utc>) -> crate::priority::UnifiedDebtItem {
        use crate::priority::{
            ActionableRecommendation, DebtType, FunctionRole, ImpactMetrics, UnifiedDebtItem,
            UnifiedScore,
        };
        use crate::risk::context::git_history::activity::{CommitActivity, commit_fact};
        use crate::risk::context::{Context, ContextDetails, ContextualRisk};

        let activity = CommitActivity {
            commits: vec![commit_fact(
                "abc1234",
                at,
                "feat: add parser\n\nCo-authored-by: Claude <noreply@anthropic.com>",
            )],
            ..Default::default()
        };
        UnifiedDebtItem {
            location: crate::priority::Location {
                file: "src/lib.rs".into(),
                function: "parse".into(),
                line: 1,
            },
            debt_type: DebtType::Complexity {
                cyclomatic: 1,
                cognitive: 1,
            },
            unified_score: UnifiedScore {
                score_trace: Vec::new(),
                complexity_factor: 0.0,
                coverage_factor: 0.0,
                dependency_factor: 0.0,
                role_multiplier: 1.0,
                final_score: 1.0,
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
                has_coverage_data: false,
                contextual_risk_multiplier: None,
                pre_contextual_score: None,
                debt_type_multiplier: None,
            },
            function_role: FunctionRole::Unknown,
            recommendation: ActionableRecommendation::default(),
            expected_impact: ImpactMetrics {
                coverage_improvement: 0.0,
                lines_reduction: 0,
                complexity_reduction: 0.0,
                risk_reduction: 0.0,
            },
            transitive_coverage: None,
            upstream_dependencies: 0,
            downstream_dependencies: 0,
            upstream_callers: Vec::new(),
            downstream_callees: Vec::new(),
            upstream_production_callers: Vec::new(),
            upstream_test_callers: Vec::new(),
            production_blast_radius: 0,
            immediate_neighbor_count: None,
            nesting_depth: 0,
            function_length: 10,
            cyclomatic_complexity: 1,
            cognitive_complexity: 1,
            entropy_analysis: None,
            is_pure: Some(true),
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
            contextual_risk: Some(ContextualRisk {
                base_risk: 1.0,
                contextual_risk: 1.0,
                explanation: String::new(),
                contexts: vec![Context {
                    provider: "git_history".into(),
                    weight: 1.0,
                    contribution: 0.0,
                    details: ContextDetails::Historical {
                        change_frequency: 0.0,
                        bug_density: 0.0,
                        age_days: 0,
                        author_count: 1,
                        total_commits: 1,
                        bug_fix_count: 0,
                        activity,
                    },
                }],
            }),
            file_line_count: None,
            responsibility_category: None,
            error_swallowing_count: None,
            error_swallowing_patterns: None,
            context_suggestion: None,
        }
    }

    #[test]
    fn churn_window_follows_the_analysis_reference_time() {
        let edited_at = DateTime::parse_from_rfc3339("2026-09-20T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let item = item_edited_by_llm_at(edited_at);
        let at = |days: i64| {
            Evaluator::new(
                &LlmEditabilityConfig::default(),
                CoverageBasis::Direct,
                edited_at + chrono::Duration::days(days),
            )
            .unwrap()
            .evaluate(&item)
            .churn
            .expect("function history present")
        };

        let during_window = at(5);
        assert_eq!(during_window.llm_edits, 1);
        assert_eq!(during_window.proven_llm_edits, 0);

        let after_window = at(20);
        assert_eq!(after_window.llm_edits, 0);
        assert_eq!(after_window.proven_llm_edits, 1);
    }
}
