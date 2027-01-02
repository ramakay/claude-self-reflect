//! Status-intent queries ("current state of X", "where does X stand", "what is
//! left") ask for the newest report on a subject. This module holds the narrow
//! phrase whitelist that recognises them, the subject terms they carry, and the
//! pure near-tie reorder that lets the newest matching report win a tie. It
//! abstains whenever it is unsure: a query that is not on the whitelist, a
//! candidate without a score, a timestamp or a subject match, or a gap larger
//! than the near-tie epsilon all leave the order exactly as it was.

use std::collections::HashMap;

/// Phrases that mark a status question. Matched on the lower-cased query with
/// single spaces. Deliberately short: an unlisted phrasing is not a status
/// query.
const STATUS_PHRASES: &[&str] = &[
    "current state of",
    "what is left",
    "what's left",
    "what is still left",
    "what's still left",
    "what is remaining",
    "what remains",
    "where do we stand",
    "where are we on",
    "where are we with",
];

/// Words that carry the question, not the subject.
const QUESTION_WORDS: &[&str] = &[
    "a",
    "an",
    "and",
    "are",
    "current",
    "do",
    "does",
    "for",
    "in",
    "is",
    "it",
    "left",
    "of",
    "on",
    "or",
    "remaining",
    "remains",
    "state",
    "stand",
    "still",
    "status",
    "the",
    "to",
    "we",
    "what",
    "whats",
    "where",
    "with",
];

fn normalized(query: &str) -> String {
    query
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// True when `q` is a status question: a whitelisted phrase, "state of X" at the
/// start of the query, or "where does X stand". Anything else is not.
pub fn is_status_query(q: &str) -> bool {
    let q = normalized(q);
    if q.is_empty() {
        return false;
    }
    if STATUS_PHRASES.iter().any(|phrase| q.contains(phrase)) {
        return true;
    }
    if q.starts_with("state of ") && !q.starts_with("state of the art") {
        return true;
    }
    if let Some(at) = q.find("where does ") {
        return q[at..].contains(" stand");
    }
    false
}

/// The subject terms of a status query, as the stems a chunk must contain: the
/// query's words without question words, at least three letters, cut to six
/// characters so "hardening" matches "harden". Empty when fewer than two
/// remain, which makes the caller abstain.
pub fn subject_stems(q: &str) -> Vec<String> {
    let mut stems: Vec<String> = Vec::new();
    for word in normalized(q).split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() < 3 || QUESTION_WORDS.contains(&word) {
            continue;
        }
        let stem: String = word.chars().take(6).collect();
        if !stems.contains(&stem) {
            stems.push(stem);
        }
    }
    if stems.len() < 2 {
        return Vec::new();
    }
    stems
}

/// True when `content` carries at least half of the subject stems (and at
/// least two). An empty stem list never matches.
pub fn matches_subject(content: &str, stems: &[String]) -> bool {
    if stems.is_empty() {
        return false;
    }
    let lower = content.to_lowercase();
    let hits = stems.iter().filter(|s| lower.contains(s.as_str())).count();
    hits >= 2 && hits * 2 >= stems.len()
}

/// One candidate of the top page, as the reorder reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusCandidate {
    /// Final ranker score (cross-encoder logit); `None` abstains.
    pub score: Option<f32>,
    /// Session time in epoch seconds; `None` abstains.
    pub when: Option<i64>,
    /// Matches the query subject and is a report (assistant or user content,
    /// not tool output or boilerplate).
    pub eligible: bool,
}

/// Reorder `order` among its first `limit` ids: the eligible candidates whose
/// score is within `epsilon` of the best eligible score trade the slots they
/// already hold, newest session first. Every other id keeps its place. A group
/// of fewer than two, or no change in who is newest, returns `order` as it came.
pub fn reorder_near_ties(
    order: &[String],
    candidates: &HashMap<String, StatusCandidate>,
    limit: usize,
    epsilon: f32,
) -> Vec<String> {
    let top = limit.min(order.len());
    let usable = |id: &String| {
        candidates
            .get(id)
            .and_then(|c| match (c.eligible, c.score, c.when) {
                (true, Some(score), Some(when)) if score.is_finite() => Some((score, when)),
                _ => None,
            })
    };
    let eligible: Vec<(usize, f32, i64)> = order[..top]
        .iter()
        .enumerate()
        .filter_map(|(slot, id)| usable(id).map(|(score, when)| (slot, score, when)))
        .collect();
    let Some(best) = eligible.iter().map(|row| row.1).reduce(f32::max) else {
        return order.to_vec();
    };
    let group: Vec<(usize, f32, i64)> = eligible
        .into_iter()
        .filter(|row| row.1 + epsilon >= best)
        .collect();
    if group.len() < 2 {
        return order.to_vec();
    }
    let slots: Vec<usize> = group.iter().map(|row| row.0).collect();
    let mut newest_first = group;
    newest_first.sort_by_key(|row| std::cmp::Reverse(row.2));
    let mut out = order.to_vec();
    for (slot, member) in slots.iter().zip(newest_first) {
        out[*slot] = order[member.0].clone();
    }
    out
}

/// Tag spans and row openings the harness writes into the user channel. The
/// importer drops such rows whole when the transcript marks them
/// (`is_harness_written_row` in `import/mod.rs`); a row stored before that, or
/// a chunk cut from the middle of one, still carries the markers. Kept in step
/// with `HARNESS_WRAPPER_RE` and `HARNESS_ROW_PREFIXES` there.
const HARNESS_TAGS: &[&str] = &[
    "<task-notification>",
    "</task-notification>",
    "<local-command-caveat>",
    "</local-command-caveat>",
    "<local-command-stdout>",
    "</local-command-stdout>",
];
const HARNESS_OPENINGS: &[&str] = &[
    "[SYSTEM NOTIFICATION",
    "Caveat: The messages below were generated by the user while running local commands",
    "This session is being continued from a previous conversation",
];

/// True when `content` is harness boilerplate: it carries a harness tag or
/// opens with a harness row opening (after the keyword-lane marker).
pub fn is_harness_text(content: &str) -> bool {
    let text = content.strip_prefix("[keyword] ").unwrap_or(content);
    HARNESS_TAGS.iter().any(|tag| text.contains(tag))
        || HARNESS_OPENINGS
            .iter()
            .any(|opening| text.trim_start().starts_with(opening))
}

/// The fewest stems a chunk must carry to match the subject, as
/// [`matches_subject`] reads it. Zero stems give `usize::MAX` (never matches).
pub fn min_subject_hits(stems: &[String]) -> usize {
    if stems.is_empty() {
        return usize::MAX;
    }
    stems.len().div_ceil(2).max(2)
}

/// One chunk of a session as the status pool reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRow {
    pub id: String,
    pub session: String,
    pub content: String,
    /// Session time in epoch seconds; `None` abstains from representing.
    pub when: Option<i64>,
    /// Tie-break inside one timestamp: the later chunk of the transcript.
    pub seq: usize,
    /// The stored author is the user or the assistant, and the text is not an
    /// echo of the query (the caller's reading of the stored metadata).
    pub report: bool,
}

/// True when the row may stand for its session in a status answer: a stored
/// user or assistant chunk that is not an echo of the query, carries the
/// subject, and is not harness boilerplate.
pub fn is_eligible_report(row: &SessionRow, stems: &[String]) -> bool {
    row.report && !is_harness_text(&row.content) && matches_subject(&row.content, stems)
}

/// The sessions, at most `cap`, whose eligible rows match the subject. Rows are
/// in first-stage order (best first); sessions come out in the order their
/// first eligible row appears.
pub fn matched_sessions(rows: &[SessionRow], stems: &[String], cap: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for row in rows {
        if out.len() >= cap {
            break;
        }
        if is_eligible_report(row, stems) && !out.contains(&row.session) {
            out.push(row.session.clone());
        }
    }
    out
}

/// The chunk that represents `session` in a status answer: its newest
/// eligible report row (latest time, then latest `seq`, then id). Rows of other
/// sessions are ignored; a row without a time never represents. `None` when the
/// session has no eligible row.
pub fn newest_eligible(rows: &[SessionRow], session: &str, stems: &[String]) -> Option<String> {
    rows.iter()
        .filter(|row| row.session == session && is_eligible_report(row, stems))
        .filter_map(|row| row.when.map(|when| (when, row.seq, &row.id)))
        .max_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then_with(|| b.2.cmp(a.2)))
        .map(|(_, _, id)| id.clone())
}
