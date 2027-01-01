use crate::analyzers::typescript::orchestration::JsFileFacts;
use crate::collections::HashSet;
use crate::collections::{HashMap, HashMapExt};
use crate::{
    builders::parallel_call_graph::{CallGraphPhase, CallGraphProgress},
    config,
    core::FunctionMetrics,
    core::Language,
    io, priority,
};
use anyhow::{Context, Result};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn build_initial_call_graph(metrics: &[FunctionMetrics]) -> priority::CallGraph {
    let mut call_graph = priority::CallGraph::new();

    for metric in metrics {
        let evidence = crate::analysis::role_policy::evidence_for_metric(metric);
        let func_id = priority::call_graph::FunctionId::new(
            metric.file.clone(),
            metric.name.clone(),
            metric.line,
        )
        .with_column(metric.column);

        call_graph.add_function_with_evidence(func_id, evidence, metric.cyclomatic, metric.length);
    }

    call_graph
}

pub fn process_rust_files_for_call_graph<F>(
    project_path: &Path,
    call_graph: &mut priority::CallGraph,
    verbose_macro_warnings: bool,
    show_macro_stats: bool,
    progress_callback: F,
) -> Result<(
    HashSet<priority::call_graph::FunctionId>,
    HashSet<priority::call_graph::FunctionId>,
)>
where
    F: FnMut(CallGraphProgress),
{
    process_rust_files_for_call_graph_with_files(
        project_path,
        call_graph,
        verbose_macro_warnings,
        show_macro_stats,
        None,
        progress_callback,
    )
}

/// Process Rust files for call graph with optional pre-discovered files
///
/// Orchestrates the call graph building pipeline:
/// 1. Discover files (if not pre-provided)
/// 2. Parse ASTs
/// 3. Extract and analyze calls
/// 4. Finalize and merge results
pub fn process_rust_files_for_call_graph_with_files<F>(
    project_path: &Path,
    call_graph: &mut priority::CallGraph,
    _verbose_macro_warnings: bool,
    _show_macro_stats: bool,
    rust_files: Option<&[PathBuf]>,
    mut progress_callback: F,
) -> Result<(
    HashSet<priority::call_graph::FunctionId>,
    HashSet<priority::call_graph::FunctionId>,
)>
where
    F: FnMut(CallGraphProgress),
{
    // Phase 1: Discover or use pre-discovered files
    let discovered_files = discover_rust_files(project_path, rust_files, &mut progress_callback)?;
    let rust_files = rust_files.unwrap_or(&discovered_files);
    let (graph, exclusions, used) = super::rust_workspace::build(
        rust_files,
        std::mem::take(call_graph),
        false,
        progress_callback,
    )?;
    *call_graph = graph;
    Ok((exclusions, used))
}

/// Phase 1: Discover Rust files in the project
///
/// If files are pre-provided, logs and returns empty (caller uses pre-provided).
/// Otherwise, walks the filesystem to find all Rust files.
fn discover_rust_files<F>(
    project_path: &Path,
    pre_discovered: Option<&[PathBuf]>,
    progress_callback: &mut F,
) -> Result<Vec<PathBuf>>
where
    F: FnMut(CallGraphProgress),
{
    if let Some(files) = pre_discovered {
        log::info!("Using {} pre-discovered Rust files", files.len());
        return Ok(Vec::new());
    }

    progress_callback(CallGraphProgress {
        phase: CallGraphPhase::DiscoveringFiles,
        current: 0,
        total: 0,
    });

    let config = config::get_config();
    let discovered_files =
        io::walker::find_project_files_with_config(project_path, vec![Language::Rust], config)
            .context("Failed to find Rust files for call graph")?;

    log::info!("Discovered {} Rust files", discovered_files.len());

    progress_callback(CallGraphProgress {
        phase: CallGraphPhase::DiscoveringFiles,
        current: discovered_files.len(),
        total: discovered_files.len(),
    });

    Ok(discovered_files)
}

/// Process TypeScript/JavaScript files for call graph
///
/// This function parses JS/TS files and extracts function call relationships,
/// merging them into the provided call graph.
///
/// # Arguments
///
/// * `project_path` - Root path of the project
/// * `call_graph` - The call graph to merge extracted calls into
/// * `js_ts_files` - Optional list of JS/TS files to process (if None, discovers files)
///
/// # Returns
///
/// Ok(()) on success, Error on failure
pub fn process_typescript_files_for_call_graph(
    project_path: &Path,
    call_graph: &mut priority::CallGraph,
    js_ts_files: Option<&[PathBuf]>,
    facts: &HashMap<PathBuf, Arc<JsFileFacts>>,
    parallel: bool,
) -> Result<()> {
    use crate::analyzers::typescript::parser::{detect_variant, parse_source};
    use crate::analyzers::typescript::project_call_graph::{
        ModuleCallFacts, extract_project_call_graph,
    };

    // Discover or use provided files
    let files = if let Some(files) = js_ts_files {
        files.to_vec()
    } else {
        let config = config::get_config();
        io::walker::find_project_files_with_config(
            project_path,
            vec![Language::JavaScript, Language::TypeScript],
            config,
        )
        .context("Failed to find JS/TS files for call graph")?
    };

    if files.is_empty() {
        return Ok(());
    }

    log::info!("Processing {} JS/TS files for call graph", files.len());

    let parse = |file_path: &PathBuf| {
        let content = io::read_file(file_path)
            .map_err(|e| log::debug!("Failed to read file {:?}: {}", file_path, e))
            .ok()?;
        // Same variant as the first parse (`.tsx` is Tsx, not TypeScript).
        // Serde-loaded metrics skip `js_facts`, so they always take this path.
        let variant = detect_variant(file_path);
        parse_source(&content, file_path, variant)
            .map_err(|e| log::debug!("Failed to parse {:?}: {}", file_path, e))
            .ok()
            .map(|ast| ModuleCallFacts::from_ast(&ast))
    };
    // Take reused facts out of their slot so the extracted graph can be
    // dropped once resolution finishes instead of living next to the merge.
    let mut reused: HashMap<&PathBuf, ModuleCallFacts> = HashMap::new();
    let mut missing = Vec::new();
    for path in &files {
        match facts.get(path).and_then(|facts| facts.take_call_graph()) {
            Some(module) => {
                reused.insert(path, module);
            }
            None => missing.push(path),
        }
    }
    let parsed: HashMap<_, _> = if parallel {
        missing
            .par_iter()
            .filter_map(|path| Some((*path, parse(path)?)))
            .collect()
    } else {
        missing
            .iter()
            .filter_map(|path| Some((*path, parse(path)?)))
            .collect()
    };
    let modules: Vec<_> = files
        .iter()
        .filter_map(|path| reused.get(path).or_else(|| parsed.get(path)))
        .collect();
    call_graph.merge(extract_project_call_graph(&modules, parallel));

    log::info!(
        "Merged JS/TS call graph: {} total functions",
        call_graph.node_count()
    );

    Ok(())
}

#[cfg(test)]
mod typescript_reuse_tests {
    use super::*;
    use crate::analyzers::typescript::orchestration::analyze_typescript_file;
    use crate::analyzers::typescript::parser::{detect_variant, parse_source};
    use crate::analyzers::typescript::project_call_graph::ModuleCallFacts;
    use crate::complexity::threshold_manager::ComplexityThresholds;
    use std::io::Write;

    fn write_tsx(dir: &Path) -> PathBuf {
        let path = dir.join("widget.tsx");
        let mut file = std::fs::File::create(&path).unwrap();
        // The type argument on `identity<number>` is generic syntax under the
        // TypeScript grammar and a comparison under the TSX grammar, so the
        // two grammars do not extract the same functions.
        let source = "function identity<T>(value: T): T { return value; }\n\
export function render() { return <div>{identity<number>(1)}</div>; }\n";
        file.write_all(source.as_bytes()).unwrap();
        path
    }

    fn snapshot(graph: &priority::CallGraph) -> (Vec<String>, Vec<(String, String, usize)>) {
        let mut functions: Vec<_> = graph
            .get_all_functions()
            .map(|function| format!("{}:{}", function.name, function.line))
            .collect();
        functions.sort();
        let mut edges: Vec<_> = graph
            .edge_evidence()
            .map(|evidence| {
                (
                    evidence.call.caller.name.clone(),
                    evidence.call.callee.name.clone(),
                    evidence
                        .call_site
                        .as_ref()
                        .map(|site| site.line)
                        .unwrap_or(0),
                )
            })
            .collect();
        edges.sort();
        (functions, edges)
    }

    #[test]
    fn tsx_reparse_matches_reused_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_tsx(dir.path());
        let source = std::fs::read_to_string(&path).unwrap();

        let ast = parse_source(&source, &path, detect_variant(&path)).unwrap();
        let metrics =
            analyze_typescript_file(&ast, 10, &ComplexityThresholds::default(), false, false);
        let facts = crate::collections::map_from([(path.clone(), metrics.js_facts.unwrap())]);

        let mut from_facts = priority::CallGraph::new();
        process_typescript_files_for_call_graph(
            dir.path(),
            &mut from_facts,
            Some(std::slice::from_ref(&path)),
            &facts,
            false,
        )
        .unwrap();

        // Facts were consumed, so a second pass reparses. `.tsx` must use the
        // Tsx grammar here, the same one `detect_variant` used above.
        assert!(facts.get(&path).unwrap().take_call_graph().is_none());
        let mut from_reparse = priority::CallGraph::new();
        process_typescript_files_for_call_graph(
            dir.path(),
            &mut from_reparse,
            Some(std::slice::from_ref(&path)),
            &facts,
            false,
        )
        .unwrap();

        assert_eq!(snapshot(&from_facts), snapshot(&from_reparse));
        assert!(!snapshot(&from_facts).0.is_empty());
    }

    #[test]
    fn reparse_uses_detect_variant_for_tsx() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_tsx(dir.path());
        let source = std::fs::read_to_string(&path).unwrap();
        let ast = parse_source(&source, &path, detect_variant(&path)).unwrap();
        let direct = ModuleCallFacts::from_ast(&ast);

        let mut graph = priority::CallGraph::new();
        process_typescript_files_for_call_graph(
            dir.path(),
            &mut graph,
            Some(std::slice::from_ref(&path)),
            &crate::collections::HashMap::new(),
            false,
        )
        .unwrap();

        let mut expected = priority::CallGraph::new();
        expected.merge(
            crate::analyzers::typescript::project_call_graph::extract_project_call_graph(
                &[&direct],
                false,
            ),
        );
        assert_eq!(snapshot(&graph), snapshot(&expected));
    }
}
