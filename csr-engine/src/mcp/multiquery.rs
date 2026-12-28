use crate::temporal::{parse_time_expression, parse_timestamp};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

const MAX_ALTERNATES: usize = 3;
const MAX_EXACT: usize = 5;
const MAX_PHRASE_BYTES: usize = 512;
const MAX_WHEN_BYTES: usize = 128;
const WHEN_UNREAD: &str = "The time in when was not understood and changed nothing. Write it like last week, 3 days ago or 2026-12-01.";

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReflectOnPastParams {
    /// The user's original words, copied verbatim.
    pub query: String,
    /// Maximum number of results to return (default: 8, or 5 while the message index is not built). Without that index, the last two results of a query with alternates may be distinct passages from an already listed conversation.
    pub limit: Option<usize>,
    /// Set to zero to browse ranked passages skipped during conversation grouping. Repeat the same query, hints, and limit, increasing passage_offset by limit for each subsequent page. Requires a usable alternate or exact hint.
    pub passage_offset: Option<usize>,
    /// Include optional secondary historical evidence for up to five returned conversations. Requires a usable alternate or exact hint and cannot be combined with passage_offset.
    pub include_evidence: Option<bool>,
    /// Minimum similarity score 0-1 (default: 0.3)
    pub min_score: Option<f32>,
    /// Search specific project only, or 'all' for cross-project
    pub project: Option<String>,
    /// Up to 3 rephrasings or keyword variants of the original query.
    pub alternates: Option<Vec<String>>,
    /// Up to 5 literal identifiers, paths, or phrases you recall.
    pub exact: Option<Vec<String>>,
    /// Approximate time, for example "last week". This only boosts matching dates.
    pub when: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct QuickCheckParams {
    /// The user's original words, copied verbatim.
    pub query: String,
    /// Minimum similarity score 0-1 (default: 0.3)
    pub min_score: Option<f32>,
    /// Search specific project only, or 'all' for cross-project
    pub project: Option<String>,
    /// Up to 3 rephrasings or keyword variants of the original query.
    pub alternates: Option<Vec<String>>,
    /// Up to 5 literal identifiers, paths, or phrases you recall.
    pub exact: Option<Vec<String>>,
    /// Approximate time, for example "last week". This only boosts matching dates.
    pub when: Option<String>,
}

#[derive(Clone, Default)]
pub(super) struct Hints {
    pub(super) phrases: Vec<String>,
    pub(super) exact: Vec<String>,
    when: Option<(DateTime<Utc>, DateTime<Utc>)>,
    /// The caller named a time that could not be read, so it moved no row.
    when_unread: bool,
    has_alternates: bool,
    pub(super) alternate_count: usize,
    pub(super) passage_offset: Option<usize>,
    pub(super) include_evidence: bool,
    /// The caller gave no limit, so each search keeps its own default.
    pub(super) limit_unnamed: bool,
    /// The server stands behind a daemon, which holds the models.
    pub(super) behind_daemon: bool,
    /// One line the search owes the reply: why the daemon did not answer it.
    pub(super) daemon_note: Arc<OnceLock<&'static str>>,
}

impl Hints {
    /// Remember whether a daemon holds this server's models.
    pub(super) fn with_daemon(mut self, behind: bool) -> Self {
        self.behind_daemon = behind;
        self
    }

    /// Remember whether the caller named a limit.
    pub(super) fn with_caller_limit(mut self, named: Option<usize>) -> Self {
        self.limit_unnamed = named.is_none();
        self
    }

    pub(super) fn new(
        query: &str,
        alternates: Option<Vec<String>>,
        exact: Option<Vec<String>>,
        when: Option<&str>,
    ) -> Self {
        let mut seen = HashSet::from([key(query)]);
        let alternates = clean(alternates, MAX_ALTERNATES, &mut seen);
        let exact = clean(exact, MAX_EXACT, &mut HashSet::new());
        let has_alternates = !alternates.is_empty();
        let alternate_count = alternates.len();
        let phrases = alternates
            .into_iter()
            .chain(exact.iter().filter(|text| seen.insert(key(text))).cloned())
            .collect();
        let told = when.map(str::trim).filter(|s| !s.is_empty());
        let when = told
            .filter(|s| s.len() <= MAX_WHEN_BYTES)
            .and_then(|s| parse_time_expression(s).ok());
        Self {
            phrases,
            exact,
            when_unread: told.is_some() && when.is_none(),
            when,
            has_alternates,
            alternate_count,
            passage_offset: None,
            include_evidence: false,
            limit_unnamed: false,
            behind_daemon: false,
            daemon_note: Arc::default(),
        }
    }

    pub(super) fn with_passage_offset(
        mut self,
        offset: Option<usize>,
        limit: usize,
    ) -> anyhow::Result<Self> {
        super::tools::validate_page(offset.unwrap_or(0), limit)?;
        if offset.is_some() {
            anyhow::ensure!(
                !self.include_evidence,
                "include_evidence cannot be combined with passage_offset"
            );
            anyhow::ensure!(limit > 0, "passage pagination requires a positive limit");
            anyhow::ensure!(
                !self.phrases.is_empty(),
                "passage_offset requires a usable alternate or exact hint distinct from query"
            );
        }
        self.passage_offset = offset;
        Ok(self)
    }

    pub(super) fn with_inline_evidence(mut self, include: bool) -> anyhow::Result<Self> {
        if include {
            anyhow::ensure!(
                self.passage_offset.is_none(),
                "include_evidence cannot be combined with passage_offset"
            );
            anyhow::ensure!(
                !self.phrases.is_empty(),
                "include_evidence requires a usable alternate or exact hint distinct from query"
            );
        }
        self.include_evidence = include;
        Ok(self)
    }

    pub(super) fn plain_alternates(&self) -> bool {
        self.has_alternates
            && self.exact.is_empty()
            && self.when.is_none()
            && !self.include_evidence
    }

    pub(super) fn is_empty(&self) -> bool {
        self.phrases.is_empty() && self.exact.is_empty() && self.when.is_none()
    }

    pub(super) fn matches_when(&self, timestamp: &str) -> bool {
        self.when.as_ref().is_some_and(|(start, end)| {
            parse_timestamp(timestamp).is_some_and(|at| *start <= at && at <= *end)
        })
    }

    pub(super) fn advise(&self, mut answer: String) -> String {
        if self.passage_offset.is_some() {
            return answer;
        }
        let unread = self.when_unread.then_some(WHEN_UNREAD);
        let notes = self.daemon_note.get().copied().into_iter().chain(unread);
        let note = notes.collect::<Vec<_>>().join(" ");
        if !note.is_empty() {
            let line = format!("  <search_note>{note}</search_note>\n");
            let closing = answer.rfind("</search>");
            match closing.or_else(|| answer.rfind("</quick_search>")) {
                Some(closing) => answer.insert_str(closing, &line),
                None => answer.push_str(&format!("\n{note}\n")),
            }
        }
        let meta = crate::format::page_order::own_meta(&answer)
            .map(|meta| meta.end)
            .or_else(|| answer.rfind("  </meta>\n"));
        if let Some(meta) = meta.filter(|_| !self.is_empty()) {
            answer.insert_str(
                meta,
                "    <pagination>Repeat this call with the same hints and a larger limit for more results.</pagination>\n",
            );
        }
        if !(answer.contains("relevance=\"weak\"")
            || answer.contains("<relevance>weak</relevance>")
            || answer.contains("<found>false</found>")
            || answer.contains("    <caveat>weak band")
            || answer.starts_with("❌ NO RESULTS:"))
        {
            return answer;
        }
        let suggestion = if self.exact.is_empty() {
            "Supply exact if you know a literal identifier, path, or phrase."
        } else if !self.has_alternates {
            "Supply alternates if you remember another phrasing."
        } else if self.when.is_none() {
            "Supply when if you remember approximately when it happened."
        } else {
            return answer;
        };
        let Some(closing) = answer
            .rfind("</search>")
            .or_else(|| answer.rfind("</quick_search>"))
        else {
            return answer;
        };
        answer.insert_str(
            closing,
            &format!("  <recall_hint>{suggestion}</recall_hint>\n"),
        );
        answer
    }
}

fn key(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn clean(entries: Option<Vec<String>>, cap: usize, seen: &mut HashSet<String>) -> Vec<String> {
    entries
        .into_iter()
        .flatten()
        .filter_map(|text| {
            let trimmed = text.trim();
            (!trimmed.is_empty()
                && trimmed.len() <= MAX_PHRASE_BYTES
                && !trimmed
                    .chars()
                    .any(|c| c.is_control() && !c.is_whitespace())
                && seen.insert(key(trimmed)))
            .then(|| trimmed.to_owned())
        })
        .take(cap)
        .collect()
}

/// Take the first occurrence of each id, visiting lists in rank order.
pub(super) fn interleave<T>(lists: Vec<Vec<T>>, id: impl Fn(&T) -> &str) -> Vec<T> {
    let mut lists: Vec<_> = lists.into_iter().map(Vec::into_iter).collect();
    let mut seen = HashSet::new();
    let mut pooled = Vec::new();
    while lists.iter().any(|list| !list.as_slice().is_empty()) {
        for row in lists.iter_mut().filter_map(Iterator::next) {
            if seen.insert(id(&row).to_owned()) {
                pooled.push(row);
            }
        }
    }
    pooled
}

#[cfg(test)]
#[path = "multiquery_tests.rs"]
mod tests;
