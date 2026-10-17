# Changelog

All notable changes to debtmap will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- **CRAP metric** - Change Risk Anti-Patterns score on function items (JSON v4, LLM markdown, CLI coverage sections); configure coverage basis via `[crap] coverage_source` (`direct` or `transitive`).
- **Nix Analysis** - Parse `.nix` files and report function complexity, imports, and flake inputs
  - Treats `tests/`, `test/`, and `__tests__/` paths, plus `test.nix`, `test-*`, `*-test`, and `_test` names, as tests
  - Suppresses debt in generated Nix (`Cargo.nix`, `node-packages.nix`, `node-env.nix`, and generator headers) unless `languages.nix.generated_code` is `analyze`

### Changed

- **YAML uses serde-saphyr** - Diagnostic YAML is serialized with serde-saphyr instead of unmaintained `serde_yaml` / `unsafe-libyaml` (RUSTSEC-2024-0449). No `serde_yaml` or `serde_yml` dependency remains.
  - User configuration is still TOML only (`.debtmap.toml`). Debtmap does not load user configuration from YAML.
  - YAML that debtmap parses must be a single document. Duplicate mapping keys are rejected, matching serde_yaml's default, rather than keeping the first or last value. A multi-document stream is an error instead of silently reading the first document.
  - Untyped YAML deserializes as `serde_json::Value`. serde-saphyr 1.3 has no `Value` enum, so the public API does not expose `serde_yaml::Value` or a `serde_yaml` error type. YAML sequences are JSON arrays (`as_array`).

## [1.0.0] - 2026-10-17

### Changed

- **Hash maps and sets use foldhash.** Public `collections::HashMap` and `HashSet` now carry `foldhash::fast::RandomState`. `HashMap::new` and `HashSet::new` need `HashMapExt` and `HashSetExt` in scope. `collections::map_from` and `collections::set_from` replace `HashMap::from` and `HashSet::from`.
- **Concurrent maps use the same hasher.** `collections::DashMap` and `DashSet` take `foldhash::fast::RandomState`. Construct them with `default()`, not `DashMap::new()`.
- Call-graph cycle and topo walks read the callee index directly instead of cloning and sorting an adjacency list on every step.

## [0.25.0] - 2026-12-31

### Breaking changes

Rust library users upgrading from 0.24 should update their `debtmap` requirement to `0.25` and check these two API changes.

- **Timestamps** - Replace `chrono::DateTime<Utc>` with `debtmap::core::Timestamp`, a re-export of `jiff::Timestamp`. Use `Timestamp::now()` in place of `Utc::now()`. Existing checkpoints with RFC 3339 timestamps remain readable.
- **Git history** - Update direct `git2` dependencies to `0.22` if you pass `Oid`, `Repository` or `Commit` values to Debtmap's Git history API.

### Fixed

- **Markdown report summaries** - `--format markdown` now calculates severity counts and debt score from the findings shown in the report. Debt density uses that score and the project's total lines of code ([#171](https://github.com/iepathos/debtmap/issues/171), [#176](https://github.com/iepathos/debtmap/pull/176)).
  - `Total Items Analyzed` now counts all deduplicated findings before Markdown selection. Use `Items Displayed` for the previous count.
  - The report lists how many findings it excluded at file level or through `--top` and `--tail`, including how many of those findings were Critical.

### Security

- Updated `git2` to 0.22 to address [RUSTSEC-2026-0706](https://rustsec.org/advisories/RUSTSEC-2026-0706.html). Invalid Git paths can no longer cause a search to include unrelated files.
- Replaced the unmaintained [Chrono](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) and [unsafe-libyaml](https://rustsec.org/advisories/RUSTSEC-2024-0449.html) dependencies with Jiff and the serialization features of `serde-saphyr`.

### Dependencies

- Regenerated `Cargo.lock` with Rust 1.89-compatible versions, including `serde_json` 1.0.158 and `libz-sys` 1.1.33.

## [0.24.1] - 2026-09-24

### Fixed

- **Rust Re-export Resolution** - Stops recursive path expansion when a function is re-exported through a module with the same name, preventing excessive memory use during analysis ([#134](https://github.com/iepathos/debtmap/pull/134), thanks to [HardMax71](https://github.com/HardMax71))
  - Preserves conditional value imports through same-named modules, retaining alternative call targets as uncertain instead of reporting an incorrect confirmed target

## [0.24.0] - 2026-09-20

### Added

- **Bounded Workspace-Aware Rust Resolution** - Resolve project calls using declaration identities, lexical scopes, and receiver facts
  - Handles imports and aliases, constructors, condition bindings, value/type namespaces, and supported receiver constraints without overriding shadowed project definitions
  - Retains unresolved and possible targets as evidence for conservative reachability rather than counting them as confirmed calls
  - Preserves exact definition identities, including source columns, across direct and cached extraction, graph enhancement, data-flow records, and sequential/parallel analysis
  - Resolves against complete workspace snapshots while keeping parsing batches bounded

- **Evidence-Based Rust Effect Analysis** - Track observed effects, unresolved behavior, and source provenance separately
  - Distinguishes callable references and closure construction from supported invocation, including directly bound callbacks and bounded project-wrapper analysis
  - Adds reviewed standard-library models for selected primitive, string, collection, Option/Result, memory-backed, filesystem, console, environment, time, and socket operations
  - Propagates full assessments through exact invocation relationships and recursive components without losing local effects or converting possible targets into observed execution
  - Adds regression matrices, property tests, debug benchmarks, and documentation of supported models and analysis limits

### Changed

- **Conservative Purity Scoring** - Incomplete evidence without confirmed impure effects now yields internal `Unknown` rather than an unsupported purity or impurity claim
  - Confirmed impure effects remain `Impure` even when additional behavior is unresolved
  - Unknown assessments receive neutral purity factors; confidence cannot establish completeness or grant a purity discount
  - Removes operation-count-based `IOIsolated` and `IOMixed` discounts and requires complete evidence for purity-derived `PureLogic` roles
  - Reports observed effects separately from unresolved behavior instead of fabricating explanations from a classification
  - Unsupported third-party APIs, macros, implicit dispatch, and callback relationships remain uncertain; no general macro expansion or third-party API modeling is claimed

- **Safe Report Comparisons** - CLI and automated comparisons retain analyzer versions and analysis receipts before judging trends
  - Rejects incompatible versions, policies, evidence, selections, targets, or analysis modes, and withholds claims when provenance or scope is insufficient
  - CLI rejection provides reasons without writing or overwriting a comparison report; automated validation returns `non_comparable`
  - Compatible reports may still differ in source revision, timestamps, and worker execution settings

- **Representative Coverage Collection** - Coverage recipes discover ordinary library, binary, and integration test targets through Cargo with all features
  - Retains existing ignored tests, isolates coverage collection, and prevents report-only commands from using incomplete collections
  - Expands targeted Windows/macOS/Linux integration gates for cached resolution, definition identity, namespace handling, and comparison safety

### Fixed

- **Accurate Coverage Attribution** - Uses AST callable bounds and merged executable-line observations, including nested closures and uncovered lines
  - Aligns Rust and JavaScript/TypeScript callable lengths with their reported source locations, including multiline signatures
  - Keeps direct execution coverage in reports separate from transitive callee estimates used elsewhere in analysis
  - Uses the same bounds during scoring, uncovered-line lookup, and coverage propagation; ambiguous identities do not gain speculative attribution

- **Faithful Scoring Explanations** - Captures actual arithmetic, operands, complexity preprocessing, weights, context, and scaling for human reports
  - Corrects the existing JSON `base_score` value to the actual pre-scaling score rather than a sum of display indicators
  - Applies complete propagated purity assessments in both orchestration and workflow paths
  - Counts distinct immediate external graph neighbors, excludes self-recursion from coupling, and removes degree-derived critical-path claims
  - Tempers sparse Git-history risk with evidence weight while preserving the raw message-labelled fix ratio

- **Resolver And Cache Consistency** - Preserves source queries for uncertain shadowed calls, absolute standard-library aliases, constructor uncertainty, and exact data-flow identity
  - Migrates legacy identities only when an exact definition can be established
  - Keeps extraction snapshots owned and serializable; versioned purity caches rebuild obsolete payloads instead of treating legacy labels as new evidence

- **Progress And Terminal Recovery** - Reports function-scoring progress and restores terminal state after editor-launch failures
- **Documentation Accuracy** - Corrects Rust macro-expansion and Rust-only language-support claims
- **Commit Validation CI** - Pins `crate-ci/committed` to `v1.1.11` instead of the unavailable `master` reference
- **Coverage Test Stability** - Fixes an intermittent entropy-formatting assertion failure during parallel `just coverage-lcov` runs
  - Removes the test's global color override and checks content independently of ANSI styling, with deterministic plain and colored regression cases
  - Leaves production formatting and scoring unchanged

### Performance

- Indexes repeated workspace lookups and caches completed Git-history misses
- Documents accepted effect-analysis costs: five warmed debug runs measured +17.9% median runtime and +7.0% peak RSS, with +110.4% macOS peak memory footprint
  - These measurements compare against the immediate pre-effect commit `8b650ea9`, not the 0.23.0 release; they are not release-build performance claims
  - Remaining overhead and reproduction details are recorded in [Rust effect analysis](book/src/rust-effect-analysis.md)

### Compatibility And Upgrade Notes

- Public JSON v3/v4 keys and enum values remain unchanged; unknown purity uses existing optional-field omission, and only `StrictlyPure` maps to the historical `is_pure: true`
- Corrected measurements and more conservative evidence can change scores and rankings; regenerate both comparison baselines with the same analyzer version and settings before interpreting trends
- Older reports remain readable, but missing receipts or analyzer identity prevent safe comparisons; absent provenance is not reconstructed
- Public Rust library models gain fields, including source identity and effect assessments, and `PurityReason` gains an `Evidence` variant; downstream struct literals and exhaustive matches may require updates
- Rebuild obsolete analysis caches from source; compatibility with arbitrary older unversioned binary snapshots is not guaranteed

### Dependencies

- Bumped `crossbeam` from 0.8.4 to 0.8.5
- Bumped `trybuild` from 1.0.120 to 1.0.121, replacing transitive `target-triple` with `target-tuple` 1.0.2
- Bumped `taiki-e/install-action` from 2.87.0 to 2.87.14
- Regenerated the Cargo lockfile for 0.24.0 while retaining the CI-validated dependency versions

## [0.23.0] - 2026-09-02

### Added

- **Comparable JSON v4 Analysis Receipts** - Machine-readable analysis now records the inputs and policy needed to judge whether reports are comparable
  - Adds a required receipt containing source revision, reference time, normalized policy and fingerprint, optional evidence state, selection limits, execution settings, scope completeness, and warnings
  - Publishes a checked v4 schema, canonical fixture, consumer guide, and round-trip contract tests while retaining v3 comparison input compatibility
  - Classifies comparisons as compatible, incompatible, or unknown and withholds improvement claims when report inputs cannot be compared safely

- **Stable Finding And Call-Graph Evidence** - Findings and dependency edges now carry canonical evidence across analysis modes
  - Adds line-independent finding identifiers and canonicalizes set-like evidence for deterministic output
  - Preserves cross-language role evidence and exposes debt-scoring subphase timings in profiling reports
  - Audits unified and raw suppression decisions so excluded, generated, and policy-filtered debt remains explainable

- **Cross-Language Call Resolution** - Expanded project-level call graphs for Python, Go, TypeScript, and Solidity
  - Resolves Python calls and import aliases while preserving method identity
  - Resolves Go same-package edges and explicit imports without conflating external packages
  - Resolves TypeScript calls and re-exports with edge evidence
  - Preserves Solidity contract identity and disambiguates imported targets

### Changed

- **Generated-Code And Language Policy** - Generated-code modes and configured language features are now enforced consistently across batch, single-file, sequential, parallel, and finalization paths
  - Filters raw file-analysis debt under the same policy used by unified analysis
  - Records suppression reasons without discarding the underlying analysis evidence

- **Truthful Finding Output** - Reports present measured findings without fabricating refactoring advice, effort estimates, or unavailable historical trends
  - Documentation now distinguishes optional coverage and Git context from always-available static analysis evidence
  - Architecture and output documentation describe the supported six-language pipeline and JSON v4 contract

- **Debug Development Workflow** - `just dev` and `just run` now forward arguments through debug builds, with optimized execution explicitly available as `just run-release`

### Fixed

- **Deterministic Scoring And Analysis Parity** - Sequential and parallel analysis share one scoring kernel and preserve canonical role-aware call-graph evidence
  - Restores role-aware purity propagation and treats unresolved external callees conservatively
  - Separates production and test evidence and fails closed when a pipeline preset is incomplete
  - Applies configured duplication similarity thresholds consistently

- **Grouped TUI Navigation** - Results explorer detail views can navigate every finding grouped at one location
  - Keeps the active finding, score breakdown, contextual shortcuts, help overlay, and package version synchronized

- **Rust-Next CI Stability** - Configuration tests can inject user-config paths without depending on the host profile directory
  - Latest-dependency checks now select versions compatible with the declared Rust 1.89 minimum

### Performance

- **Duplication Detection Fast Path** - Restored exact matching for configurations that do not require fuzzy similarity analysis

### Dependencies

- Bumped `log` from 0.4.33 to 0.4.34
- Bumped `premortem` from 0.6.4 to 0.6.5, consolidating the transitive `stillwater` dependency
- Bumped `which` from 8.0.5 to 8.0.6
- Bumped `taiki-e/install-action` from 2.85.5 to 2.87.0
- Regenerated the Cargo lockfile for the 0.23.0 release

## [0.22.0] - 2026-08-11

### Added

- **Validated Configuration Contract** - Added `debtmap config check` for strict, diagnostic configuration validation
  - Reports unknown root and nested keys together, with qualified paths and suggestions for clear typos
  - Validates documented ranges and enum values while keeping the configuration schema and shipped examples aligned
  - Extends `debtmap init` with the documented validation thresholds

- **Unified JSON v3 Contract** - Published a checked schema, canonical fixtures, and a consumer guide for `debtmap analyze --format json`
  - Tests the public CLI envelope, version, tagged File and Function items, summaries, optional scoring details, and Serde round trips in CI
  - Makes comparison input version-aware and preserves v3 summary score, density, and LOC values
  - Separates the experimental prepared-view JSON shape from canonical v3 output

### Fixed

- **Sequential and Parallel Analysis Parity** - Shared preparation, file analysis, and finalization policies across execution modes
  - Registers every analyzed file in parallel summaries so project LOC and debt density use the complete analysis scope
  - Uses the same data-flow, purity, test-only, filtering, aggregation, God-object, suppression, and dependency-enrichment logic
  - Adds normalized end-to-end parity coverage for function scores, file findings, summaries, and suppression behavior

- **Explicit Configuration Loading** - `--config` and `DEBTMAP_CONFIG` now affect normal analysis and source reporting consistently
  - Loads and installs one effective typed configuration for runtime consumers instead of rereading divergent sources
  - Defines deterministic precedence across defaults, user, project, custom-path, and environment sources
  - Fails closed with contextual diagnostics for missing, malformed, directory, and non-UTF-8 explicit paths

- **Filtered JSON Summaries** - `--top` and `--tail` now recompute item-derived score, density, type, category, and priority distributions
  - Preserves project-wide LOC and cohesion while ensuring filtered summaries describe the emitted item set

- **Verified Release Installation** - Hardened pre-built release downloads and publication ordering
  - Verifies published SHA-256 sidecars before extraction and validates a staged executable before replacing an existing install
  - Uses fail-fast retrying downloads, cleans temporary state on failures, and rejects Linux ARM64 before network access while no artifact is published
  - Keeps GitHub releases as drafts until every matrix archive and checksum has uploaded successfully
  - Keeps the hermetic installer test compatible with the ShellCheck version used by GitHub Actions

### Changed

- **Standard Collection API** - Public analysis and risk models now use standard-library `Vec`, `HashMap`, and `HashSet` collection types
  - This is a source-breaking Rust library API change for callers that constructed public models with `im` collection values

- **Explicit Parallel Configuration** - Analysis execution now uses explicit CLI and library options instead of mutating process-global environment variables
  - Keeps `DEBTMAP_JOBS` as a CLI default, with `--jobs` taking precedence and invalid values failing at argument parsing
  - Makes library-level worker limits effective and directs programmatic callers to `perform_unified_analysis_with_options`
  - Removes the legacy `DEBTMAP_PARALLEL` switch; parallel execution remains the CLI default and `--no-parallel` disables it

- **Configuration Documentation** - Updated initialization, precedence, and output examples to match runtime behavior
  - Documents root-section merge behavior, supported keys, strict checking, and the effective configuration source order
  - Corrects stale JSON paths, item shapes, roles, priorities, and dashboard or webhook examples throughout the book

### Security

- **Maintained Collection Foundation** - Removed the unmaintained `im`, `bitmaps`, and `sized-chunks` dependency chain and its unsoundness advisory
- **Fail-Closed RustSec Audits** - Security CI now rejects warning-class advisories, including unmaintained and unsound dependencies

### Dependencies

- Bumped `taiki-e/install-action` from 2 to 2.85.5
- Refreshed the Cargo lockfile for Rust 1.89-compatible dependency updates, including `clap`, `futures`, `stillwater`, `time`, and `wasm-bindgen`

## [0.21.2] - 2026-07-28

### Fixed

- **Go Generic Call Resolution** - Go analysis now preserves call graph edges for instantiated generic functions
  - Resolves generic calls across files and imported local packages
  - Avoids false call edges when an indexed local value shadows a function name

### Changed

- **Parser Compatibility** - Pinned one ABI-compatible tree-sitter runtime and grammar set across supported languages
  - Upgrades the JavaScript, Python, and Go grammars to 0.25.0 while retaining compatible TypeScript and Solidity grammar versions
  - Adds syntax and batch validation coverage for the aligned parsers

- **Bounded Debug Test Gates** - Local and CI validation now use explicit nextest profiles and curated regression groups
  - Reuses prebuilt debug binaries for CLI integration tests
  - Expands focused integration and coverage checks without unbounded or duplicate test runs

### Dependencies

- Bumped `actions/setup-python` from 6 to 7
- Refreshed the Cargo lockfile for the 0.21.2 release

## [0.21.1] - 2026-07-25

### Performance

- **Solidity Structural AST Extraction** - Solidity analysis now reuses a single structural index for visitor analysis and debt detection
  - Reduces repeated AST traversal while preserving legacy analysis behavior
  - Adds equivalence coverage and debug-build Criterion baselines for representative Solidity contracts

### Dependencies

- Refreshed the Cargo lockfile for dependency maintenance updates

## [0.21.0] - 2026-07-01

### Added

- **Solidity Analysis Support** - Debtmap now recognizes and analyzes Solidity smart contracts
  - Adds Solidity parsing, metrics collection, complexity analysis, dependency extraction, generated-code handling, and debt detection
  - Integrates Solidity into batch analysis, validated analysis output, language configuration, file discovery, LOC counting, CLI docs, and display coverage
  - Adds smart contract fixtures and analyzer coverage for simple contracts, complex contracts, Foundry tests, interfaces, and security examples

- **Solidity Smart Contract Signals** - Solidity analysis now reports contract-specific risk and maintainability signals
  - Detects security patterns, advanced debt signals, entropy indicators, NatSpec completeness issues, and function purity effects
  - Refines security pattern detection to reduce false positives while preserving high-risk findings
  - Includes Solidity metrics and debt output in TUI detail patterns and batch analysis results

- **Solidity Dependency Resolution** - Solidity analysis now resolves imports and cross-file calls
  - Resolves remapped imports for common smart contract project layouts
  - Tracks typed cross-file calls through Solidity call graph and call resolution support
  - Adds integration coverage for remappings and cross-file call edges

### Fixed

- **Cleanup Test Isolation** - Cleanup tests now use temporary paths
  - Avoids relying on shared filesystem state during cleanup test runs

## [0.20.1] - 2026-06-29

### Dependencies

- Refreshed the Cargo lockfile for dependency maintenance updates
- Bumped transitive dependencies including `anyhow`, `bytes`, `env_logger`, `jiff`, `ratatui`, `time`, `trybuild`, `uuid`, and `wasm-bindgen`

## [0.20.0] - 2026-06-18

### Added

- **Configurable Go Generated-Code Handling** - Go analysis now supports configurable generated-code behavior
  - Supports analyzing generated Go normally, suppressing generated-code debt while preserving metrics, or excluding generated Go files from batch analysis
  - Preserves the existing default behavior of parsing generated files and suppressing debt
  - Adds batch integration coverage for generated comments, generated filenames, and each generated-code mode

### Fixed

- **Git2 RustSec Advisories** - Updated `git2` to 0.21.0 to resolve `RUSTSEC-2026-0183` and `RUSTSEC-2026-0184`
  - Clears the security workflow dependency check for unsound `git2` 0.20.x advisories
  - Keeps vendored OpenSSL enabled for self-contained CI builds

- **Go Language Defaults** - Go configuration now derives shared language defaults consistently
  - Avoids duplicating default language-feature setup for Go
  - Keeps Go config behavior aligned with the other supported languages

### Performance

- **Validation Git History Context** - Validation now batches git history context analysis
  - Reduces repeated risk-history work while preserving validation output behavior

### Changed

- **Go CLI Documentation** - README and book documentation now describe Go CLI support
  - Documents `go` and `golang` language filters, generated-code configuration, supported Go analyzer behavior, and known limitations
  - Adds CLI output coverage for Go JSON and markdown output

- **CI Test Workflow** - Unix test jobs now run the same `cargo nextest` command directly
  - Removes the extra `setup-just` install step that failed on macOS after a GitHub API timeout
  - Keeps the local `just test` recipe unchanged for developer use

### Dependencies

- Updated `git2` from 0.20.4 to 0.21.0 in the lockfile
- Refreshed the Cargo lockfile for the 0.20.0 release

## [0.19.1] - 2026-06-16

### Changed

- Updated README crate badges to use Badgen

### Dependencies

- Bumped `time` from 0.3.47 to 0.3.49 in the lockfile
- Bumped `tui-scrollview` from 0.6.5 to 0.6.7 in the lockfile
- Refreshed the Cargo lockfile for the 0.19.1 release, including transitive `syn` and `which` updates

## [0.19.0] - 2026-06-14

### Added

- **Go Module Call Resolution** - Go analysis now resolves calls across local packages in `go.mod` modules
  - Resolves module-local imports, alias imports, and internal package calls to analyzed functions
  - Keeps standard-library and third-party package calls external
  - Avoids conflating duplicate package names under different directories

- **Go Generics Coverage** - Go parsing and extraction now explicitly support generic code paths
  - Parses generic functions, generic receiver methods, generic types, and constraint interfaces
  - Normalizes instantiated calls such as `Map[int](items)` to stable function names
  - Resolves generic constructor-style calls through receiver method inference

- **Go Advanced Debt Signals** - Go analysis now reports advisory signals for common risk patterns
  - Detects repetitive error handling, swallowed errors, panic/recover risks, goroutine lifecycle risks, defer-in-loop, channel operations, receiver mutation, collection mutation, and package-global mutation
  - Emits advisory `CodeSmell` debt items while preserving existing complexity scoring
  - Keeps generated Go files parsed for metrics while suppressing generated-file debt

### Dependencies

- Refreshed the Cargo lockfile for the 0.19.0 release

## [0.18.0] - 2026-06-13

### Added

- **Initial Go Analysis Support** - Debtmap now recognizes and analyzes Go source files
  - Adds Go parsing, AST mapping, metrics collection, dependency extraction, generated-file detection, and debt detection
  - Integrates Go into batch analysis, validated analysis output, language configuration, file discovery, LOC counting, and JSON/display coverage

- **Go Call Resolution** - Go analysis now resolves package calls and receiver method calls
  - Tracks package-qualified function calls for dependency and call graph output
  - Resolves method calls through receiver type information, including pointer receivers
  - Adds batch integration coverage for package calls and receiver-based method edges

- **Go Purity Signals** - Go analysis now reports purity-related function signals
  - Detects impure operations from assignments, mutations, channel sends, defers, goroutines, panics, and external calls
  - Includes purity metadata in Go function metrics and batch analysis output

### Fixed

- **JavaScript and TypeScript Analysis Stack Usage** - JS/TS parsing now avoids stack overflows on deeply nested syntax
  - Adds parser traversal guards for nested expressions and statements
  - Keeps analysis from aborting on large or deeply nested JavaScript and TypeScript inputs

- **Analyzer Clippy Compliance** - Replaced a disallowed iterator side-effect pattern in batch analysis
  - Restores `cargo clippy --all-targets --all-features -- -D warnings` compliance
  - Keeps Go package symbol indexing behavior unchanged

### Changed

- **Rust 2024 Edition** - Migrated the crate, examples, fixtures, tests, and benches to Rust 2024
  - Applies Cargo edition migration fixes across all targets
  - Updates clippy-driven let-chain and edition-idiom rewrites required under the stricter lint gate
  - Keeps the existing `rust-version = "1.89"` MSRV

### Tech Debt Cleanup

- Removed the stale test-suite evaluation document after cleanup
- Ignored local Firecrawl scrape output artifacts

### Dependencies

- Refreshed the Cargo lockfile for the 0.18.0 release

## [0.17.2] - 2026-06-08

### Added

- **Complete Dependency Context Output** - LLM markdown and TUI detail views now include complete dependency context
  - Preserves dependency metadata through unified output construction and deduplication
  - Extends output validation coverage for dependency context rendering

### Fixed

- **Vendored OpenSSL CI Builds** - CI and release workflows now configure Windows Perl for vendored OpenSSL builds
  - Keeps OpenSSL builds self-contained across CI, release, and Rust-next workflows
  - Removes redundant platform package setup where vendored OpenSSL is used

### Tech Debt Cleanup

- **Analysis and Output Refactors** - Simplified async receiver detection, unified analysis orchestration, local variable classification, coverage gap calculation, data-flow rvalue conversion, purity metric aggregation, Python field discovery, LCOV bounds lookup, and priority markdown formatting

### Dependencies

- Refreshed the Cargo lockfile for the 0.17.2 release

## [0.17.1] - 2026-05-27

### Fixed

- **Windows TUI Key Events** - Results navigation now ignores non-press key events
  - Prevents arrow, `j`, and `k` navigation from moving twice on Windows terminals
  - Adds regression coverage for press, repeat, release, and non-key terminal events

### Dependencies

- Refreshed the Cargo lockfile for the 0.17.1 release

## [0.17.0] - 2026-05-25

### Added

- **TUI Result Grouping** - Results view now supports toggling grouped output
  - Groups related findings for easier navigation in the interactive results browser
  - Extends JSON output with grouping metadata for downstream tooling

### Fixed

- **God Object Scoped Metrics** - God object analysis now scopes metrics and dependencies to the analyzed file
  - Prevents cross-file metric bleed that inflated god-object scores and priority context
  - Aligns LLM markdown, priority context, and parallel analysis builders with file-scoped aggregation
  - Adds regression coverage for scoped god-object priority calculations

- **Call Graph Library Callees** - Call graph resolution now ignores library callees when building project edges
  - Reduces false caller/callee relationships from standard library and external crate symbols
  - Improves disambiguation for known function edges in Rust call graph analysis

- **Closure Capture Data Flow** - Data-flow analysis now records mutated closure captures
  - Tracks assignment, method call, and nested capture mutations in CFG closure handling
  - Adds regression coverage for closure capture side effects

- **CLI Analyze Flags** - Removed stale and unimplemented analyze flags
  - Drops unused streaming and dependency-display options that no longer matched runtime behavior
  - Updates call graph documentation to reflect the current CLI surface

- **LLM Markdown Headings** - Normalizes heading levels in LLM markdown output
  - Keeps generated markdown structure consistent for downstream LLM consumption

- **Analyzer Iterator Usage** - Replaced disallowed `for_each` patterns with explicit iteration
  - Restores clippy compliance without changing analysis behavior

### Performance

- **LCOV Report Generation** - Speeds up local and CI LCOV report generation
  - Streamlines coverage report commands in the development workflow

- **Test Execution** - Faster default test and coverage-check cycles
  - Adopts nextest for coverage threshold checks
  - Reduces default test-cycle overhead for local development

### Changed

- **Coverage CI Workflow** - Coverage threshold failures now print measured coverage
  - Uploads coverage artifacts even when threshold checks fail for easier CI debugging

### Tech Debt Cleanup

- **Parallel Analysis Refactors** - Simplified parallel file analysis and test reachability detection
  - Reduces builder complexity while preserving unified analysis behavior

- **Complexity Message Formatting** - Split enhanced complexity message formatting into focused helpers
  - Improves maintainability of priority and complexity output paths

- **Analyzer Refactors** - Simplified builder pattern detection, tuple return extraction, purity traversal, and async resource call visitors
  - Extracted focused helpers across organization, Python, and resource analysis modules

- **Validation and Iterator Refactors** - Simplified validation details printing and iterator side-effect handling

### Dependencies

- Refreshed the Cargo lockfile for the 0.17.0 release

## [0.16.7] - 2026-05-23

### Added

- **Nested Callable Complexity Tracking** - Complexity analysis now records nested callable complexity without inflating parent metrics
  - Tracks nested callable counts and aggregate complexity for Python and TypeScript analysis paths
  - Preserves nested callable details through extraction adapters and priority classification
  - Adds regression coverage for cyclomatic and cognitive complexity boundaries

### Fixed

- **Known Function Call Graph Edges** - Call graph resolution now prefers exact edges for known functions
  - Avoids imprecise caller classification when extracted call graph data already identifies a function edge
  - Improves parallel call graph conversion and downstream priority scoring consistency

### Performance

- **Call Graph Resolution Indexing** - Extracted callee resolution now uses indexed lookup data
  - Reduces repeated resolution work during parallel call graph construction
  - Adds unified output metadata needed by optimized priority calculations

- **Debt Scoring Line Count Cache** - Debt scoring now reuses the shared line count cache during unified analysis
  - Avoids repeated file line-count reads while building file-level debt items

- **Git History Preloading** - Function-level git history analysis now preloads histories through the git2 provider
  - Adds progress reporting for history preloading in analysis and TUI workflows
  - Reduces repeated history lookups during risk context calculation

### Tech Debt Cleanup

- **Git History Refactors** - Simplified git history internals while preserving git2-backed behavior
  - Extracted stability logic and shared test helpers into focused modules
  - Removed subprocess fallback paths now covered by the git2 provider

- **CLI and Output Refactors** - Reduced complexity in compare command and LLM markdown output paths
  - Extracted compare command helpers for clearer command orchestration
  - Simplified LLM markdown function writer logic
  - Reused shared debt type display names in risk and TUI output

### Dependencies

- Refreshed the Cargo lockfile for the 0.16.7 release

## [0.16.6] - 2026-05-21

### Documentation

- **Analysis Documentation Refresh** - Updated README and mdBook guidance to match current analyzer behavior
  - Documented Rust, Python, JavaScript, and TypeScript as the implemented user-facing language set
  - Updated language configuration, recognized extensions, and JS/TS async analysis coverage details
  - Refreshed priority scoring docs to use current severity thresholds and unified JSON summary fields
  - Updated LLM integration examples for the current JSON schema, context flags, DOT output, and coverage values
  - Corrected CLI examples across context providers, comparison workflows, TUI usage, parallel processing, pattern detection, and troubleshooting

### Changed

- **Package Metadata** - Added homepage and docs.rs links to the crate manifest

### Dependencies

- Refreshed the Cargo lockfile for the 0.16.6 release
- dashmap: 6.1.0 -> 6.2.1
- either: 1.15.0 -> 1.16.0
- num-conv: 0.2.1 -> 0.2.2
- openssl-sys: 0.9.115 -> 0.9.116
- serde_json: 1.0.149 -> 1.0.150
- winnow: 1.0.2 -> 1.0.3

## [0.16.5] - 2026-05-13

### Added

- **JavaScript/TypeScript God Object Analysis** - God object detection now uses parser-derived semantic responsibilities
  - Classifies large JS/TS files by extracted function names instead of generic heuristic buckets
  - Produces responsibility-based split suggestions for cohesive method groups
  - Includes module structure, visibility, confidence, and detection-type details in god object reports

### Fixed

- **Python God Object Responsibilities** - Python analysis now uses extracted semantic responsibilities
  - Replaces generic `responsibility_*` labels with named domains such as parsing, validation, and rendering
  - Routes Python files through the unified extraction-backed god object analyzer before heuristic fallback
  - Added regression coverage for semantic responsibility names in Python god object reports

- **Python Decorated Handler Responsibilities** - Decorated Python functions now retain semantic responsibility classification
  - Added shared responsibility classification for extraction-backed god object analysis
  - Preserves handler-style domains when decorators wrap the underlying function
  - Added Python extraction regression coverage for decorated handlers

- **God Object Priority Score Bounds** - God object scoring now caps priority scores to valid ranges
  - Prevents file-level and god-object debt scores from exceeding expected priority bounds
  - Keeps god-object scoring compatible with downstream display and sorting assumptions

### Tech Debt Cleanup

- **Parallel Analysis Finalization Refactor** - Simplified `ParallelUnifiedAnalysisBuilder::build`
  - Extracted final aggregation, god-object item creation, file-item enrichment, coverage finalization, and timing updates into focused helpers
  - Preserved parallel analysis behavior while reducing the critical build function's size and branching complexity
  - Verified with the parallel unified analysis integration test suite

- **Complexity Analysis Refactors** - Simplified high-complexity traversal code paths
  - Decomposed cyclomatic traversal into smaller helpers with targeted regression coverage
  - Split recursive match visitor logic into focused traversal and predicate helpers
  - Preserved existing complexity behavior while reducing debt in core analysis code

- **Call Graph Expression Visitor Refactor** - Simplified expression visitor handling
  - Extracted visitor responsibilities in `analyzers::call_graph` to reduce branching in expression traversal
  - Kept call graph behavior unchanged while improving maintainability

### Documentation

- **Agent Guidance** - Moved local development guidance from `CLAUDE.md` into `AGENTS.md`
  - Keeps Codex and Claude guidance aligned through the existing `CLAUDE.md` symlink

### Dependencies

- Refreshed the Cargo lockfile for the 0.16.5 release

## [0.16.4] - 2026-05-12

### Fixed

- **TypeScript Complexity False Positive** - Optional chaining and nullish defaults no longer inflate complexity
  - `?.` expressions are treated as safe access syntax rather than decision points
  - `??` defaults are no longer counted as logical branches in cyclomatic or cognitive complexity
  - Added regression coverage for async persistence-style code with optional fields and null defaults

### Dependencies

- Refreshed the Cargo lockfile for the 0.16.4 release
- assert_cmd: 2.2.0 -> 2.2.2
- clap: 4.6.0 -> 4.6.1
- openssl-sys: 0.9.113 -> 0.9.115
- premortem: 0.6.1 -> 0.6.2
- tokio: 1.52.0 -> 1.52.3

## [0.16.3] - 2026-04-14

### Dependencies

- Refreshed the Cargo lockfile for the 0.16.3 release
- stillwater: 1.0.0 -> 1.0.1
- openssl-src: 300.5.5+3.5.5 -> 300.6.0+3.6.2
- tokio: 1.51.0 -> 1.52.0
- openssl-sys: 0.9.112 -> 0.9.113

## [0.16.2] - 2026-04-05

### Dependencies

- Refreshed the Cargo lockfile for the 0.16.2 release
- lcov: 0.8.1 -> 0.8.2
- tui-scrollview: 0.6.2 -> 0.6.4
- env_logger: 0.11.9 -> 0.11.10
- proptest: 1.10.0 -> 1.11.0

## [0.16.1] - 2026-03-21

### Fixed

- **Python Parameter Extraction** - Analyzer no longer panics on typed default parameters
  - Hardened Python extractor parameter-name discovery for tree-sitter node variants
  - Added regression coverage for typed defaults plus `*args` and `**kwargs`

## [0.16.0] - 2026-03-19

### Added

- **AST-Based Python Analysis** - Added first-class Python support powered by tree-sitter
  - New Python analyzer and extractor with function discovery and metric extraction
  - Complexity, entropy, and purity analysis for Python codebases
  - Added Python-focused regression coverage for extraction, complexity, and entropy

### Fixed

- **Cross-Language Analysis Wiring** - Restored and completed analyzer signal propagation
  - JavaScript and TypeScript analysis now fully wire extracted signals into downstream analysis
  - Python analysis now honors analyzer configuration and module-structure signals
  - Rust module-structure analysis now populates dependency graph relationships correctly

- **Discovery Safety** - File discovery now ignores Git metadata paths
  - Prevents traversal into `.git` internals such as worktree metadata
  - Preserves normal source discovery while avoiding repository bookkeeping noise

- **TypeScript Determinism** - Extraction and call graph construction now produce stable ordering
  - Functions and call edges are sorted deterministically during analysis
  - Added regression coverage for TypeScript determinism

- **TUI Scoring Progress** - TUI now shows debt-scoring finalization progress more clearly

- **Benchmark Option Consistency** - Bench analysis options now pass a fixed `reference_time`

### Dependencies

- Refreshed the Cargo lockfile and updated direct dependency minimums
- clap: 4.5.60 -> 4.6.0
- once_cell: 1.21.3 -> 1.21.4
- assert_cmd: 2.1.2 -> 2.2.0
- tempfile: 3.26.0 -> 3.27.0
- openssl-sys: 0.9.111 -> 0.9.112
- tracing-subscriber: 0.3.22 -> 0.3.23

## [0.15.3] - 2026-03-13

### Fixed

- **Analysis Determinism** - Results are now bit-for-bit identical across multiple runs
  - LCOV record merging now correctly handles duplicate file entries instead of overwriting
  - Parallel call graph conversion now sorts nodes and edges for stable internal iteration order
  - Deterministic function updates in parallel coverage calculation, resolving overlap conflicts
  - Enforced sorted results for all call graph queries (callers, callees, search methods)
  - Stabilized floating-point summation order in risk context to prevent bit-level drift
  - Use of a fixed `reference_time` for all age-based risk calculations
  - Added secondary sort keys (file, line, function) to the prioritization pipeline
  - Sorted god object detection results and responsibility groups

- **TUI Robustness** - Tracing output suppressed while TUI is active to prevent display corruption

- **ROI Test Compilation** - Added missing `chrono::Utc` import to ROI unit tests

### Added

- **Determinism Regression Tests** - Permanent integration tests for stability
  - Targeted tests for LCOV parsing with adversarial shuffled input
  - Stability tests for call graph traversal and topological sorting
  - Floating-point summation order validation

## [0.15.2] - 2026-03-12

### Fixed

- **Profiling Report for Rust-Only Codebases** - Language-specific timing no longer appears spuriously
  - TypeScript call graph timing now only recorded when TypeScript files exist
  - Fixed unconditional timing span creation in conditional block
  - Profiling reports now accurate for monolingual projects

### Added

- **Profiling Regression Tests** - Prevent unconditional timing pattern regressions
  - Test validates timing spans inside false conditionals aren't recorded
  - Test ensures language-specific timing doesn't appear for Rust-only projects

### Documentation

- **Profiling Audit Report** - Comprehensive audit of timing instrumentation
  - All 12 timing spans reviewed and validated
  - Pattern guidelines documented for future development
  - Related to commit 0a58e595

## [0.15.1] - 2026-02-18

### Fixed

- **Cyclomatic Complexity** - `else` branches no longer incorrectly add to complexity
  - McCabe cyclomatic complexity counts decision points, not branches
  - `if-else` now correctly reports 2 (not 3)

- **Cognitive Complexity Unified** - Consolidated to single spec-compliant implementation
  - Removed duplicate `cognitive.rs` module (-534 lines)
  - `else` blocks now correctly add +1 per SonarQube spec
  - Match arms no longer inflate complexity count

- **Nesting Depth for Else Blocks** - Plain else blocks now at correct depth
  - Content inside `else { if { } }` correctly reports depth 2 (was 1)
  - else-if chains still correctly stay flat at depth 1

- **TypeScript Nesting Depth** - Functions no longer count as nesting
  - `data.map(x => x.filter(y => y))` now correctly reports 0 (was 2)
  - Nesting depth measures control flow only

- **TypeScript Cognitive Complexity** - No longer double-counts callbacks
  - Parent function counts callback presence, not its internals
  - Callback complexity counted only when analyzing callback itself

## [0.15.0] - 2026-02-16

### Added

- **TypeScript/JavaScript Entropy Analysis** - Entropy-based complexity dampening for JS/TS
  - Token extraction mapping tree-sitter nodes to weighted categories
  - Pattern detection for validation guards, method chains, switch cases, try-catch
  - Branch similarity analysis for if-else chains, switch cases, ternary expressions
  - Reduces false positives for repetitive validation code and similar constructs
  - Dampening applies when token entropy < 0.5 and pattern repetition detected

### Fixed

- **TUI Detail View Footer** - Corrected keybinding hints
  - Back navigation now correctly shows `q/Esc` instead of `←`
  - Page navigation shows `←/→` for arrow keys

## [0.14.0] - 2026-02-15

### Added

- **TypeScript/JavaScript Analyzer** - Full-featured analyzer with tree-sitter parsing
  - Cyclomatic and cognitive complexity calculation
  - Function extraction (declarations, arrows, methods, class constructors)
  - Async pattern detection (async/await, Promise chains, callbacks)
  - Functional chain detection (map/filter/reduce pipelines)
  - TypeScript-specific: `any` usage, type assertions, non-null assertions
  - JSX/TSX support with appropriate grammar selection
  - Call graph integration for cross-function analysis
  - Nesting depth and function length metrics

### Fixed

- **Git History Context Fallback** - Function-level git history now properly falls back to file-level
  - Previously returned 0 commits/authors when function wasn't found in git history
  - Now correctly falls back to file-level analysis with accurate commit data
  - Affects `--context` flag output showing git history metrics

- **TypeScript Cognitive Complexity** - Fixed double-counting of nesting penalties
  - Nesting increment now happens once per construct, not twice

- **TypeScript Path Lookup** - Fixed file path resolution in call graph building
  - Ensures TypeScript files are correctly linked in dependency analysis

- **Default Language Discovery** - JavaScript and TypeScript now included in default languages
  - No longer requires explicit `--languages javascript,typescript` flag

### Testing

- Marked slow CLI integration tests as ignored (run with `--ignored`)
- Added git history fallback integration test via ContextAggregator

## [0.13.6] - 2026-02-14

### Added

- **God Object Ignore Keyword** - New `god_object` keyword for suppression annotations
  - `// debtmap:ignore[god_object] - intentionally large coordinator`
  - Specifically targets god object debt items

### Changed

- **Function-Level Suppression Syntax** - Changed from `debtmap:allow` to `debtmap:ignore`
  - More consistent with existing `debtmap:ignore-start/end` block syntax
  - Accepts both single dash (`-`) and double dash (`--`) as reason separator
  - Example: `// debtmap:ignore[testing] - I/O dispatcher function`

### Fixed

- **Suppression Doc Comment Support** - Recognize `///` doc comments for annotations
  - Previously only `//` regular comments were recognized
  - Now `/// debtmap:ignore[testing] - reason` works correctly

- **Complexity Keyword Suppression** - `complexity` keyword now suppresses both debt types
  - Matches both `Complexity` and `ComplexityHotspot` debt types
  - Added explicit `hotspot` keyword for hotspot-only suppression

- **Markdown Git Context Output** - Aligned with TUI format for consistency
  - Added git context section to priority markdown formatter
  - Shows activity, stability, fix rate, age, contributors, and risk multiplier
  - Terminal formatter now shows commit counts instead of just changes/month

- **Allow Annotations in Coverage Mode** - Function-level suppressions now work correctly
  - `debtmap:ignore[testing]` properly filters items in `--lcov` coverage mode

- **TUI Item Scores Header** - Fixed inconsistent header styling in detail view

- **Context Test File References** - Only include existing files in context suggestions
  - Filters out hypothetical `*_test.rs` paths that don't exist
  - Prevents misleading references when tests are inline modules

### Security

- **RUSTSEC-2026-0002** - Updated ratatui 0.28 → 0.30 to fix vulnerability
- **RUSTSEC-2022-0081** - Removed unused cargo-modules dependency
- **Unmaintained bincode** - Replaced bincode with postcard for serialization

### Dependencies

- Updated minimum dependency versions for better compatibility
- cc: Updated to newer version
- libc: Updated to newer version

### Internal (Refactoring)

- **CLI Module Extraction** - Extracted analyze and validate-improvement handlers
- **TUI Simplification** - Simplified ResultsApp structure with better separation
- **Formatter Refactoring** - Extracted tier header and blast radius helpers
- **Suppression System** - Consolidated function-level ignore handling
- **Organization Module** - Converted to iterator chains for functional style
- **Profiling Extraction** - Separated profiling concern from main_inner

### Testing

- Added format_file_rationale tests
- Added TUI navigation helper tests
- Added missing dispatcher action tests
- Added call graph tests for async and same-file call detection

### Tech Debt Cleanup

- Added `debtmap:ignore` annotations to intentionally complex functions:
  - `with_retry` - retry orchestration
  - `build_adjustment_steps` - multi-phase calculation
  - `build_page_lines` - rendering coordinator
  - `execute_list_action` - action dispatcher
  - `execute_detail_action` - detail view dispatcher
  - `format_file_priority_item_with_verbosity` - formatting coordinator
  - `from (crate::core::errors::Error)` - error conversion

## [0.13.5] - 2026-02-11

### Fixed

- **Role Multiplier Inversion** - Corrected multipliers for accurate debt prioritization
  - PureLogic: 1.2 → 0.7 (pure functions are easier to test, lower priority)
  - IOWrapper: 0.5 → 1.2 (I/O is harder to test, higher priority)
  - EntryPoint: 1.5 → 1.3 (entry points need integration tests)

- **I/O Pattern Detection** - Added missing patterns for function classification
  - Process I/O: spawn, command, process, child, exec
  - Async I/O: timeout, async, await, tokio, future
  - Buffered I/O: bufreader, bufwriter

- **Purity-Based Role Classification** - Impure functions no longer default to PureLogic
  - Functions detected as impure now classified as Unknown (neutral multiplier)
  - Prevents I/O orchestration functions from being misclassified

- **Context Test File References** - Only include existing files in context suggestions
  - Filters out hypothetical `*_test.rs` paths that don't exist
  - Prevents misleading references when tests are inline modules

- **TUI Item Scores Header** - Fixed inconsistent header styling in detail view

### Added

- **Function-Level Debt Suppression** - `debtmap:ignore` annotation support
  - Suppress specific functions from debt reports with inline comments
  - Useful for intentionally complex functions or false positives

### Testing

- Added call graph tests for async and same-file call detection
- Validates tokio::spawn closure call attribution

## [0.13.4] - 2026-02-08

### Performance

- **Git Commit Processing** - Parallelize commit processing with rayon for faster analysis
- **Git Diff Stats** - Use `diff.foreach()` for O(N) stats calculation instead of O(N²)

### Fixed

- **Windows Release Builds** - Install OpenSSL via vcpkg for Windows release workflow

### Documentation

- **LLMs.txt** - Fixed inaccurate language and scoring claims

## [0.13.3] - 2026-02-08

### Added

- **TUI Content Scrolling** - Detail view now supports scrolling through content with arrow keys
  - Enables viewing long debt item details without truncation

### Fixed

- **TUI Navigation** - Arrow keys now correctly navigate pages in detail view
- **Windows CI Builds** - Install OpenSSL via vcpkg for Windows build compatibility
- **Dependency Compatibility** - Added minimum `time` version constraint for CI stability

### Changed

- **Dependencies** - Updated Cargo.lock with latest dependency versions
  - memchr: 2.7.6 → 2.8.0
  - Updated various dependency version constraints

### Internal (Refactoring)

- **God Object Analyzer** - Split god object files into focused modules
- **Complexity Analysis** - Extracted pure functions from `detect_match_expression`
- **General Refactoring** - Extracted pure functions with improved test coverage

### Testing

- Added comprehensive tests for `is_function_used_by_pattern`
- Added coverage for scoring, main CLI, and TUI navigation
- Added edge case tests for `ensure_balanced_distribution`
- Added coverage for TUI actions and navigation
- Added tests for `From<CoreError>` implementation
- Added coverage for git search functionality
- Ignored slow trybuild UI test by default for faster CI

### Infrastructure

- Added `--context` flag to debtmap validate commands in CI
- Applied cargo fmt formatting

## [0.13.2] - 2026-02-06

### Added

- **LLM Integration Resources**
  - Added `llms.txt` following the emerging standard for LLM-friendly documentation
  - Added `debtmap-analyst` Claude skill for AI-assisted code analysis
  - Skill includes debtmap usage guidance and Rust/FP refactoring patterns

### Changed

- **Dependencies** - Updated Cargo.lock with latest dependency versions
  - trybuild: 1.0.114 → 1.0.115

### Internal

- Consolidated typos configuration into `_typos.toml` with cleaner formatting
- Added file exclusions for `*.lock` and `target/` directory in typos config

## [0.13.1] - 2026-01-30

### Fixed

- **Git Context** - Fix zero git metrics when analyzing from subdirectories
  - GitHistoryProvider now uses git2's canonical workdir as repo_root
  - Path resolution handles symlinks (e.g., macOS /var → /private/var)
  - Fixes change frequency, bug density, age, and author metrics

### Changed

- **Dependencies** - Updated Cargo.lock with latest dependency versions
  - clap: 4.5.54 → 4.5.56
  - openssl-src: 300.5.4+3.5.4 → 300.5.5+3.5.5
  - zerocopy: 0.8.34 → 0.8.36

## [0.13.0] - 2026-01-24

### Added

- **Visual Dashboard** - Interactive D3.js dashboard for exploring analysis results
  - Risk Quadrant visualization plotting functions by complexity vs coverage gap
  - Churn-based bubble sizing shows frequently changed code
  - Top Debt Items sortable table
  - Module Flow chord diagram
  - Risk Radar multi-dimensional comparison
  - Hosted at https://iepathos.github.io/debtmap/dashboard/
  - Also available locally via `viz-dev/dashboard.html`

- **File-Level debt_type** - File items now include `debt_type` field in JSON output
  - Enables consistent filtering across function and file items

- **Smart Tooltip Positioning** - Dashboard tooltips now stay within viewport bounds

### Changed

- **Removed `--format html` output** - Use the online dashboard with JSON output instead
  - Generate JSON: `debtmap analyze . --format json -o debtmap.json`
  - Load in dashboard: https://iepathos.github.io/debtmap/dashboard/
  - All processing happens client-side for privacy

### Fixed

- **Dashboard Display Consistency** - Dashboard now matches TUI behavior for debt item display
- **TUI Context Page Alignment** - Fixed "context to read" label alignment to start at column 0 like other section headers
- **Test Race Condition** - Fixed validation test race condition
- **Dashboard Auto-load** - Dashboard no longer tries to auto-fetch on startup

### Internal

- Extracted pure functions from modules for improved testability and maintainability
- Extracted tests and helpers in priority module
- Deployed dashboard to GitHub Pages via docs workflow

## [0.12.1] - 2026-01-15

### Fixed

- **Duplicate Config Struct** - Removed duplicate `OutputConfig` struct definition

### Internal (Refactoring)

- **Complexity Reduction** - Reduced complexity across multiple modules
  - Extracted pure helpers for complexity calculations
  - Reduced complexity in `main_inner` and `find_cross_file_implementations`
  - Fixed git context handling during refactoring
- **Progress System** - Extracted progress helpers in unified_analysis module
- **Pure Function Extraction** - Continued extracting pure helpers across modules for better testability

## [0.12.0] - 2026-01-13

### Fixed

- **Zero-Score Filtering** - Items with zero score are now properly excluded from results
  - God objects with zero score no longer appear in output
  - All query types now correctly exclude zero-score items
  - Prevents noise from non-actionable debt items

- **Compare Command Input Types** - Fixed input parsing to use output format types
  - Compare command now correctly parses JSON input files
  - Improved type consistency between output and input formats

- **Test Caller Filtering for Production Blast Radius** (Spec 267)
  - Fixed path-based test attribute detection (`#[tokio::test]`, `#[actix_rt::test]`)
    - `syn::Path::is_ident()` only matches single identifiers, not paths
    - Now properly checks path segments for async test framework attributes
  - Fixed caller classification path mismatch
    - Caller strings have short paths (`overflow.rs:func`) but call graph has full paths
    - Added name-based fallback when path-based lookup fails
  - Fixed module-qualified name matching
    - Call graph stores `test::func_name` but caller strings only have `func_name`
    - Now matches if function name ends with `::name` pattern
  - Fixed god object caller classification
    - File-scope debt items were bypassing caller classification entirely
    - Now properly separates production and test callers for god objects
  - Result: Production blast radius now correctly excludes test callers
    - Example: overflow.rs went from 129 (90+39) to 55 (16+39) after filtering 74 test callers

- **Score Dampening for Well-Tested Stable Cores** (Spec 269)
  - Fixed coupling classification threshold from `< 0.3` to `<= 0.35`
    - Instability of 0.3023 displays as "0.30" but failed strict `< 0.3` check
    - Now correctly classifies stable modules with borderline instability
  - Applied score dampening for WellTestedCore classification in god objects
    - Well-tested stable cores (instability <= 0.35, 70%+ test callers) now get 80% score reduction
    - These foundations should not appear as priority debt items
  - Result: Well-tested stable files no longer flagged as high-priority debt
    - Example: overflow.rs (74 test / 16 production callers) now scores 10 (Low) instead of 50 (High)

- **Dependency Compatibility**
  - Set minimum tokio version to 1.21 for `JoinSet` support
  - Ensures compatibility with async runtime features

### Changed

- **MSRV Bump to 1.89** - Updated minimum supported Rust version to match toolchain
  - Aligns with current stable Rust features
  - Enables use of newer language features

### Infrastructure

- Updated `actions/setup-python` from v5 to v6
- Updated `github/codeql-action` from v3 to v4

## [0.11.0] - 2025-12-20

### Added

- **LLM-Optimized Output Format** (Spec 264)
  - New `--llm` output format designed for AI agent consumption
  - Structured context suggestions with specific, actionable guidance
  - Optimized for context window efficiency

- **TUI AI Sensor Model Redesign** (Spec 265)
  - Redesigned TUI to emphasize AI sensor positioning
  - Clearer presentation of identification, severity, and structural context
  - Improved context suggestion display

- **Context Suggestions for God Objects** (Spec 263)
  - God objects now generate targeted context suggestions
  - Provides specific guidance for AI agents analyzing large structs

### Changed

- **Documentation Pivot to AI Sensor Model** (Spec 266)
  - Updated documentation to reflect debtmap's role as an AI sensor
  - Emphasis on providing accurate identification and severity data to AI agents

### Fixed

- **TUI Score Breakdown Transparency**
  - Score breakdown now accurately reflects actual calculation
  - Coverage multiplier correctly displayed in calculation steps
  - Entropy dampening shown as multiplier only for god objects

### Performance

- **Eliminated Redundant File I/O**
  - Removed unnecessary file reads after debt scoring phase completes
  - Improved analysis speed for large codebases

## [0.10.0] - 2025-12-19

### Strategic Direction

- **AI Sensor Model Pivot** (Specs 262-266)
  - Debtmap now positions itself as an "AI sensor" - providing accurate identification, quantified severity, and structural context to AI agents (Claude, Copilot, Cursor) that have semantic understanding
  - Planned removal of template-based recommendations in favor of context window suggestions
  - Key insight: Static analysis can accurately tell you WHERE problems are and HOW SEVERE they are; let AI determine HOW to fix them

### Added

- **Score Calculation Transparency** (Spec 260, 261)
  - New Score Breakdown detail page (Page 2) in TUI showing exact calculation steps
  - Explicit display of each scoring component: complexity, coverage, dependencies, contextual risk
  - Shows specific adjustments and their contributions to final score
  - Removed score clamping for more accurate representation
  - Removed `Score0To100` and `Score0To1` wrapper types in favor of direct values

- **Function-Level Git History Analysis** (Spec 195)
  - Git blame integration for accurate contributor count per function
  - Function-level churn and authorship metrics
  - Continuous scoring for git history risk contribution

- **God Object Detection Improvements**
  - **Method Complexity Weighting** (Spec 211) - Methods weighted by their individual complexity contribution
  - **Accessor and Boilerplate Detection** (Spec 209) - Identifies and discounts simple accessor methods
  - **Pure Function Method Weighting** (Spec 213) - Pure methods contribute less to god object score
  - **Functional Decomposition Recognition** (Spec 215) - Recognizes intentional functional decomposition patterns
  - **Trait-Mandated Method Detection** (Spec 217) - Methods required by trait implementations weighted differently
  - **Test Code Exclusion** (Spec 214) - Test code excluded from LOC metrics
  - **Cohesion Gate** (Spec 206) - Low cohesion now required before flagging as god object
  - **Per-Struct LOC Fix** (Spec 207) - Accurate LOC calculation for individual structs

- **Entropy Type Consolidation** (Spec 218)
  - Unified entropy analysis types across the codebase
  - Improved entropy data propagation through god object analysis pipeline

- **Observability Improvements**
  - **Panic Hook with Crash Reports** (Spec 207) - Structured crash reports for debugging
  - **Structured Tracing with Spans** (Spec 208) - Comprehensive tracing throughout analysis
  - **Rayon Parallel Span Propagation** (Spec 209) - Tracing spans properly propagate through parallel code
  - **SourceMap Overflow Prevention** (Spec 210) - Prevents crashes on large codebases

- **Output Quality Improvements**
  - **Output Invariant Testing** (Spec 230) - Schema validation for all output formats
  - **Debt Item Deduplication** (Spec 231) - Eliminates duplicate items in output
  - **Anti-Pattern Details** (Spec 197) - Exposed in JSON and TUI
  - **Cohesion Metrics** (Spec 198) - Exposed in output for transparency

### Changed

- **Unified Extraction Architecture** (Specs 211-214)
  - Single-pass parsing for Rust files via `UnifiedFileExtractor`
  - Extraction adapters for consistent data transformation
  - Eliminated redundant AST traversals
  - Complete file parsing migration to unified extractor (Spec 204)
  - Consolidated god object detection to extraction adapter (Spec 212)

- **God Object Default Role**
  - Changed default role classification from `Orchestrator` to `PureLogic`
  - More accurate default assumption for unclassified structs

- **Scoring Improvements**
  - Isolated components now contribute zero dependency risk
  - Continuous (non-stepped) scoring for git history risk
  - Removed redundant god object warning from score breakdown
  - Fixed double-counted god_mult in calculation steps

### Performance

- **Parallel Debt Item Scoring** (Spec 196)
  - Rayon-based parallel scoring for debt items
  - Significant speedup on large codebases

- **File Line Count Caching** (Spec 195)
  - Per-file line count caching eliminates redundant file reads

- **Shared Context Detection**
  - ContextDetector shared across parallel metric processing
  - Eliminated redundant file I/O in Phase 3 analysis

### Internal (Refactoring)

- **God Object Remediation**
  - Split `ResultsApp` into focused modules (navigation, rendering, state)
  - Decomposed `unified.rs` god module into focused submodules
  - Split `analyze.rs` command into focused modules
  - Split `validate.rs` into focused modules
  - Split `cfg_builder.rs` into focused modules
  - Extracted clustering module from god object analysis
  - Decomposed `evidence_calculator` into focused modules
  - Split `effects.rs` into focused modules
  - Split `trait_registry.rs` into focused modules
  - Split `module_structure.rs` into focused modules
  - Unified TUI copy with rendering via shared builders

- **Nesting Calculation Consolidation** (Specs 201-203)
  - Single source of truth for nesting depth calculation
  - Comprehensive test coverage for nesting scenarios
  - Fixed else-if chain nesting calculation (Spec 198)

- **God Object Extraction Adapter Rewrite** (Spec 197)
  - Complete rewrite of extraction adapter for cleaner architecture

### Fixed

- TUI progress updates throughout all analysis stages
- Correct calculation steps displayed for god objects vs functions
- Detailed calculation steps shown for god objects in TUI
- Dampened cyclomatic calculation using correct input

## [0.9.2] - 2025-12-13

### Added

- **Effects System Expansion** (Spec 268)
  - Extended Stillwater effects integration across the codebase
  - Improved effect composition patterns for analysis pipelines

- **Effects-Based Progress System** (Spec 262)
  - Replaced callback-based progress reporting with Stillwater effects
  - Cleaner separation of progress concerns from core analysis logic

- **Call Graph Purity Propagation** (Spec 261)
  - Purity information now propagates through the call graph
  - Functions calling impure functions are correctly marked as impure
  - More accurate purity analysis across the entire codebase

- **Improved Purity Display Actionability** (Spec 260)
  - Enhanced TUI display of purity information with actionable insights
  - Clearer guidance on why functions are marked pure or impure

- **Match Expression CFG Modeling** (Spec 253)
  - Control flow graph now correctly models match expressions
  - Improved accuracy of data flow analysis through pattern matching

- **Pattern Destructuring Support for CFG** (Spec 252)
  - CFG analysis now handles pattern destructuring correctly
  - Better tracking of variable bindings in complex patterns

### Changed

- **Pure Core Extraction for Unified Analysis** (Spec 265)
  - Extracted pure business logic from unified_analysis module
  - Improved testability and functional composition

- **Data Flow Module Decomposition** (Spec 264)
  - Split monolithic data flow analysis into focused modules
  - Better separation of concerns in data flow analysis

- **Modular CLI Structure** (Spec 267)
  - Decomposed main.rs into modular CLI components
  - Cleaner organization of command-line interface code

- **TUI Actions Decomposition** (Spec 269)
  - Split TUI action handling into focused modules
  - Improved maintainability of interactive interface code

- **Simplified Mutation Analysis** (Spec 257)
  - Reduced mutation analysis to binary signals (mutates/doesn't mutate)
  - Removed over-engineered complexity tracking
  - Clearer, more actionable mutation information

- **Removed CFG Liveness Complexity** (Spec 258)
  - Simplified control flow graph analysis
  - Removed unnecessary liveness tracking overhead

- **Removed Dead Store Analysis** (Spec 256)
  - Eliminated dead store detection which produced too many false positives
  - Focused analysis on higher-value signals

- **Purity Analysis Relocated**
  - Moved purity analysis from patterns page to data flow page in TUI
  - More logical organization of analysis results

### Fixed

- **Data Flow Page Visibility**
  - Fixed Data Flow page not showing when purity info is available
  - Ensures users can access purity analysis results

- **Constants False Positive in Purity Analysis** (Spec 259)
  - Fixed constants being incorrectly flagged in purity analysis
  - More accurate identification of truly impure code

- **False Positive Dead Stores for Pattern Bindings**
  - Eliminated incorrect dead store warnings for pattern-bound variables

- **Option/Collection Unwrap Elimination** (Spec 266)
  - Replaced unsafe unwrap calls on Options and collections with proper error handling
  - Improved robustness and safety

- **Critical Unwrap Elimination for Lock Safety** (Spec 263)
  - Replaced unwrap on mutex locks with proper error handling
  - Prevents potential panics in concurrent code

### Internal

- Removed escape and taint analysis from data flow module (unused complexity)
- Removed dead cfg_analysis checks from display logic
- Applied clippy fixes across the codebase
- Cleaned up implemented spec files

## [0.9.1] - 2025-12-12

### Added

- **Unified View Data Pipeline** (Specs 250-253)
  - New `PreparedDebtView` unified data model for consistent output across all formats
  - View preparation pipeline separates data transformation from rendering
  - Output format unification ensures TUI, markdown, JSON, and terminal show identical data
  - Refactored `format_split_recommendations_markdown` for cleaner code structure

- **Accurate LOC Calculation** (Spec 201)
  - Lines of code now calculated from actual source spans, not approximations
  - More precise function size metrics for complexity scoring

- **Clean Match Dispatcher Pattern Recognition** (Spec 206)
  - Improved detection of clean match dispatcher patterns
  - Reduces false positives for well-structured match statements
  - Better identification of delegation patterns vs actual complexity

- **Data Flow Analysis for Impl Block Methods** (Spec 202)
  - Enhanced data flow analysis now supports methods within impl blocks
  - Improved accuracy of mutation tracking in object-oriented Rust code

- **Multi-Debt Type Accumulation** (Spec 228)
  - Functions now accumulate multiple independent debt classifications by default
  - Provides comprehensive technical debt assessment per function
  - Example: A function can be flagged as both a complexity hotspot AND have testing gaps
  - Supports three independent debt types: Testing Gaps, Complexity Hotspots, Dead Code
  - Each debt type appears as a separate entry in the output for the same function

### Fixed

- **Severity Classification Consistency** (Spec 251)
  - Fixed critical bug where severity labels were inconsistent between output formats
  - Unified severity classification to use 70/50/30 thresholds for 0-100 scale
  - TUI, markdown, JSON, and terminal output now show identical severity labels
  - Removed duplicated severity calculation logic from TUI modules
  - Improved clarity: scores 70+ are CRITICAL, 50+ are HIGH, 30+ are MEDIUM, <30 are LOW

- **Function Dependencies in TUI and JSON**
  - Fixed function dependencies showing zeros in TUI and JSON output
  - Dependency counts now correctly propagate through all output formats

- **TUI Display Issues**
  - Fixed popup areas to prevent background bleed-through
  - Improved clipboard copy to match rendered layout

- **Test Stability**
  - Fixed doctest and eliminated test race condition
  - Improved test reliability across the suite

### Changed

- **View Pipeline Refactoring**
  - Split `view_pipeline.rs` into focused modules for better maintainability
  - Cleaner separation of concerns in the view layer

## [0.8.0] - 2025-12-05

### Breaking Changes

- **Legacy Code Cleanup for 1.0 Release** (Spec 201)
  - **Removed**: `src/organization/god_object/legacy_compat.rs` module
    - This module provided backward compatibility shims that are no longer needed
    - All functionality is available through modern replacements
  - **Removed**: Deprecated formatter functions
    - `format_priority_item_legacy()` - Use `format_priority_item()` instead (uses pure + writer pattern)
    - `apply_formatted_sections()` - Functionality integrated into `format_priority_item()`
  - **Renamed**: Cognitive complexity function for clarity
    - `calculate_cognitive_legacy()` → `calculate_cognitive_visitor_based()`
    - Function behavior unchanged, name now accurately describes visitor-based implementation
  - **Impact**: External library users should migrate to modern equivalents
  - **Migration**: All modern replacements existed in v0.8.0+, no feature loss

### Changed

- **God Object Detector Refactoring** (Specs 181a-181i)
  - Completed migration of god object detection to pure functional architecture
  - Extracted pure functions for scoring, classification, and recommendation logic
  - Separated I/O operations (AST visiting) from pure computation
  - Organized into modular structure: types, thresholds, predicates, scoring, classifier, recommender, detector, ast_visitor
  - Removed legacy monolithic implementations (god_object_detector.rs, god_object_analysis.rs)
  - Improved testability and maintainability through functional composition
  - Updated ARCHITECTURE.md with new module structure documentation

- **Formatter Refactoring** (Specs 203-207)
  - Separated pure formatting logic from I/O operations (Spec 203)
  - Consolidated pattern display system for consistent output (Spec 204)
  - Broke up monolithic formatter into focused modules (Spec 205)
  - Modularized formatter_markdown.rs for better maintainability (Spec 206)
  - Modularized formatter_verbosity.rs into separate components (Spec 207)
  - Improved code organization and testability of formatting layer

### Added

- **Interactive TUI Results Explorer** (Spec 211)
  - Specification added for keyboard-driven results exploration interface
  - Progressive disclosure design to handle large result sets (386+ items)
  - Planned features: search, filtering, sorting, and editor integration
  - Addresses scalability issues with flat text output for large codebases

- **Zen Minimalist TUI Progress Visualization** (Spec 210)
  - Beautiful ratatui-based TUI for real-time analysis progress
  - 9-stage pipeline visualization with smooth 60 FPS animations
  - Responsive layout adapting to terminal size (minimal/compact/standard/full)
  - Hierarchical progress with active stage expansion and rich statistics
  - Pure functional rendering logic separated from state management
  - Added `--no-tui` and `--quiet` flags for flexibility

- **Composable Pipeline Architecture** (Spec 209)
  - Type-safe composable pipeline system for analysis stages
  - Stage trait with PureStage and FallibleStage implementations
  - PipelineBuilder with fluent API for pipeline construction
  - Conditional stage support via `.when()` method
  - Automatic progress reporting and per-stage timing
  - Foundation for replacing monolithic unified_analysis_computation

- **Pure Function Extraction** (Spec 208)
  - Extracted pure business logic into focused pipeline stage modules
  - Created modules: call_graph, purity, debt, scoring, filtering, aggregation
  - All functions pure, small (<20 lines), and well-documented
  - Improved testability and composability of analysis logic

- **Stillwater Effects Integration** (Spec 207)
  - Comprehensive documentation for Stillwater effects system
  - Effect system architecture added to ARCHITECTURE.md
  - Examples demonstrating effect composition patterns
  - Reader, Retry, and Validation pattern documentation
  - Migration strategy for imperative to effect-based code

- **Batched Git History Optimization** (Spec 206)
  - Single comprehensive git log query replaces multiple per-file queries
  - Pure parsing functions for git log output transformation
  - HashMap-based lookups for O(1) access to git history
  - 25x+ performance improvement: 260s → <10s for --context analysis
  - Integrated with GitHistoryProvider as optimized fast path

- **Behavioral Decomposition Refactoring**
  - Extracted types module for core data structures
  - Extracted behavioral categorization into separate module
  - Extracted clustering algorithms module
  - Extracted field analysis and recommendations module
  - Improved code organization and maintainability

- **Lock-Free Context Sharing for Parallel Risk Analysis** (Spec 204)
  - Implemented lock-free context sharing using Arc-wrapped immutable structures
  - Enables efficient parallel risk analysis without synchronization overhead
  - Improved performance for multi-threaded analysis workflows
  - Thread-safe access to shared context during risk assessment

- **State Machine Arm-Level Analysis** (Spec 203)
  - Deep analysis of state machine implementation patterns
  - Detects complex state transitions and arm-level complexity
  - Identifies potential issues in state machine design
  - Enhanced detection of state transition anti-patterns

- **Contextual Risk Integration for Priority Scoring** (Spec 202)
  - Integrated contextual risk factors into priority scoring algorithm
  - Risk scores now consider surrounding code context and dependencies
  - More accurate prioritization of technical debt items
  - Added contextual risk display to priority output for better insights

- **Enhanced Progress Feedback** (Spec 201)
  - Complete progress feedback for all analysis phases
  - Live updates during file discovery, parsing, and analysis
  - Unified progress display across all operations
  - Clear indication of call graph preparation and multi-pass analysis phases

- **Output Quality Improvements** (Spec 201)
  - Filter "no action needed" items from analysis output
  - Only show actionable technical debt items
  - Cleaner, more focused recommendations

- **Unified Progress Flow Display** (Spec 195)
  - Consistent progress indicators across all analysis stages
  - Real-time feedback on long-running operations
  - Improved user experience for large codebase analysis

### Improved

- **Analysis Architecture** (Specs 202, 208)
  - Inverted multi-pass analysis default for better performance (Spec 202)
  - Multi-pass analysis now explicitly enabled when needed
  - Merged dual responsibility classification systems (Spec 208)
  - Extracted severity and coverage classification for clarity (Spec 202)
  - Simplified classification logic and reduced code duplication

- **Data Flow Analysis** (Spec 201)
  - Enhanced mutation tracking capabilities
  - Better identification of state transition patterns
  - Improved detection of mutable state usage

### Fixed

- Fixed TUI display corruption and output loss issues
- Fixed duplicate progress output in TUI statistics
- Fixed clustering integration tests after behavioral_decomposition refactor
- Fixed spec 210 implementation gaps for TUI system
- Fixed spec 209 implementation gaps for pipeline architecture
- Fixed spec 206 batched git history implementation
- Fixed parameters with leading underscore to follow Rust conventions
- Resolved state machine pattern detector test failures
- Fixed CI pipeline issues in contextual risk tests
- Resolved test failures in formatter and coverage tests
- Updated domain pattern tests to use new API
- Completed implementation gaps in specs 181i, 201, 202, 203, and 204
- Removed useless test with assert!(true) from concise_recommendation
- Fixed file-level debt item formatting and display
- Updated color validation tests after formatter refactoring
- Fixed god_object_config_rs_test to reference existing files after refactoring

### Internal

- Added spec 211 for Interactive TUI Results Explorer
- Added specs 207-209 for Stillwater pipeline refactoring
- Added comprehensive module documentation for behavioral_decomposition
- Added composable pipeline architecture documentation to ARCHITECTURE.md
- Created example demonstrating effect composition patterns
- Applied automated code formatting across the codebase
- Applied clippy fixes for better code quality
- Removed completed spec files (181b, 181e, 181h, 206, 210)
- Removed misplaced example files from src/
- Updated comprehensive book documentation to fix drift across all chapters
- Restructured analysis guide into multi-subsection format for better organization
- Added missing chapters for call graph and boilerplate detection

## [0.7.0] - 2025-12-02

### Added

- **State Transition Metrics Display** (Spec 190)
  - Display state transition metrics in all output formats (JSON, table, detailed text)
  - Show state transition patterns in priority recommendations
  - Added metrics for mutation frequency, transition complexity, and state field counts

- **Enhanced State Field Detection** (Spec 202)
  - Pattern-based heuristics for identifying state fields in Rust code
  - Detection of common naming patterns (state, cache, buffer, queue, pool, registry, etc.)
  - Improved accuracy in identifying mutable state and tracking state transitions

### Changed - Strategic Direction

- **Rust-Only Focus**: Debtmap now exclusively supports Rust code analysis
  - Removed Python, JavaScript, and TypeScript language support
  - Enables deeper Rust language integration and more accurate analysis
  - Allows focus on Rust-specific patterns, idioms, and best practices
  - Significantly reduced dependency footprint and complexity

### Removed

- **Python Language Support** (Spec 191)
  - Removed Python AST extraction and analysis
  - Removed Python-specific analyzers: asyncio patterns, dead code detection, exception flow, purity analysis
  - Removed Python complexity calculations and pattern detection
  - Removed Python resource tracking: async resources, circular references, context managers, unbounded collections
  - Removed Python testing analyzers: test detection, assertion patterns, flaky test detection, framework detection
  - Removed Python-specific benchmarks and integration tests
  - Removed 17,000+ lines of Python-specific code

- **JavaScript and TypeScript Support** (Spec 192)
  - Removed JavaScript complexity analysis
  - Removed JavaScript dead code detection
  - Removed JavaScript resource management tracking
  - Removed JavaScript testing analyzers
  - Removed 3,000+ lines of JavaScript/TypeScript code
  - Removed framework pattern detection for web frameworks

- **Multi-Language Infrastructure**
  - Removed cross-language analysis utilities
  - Removed language-agnostic pattern extraction
  - Simplified file walker to focus on `.rs` files
  - Removed language-specific configuration options

### Changed

- **Dependency Updates**
  - Updated `stillwater` from 0.11.0 to 0.13.0 for improved bracket analysis
  - Updated `criterion` from 0.7.0 to 0.8.0 for enhanced benchmarking capabilities

### Improved

- **Architecture Refinement** (Spec 181)
  - Implemented "Pure Core, Imperative Shell" pattern for analyzers
  - Separated I/O operations from pure analysis logic
  - Improved testability and composability of analysis functions
  - Better adherence to functional programming principles

- **Code Quality**
  - Applied Stillwater evaluation recommendations
  - Improved code organization and modularity
  - Enhanced type safety and error handling
  - Reduced cyclomatic complexity in key modules

### Fixed

- **Stillwater API Compatibility**
  - Updated bracket API usage for stillwater 0.13.0 compatibility
  - Ensured correct bracket analysis integration with latest stillwater version

- **Tier Classification Accuracy** (Commit 2b037ce0)
  - Fixed tier classification to use sophisticated scoring metrics instead of raw cyclomatic complexity
  - Tier classification now respects weighted complexity (30% cyclomatic + 70% cognitive), entropy dampening, nesting depth, and other advanced metrics
  - Functions with high cognitive complexity (e.g., cyclo=9, cognitive=16, nesting=4) now correctly appear as T2 (Complex) instead of being hidden as T4 (Maintenance)
  - Resolves false negatives where high-cognitive-load functions were incorrectly filtered from analysis results
  - Example: `reconcile_state()` in examples/rethinking-code-quality-analysis now correctly ranks as #1 priority
  - Impact: Tier classification now aligns with debtmap's core philosophy that cognitive load and nesting matter more than raw cyclomatic complexity

### Benefits of Rust-Only Approach

- **Accuracy**: Native syn-based AST parsing provides 100% Rust language coverage
- **Performance**: Optimized for Rust analysis without multi-language overhead
- **Codebase Size**: Reduced from ~51,000 lines to ~38,000 lines (-25%)
- **Dependencies**: Streamlined dependency tree by removing multi-language parsers
- **Features**: Deep integration with Rust-specific constructs:
  - Trait implementations
  - Macro expansion tracking
  - Lifetime and ownership analysis
  - Async/await pattern detection
  - Property-based test detection
- **Maintenance**: Simpler codebase focused on a single language ecosystem

### Migration Guide

For projects using debtmap on Python, JavaScript, or TypeScript codebases:
- Use debtmap v0.6.0 or earlier for multi-language support
- Consider language-specific alternatives:
  - Python: pylint, radon, vulture
  - JavaScript/TypeScript: ESLint, SonarJS, CodeClimate

For Rust projects:
- No changes required - continue using debtmap as normal
- Expect improved accuracy and new Rust-specific features in future releases

### Documentation

- Updated ARCHITECTURE.md to reflect Rust-only implementation (Spec 193)
- Updated analysis guide to focus on Rust metrics
- Updated getting started guide to remove Python/JS/TS references
- Updated README with Rust-only focus and capabilities
- Updated CONTRIBUTING.md with Rust-specific development guidelines
- All documentation now consistently describes Rust-only capabilities

### Internal

- Added STILLWATER_EVALUATION.md documenting architectural assessment
- Created specs 181-200 for future improvements:
  - Terminal output UX enhancements (specs 194-200)
  - State transition metrics display (spec 190)
  - Additional architectural refinements (specs 182-189)
- Added spec 201 for data flow analysis of state transitions and mutation tracking
- Added spec 202 for enhanced state field detection with pattern-based heuristics
- Applied automated code formatting across the codebase
