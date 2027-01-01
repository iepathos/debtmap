//! Batched function-level git history (preload at context load time).
//!
//! One repository-wide revwalk drives per-file accounting of `-S`
//! introductions and `-G` modifications, matching `git log` semantics
//! without per-function subprocess fan-out.

use super::blame_cache::{FileBlameCache, extract_authors_for_range};
use super::function_level::{CommitInfo, FunctionHistory, calculate_function_history_with_authors};
use super::git2_provider::{self, Git2Repository};
use super::topics::TopicIndex;
use crate::collections::DashMap;
use crate::time_span;
use anyhow::Result;
use foldhash::{HashMap, HashMapExt, HashSet};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// One function to preload history for (paths relative to repo root).
#[derive(Debug, Clone)]
pub struct FunctionPreloadTarget {
    pub file: PathBuf,
    pub name: String,
    pub line_range: (usize, usize),
}

/// Cache key for function history lookups.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FunctionHistoryKey {
    pub file: PathBuf,
    pub name: String,
}

/// Phase of function git history preload (for TUI progress).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitPreloadPhase {
    /// Scanning repository commits for `-S`/`-G` history.
    Commits,
    /// Running per-file blame to attribute authors.
    BlameFiles,
}

/// Progress callback: `(phase, processed, total)`.
pub type ProgressCallback<'a> = &'a (dyn Fn(GitPreloadPhase, usize, usize) + Send + Sync);

/// Preloaded function histories for O(1) lookup during scoring.
pub struct BatchedFunctionGitHistory {
    histories: DashMap<FunctionHistoryKey, FunctionHistory>,
    /// Completed searches, including functions with no introduction in history.
    targets: HashSet<FunctionHistoryKey>,
}

/// Result of batched function git history preload.
pub struct FunctionPreloadResult {
    pub functions: BatchedFunctionGitHistory,
    pub file_history: super::batched::BatchedGitHistory,
}

impl BatchedFunctionGitHistory {
    pub fn build(
        repo: &Git2Repository,
        blame_cache: &FileBlameCache,
        targets: &[FunctionPreloadTarget],
        progress_cb: Option<ProgressCallback<'_>>,
    ) -> Result<FunctionPreloadResult> {
        time_span!("git_function_history_preload");
        let start = Instant::now();

        let by_file = group_targets_by_file(targets);
        let file_count = by_file.len();
        let file_names: HashMap<PathBuf, Vec<String>> = by_file
            .iter()
            .map(|(file, fns)| (file.clone(), fns.iter().map(|(n, _)| n.clone()).collect()))
            .collect();

        let scan = git2_provider::compute_repo_function_histories(
            repo.repo_path(),
            &file_names,
            progress_cb,
            content_revert_options(),
        )?;
        let file_history = super::batched::BatchedGitHistory::from_commit_scans(&scan.file_scans);
        let records = &scan.functions;
        let topics = topic_index(&scan);
        let content_reverts = (!scan.content_reverts.is_empty()).then_some(&scan.content_reverts);

        let histories: DashMap<FunctionHistoryKey, FunctionHistory> = DashMap::default();
        let processed_files = AtomicUsize::new(0);
        if let Some(cb) = progress_cb {
            cb(GitPreloadPhase::BlameFiles, 0, file_count);
        }

        by_file.par_iter().for_each(|(file, functions)| {
            let blame_data = blame_cache.get_or_fetch(file).ok();
            for (name, line_range) in functions {
                let Some(record) = records.get(&(file.clone(), name.clone())) else {
                    continue;
                };
                if record.introduction_oid.is_none() {
                    continue;
                }
                let (start_line, end_line) = *line_range;
                let blame_authors = blame_data
                    .as_ref()
                    .map(|data| extract_authors_for_range(data, start_line, end_line))
                    .unwrap_or_default();
                let modification_commits: Vec<CommitInfo> = record
                    .modifications
                    .iter()
                    .map(|s| CommitInfo {
                        hash: s.hash.to_string(),
                        date: Some(s.date),
                        message: s.message.clone(),
                        author: s.author_email.clone(),
                    })
                    .collect();
                let history = with_activity_context(
                    calculate_function_history_with_authors(
                        record.introduction_oid.map(|o| o.to_string()),
                        record.introduction_date,
                        record.introduction_message.as_deref(),
                        &modification_commits,
                        blame_authors,
                    ),
                    &scan,
                    file,
                );
                let history = with_topic_fixes(history, record, topics.as_ref());
                let history = with_content_reverts(history, content_reverts);
                histories.insert(
                    FunctionHistoryKey {
                        file: file.clone(),
                        name: name.clone(),
                    },
                    history,
                );
            }

            let done = processed_files.fetch_add(1, Ordering::Relaxed) + 1;
            if let Some(cb) = progress_cb
                && (done.is_multiple_of(10) || done == file_count)
            {
                cb(GitPreloadPhase::BlameFiles, done, file_count);
            }
        });

        log::info!(
            "Preloaded {} function histories from {} files in {:?}",
            histories.len(),
            file_count,
            start.elapsed()
        );

        let targets = by_file
            .iter()
            .flat_map(|(file, functions)| {
                functions.iter().map(|(name, _)| FunctionHistoryKey {
                    file: file.clone(),
                    name: name.clone(),
                })
            })
            .collect();

        Ok(FunctionPreloadResult {
            functions: Self { histories, targets },
            file_history,
        })
    }

    /// Whether the completed preload searched this target, even without a result.
    pub fn contains_target(&self, file: &Path, function_name: &str) -> bool {
        self.targets.contains(&FunctionHistoryKey {
            file: file.to_path_buf(),
            name: function_name.to_string(),
        })
    }

    pub fn get(&self, file: &Path, function_name: &str) -> Option<FunctionHistory> {
        self.histories
            .get(&FunctionHistoryKey {
                file: file.to_path_buf(),
                name: function_name.to_string(),
            })
            .map(|entry| entry.clone())
    }

    pub fn len(&self) -> usize {
        self.histories.len()
    }

    pub fn is_empty(&self) -> bool {
        self.histories.is_empty()
    }
}

/// Shares the repo-wide fix dates of the conventional-commit scopes this
/// function's commits used, and the scope-less fix dates of its file.
///
/// The date lists stay in one `Arc` per scope and per file. `summarize`
/// ignores dates outside the churn window, so a later reference time still
/// sees them. The introduction commit is already recorded by
/// [`calculate_function_history_with_authors`].
fn with_activity_context(
    mut history: FunctionHistory,
    scan: &git2_provider::RepoHistoryScan,
    file: &Path,
) -> FunctionHistory {
    let scopes: Vec<String> = history.activity.scopes().map(str::to_string).collect();
    history.activity.scope_fixes = scopes
        .into_iter()
        .filter_map(|scope| {
            let dates = Arc::clone(scan.scope_fixes.get(&scope)?);
            Some((scope, dates))
        })
        .collect();
    history.activity.file_fixes = scan
        .file_fixes
        .get(file)
        .map(Arc::clone)
        .unwrap_or_else(|| Arc::new(Vec::new()));
    history
}

/// Topic index over recent fixes, when `[llm_editability.churn.topics]` is enabled.
fn topic_index(scan: &git2_provider::RepoHistoryScan) -> Option<TopicIndex> {
    let llm = crate::config::get_config().llm_editability.as_ref()?;
    let churn = &llm.churn;
    (llm.enabled && churn.topics.enabled).then(|| {
        let since = jiff::Timestamp::now()
            - jiff::SignedDuration::from_hours(i64::from(churn.window_days) * 24);
        TopicIndex::new(&scan.file_scans, since, churn.topics.min_similarity)
    })
}

/// Content-revert detection for the active config, or `None` when the
/// consuming LLM features are off so no extra diffs are requested.
fn content_revert_options() -> Option<super::content_reverts::ContentRevertOptions> {
    let llm = crate::config::get_config().llm_editability.as_ref()?;
    (llm.enabled && llm.churn.content_reverts).then_some(
        super::content_reverts::ContentRevertOptions {
            similarity: llm.churn.content_similarity,
            since: jiff::Timestamp::now()
                - jiff::SignedDuration::from_hours(i64::from(llm.churn.window_days) * 24),
        },
    )
}

/// Marks commits that restore an earlier commit's candidate-file changes as
/// reverts of it, unless their message already names what they revert.
fn with_content_reverts(
    mut history: FunctionHistory,
    content_reverts: Option<&HashMap<String, String>>,
) -> FunctionHistory {
    let Some(reverts) = content_reverts else {
        return history;
    };
    for fact in &mut history.activity.commits {
        if let (None, Some(target)) = (&fact.reverted_hash, reverts.get(&fact.hash)) {
            fact.revert = true;
            fact.reverted_hash = Some(target.clone());
        }
    }
    history
}

fn with_topic_fixes(
    mut history: FunctionHistory,
    record: &git2_provider::FileFunctionRecord,
    topics: Option<&TopicIndex>,
) -> FunctionHistory {
    let Some(topics) = topics else {
        return history;
    };
    let intro = record
        .introduction_date
        .zip(record.introduction_message.as_deref());
    let modifications = record
        .modifications
        .iter()
        .map(|m| (m.date, m.message.as_str()));
    history.activity.topic_fixes = topics.related_fixes(intro.into_iter().chain(modifications));
    history
}

type FileTargetMap = HashMap<PathBuf, Vec<(String, (usize, usize))>>;

fn group_targets_by_file(targets: &[FunctionPreloadTarget]) -> FileTargetMap {
    let mut by_file: FileTargetMap = HashMap::new();
    for target in targets {
        if target.name.is_empty() {
            continue;
        }
        let entries = by_file.entry(target.file.clone()).or_default();
        if entries.iter().any(|(name, _)| name == &target.name) {
            continue;
        }
        entries.push((target.name.clone(), target.line_range));
    }
    by_file
}
