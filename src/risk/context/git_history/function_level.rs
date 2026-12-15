//! Function-level git history analysis
//!
//! This module provides accurate git history analysis for individual functions,
//! rather than attributing file-level history to all functions in a file.
//!
//! # Problem Solved
//!
//! File-level analysis incorrectly attributes bug density to functions that were
//! never modified. For example:
//! - File has 8 commits, 3 bug fixes (37.5% bug density)
//! - Function `get_exclusions` was created once, never modified
//! - File-level: `get_exclusions` gets 37.5% bug density (INCORRECT)
//! - Function-level: `get_exclusions` gets 0% bug density (CORRECT)
//!
//! # Architecture
//!
//! Following the Stillwater philosophy of "pure core, imperative shell":
//! - Uses git2 library for reliable git operations
//! - Pure functions for metrics calculation (easily testable)
//! - I/O isolated to git2 wrapper calls

use super::activity::{CommitActivity, commit_fact};
use super::batched::is_bug_fix;
use super::blame_cache::FileBlameCache;
use super::git2_provider::{CommitStats, Git2Repository};
#[cfg(test)]
use anyhow::Context as _;
use anyhow::Result;
use foldhash::HashSet;
#[cfg(test)]
use foldhash::HashSetExt;
use jiff::Timestamp;
use regex::Regex;
use std::path::Path;
#[cfg(test)]
use std::process::Command;

/// Information about a single commit from git log
#[derive(Debug, Clone, Default)]
pub struct CommitInfo {
    #[allow(dead_code)]
    pub hash: String,
    pub date: Option<Timestamp>,
    pub message: String,
    #[allow(dead_code)]
    pub author: String,
}

/// History data for a specific function
#[derive(Debug, Clone, Default)]
pub struct FunctionHistory {
    /// Commit hash where function was introduced
    #[allow(dead_code)]
    pub introduction_commit: Option<String>,
    /// Total commits that modified this function after introduction
    pub total_commits: usize,
    /// Bug fix commits that modified this function
    pub bug_fix_count: usize,
    /// Authors who modified this function
    pub authors: HashSet<String>,
    /// When function was last modified
    #[allow(dead_code)]
    pub last_modified: Option<Timestamp>,
    /// When function was introduced
    pub introduced: Option<Timestamp>,
    /// Compact commit facts for recent-churn analysis.
    pub activity: CommitActivity,
}

impl FunctionHistory {
    /// Calculate this function's fix-labelled modification commit ratio.
    ///
    /// Pure function: returns 0.0 if function was never modified after introduction
    pub fn bug_density(&self) -> f64 {
        if self.total_commits == 0 {
            return 0.0; // No observed modifications; this does not establish absence of defects.
        }
        self.bug_fix_count as f64 / self.total_commits as f64
    }

    /// Calculate change frequency (modifications per month)
    ///
    /// Pure function: returns 0.0 if function was never modified
    pub fn change_frequency(&self, now: Timestamp) -> f64 {
        let age_days = self.age_days(now);
        if age_days == 0 || self.total_commits == 0 {
            return 0.0;
        }
        (self.total_commits as f64 / age_days as f64) * 30.0
    }

    /// Calculate function age in days since introduction
    pub fn age_days(&self, now: Timestamp) -> u32 {
        self.introduced
            .map(|d| super::elapsed_days(d, now))
            .unwrap_or(0)
    }

    /// Total commits including the introduction commit.
    ///
    /// For display purposes - shows the true number of commits touching this function.
    /// Use `total_commits` for churn calculations (modifications after introduction).
    pub fn total_commits_including_introduction(&self) -> usize {
        if self.introduction_commit.is_some() {
            self.total_commits + 1
        } else {
            self.total_commits
        }
    }
}

// =============================================================================
// Pure Functions (Testable Without Git)
// =============================================================================

/// Parse git log output to find introduction commit
///
/// Pure function - parses string input, returns `Option<String>`
///
/// # Arguments
/// * `git_output` - Output from `git log -S "fn function_name" --format="%H" --reverse`
///
/// # Returns
/// * The first (oldest) commit hash, or None if output is empty
#[cfg(test)]
pub fn parse_introduction_commit(git_output: &str) -> Option<String> {
    git_output
        .lines()
        .next()
        .map(|s| s.trim())
        .filter(|line| !line.is_empty())
        .map(|s| s.to_string())
}

/// Parse git log output to extract commit information
///
/// Pure function - parses formatted git log output
///
/// # Arguments
/// * `git_output` - Output from `git log --format=":::%H:::%cI:::%s:::%ae"`
///
/// # Returns
/// * Vector of parsed commits
#[cfg(test)]
pub fn parse_modification_commits(git_output: &str) -> Vec<CommitInfo> {
    git_output
        .lines()
        .filter(|line| line.starts_with(":::"))
        .filter_map(parse_commit_line)
        .collect()
}

/// Parse a single commit line from formatted output
///
/// Pure function - parses ":::%H:::%cI:::%s:::%ae" format
#[cfg(test)]
fn parse_commit_line(line: &str) -> Option<CommitInfo> {
    let parts: Vec<&str> = line.split(":::").collect();
    if parts.len() < 5 {
        return None;
    }
    let date = parts[2].parse().ok();
    Some(CommitInfo {
        hash: parts[1].to_string(),
        date,
        message: parts[3].to_string(),
        author: parts[4].to_string(),
    })
}

/// Filter commits to only bug fixes
///
/// Pure function - uses existing is_bug_fix() logic
pub fn filter_bug_fix_commits(commits: &[CommitInfo]) -> Vec<&CommitInfo> {
    commits.iter().filter(|c| is_bug_fix(&c.message)).collect()
}

// =============================================================================
// I/O Wrapper Functions (Imperative Shell)
// =============================================================================

/// Pickaxe search pattern for function introduction (`git log -S`).
pub fn introduction_search_pattern(function_name: &str) -> String {
    let function_name = source_function_name(function_name);
    format!("fn {function_name}")
}

/// Graph qualification is not part of a Rust function's declaration text.
fn source_function_name(function_name: &str) -> &str {
    function_name.rsplit("::").next().unwrap_or(function_name)
}

/// Regex for modification search (`git log -G`), matching CLI behavior.
pub fn modification_search_regex(function_name: &str) -> Result<Regex> {
    let function_name = source_function_name(function_name);
    Regex::new(function_name)
        .or_else(|_| Regex::new(&regex::escape(function_name)))
        .map_err(|e| anyhow::anyhow!("invalid modification regex for '{function_name}': {e}"))
}

/// Get function history using git2 (equivalent to subprocess pickaxe search).
///
/// The introduction commit is included in `activity`. Repo-wide
/// `scope_fixes` and `file_fixes` are attached only by the batched scan,
/// so fix-burst counts stay zero on this fallback.
pub fn get_function_history_git2(
    repo: &Git2Repository,
    file_path: &Path,
    function_name: &str,
    line_range: (usize, usize),
    blame_cache: &FileBlameCache,
) -> Result<FunctionHistory> {
    let intro_pattern = introduction_search_pattern(function_name);
    let (intro_oid, intro_date) = match repo.find_introduction(file_path, &intro_pattern)? {
        Some(pair) => pair,
        None => {
            return Err(anyhow::anyhow!(
                "Function '{}' not found in git history for {}",
                function_name,
                file_path.display()
            ));
        }
    };

    let mod_regex = modification_search_regex(function_name)?;
    let modification_stats =
        repo.find_modifications_with_regex(file_path, &mod_regex, intro_oid)?;

    let modification_commits = commit_stats_to_commit_info(&modification_stats);
    let (start, end) = line_range;
    let blame_authors = blame_cache.get_authors(file_path, start, end)?;
    let intro_message = repo.commit_message(intro_oid)?;

    Ok(calculate_function_history_with_authors(
        Some(intro_oid.to_string()),
        Some(intro_date),
        Some(&intro_message),
        &modification_commits,
        blame_authors,
    ))
}

fn commit_stats_to_commit_info(stats: &[CommitStats]) -> Vec<CommitInfo> {
    stats
        .iter()
        .map(|s| CommitInfo {
            hash: s.hash.to_string(),
            date: Some(s.date),
            message: s.message.clone(),
            author: s.author_email.clone(),
        })
        .collect()
}

/// Get function history using subprocess calls (reference implementation for tests).
///
/// Uses git's -S (pickaxe) and -G (regex) flags for accurate
/// function-level modification tracking.
#[cfg(test)]
pub(crate) fn get_function_history_subprocess(
    repo_root: &Path,
    file_path: &Path,
    function_name: &str,
    line_range: (usize, usize),
    blame_cache: &FileBlameCache,
    _now: Timestamp,
) -> Result<FunctionHistory> {
    // I/O: Find introduction commit
    let intro_output = run_git_log_introduction(repo_root, file_path, function_name)?;
    let intro_commit = parse_introduction_commit(&intro_output);

    // If no introduction found, function doesn't exist in git history
    // Return an error to trigger fallback to file-level analysis
    let Some(ref intro) = intro_commit else {
        return Err(anyhow::anyhow!(
            "Function '{}' not found in git history for {}",
            function_name,
            file_path.display()
        ));
    };

    // I/O: Get introduction date
    let intro_date = get_commit_date(repo_root, intro)?;

    // I/O: Find modifications after introduction
    let mods_output = run_git_log_modifications(repo_root, file_path, function_name, intro)?;
    let modification_commits = parse_modification_commits(&mods_output);

    // Use cached blame lookup (1 git call per file instead of N per function)
    let (start, end) = line_range;
    let blame_authors = blame_cache.get_authors(file_path, start, end)?;
    let intro_message = get_commit_message(repo_root, intro)?;

    // Pure: Calculate history from parsed data
    Ok(calculate_function_history_with_authors(
        intro_commit,
        intro_date,
        intro_message.as_deref(),
        &modification_commits,
        blame_authors,
    ))
}

/// Calculate function history from parsed commits with explicit authors.
///
/// Pure function. When the introduction hash, date and message are all
/// present, that commit is the first activity fact, on both the batched
/// scan and the per-function fallback.
pub fn calculate_function_history_with_authors(
    introduction_commit: Option<String>,
    introduction_date: Option<Timestamp>,
    introduction_message: Option<&str>,
    modification_commits: &[CommitInfo],
    authors: HashSet<String>,
) -> FunctionHistory {
    let bug_fixes = filter_bug_fix_commits(modification_commits);
    let mut commits = Vec::new();
    if let (Some(hash), Some(date), Some(message)) = (
        introduction_commit.as_deref(),
        introduction_date,
        introduction_message,
    ) {
        commits.push(commit_fact(hash, date, message));
    }
    commits.extend(
        modification_commits
            .iter()
            .filter_map(|c| Some(commit_fact(&c.hash, c.date?, &c.message))),
    );

    FunctionHistory {
        introduction_commit,
        total_commits: modification_commits.len(),
        bug_fix_count: bug_fixes.len(),
        authors,
        last_modified: modification_commits.iter().filter_map(|c| c.date).max(),
        introduced: introduction_date,
        activity: CommitActivity {
            commits,
            ..Default::default()
        },
    }
}

/// Run git log -S to find function introduction (I/O)
///
/// Uses pickaxe search to find commits that added the function signature.
#[cfg(test)]
fn run_git_log_introduction(
    repo_root: &Path,
    file_path: &Path,
    function_name: &str,
) -> Result<String> {
    // Search for function definition (fn function_name)
    let search_pattern = introduction_search_pattern(function_name);
    let output = Command::new("git")
        .args([
            "log",
            "-S",
            &search_pattern,
            "--format=%H",
            "--reverse",
            "--",
            &file_path.to_string_lossy(),
        ])
        .current_dir(repo_root)
        .output()
        .context("Failed to run git log -S for function introduction")?;

    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Run git log to find modifications after introduction (I/O)
///
/// Uses `-G` (regex-based diff search) to find commits that modified
/// lines containing the function name. This is more inclusive than `-S`
/// (pickaxe) which only finds additions/deletions of the exact string count.
#[cfg(test)]
fn run_git_log_modifications(
    repo_root: &Path,
    file_path: &Path,
    function_name: &str,
    intro_commit: &str,
) -> Result<String> {
    let range = format!("{intro_commit}..HEAD");
    let pattern = modification_search_regex(function_name)?;
    // Use -G to find commits where the diff matches the function name pattern
    // This catches any modification to lines containing the function
    let output = Command::new("git")
        .args([
            "log",
            &range,
            "-G",
            pattern.as_str(),
            "--format=:::%H:::%cI:::%s:::%ae",
            "--",
            &file_path.to_string_lossy(),
        ])
        .current_dir(repo_root)
        .output()
        .context("Failed to run git log range for function modifications")?;

    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Get the date of a specific commit (I/O)
#[cfg(test)]
fn get_commit_date(repo_root: &Path, commit_hash: &str) -> Result<Option<Timestamp>> {
    let output = Command::new("git")
        .args(["log", "-1", "--format=%cI", commit_hash])
        .current_dir(repo_root)
        .output()
        .context("Failed to get commit date")?;

    if output.status.success() {
        let date_str = String::from_utf8_lossy(&output.stdout);
        let date_str = date_str.trim();
        if !date_str.is_empty() {
            return Ok(date_str.parse().ok());
        }
    }

    Ok(None)
}

/// Full message of one commit, without the trailing newline git appends.
#[cfg(test)]
fn get_commit_message(repo_root: &Path, commit_hash: &str) -> Result<Option<String>> {
    let output = Command::new("git")
        .args(["log", "-1", "--format=%B", commit_hash])
        .current_dir(repo_root)
        .output()
        .context("Failed to get commit message")?;

    if output.status.success() {
        let message = String::from_utf8_lossy(&output.stdout);
        return Ok(Some(message.trim_end_matches(['\n', '\r']).to_string()));
    }
    Ok(None)
}

// Note: get_blame_authors and parse_blame_authors have been replaced by
// FileBlameCache in blame_cache.rs, which provides batched blame lookups
// for better performance (1 git call per file instead of N per function).

#[cfg(test)]
mod tests {
    use super::*;

    // =========================================================================
    // Pure Function Tests (No Git Required)
    // =========================================================================

    #[test]
    fn qualified_function_patterns_use_source_declaration_names() {
        for name in ["run", "Worker::run", "inner::Worker<T>::run", "tests::run"] {
            assert_eq!(introduction_search_pattern(name), "fn run");
            assert!(
                modification_search_regex(name)
                    .unwrap()
                    .is_match("fn run() {}")
            );
        }
    }

    #[test]
    fn test_parse_introduction_commit_found() {
        let output = "abc123def456\n";
        let result = parse_introduction_commit(output);
        assert_eq!(result, Some("abc123def456".to_string()));
    }

    #[test]
    fn test_parse_introduction_commit_multiple_lines() {
        // First line is oldest (due to --reverse flag)
        let output = "abc123def456\nxyz789xyz789\n";
        let result = parse_introduction_commit(output);
        assert_eq!(result, Some("abc123def456".to_string()));
    }

    #[test]
    fn test_parse_introduction_commit_empty() {
        let output = "";
        let result = parse_introduction_commit(output);
        assert_eq!(result, None);
    }

    #[test]
    fn test_parse_introduction_commit_whitespace_only() {
        let output = "   \n\n";
        let result = parse_introduction_commit(output);
        assert_eq!(result, None);
    }

    #[test]
    fn test_parse_modification_commits_multiple() {
        let output = r#":::abc123:::2025-01-01T10:00:00Z:::fix: bug:::author1@example.com
:::def456:::2025-01-02T10:00:00Z:::feat: feature:::author2@example.com"#;

        let commits = parse_modification_commits(output);
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0].hash, "abc123");
        assert_eq!(commits[0].message, "fix: bug");
        assert_eq!(commits[0].author, "author1@example.com");
        assert_eq!(commits[1].hash, "def456");
        assert_eq!(commits[1].message, "feat: feature");
        assert_eq!(commits[1].author, "author2@example.com");
    }

    #[test]
    fn test_parse_modification_commits_empty() {
        let output = "";
        let commits = parse_modification_commits(output);
        assert!(commits.is_empty());
    }

    #[test]
    fn test_parse_modification_commits_invalid_lines() {
        let output = r#"some garbage
:::abc123:::2025-01-01T10:00:00Z:::fix: bug:::author@example.com
more garbage"#;

        let commits = parse_modification_commits(output);
        assert_eq!(commits.len(), 1);
        assert_eq!(commits[0].hash, "abc123");
    }

    #[test]
    fn test_parse_modification_commits_missing_fields() {
        // Line with insufficient fields should be skipped
        let output = ":::abc123:::2025-01-01T10:00:00Z:::fix: bug";
        let commits = parse_modification_commits(output);
        assert!(commits.is_empty());
    }

    #[test]
    fn test_filter_bug_fix_commits() {
        let commits = vec![
            CommitInfo {
                message: "fix: bug".to_string(),
                ..Default::default()
            },
            CommitInfo {
                message: "feat: feature".to_string(),
                ..Default::default()
            },
            CommitInfo {
                message: "hotfix: urgent".to_string(),
                ..Default::default()
            },
            CommitInfo {
                message: "chore: cleanup".to_string(),
                ..Default::default()
            },
        ];

        let bug_fixes = filter_bug_fix_commits(&commits);
        assert_eq!(bug_fixes.len(), 2);
        assert_eq!(bug_fixes[0].message, "fix: bug");
        assert_eq!(bug_fixes[1].message, "hotfix: urgent");
    }

    #[test]
    fn age_counts_complete_days_across_offsets_and_clamps_future_commits() {
        let history = FunctionHistory {
            introduced: Some("2026-12-29T12:00:00-06:00".parse().unwrap()),
            ..Default::default()
        };
        for (now, days) in [
            ("2026-12-28T18:00:00Z", 0),
            ("2026-12-30T17:59:59.999Z", 0),
            ("2026-12-30T18:00:00Z", 1),
        ] {
            assert_eq!(history.age_days(now.parse().unwrap()), days);
        }
    }

    #[test]
    fn test_function_history_never_modified() {
        let now = Timestamp::now();
        let history = FunctionHistory {
            total_commits: 0,
            bug_fix_count: 0,
            introduced: Some(now - jiff::SignedDuration::from_hours(24 * 30)),
            ..Default::default()
        };

        assert_eq!(history.bug_density(), 0.0);
        assert_eq!(history.change_frequency(now), 0.0);
    }

    #[test]
    fn test_function_history_with_modifications() {
        let now = Timestamp::now();
        let introduced = now - jiff::SignedDuration::from_hours(24 * 30);
        let history = FunctionHistory {
            introduction_commit: Some("abc123".to_string()),
            total_commits: 4,
            bug_fix_count: 1,
            introduced: Some(introduced),
            ..Default::default()
        };

        assert_eq!(history.bug_density(), 0.25);
        // ~4 commits in 30 days = ~4 commits/month
        let freq = history.change_frequency(now);
        assert!(freq > 3.5 && freq < 4.5, "Expected ~4.0, got {freq}");
    }

    #[test]
    fn test_function_history_all_bug_fixes() {
        let now = Timestamp::now();
        let history = FunctionHistory {
            total_commits: 5,
            bug_fix_count: 5,
            introduced: Some(now - jiff::SignedDuration::from_hours(24 * 10)),
            ..Default::default()
        };

        assert_eq!(history.bug_density(), 1.0);
    }

    #[test]
    fn test_function_history_age_days() {
        let now = Timestamp::now();
        let ten_days_ago = now - jiff::SignedDuration::from_hours(24 * 10);
        let history = FunctionHistory {
            introduced: Some(ten_days_ago),
            ..Default::default()
        };

        let age = history.age_days(now);
        // Allow some tolerance for timing
        assert!((9..=11).contains(&age), "Expected ~10 days, got {age}");
    }

    // Note: porcelain blame parsing tests live in blame_cache.rs.

    #[test]
    fn test_calculate_function_history_with_authors() {
        let introduced = Timestamp::now() - jiff::SignedDuration::from_hours(24 * 60);
        let commits = vec![
            CommitInfo {
                hash: "abc123".to_string(),
                date: Some(introduced + jiff::SignedDuration::from_hours(24 * 10)),
                message: "fix: first bug".to_string(),
                author: "dev1@example.com".to_string(),
            },
            CommitInfo {
                hash: "def456".to_string(),
                date: Some(introduced + jiff::SignedDuration::from_hours(24 * 20)),
                message: "feat: add feature".to_string(),
                author: "dev2@example.com".to_string(),
            },
            CommitInfo {
                hash: "ghi789".to_string(),
                date: Some(introduced + jiff::SignedDuration::from_hours(24 * 30)),
                message: "fix: second bug".to_string(),
                author: "dev1@example.com".to_string(),
            },
        ];

        // Authors from git blame
        let mut blame_authors = HashSet::new();
        blame_authors.insert("Alice".to_string());
        blame_authors.insert("Bob".to_string());

        let history = calculate_function_history_with_authors(
            Some("intro123".to_string()),
            Some(introduced),
            Some("feat: introduce\n\nCo-authored-by: Claude <noreply@anthropic.com>"),
            &commits,
            blame_authors,
        );

        assert_eq!(history.introduction_commit, Some("intro123".to_string()));
        assert_eq!(history.activity.commits.len(), 4);
        assert_eq!(history.activity.commits[0].hash, "intro123");
        assert!(
            history.activity.commits[0]
                .agent_marks
                .iter()
                .any(|mark| mark.contains("anthropic"))
        );
        assert_eq!(history.total_commits, 3);
        assert_eq!(history.bug_fix_count, 2);
        // Authors come from git blame, not commits
        assert_eq!(history.authors.len(), 2);
        assert!(history.authors.contains("Alice"));
        assert!(history.authors.contains("Bob"));
        assert!(history.last_modified.is_some());
        assert!(history.introduced.is_some());
        assert!((history.bug_density() - 0.666).abs() < 0.01);
    }
}
