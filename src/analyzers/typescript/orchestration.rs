//! Analysis orchestration
//!
//! Top-level functions for orchestrating TypeScript/JavaScript file analysis.

use super::debt::create_debt_items;
use super::dependencies::extract_dependencies;
use super::metrics::{build_file_metrics, calculate_total_complexity};
use super::project_call_graph::ModuleCallFacts;
use super::visitor::analyze_ast;
use super::visitor::class_analysis::extract_classes;
use crate::analyzers::file_analyzer::js_ts_god_object;
use crate::complexity::threshold_manager::ComplexityThresholds;
use crate::core::FileMetrics;
use crate::core::ast::TypeScriptAst;
use crate::organization::god_object::GodObjectAnalysis;
use std::sync::{Arc, Mutex};

/// Analyze a TypeScript/JavaScript file and return file metrics.
///
/// `detect_god_object` skips the god-object pass (`--no-god-object`). The
/// closure form exists so a caller can decide after seeing the file without
/// this function reaching into global config.
pub fn analyze_typescript_file(
    ast: &TypeScriptAst,
    threshold: u32,
    enhanced_thresholds: &ComplexityThresholds,
    enable_functional_analysis: bool,
    detect_god_object: bool,
) -> FileMetrics {
    let start = std::time::Instant::now();

    // Capture line count from source during initial analysis
    let total_lines = ast.source.lines().count();

    // Phase 1: Extract functions and calculate metrics
    let analysis_start = std::time::Instant::now();
    let analysis_result = analyze_ast(ast, enhanced_thresholds, enable_functional_analysis);
    let analysis_time = analysis_start.elapsed();

    // Phase 2: Detect debt items
    let debt_start = std::time::Instant::now();
    let debt_items = create_debt_items(
        ast,
        threshold,
        &analysis_result.functions,
        &analysis_result.js_functions,
    );
    let debt_time = debt_start.elapsed();

    // Phase 3: Extract dependencies
    let deps_start = std::time::Instant::now();
    let dependencies = extract_dependencies(ast);
    let deps_time = deps_start.elapsed();

    // Phase 4: Calculate totals
    let complexity_metrics = calculate_total_complexity(&analysis_result.functions);

    let total_time = start.elapsed();

    if std::env::var("DEBTMAP_TIMING").is_ok() {
        eprintln!(
            "[TIMING] analyze_typescript_file {}: total={:.2}s (analysis={:.2}s, debt={:.2}s, deps={:.2}s)",
            ast.path.display(),
            total_time.as_secs_f64(),
            analysis_time.as_secs_f64(),
            debt_time.as_secs_f64(),
            deps_time.as_secs_f64()
        );
    }

    let facts = JsFileFacts {
        call_graph: Mutex::new(Some(ModuleCallFacts::from_ast(ast))),
        god_object: if detect_god_object {
            GodObjectFacts::Analyzed(
                js_ts_god_object(
                    &ast.path,
                    &ast.source,
                    &analysis_result.js_functions,
                    extract_classes(ast).len(),
                    ast,
                )
                .map(Box::new),
            )
        } else {
            GodObjectFacts::Skipped
        },
    };
    FileMetrics {
        js_facts: Some(Arc::new(facts)),
        ..build_file_metrics(
            ast.path.clone(),
            ast.language_variant,
            analysis_result.functions,
            complexity_metrics,
            debt_items,
            dependencies,
            total_lines,
        )
    }
}

/// Whether god-object analysis ran while the file was parsed.
#[derive(Debug)]
pub(crate) enum GodObjectFacts {
    /// `--no-god-object`: nothing was computed, and later phases must not either.
    Skipped,
    /// Computed from the already-parsed tree. `None` means the file is small.
    /// Boxed: `GodObjectAnalysis` is much larger than `Skipped`.
    Analyzed(Option<Box<GodObjectAnalysis>>),
}

/// Facts later phases need from a JS/TS file, extracted while its tree is parsed.
#[derive(Debug)]
pub struct JsFileFacts {
    /// Taken by the call-graph phase so the extracted graph is not retained
    /// next to the merged project graph. `Mutex` lets that phase clear it
    /// through the shared `Arc`.
    pub(crate) call_graph: Mutex<Option<ModuleCallFacts>>,
    pub(crate) god_object: GodObjectFacts,
}

impl JsFileFacts {
    /// Take the extracted call graph, leaving it empty for later phases.
    pub(crate) fn take_call_graph(&self) -> Option<ModuleCallFacts> {
        self.call_graph.lock().ok().and_then(|mut slot| slot.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzers::typescript::parser::parse_source;
    use crate::complexity::threshold_manager::ThresholdPreset;
    use crate::core::ast::JsLanguageVariant;
    use std::path::PathBuf;

    #[test]
    fn test_multiline_callable_bounds_include_signatures() {
        let cases = [
            (
                "declared",
                "function declared(\n value\n) {\n return value;\n}",
                3,
                7,
            ),
            (
                "generated",
                "function* generated(\n value\n) {\n yield value;\n}",
                3,
                7,
            ),
            (
                "arrow",
                "const arrow = (\n value\n) => {\n return value;\n};",
                3,
                7,
            ),
            (
                "expressionArrow",
                "const expressionArrow = (\n value\n) =>\n value + 1;",
                3,
                6,
            ),
            (
                "expression",
                "const expression = function(\n value\n) {\n return value;\n};",
                3,
                7,
            ),
            (
                "Box::method",
                "class Box {\n method(\n value\n) {\n return value;\n }\n}",
                4,
                8,
            ),
            (
                "Box::field",
                "class Box {\n field = (\n value\n) => {\n return value;\n };\n}",
                4,
                8,
            ),
            ("single", "function single(value) { return value; }", 3, 3),
        ];
        for variant in [JsLanguageVariant::JavaScript, JsLanguageVariant::TypeScript] {
            for (name, snippet, start, end) in cases {
                let source = format!("\n\n{snippet}\nfunction neighbor() {{}}\n");
                let ast = parse_source(&source, &PathBuf::from("bounds.ts"), variant).unwrap();
                let result = analyze_typescript_file(
                    &ast,
                    10,
                    &ComplexityThresholds::default(),
                    false,
                    true,
                );
                // Preserve the current JavaScript class-field display name.
                let expected_name =
                    if variant == JsLanguageVariant::JavaScript && name == "Box::field" {
                        "<field>"
                    } else {
                        name
                    };
                let function = result
                    .complexity
                    .functions
                    .iter()
                    .find(|function| function.name == expected_name)
                    .unwrap_or_else(|| {
                        panic!(
                            "{variant:?}: missing {name}; extracted {:?}",
                            result
                                .complexity
                                .functions
                                .iter()
                                .map(|function| &function.name)
                                .collect::<Vec<_>>()
                        )
                    });
                assert_eq!(
                    (function.line, function.line + function.length - 1),
                    (start, end),
                    "{variant:?}: {name}"
                );
            }
        }
    }

    #[test]
    fn test_typescript_multiline_return_type_is_in_function_bounds() {
        let source = "\n\nfunction typed(\n value: number,\n):\n number {\n return value;\n}\nfunction neighbor() {}\n";
        let ast = parse_source(
            source,
            &PathBuf::from("bounds.ts"),
            JsLanguageVariant::TypeScript,
        )
        .unwrap();
        let result =
            analyze_typescript_file(&ast, 10, &ComplexityThresholds::default(), false, true);
        let function = result
            .complexity
            .functions
            .iter()
            .find(|function| function.name == "typed")
            .unwrap();
        assert_eq!((function.line, function.line + function.length - 1), (3, 8));
    }

    #[test]
    fn test_analyze_simple_function() {
        let source = r#"
function hello(name) {
    return 'Hello ' + name;
}
"#;
        let path = PathBuf::from("test.js");
        let ast = parse_source(source, &path, JsLanguageVariant::JavaScript).unwrap();
        let thresholds = ComplexityThresholds::from_preset(ThresholdPreset::Balanced);

        let result = analyze_typescript_file(&ast, 10, &thresholds, false, true);

        assert_eq!(result.path, path);
        assert!(result.total_lines > 0);
    }

    #[test]
    fn test_analyze_complex_function() {
        let source = r#"
function complex(a, b, c) {
    if (a) {
        if (b) {
            if (c) {
                return 1;
            }
            return 2;
        }
        return 3;
    }
    return 4;
}
"#;
        let path = PathBuf::from("test.js");
        let ast = parse_source(source, &path, JsLanguageVariant::JavaScript).unwrap();
        let thresholds = ComplexityThresholds::from_preset(ThresholdPreset::Balanced);

        let result = analyze_typescript_file(&ast, 10, &thresholds, false, true);

        // Should detect the complex function
        assert!(!result.complexity.functions.is_empty());
    }

    #[test]
    fn test_analyze_typescript_with_types() {
        let source = r#"
function greet(name: string): string {
    return `Hello ${name}`;
}

interface User {
    name: string;
    age: number;
}

const getUser = (id: number): User => {
    return { name: "Test", age: 25 };
};
"#;
        let path = PathBuf::from("test.ts");
        let ast = parse_source(source, &path, JsLanguageVariant::TypeScript).unwrap();
        let thresholds = ComplexityThresholds::from_preset(ThresholdPreset::Balanced);

        let result = analyze_typescript_file(&ast, 10, &thresholds, false, true);

        assert_eq!(result.path, path);
    }
}
