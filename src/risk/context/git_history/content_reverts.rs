//! Opt-in detection of reverts by file content.
//!
//! Runs only when `[llm_editability]` is enabled and
//! `[llm_editability.churn] content_reverts` is set. Diffs are limited to
//! candidate files inside the churn window, and each blob is read once.
//! A commit that adds a candidate is diffed again without a pathspec so
//! renames can be followed (`git log --follow`).

use anyhow::{Context, Result};
use git2::{Delta, DiffFindOptions, DiffOptions, Oid, Repository, Sort};
use jiff::Timestamp;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[cfg(test)]
use std::cell::Cell;

#[cfg(test)]
thread_local! {
    static DIFFS: Cell<usize> = const { Cell::new(0) };
    static BLOB_READS: Cell<usize> = const { Cell::new(0) };
}

fn note_diff() {
    #[cfg(test)]
    DIFFS.with(|count| count.set(count.get() + 1));
}

fn note_blob_read() {
    #[cfg(test)]
    BLOB_READS.with(|count| count.set(count.get() + 1));
}

/// How to look for content reverts. Callers pass `None` to skip the walk.
#[derive(Debug, Clone, Copy)]
pub struct ContentRevertOptions {
    /// Minimum normalized similarity in (0, 1]. `1.0` is equality after
    /// trimming whitespace; lower values use token Jaccard.
    pub similarity: f64,
    /// Commits older than this are not diffed.
    pub since: Timestamp,
}

/// Reverting commit → reverted commit, for candidate files in the window.
pub(super) fn detect(
    repo_path: &Path,
    candidates: &HashSet<PathBuf>,
    options: ContentRevertOptions,
) -> Result<HashMap<String, String>> {
    if candidates.is_empty() {
        return Ok(HashMap::new());
    }
    let repo = Repository::open(repo_path)?;
    let observed = collect_recent(&repo, candidates, options.since)?;
    let mut cache = HashMap::new();
    let mut lineage = Lineage::default();
    let mut prepared = Vec::new();
    for commit in observed {
        let changes = content_changes(&commit.deltas, &mut lineage, &repo, &mut cache);
        if !changes.is_empty() {
            prepared.push((commit.oid, changes));
        }
    }
    Ok(match_content_reverts(
        prepared.into_iter(),
        options.similarity,
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChangeKind {
    Add,
    Delete,
    Modify,
    Rename,
}

#[derive(Debug, Clone)]
struct ObservedDelta {
    old_path: Option<PathBuf>,
    new_path: Option<PathBuf>,
    old_oid: Oid,
    new_oid: Oid,
    kind: ChangeKind,
}

struct ObservedCommit {
    oid: Oid,
    deltas: Vec<ObservedDelta>,
}

#[derive(Clone)]
struct ContentChange {
    identity: u64,
    before: String,
    after: String,
}

struct PendingRevert {
    oid: Oid,
    inverse: Vec<ContentChange>,
}

#[derive(Default)]
struct Lineage {
    paths: HashMap<PathBuf, u64>,
    next: u64,
}

impl Lineage {
    fn adopt(&mut self, path: &Path) -> u64 {
        if let Some(&id) = self.paths.get(path) {
            return id;
        }
        self.next += 1;
        self.paths.insert(path.to_path_buf(), self.next);
        self.next
    }

    /// Keeps the file's identity across a rename so later commits at the new
    /// path still match earlier ones.
    fn rename(&mut self, old: &Path, new: &Path) -> u64 {
        let id = self.adopt(old);
        self.paths.remove(old);
        self.paths.insert(new.to_path_buf(), id);
        id
    }

    fn remove(&mut self, path: &Path) -> u64 {
        self.paths.remove(path).unwrap_or_else(|| {
            self.next += 1;
            self.next
        })
    }
}

/// Commits inside the churn window, oldest first. The walk is date order
/// (children before parents, including when timestamps tie) so a rename's old
/// path is followed the way `git log --follow` does. The first commit older
/// than the window ends the walk: date order emits the newest remaining
/// commit next, so nothing newer is left.
fn collect_recent(
    repo: &Repository,
    candidates: &HashSet<PathBuf>,
    since: Timestamp,
) -> Result<Vec<ObservedCommit>> {
    let mut revwalk = repo.revwalk()?;
    revwalk.push_head()?;
    revwalk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
    let mut followed = candidates.clone();
    let mut commits = Vec::new();
    for oid in revwalk {
        let oid = oid?;
        let commit = repo.find_commit(oid)?;
        if commit_date(&commit) < since {
            break;
        }
        let deltas = diff_deltas(repo, &commit, &followed)?;
        followed.extend(rename_sources(&deltas, &followed));
        if !deltas.is_empty() {
            commits.push(ObservedCommit { oid, deltas });
        }
    }
    commits.reverse();
    Ok(commits)
}

fn rename_sources(deltas: &[ObservedDelta], followed: &HashSet<PathBuf>) -> Vec<PathBuf> {
    deltas
        .iter()
        .filter(|delta| delta.kind == ChangeKind::Rename)
        .filter(|delta| {
            delta
                .new_path
                .as_ref()
                .is_some_and(|path| followed.contains(path))
        })
        .filter_map(|delta| delta.old_path.clone())
        .collect()
}

/// Pathspec diff of `paths`. An add is resolved against a second, unfiltered
/// diff so a rename still has its old path (`diff.renames`, ignoring config).
fn diff_deltas(
    repo: &Repository,
    commit: &git2::Commit<'_>,
    paths: &HashSet<PathBuf>,
) -> Result<Vec<ObservedDelta>> {
    let mut deltas = tree_diff(repo, commit, Some(paths))?;
    if deltas.iter().any(|delta| delta.kind == ChangeKind::Add) {
        let renames: HashMap<PathBuf, ObservedDelta> = tree_diff(repo, commit, None)?
            .into_iter()
            .filter(|delta| delta.kind == ChangeKind::Rename)
            .filter_map(|delta| Some((delta.new_path.clone()?, delta)))
            .collect();
        for delta in &mut deltas {
            let ChangeKind::Add = delta.kind else {
                continue;
            };
            let Some(path) = delta.new_path.clone() else {
                continue;
            };
            if let Some(rename) = renames.get(&path) {
                *delta = rename.clone();
            }
        }
    }
    Ok(deltas
        .into_iter()
        .filter(|delta| touches(delta, paths))
        .collect())
}

fn tree_diff(
    repo: &Repository,
    commit: &git2::Commit<'_>,
    paths: Option<&HashSet<PathBuf>>,
) -> Result<Vec<ObservedDelta>> {
    note_diff();
    let parent = commit.parents().next();
    let parent_tree = parent.as_ref().and_then(|parent| parent.tree().ok());
    let tree = commit.tree()?;
    let mut opts = DiffOptions::new();
    if let Some(paths) = paths {
        for path in paths {
            opts.pathspec(path.to_string_lossy().as_ref())
                .context("Invalid Git diff path")?;
        }
    }
    let mut diff =
        repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), paths.map(|_| &mut opts))?;
    let mut find = DiffFindOptions::new();
    find.renames(true);
    diff.find_similar(Some(&mut find))?;
    Ok(diff.deltas().filter_map(observed_delta).collect())
}

fn touches(delta: &ObservedDelta, followed: &HashSet<PathBuf>) -> bool {
    let hit = |path: &Option<PathBuf>| path.as_ref().is_some_and(|path| followed.contains(path));
    hit(&delta.new_path) || hit(&delta.old_path)
}

fn observed_delta(delta: git2::DiffDelta<'_>) -> Option<ObservedDelta> {
    let kind = match delta.status() {
        Delta::Added => ChangeKind::Add,
        Delta::Deleted => ChangeKind::Delete,
        Delta::Modified | Delta::Typechange => ChangeKind::Modify,
        Delta::Renamed => ChangeKind::Rename,
        _ => return None,
    };
    Some(ObservedDelta {
        old_path: delta.old_file().path().map(Path::to_path_buf),
        new_path: delta.new_file().path().map(Path::to_path_buf),
        old_oid: delta.old_file().id(),
        new_oid: delta.new_file().id(),
        kind,
    })
}

fn content_changes(
    deltas: &[ObservedDelta],
    lineage: &mut Lineage,
    repo: &Repository,
    cache: &mut HashMap<Oid, String>,
) -> Vec<ContentChange> {
    let mut ordered: Vec<&ObservedDelta> = deltas.iter().collect();
    ordered.sort_by_key(|delta| match delta.kind {
        ChangeKind::Rename => 0,
        ChangeKind::Delete => 1,
        ChangeKind::Modify => 2,
        ChangeKind::Add => 3,
    });
    ordered
        .into_iter()
        .filter_map(|delta| change_for(delta, lineage, repo, cache))
        .collect()
}

fn change_for(
    delta: &ObservedDelta,
    lineage: &mut Lineage,
    repo: &Repository,
    cache: &mut HashMap<Oid, String>,
) -> Option<ContentChange> {
    let identity = match delta.kind {
        ChangeKind::Rename => {
            lineage.rename(delta.old_path.as_deref()?, delta.new_path.as_deref()?)
        }
        ChangeKind::Delete => lineage.remove(delta.old_path.as_deref()?),
        ChangeKind::Add | ChangeKind::Modify => {
            lineage.adopt(delta.new_path.as_deref().or(delta.old_path.as_deref())?)
        }
    };
    if delta.old_oid == delta.new_oid {
        return None;
    }
    let before = blob_text(repo, cache, delta.old_oid);
    let after = blob_text(repo, cache, delta.new_oid);
    (before != after).then_some(ContentChange {
        identity,
        before,
        after,
    })
}

fn blob_text(repo: &Repository, cache: &mut HashMap<Oid, String>, oid: Oid) -> String {
    if oid.is_zero() {
        return String::new();
    }
    if let Some(text) = cache.get(&oid) {
        return text.clone();
    }
    note_blob_read();
    let text = repo
        .find_blob(oid)
        .ok()
        .map(|blob| match std::str::from_utf8(blob.content()) {
            Ok(text) => normalize_blob(text),
            Err(_) => format!("blob:{oid}"),
        })
        .unwrap_or_default();
    cache.insert(oid, text.clone());
    text
}

/// Trimmed, blank-line-free text so a trailing-whitespace re-apply still
/// matches at similarity `1.0`.
fn normalize_blob(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn commit_date(commit: &git2::Commit<'_>) -> Timestamp {
    Timestamp::from_second(commit.time().seconds()).unwrap_or_else(|_| Timestamp::now())
}

/// Pairs each commit with the latest earlier commit whose candidate-file
/// changes it inverts. `similarity` of `1.0` requires normalized equality.
fn match_content_reverts(
    commits: impl Iterator<Item = (Oid, Vec<ContentChange>)>,
    similarity: f64,
) -> HashMap<String, String> {
    let mut pending: Vec<PendingRevert> = Vec::new();
    let mut reverts = HashMap::new();
    for (oid, changes) in commits.filter(|(_, changes)| !changes.is_empty()) {
        if let Some(index) = pending
            .iter()
            .rposition(|earlier| changes_match(&changes, &earlier.inverse, similarity))
        {
            let target = pending.remove(index);
            reverts.insert(oid.to_string(), target.oid.to_string());
        }
        pending.push(PendingRevert {
            oid,
            inverse: invert(&changes),
        });
    }
    reverts
}

fn invert(changes: &[ContentChange]) -> Vec<ContentChange> {
    changes
        .iter()
        .map(|change| ContentChange {
            identity: change.identity,
            before: change.after.clone(),
            after: change.before.clone(),
        })
        .collect()
}

fn changes_match(left: &[ContentChange], right: &[ContentChange], similarity: f64) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut used = vec![false; right.len()];
    left.iter().all(|change| {
        let Some(index) = right.iter().enumerate().position(|(index, candidate)| {
            !used[index]
                && change.identity == candidate.identity
                && texts_similar(&change.before, &candidate.before, similarity)
                && texts_similar(&change.after, &candidate.after, similarity)
        }) else {
            return false;
        };
        used[index] = true;
        true
    })
}

fn texts_similar(left: &str, right: &str, threshold: f64) -> bool {
    if left == right {
        return true;
    }
    if threshold >= 1.0 {
        return false;
    }
    crate::debt::duplication::calculate_similarity(left, right) >= threshold
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn reset_counts() {
        DIFFS.with(|count| count.set(0));
        BLOB_READS.with(|count| count.set(0));
    }

    fn diff_count() -> usize {
        DIFFS.with(|count| count.get())
    }

    fn blob_reads() -> usize {
        BLOB_READS.with(|count| count.get())
    }

    fn options(similarity: f64, days: i64) -> ContentRevertOptions {
        ContentRevertOptions {
            similarity,
            since: Timestamp::now() - jiff::SignedDuration::from_hours(days * 24),
        }
    }

    fn git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().to_path_buf();
        git(&path, &["init"]);
        git(&path, &["config", "user.email", "test@example.com"]);
        git(&path, &["config", "user.name", "Test User"]);
        git(&path, &["config", "diff.renames", "false"]);
        git(&path, &["config", "commit.gpgsign", "false"]);
        (temp, path)
    }

    fn head(repo: &Path) -> String {
        let git = Repository::open(repo).unwrap();
        git.head()
            .unwrap()
            .peel_to_commit()
            .unwrap()
            .id()
            .to_string()
    }

    fn commit(repo: &Path, file: &str, content: &str, message: &str) -> String {
        std::fs::write(repo.join(file), content).unwrap();
        git(repo, &["add", file]);
        git(repo, &["commit", "-m", message]);
        head(repo)
    }

    fn commit_at(repo: &Path, file: &str, content: &str, message: &str, date: &str) -> String {
        std::fs::write(repo.join(file), content).unwrap();
        git(repo, &["add", file]);
        let output = Command::new("git")
            .args(["commit", "-m", message])
            .current_dir(repo)
            .env("GIT_AUTHOR_DATE", date)
            .env("GIT_COMMITTER_DATE", date)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        head(repo)
    }

    fn candidates(file: &str) -> HashSet<PathBuf> {
        HashSet::from([PathBuf::from(file)])
    }

    fn body(version: &str) -> String {
        format!(
            "pub fn work(value: i32) -> i32 {{\n    let label = \"work {version}\";\n    label.len() + value\n}}\n"
        )
    }

    fn with_trailing_space(text: &str) -> String {
        let mut lines: Vec<String> = text
            .lines()
            .map(|line| {
                if line.contains("label") {
                    format!("{line}   ")
                } else {
                    line.to_string()
                }
            })
            .collect();
        lines.push(String::new());
        lines.join("\n")
    }

    #[test]
    fn normalization_ignores_trailing_whitespace_and_blank_lines() {
        assert_eq!(
            normalize_blob("pub fn work() {\n    let label = \"work one\";   \n\n}\n"),
            normalize_blob("pub fn work() {\n    let label = \"work one\";\n}\n")
        );
    }

    #[test]
    fn pairs_only_full_inverses_and_respects_similarity() {
        let oid = |n: u8| Oid::from_bytes(&[n; 20]).unwrap();
        let change = |id, before: &str, after: &str| ContentChange {
            identity: id,
            before: before.into(),
            after: after.into(),
        };
        let edit = vec![
            change(1, "alpha one", "alpha two"),
            change(2, "beta one", "beta two"),
        ];
        let partial = vec![change(1, "alpha two", "alpha one")];
        let revert = vec![
            change(1, "alpha two", "alpha one"),
            change(2, "beta two", "beta one"),
        ];
        // Tokens {alpha, one} vs {alpha, one, trailing}: Jaccard 2/3.
        let almost = vec![
            change(1, "alpha two", "alpha one trailing"),
            change(2, "beta two", "beta one"),
        ];
        let commits = [
            (oid(10), edit.clone()),
            (oid(11), partial),
            (oid(12), revert),
            (oid(13), edit),
            (oid(14), almost),
        ];
        let pair = |a: u8, b: u8| (oid(a).to_string(), oid(b).to_string());
        let strict = match_content_reverts(commits.clone().into_iter(), 0.8);
        assert_eq!(
            strict,
            HashMap::from([pair(12, 10), pair(13, 12)]),
            "a partial undo and a low-similarity restore are not reverts"
        );
        let loose = match_content_reverts(commits.into_iter(), 0.6);
        assert_eq!(
            loose.get(&oid(14).to_string()).map(String::as_str),
            Some(oid(13).to_string()).as_deref(),
            "the near restore reverts the re-apply once similarity allows it"
        );
    }

    #[test]
    fn content_reverts_disabled_requests_no_diffs() {
        reset_counts();
        let (_temp, path) = init();
        commit(&path, "test.rs", &body("one"), "add work");
        commit(&path, "test.rs", &body("two"), "edit work");
        let targets =
            crate::collections::map_from([(PathBuf::from("test.rs"), vec!["work".to_string()])]);
        let scan = super::super::git2_provider::compute_repo_function_histories(
            &path, &targets, None, None,
        )
        .unwrap();
        assert!(scan.content_reverts.is_empty());
        assert_eq!(diff_count(), 0);
        assert_eq!(blob_reads(), 0);
    }

    #[test]
    fn exact_restore_reverts_the_edit() {
        reset_counts();
        let (_temp, path) = init();
        commit(&path, "work.rs", &body("one"), "add work");
        let edit = commit(&path, "work.rs", &body("two"), "edit work");
        let restore = commit(&path, "work.rs", &body("one"), "restore previous handling");
        let reverts = detect(&path, &candidates("work.rs"), options(1.0, 14)).unwrap();
        assert_eq!(
            reverts.get(&restore).map(String::as_str),
            Some(edit.as_str())
        );
        assert!(diff_count() > 0);
    }

    #[test]
    fn trailing_whitespace_still_counts_as_a_revert_and_a_reapply() {
        reset_counts();
        let (_temp, path) = init();
        commit(&path, "work.rs", &body("one"), "add work");
        let edit = commit(&path, "work.rs", &body("two"), "edit work");
        let restore = commit(
            &path,
            "work.rs",
            &with_trailing_space(&body("one")),
            "restore previous handling",
        );
        let reapply = commit(
            &path,
            "work.rs",
            &with_trailing_space(&body("two")),
            "apply the edit again",
        );
        let reverts = detect(&path, &candidates("work.rs"), options(1.0, 14)).unwrap();
        assert_eq!(
            reverts.get(&restore).map(String::as_str),
            Some(edit.as_str()),
            "a whitespace-only difference from the old blob is still a revert"
        );
        assert_eq!(
            reverts.get(&reapply).map(String::as_str),
            Some(restore.as_str()),
            "re-applying the edit with trailing whitespace reverts the revert"
        );
    }

    #[test]
    fn rename_inside_the_window_keeps_file_identity() {
        reset_counts();
        let (_temp, path) = init();
        commit(&path, "a.rs", &body("one"), "add work");
        let edit = commit(&path, "a.rs", &body("two"), "edit work");
        git(&path, &["mv", "a.rs", "b.rs"]);
        git(&path, &["commit", "-m", "rename work"]);
        let restore = commit(&path, "b.rs", &body("one"), "restore previous handling");
        // Only the current path is a candidate; history has to follow the rename.
        let reverts = detect(&path, &candidates("b.rs"), options(1.0, 14)).unwrap();
        assert_eq!(
            reverts.get(&restore).map(String::as_str),
            Some(edit.as_str()),
            "{reverts:?}"
        );
    }

    #[test]
    fn similarity_threshold_accepts_a_near_restore() {
        // 9 shared tokens, 2 unique: Jaccard 9/11 ≈ 0.818.
        let base = "alpha beta gamma delta epsilon zeta eta theta iota kappa\n";
        let near = "alpha beta gamma delta epsilon zeta eta theta iota lambda\n";
        let edited = "completely different tokens omega sigma tau upsilon phi\n";
        let (_temp, path) = init();
        commit(&path, "work.rs", base, "add work");
        let edit = commit(&path, "work.rs", edited, "edit work");
        let restore = commit(&path, "work.rs", near, "mostly restore work");
        let loose = detect(&path, &candidates("work.rs"), options(0.8, 14)).unwrap();
        assert_eq!(loose.get(&restore).map(String::as_str), Some(edit.as_str()));
        let strict = detect(&path, &candidates("work.rs"), options(0.9, 14)).unwrap();
        assert!(strict.is_empty(), "{strict:?}");
    }

    #[test]
    fn history_outside_the_churn_window_is_not_walked() {
        reset_counts();
        let (_temp, path) = init();
        commit_at(
            &path,
            "work.rs",
            &body("one"),
            "add work",
            "2020-01-01T00:00:00Z",
        );
        commit_at(
            &path,
            "work.rs",
            &body("two"),
            "edit work",
            "2020-01-02T00:00:00Z",
        );
        commit(&path, "work.rs", &body("one"), "restore previous handling");
        let reverts = detect(&path, &candidates("work.rs"), options(1.0, 14)).unwrap();
        assert!(
            reverts.is_empty(),
            "the edit is outside the window: {reverts:?}"
        );
        assert_eq!(
            diff_count(),
            1,
            "only the in-window commit is diffed, got {}",
            diff_count()
        );
    }

    #[test]
    fn each_blob_is_read_once_and_other_files_are_ignored() {
        reset_counts();
        let (_temp, path) = init();
        commit(&path, "other.rs", "other version one\n", "add other");
        commit(&path, "other.rs", "other version two\n", "edit other");
        commit(&path, "work.rs", &body("one"), "add work");
        commit(&path, "work.rs", &body("two"), "edit work");
        let restore = commit(&path, "work.rs", &body("one"), "restore work");
        let reverts = detect(&path, &candidates("work.rs"), options(1.0, 14)).unwrap();
        assert_eq!(reverts.len(), 1, "{reverts:?}");
        assert!(reverts.contains_key(&restore));
        assert_eq!(
            blob_reads(),
            2,
            "work has two blobs; other.rs must not be read"
        );
    }
}
