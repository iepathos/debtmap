//! Opt-in topic matching between commit messages.
//!
//! Messages are reduced to stemmed, stopword-free terms, without the
//! conventional-commit type, trailers, or "Generated with" footers. Two
//! messages are related when the terms they share carry at least
//! `min_similarity` of the weight of all their terms (weighted Jaccard), with
//! each term weighted by its inverse document frequency across recent commits,
//! so rare words like "tokenizer" count more than common ones like "update".

use super::activity::{TopicFix, conventional_fix_scope};
use super::git2_provider::{FileCommitScan, is_bug_fix_message};
use bm25::{DefaultTokenizer, Language, Tokenizer};
use chrono::{DateTime, Utc};
use crate::collections::{HashMap, HashMapExt};
use std::collections::HashSet;

type Terms = HashSet<String>;

/// Recent fix commits, indexed for topic matching.
pub struct TopicIndex {
    tokenizer: DefaultTokenizer,
    since: DateTime<Utc>,
    min_similarity: f64,
    fixes: Vec<(TopicFix, String, Terms)>,
    doc_freq: HashMap<String, usize>,
    docs: usize,
}

impl TopicIndex {
    /// Indexes the fix commits in `scans` made at or after `since`; term
    /// weights come from all commits made since then.
    pub fn new(scans: &[FileCommitScan], since: DateTime<Utc>, min_similarity: f64) -> Self {
        let tokenizer = DefaultTokenizer::new(Language::English);
        let recent: Vec<(&FileCommitScan, Terms)> = scans
            .iter()
            .filter(|s| s.date >= since)
            .map(|s| (s, terms(&tokenizer, &s.message)))
            .collect();
        let doc_freq = recent
            .iter()
            .flat_map(|(_, t)| t)
            .fold(HashMap::new(), |mut acc, t| {
                *acc.entry(t.clone()).or_insert(0) += 1;
                acc
            });
        let fixes = recent
            .iter()
            .filter(|(s, _)| is_bug_fix_message(&s.message))
            .map(|(s, t)| {
                let scope = conventional_fix_scope(&s.message).flatten();
                (
                    TopicFix {
                        date: s.date,
                        scope,
                    },
                    s.message.clone(),
                    t.clone(),
                )
            })
            .collect();
        Self {
            tokenizer,
            since,
            min_similarity,
            fixes,
            doc_freq,
            docs: recent.len(),
        }
    }

    /// Indexed fixes related to any of the recent `commits` (date, message).
    ///
    /// A fix is compared with the single closest recent commit, so it lands in
    /// one topic bucket. An agent's own fix of that commit (`fix(llm):`,
    /// `fix(churn):`, or an agent trailer naming the topic) is not a second touch.
    pub fn related_fixes<'a>(
        &self,
        commits: impl IntoIterator<Item = (DateTime<Utc>, &'a str)>,
    ) -> Vec<TopicFix> {
        let own = own_terms(self, commits);
        self.fixes
            .iter()
            .filter(|(fix, message, terms)| related_to(self, &own, fix, message, terms))
            .map(|(fix, _, _)| fix.clone())
            .collect()
    }

    fn similarity(&self, a: &Terms, b: &Terms) -> f64 {
        let union: f64 = a.union(b).map(|t| self.idf(t)).sum();
        let shared: f64 = a.intersection(b).map(|t| self.idf(t)).sum();
        if union > 0.0 { shared / union } else { 0.0 }
    }

    /// Smoothed IDF, always >= 1.
    fn idf(&self, term: &str) -> f64 {
        let df = self.doc_freq.get(term).copied().unwrap_or(0);
        ((1 + self.docs) as f64 / (1 + df) as f64).ln() + 1.0
    }
}

fn own_terms<'a>(
    index: &TopicIndex,
    commits: impl IntoIterator<Item = (DateTime<Utc>, &'a str)>,
) -> Vec<(DateTime<Utc>, &'a str, Terms)> {
    commits
        .into_iter()
        .filter(|(date, _)| *date >= index.since)
        .filter_map(|(date, message)| {
            let parsed = terms(&index.tokenizer, message);
            (!parsed.is_empty()).then_some((date, message, parsed))
        })
        .collect()
}

fn related_to(
    index: &TopicIndex,
    own: &[(DateTime<Utc>, &str, Terms)],
    fix: &TopicFix,
    message: &str,
    fix_terms: &Terms,
) -> bool {
    // One bucket per commit: only the closest recent message can claim it.
    let Some((_date, own_message, dominant)) = own
        .iter()
        .filter(|(date, own_message, _)| *date != fix.date || *own_message != message)
        .max_by(|a, b| {
            index
                .similarity(&a.2, fix_terms)
                .total_cmp(&index.similarity(&b.2, fix_terms))
        })
    else {
        return false;
    };
    index.similarity(dominant, fix_terms) >= index.min_similarity
        && !is_fix_of_scored_topic(message, own_message)
}

/// The agent's own fix of the commit it was matched to.
///
/// A human `fix` of the same area still counts. An agent follow-up does not:
/// it names the scored topic (its scope, or a word of the subject and body)
/// and is either `fix(llm):` / `fix(churn):` or carries an agent trailer or
/// "Generated with/by" footer.
fn is_fix_of_scored_topic(message: &str, scored: &str) -> bool {
    let Ok(commit) = git_conventional::Commit::parse(message.trim()) else {
        return false;
    };
    if commit.type_() != git_conventional::Type::FIX {
        return false;
    }
    let topics = topic_names(scored);
    if topics.is_empty() {
        return false;
    }
    let scope = commit.scope().map(|s| s.to_lowercase());
    let body = topic_text(message).to_lowercase();
    let names_scored_topic = topics
        .iter()
        .any(|topic| names_topic(scope.as_deref(), &body, topic));
    if !names_scored_topic {
        return false;
    }
    has_agent_mark(message) || matches!(scope.as_deref(), Some("llm" | "churn"))
}

/// `topic` is a whole word of the fix scope, or of its subject and body.
fn names_topic(scope: Option<&str>, body: &str, topic: &str) -> bool {
    let is_word = |text: &str| {
        text.split(|c: char| !c.is_alphanumeric())
            .any(|word| word == topic)
    };
    scope.is_some_and(is_word) || is_word(body)
}

fn has_agent_mark(message: &str) -> bool {
    let lowered = message.to_lowercase();
    lowered.contains("generated with")
        || lowered.contains("generated by")
        || git2::message_trailers_strs(message).is_ok_and(|trailers| {
            trailers
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case("co-authored-by"))
        })
}

/// Lowercased scope of the commit a fix was matched to.
fn topic_names(message: &str) -> Vec<String> {
    git_conventional::Commit::parse(message.trim())
        .ok()
        .and_then(|commit| commit.scope().map(|scope| scope.to_lowercase()))
        .into_iter()
        .collect()
}

fn terms(tokenizer: &DefaultTokenizer, message: &str) -> Terms {
    tokenizer
        .tokenize(&topic_text(message))
        .into_iter()
        .filter(|t| t.len() > 1 && t.chars().all(char::is_alphabetic))
        .collect()
}

/// Scope, description and body for conventional commits; otherwise the
/// message without trailers. "Generated with/by" footers are dropped.
fn topic_text(message: &str) -> String {
    let text = match git_conventional::Commit::parse(message.trim()) {
        Ok(c) => [
            c.scope().map(|s| s.as_str()),
            Some(c.description()),
            c.body(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n"),
        Err(_) => without_trailers(message),
    };
    text.lines()
        .filter(|line| {
            let line = line.to_lowercase();
            !line.contains("generated with") && !line.contains("generated by")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn without_trailers(message: &str) -> String {
    let trailers: Vec<String> = git2::message_trailers_strs(message)
        .map(|t| t.iter().map(|(k, v)| format!("{k}: {v}")).collect())
        .unwrap_or_default();
    message
        .lines()
        .filter(|line| !trailers.iter().any(|t| line.trim() == t))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn scan(days_ago: i64, message: &str) -> FileCommitScan {
        FileCommitScan {
            date: now() - Duration::days(days_ago),
            message: message.to_string(),
            author_email: String::new(),
            file_churn: crate::collections::HashMap::new(),
        }
    }

    fn index(scans: &[FileCommitScan]) -> TopicIndex {
        TopicIndex::new(scans, now() - Duration::days(14), 0.3)
    }

    #[test]
    fn strips_conventional_type_trailers_and_footers() {
        let tokenizer = DefaultTokenizer::new(Language::English);
        let t = terms(
            &tokenizer,
            "fix(parser): Handle tabs\n\nTabs were dropped.\n\n🤖 Generated with Claude Code\n\n\
             Co-authored-by: Claude <noreply@anthropic.com>",
        );
        assert_eq!(
            t,
            Terms::from(["parser", "handl", "tab", "drop"].map(String::from))
        );
    }

    #[test]
    fn related_fixes_share_rare_terms() {
        let scans = [
            scan(9, "feat: tokenizer handles tab characters"),
            scan(5, "fix: tokenizer drops tab characters at line start"),
            scan(4, "fix: update readme typo"),
            scan(3, "chore: update dependencies"),
            scan(2, "chore: update ci"),
            scan(1, "fix(Lexer): tokenizer crashes on tab characters"),
            scan(40, "fix: tokenizer tab characters again (too old)"),
        ];
        let index = index(&scans);
        let own = [(scans[0].date, scans[0].message.as_str())];
        let fix = |i: usize, scope: Option<&str>| TopicFix {
            date: scans[i].date,
            scope: scope.map(String::from),
        };
        assert_eq!(
            index.related_fixes(own),
            vec![fix(1, None), fix(5, Some("lexer"))]
        );
    }

    #[test]
    fn own_fix_is_not_reported_as_related() {
        let scans = [scan(2, "fix: tokenizer drops tab characters")];
        let own = [(scans[0].date, scans[0].message.as_str())];
        assert!(index(&scans).related_fixes(own).is_empty());
    }

    #[test]
    fn a_fix_is_scored_against_its_closest_commit_only() {
        let scans = [
            scan(6, "feat: tokenizer handles tab characters"),
            scan(5, "feat: update the changelog wording"),
            scan(3, "fix: tokenizer drops tab characters at line start"),
        ];
        let index = index(&scans);
        let both = [
            (scans[0].date, scans[0].message.as_str()),
            (scans[1].date, scans[1].message.as_str()),
        ];
        assert_eq!(index.related_fixes(both).len(), 1);
        let changelog = [(scans[1].date, scans[1].message.as_str())];
        assert!(
            index.related_fixes(changelog).is_empty(),
            "the changelog is not the fix's topic"
        );
    }

    /// One feature commit plus one agent fix of the same file and topic is a
    /// single topical touch: the fix restates the topic it is repairing.
    #[test]
    fn agent_fix_of_the_same_topic_is_not_a_second_touch() {
        let scans = [
            scan(
                4,
                "feat(llm): score recent churn by topic

Group fixes by topic.",
            ),
            scan(2, "fix(llm): skip a function's own topic fixes"),
            scan(
                1,
                "fix(churn): llm topic matching counted this fix twice

Co-authored-by: Claude <noreply@anthropic.com>",
            ),
        ];
        let index = index(&scans);
        let feature = [(scans[0].date, scans[0].message.as_str())];
        assert!(
            index.related_fixes(feature).is_empty(),
            "churn of the feature plus its own fix must be 1, not 2"
        );
    }

    #[test]
    fn human_fix_of_the_same_topic_still_counts() {
        let scans = [
            scan(4, "feat: tokenizer handles tab characters"),
            scan(1, "fix: tokenizer drops tab characters"),
        ];
        let own = [(scans[0].date, scans[0].message.as_str())];
        assert_eq!(index(&scans).related_fixes(own).len(), 1);
    }

    #[test]
    fn old_own_commits_do_not_define_the_topic() {
        let scans = [scan(5, "fix: tokenizer drops tab characters")];
        let old = now() - Duration::days(30);
        let own = [(old, "feat: tokenizer handles tab characters")];
        assert!(index(&scans).related_fixes(own).is_empty());
    }

    #[test]
    fn non_conventional_messages_drop_trailers() {
        let text = without_trailers("Fix tab handling\n\nCo-authored-by: Bot <b@x.io>");
        assert_eq!(text.trim(), "Fix tab handling");
    }
}
