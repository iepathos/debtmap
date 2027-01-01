//! Debtmap CLI entry point
//!
//! This is the main entry point for the debtmap CLI. It handles:
//! - Thread pool configuration for parallel processing
//! - CLI argument parsing and command dispatching
//! - Top-level error handling
//!
//! The actual command implementations are in `cli::commands`.

use anyhow::Result;
use clap::Parser;
use debtmap::cli::{
    Cli, Commands, ConfigCommands, MAIN_STACK_SIZE, configure_thread_pool, get_worker_count,
    handle_analyze_command_with_profiling, handle_compare_command, handle_explain_coverage_command,
    handle_validate_command, handle_validate_improvement_command, show_config_sources,
};
use debtmap::config::DebtmapConfig;
use debtmap::di::create_app_container;
use debtmap::observability::{extract_thread_panic_message, init_tracing, install_panic_hook};
use std::path::Path;
use std::sync::Arc;

/// Extract the number of jobs from a command, defaulting to 0 for commands that don't support it.
fn extract_jobs(command: &Commands) -> usize {
    match command {
        Commands::Analyze { jobs, .. } | Commands::Validate { jobs, .. } => *jobs,
        _ => 0,
    }
}

fn apply_cache_budgets(command: &Commands) {
    let (parse_cache_mb, resolution_cache_mb, canonical_cache_mb) = match command {
        Commands::Analyze {
            parse_cache_mb,
            resolution_cache_mb,
            canonical_cache_mb,
            ..
        }
        | Commands::Validate {
            parse_cache_mb,
            resolution_cache_mb,
            canonical_cache_mb,
            ..
        } => (*parse_cache_mb, *resolution_cache_mb, *canonical_cache_mb),
        _ => (
            debtmap::core::parsing::DEFAULT_PARSE_CACHE_MB,
            debtmap::analyzers::DEFAULT_RESOLUTION_CACHE_MB,
            debtmap::priority::call_graph::DEFAULT_CANONICAL_CACHE_MB,
        ),
    };
    debtmap::core::parsing::set_parse_cache_mb(parse_cache_mb);
    debtmap::analyzers::set_resolution_cache_mb(resolution_cache_mb);
    debtmap::priority::call_graph::set_canonical_cache_mb(canonical_cache_mb);
}

/// Parse CLI arguments, supporting ARGUMENTS environment variable for backward compatibility.
///
/// This is a pure function that encapsulates the CLI parsing logic.
fn parse_cli() -> Cli {
    if let Ok(args_str) = std::env::var("ARGUMENTS") {
        let args: Vec<String> = args_str.split_whitespace().map(String::from).collect();
        let mut full_args = vec![
            std::env::args()
                .next()
                .unwrap_or_else(|| "debtmap".to_string()),
        ];
        full_args.extend(args);
        Cli::parse_from(full_args)
    } else {
        Cli::parse()
    }
}

fn selected_config_path(cli: &Cli) -> Option<&Path> {
    match &cli.command {
        Commands::Validate {
            config: Some(path), ..
        } => Some(path),
        _ => cli.config.as_deref(),
    }
}

fn command_uses_runtime_config(command: &Commands) -> bool {
    matches!(
        command,
        Commands::Analyze { .. } | Commands::Validate { .. } | Commands::LlmModels
    )
}

fn install_runtime_config(command: &Commands) -> Result<()> {
    let traced = debtmap::config::load_multi_source_config().map_err(|errors| {
        let details = errors
            .into_iter()
            .map(|error| format!("  - {error}"))
            .collect::<Vec<_>>()
            .join("\n");
        anyhow::anyhow!("Configuration loading failed:\n{details}")
    })?;

    let config = apply_llm_cli_flags(traced.into_config(), command);
    if matches!(command, Commands::Analyze { .. }) {
        // Validation only. Scoring uses AnalyzeConfig.reference_time, installed
        // before the process-wide evaluator is built.
        debtmap::llm::evaluator_for(&config, jiff::Timestamp::now())
            .map_err(|e| anyhow::anyhow!("Invalid LLM editability configuration: {e}"))?;
    }
    debtmap::config::install_config(config)
        .map_err(|_| anyhow::anyhow!("Configuration was already initialized"))
}

fn apply_llm_cli_flags(mut config: DebtmapConfig, command: &Commands) -> DebtmapConfig {
    if let Commands::Analyze {
        llm_editability,
        llm_models,
        ..
    } = command
        && (*llm_editability || llm_models.is_some())
    {
        let llm = config.llm_editability.get_or_insert_with(Default::default);
        llm.enabled = true;
        if let Some(models) = llm_models {
            llm.models = models.clone();
        }
    }
    config
}

fn main() -> Result<()> {
    // Install custom panic hook FIRST for structured crash reports (spec 207)
    install_panic_hook();

    // Initialize tracing early for structured logging (spec 208)
    // Controlled by RUST_LOG environment variable (default: warn)
    init_tracing();

    // Spawn the actual main logic on a thread with a larger stack (16MB)
    // to handle deeply nested AST traversals without stack overflow.
    // The default main thread stack is often ~1MB which is insufficient
    // for recursive syn::visit patterns on large/complex Rust files.
    std::thread::Builder::new()
        .stack_size(MAIN_STACK_SIZE)
        .spawn(main_inner)?
        .join()
        .map_err(|e| anyhow::anyhow!("Thread panic: {}", extract_thread_panic_message(&e)))?
}

fn main_inner() -> Result<()> {
    let cli = parse_cli();
    let config_path = selected_config_path(&cli).map(ToOwned::to_owned);

    // Make the explicit path visible to every configuration loader.
    if let Some(ref config_path) = config_path {
        // SAFETY: This runs before the application starts worker threads.
        unsafe { std::env::set_var("DEBTMAP_CONFIG", config_path) };
    }

    // Handle --show-config-sources flag (spec 201)
    if cli.show_config_sources {
        show_config_sources()?;
        return Ok(());
    }

    if command_uses_runtime_config(&cli.command) {
        install_runtime_config(&cli.command)?;
    }

    // Configure rayon only after all process-environment setup is complete.
    configure_thread_pool(get_worker_count(extract_jobs(&cli.command)));
    apply_cache_budgets(&cli.command);

    // Create the dependency injection container once at startup
    let _container = Arc::new(create_app_container()?);

    // Dispatch to command handlers
    match cli.command {
        command @ Commands::Analyze { .. } => {
            handle_analyze_command_with_profiling(command)
                .map_err(|e| anyhow::anyhow!("Analyze command failed: {}", e))?;
            Ok(())
        }
        Commands::Init { force } => {
            debtmap::commands::init::init_config(force)?;
            Ok(())
        }
        Commands::Config {
            command: ConfigCommands::Check,
        } => debtmap::commands::config::check_config(cli.config.as_deref()),
        command @ Commands::Validate { .. } => {
            handle_validate_command(command)?;
            Ok(())
        }
        Commands::Compare {
            before,
            after,
            plan,
            target_location,
            format,
            output,
        } => {
            handle_compare_command(
                &before,
                &after,
                plan.as_deref(),
                target_location,
                format,
                output.as_deref(),
            )?;
            Ok(())
        }
        command @ Commands::ValidateImprovement { .. } => {
            handle_validate_improvement_command(command)?;
            Ok(())
        }
        Commands::DiagnoseCoverage {
            coverage_file,
            format,
        } => {
            debtmap::commands::diagnose_coverage::diagnose_coverage_file(&coverage_file, &format)?;
            Ok(())
        }
        command @ Commands::ExplainCoverage { .. } => {
            handle_explain_coverage_command(command)?;
            Ok(())
        }
        Commands::LlmModels => debtmap::commands::llm_models::list_llm_models(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use debtmap::cli::Cli;

    /// Helper to parse CLI args and extract the command
    fn parse_command(args: &[&str]) -> Commands {
        let mut full_args = vec!["debtmap"];
        full_args.extend(args);
        Cli::parse_from(full_args).command
    }

    #[test]
    fn test_extract_jobs_from_analyze_command_explicit_auto() {
        let cmd = parse_command(&["analyze", ".", "--jobs", "0"]);
        assert_eq!(extract_jobs(&cmd), 0);
    }

    #[test]
    fn test_extract_jobs_from_analyze_command_custom() {
        let cmd = parse_command(&["analyze", ".", "--jobs", "8"]);
        assert_eq!(extract_jobs(&cmd), 8);
    }

    #[test]
    fn test_extract_jobs_from_analyze_command_short_flag() {
        let cmd = parse_command(&["analyze", ".", "-j", "4"]);
        assert_eq!(extract_jobs(&cmd), 4);
    }

    #[test]
    fn test_extract_jobs_from_validate_command_explicit_auto() {
        let cmd = parse_command(&["validate", ".", "--jobs", "0"]);
        assert_eq!(extract_jobs(&cmd), 0);
    }

    #[test]
    fn test_extract_jobs_from_validate_command_custom() {
        let cmd = parse_command(&["validate", ".", "--jobs", "16"]);
        assert_eq!(extract_jobs(&cmd), 16);
    }

    #[test]
    fn test_extract_jobs_from_init_command() {
        let cmd = parse_command(&["init"]);
        assert_eq!(extract_jobs(&cmd), 0);
    }

    #[test]
    fn test_extract_jobs_from_compare_command() {
        let cmd = parse_command(&["compare", "--before", "a.json", "--after", "b.json"]);
        assert_eq!(extract_jobs(&cmd), 0);
    }

    #[test]
    fn test_extract_jobs_from_validate_improvement_command() {
        let cmd = parse_command(&["validate-improvement", "--comparison", "comp.json"]);
        assert_eq!(extract_jobs(&cmd), 0);
    }

    #[test]
    fn test_extract_jobs_from_diagnose_coverage_command() {
        let cmd = parse_command(&["diagnose-coverage", "lcov.info"]);
        assert_eq!(extract_jobs(&cmd), 0);
    }

    #[test]
    fn llm_models_flag_enables_estimate_with_selected_models() {
        let cmd = parse_command(&["analyze", ".", "--llm-models", "claude-sonnet,gpt-5-mini"]);
        let config = apply_llm_cli_flags(DebtmapConfig::default(), &cmd);
        let llm = config.llm_editability.unwrap();
        assert!(llm.enabled);
        assert_eq!(llm.models, ["claude-sonnet", "gpt-5-mini"]);
    }

    #[test]
    fn llm_estimate_stays_disabled_without_flags() {
        let cmd = parse_command(&["analyze", "."]);
        let config = apply_llm_cli_flags(DebtmapConfig::default(), &cmd);
        assert!(config.llm_editability.is_none());
    }

    #[test]
    fn test_extract_jobs_from_explain_coverage_command() {
        let cmd = parse_command(&[
            "explain-coverage",
            ".",
            "--coverage-file",
            "lcov.info",
            "--function",
            "test_func",
        ]);
        assert_eq!(extract_jobs(&cmd), 0);
    }
}
