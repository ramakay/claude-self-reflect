//! What became of the dreams each reader made over 7 and 30 days, counted from the dream log's
//! `dream` and `answer` rows.
//!
//! One rule keeps the counts honest: a dream counts once, in the window of the time it was made
//! (`at`, seconds), under the reader that made it. Its answer rows are joined by `id`, whenever
//! they were written, so `offered >= sent >= built` always holds.
//! A dream with two answers (`ignored`, then `sent`) is one dream: its flags are set, never added.
//! The answering agent (`by`) is not the reader: Neon's dream can be judged by Claude, Codex or agy.
//!
//! A verdict is an answer row `<by>_<label>` (`claude_built`) or one with a `label` field; the
//! legacy `rejected` row (the person said no, reason in `said`) is the verdict `rejected` too. The
//! latest verdict of a dream is the one that counts. An agent's verdict implies the dream was sent;
//! the person's own `rejected` does not.
//! `premise_wrong` counts on any verdict label, `built` included. Rows of kind `batch` are
//! expanded the way the pane's dream index does: each item takes the batch's `at` and `reader`.
//!
//! Nothing here reads a file but [`read`], which keeps one tail of the log for the pane.

use super::{neon::routing::Lane, paths::Paths, tail::Tail};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{LazyLock, Mutex},
};

pub const DAY: f64 = 86_400.;
/// The windows the score is kept for, in days.
pub const WINDOWS: [u32; 2] = [7, 30];
/// The most rejection reasons a score names.
pub const TOP_REASONS: usize = 3;
/// A reason is cut to this many characters.
pub const REASON_CHARS: usize = 48;
const LABELS: [&str; 6] = [
    "built", "queued", "partial", "rejected", "answered", "unclear",
];
const AGENTS: [&str; 3] = ["claude", "codex", "agy"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Claude,
    Neon,
    CodexSol,
    AgyClaude,
    AgyGpt,
    Unknown,
}

impl Reader {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => Lane::Host.label(),
            Self::Neon => Lane::Neon.label(),
            Self::CodexSol => Lane::CodexSol.label(),
            Self::AgyClaude => Lane::AgyClaude.label(),
            Self::AgyGpt => Lane::AgyGpt.label(),
            Self::Unknown => "Unknown reader",
        }
    }
    fn of(dream: &Value) -> Self {
        match &dream["reader"] {
            // The Claude host has historically left this field unset.
            Value::Null => Self::Claude,
            Value::String(reader) if reader == "claude" => Self::Claude,
            Value::String(reader) => match Lane::parse(reader) {
                Some(Lane::Host) => Self::Claude,
                Some(Lane::Neon) => Self::Neon,
                Some(Lane::CodexSol) => Self::CodexSol,
                Some(Lane::AgyClaude) => Self::AgyClaude,
                Some(Lane::AgyGpt) => Self::AgyGpt,
                None => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }
}

/// What became of one reader's dreams made in one window. Every count is of dreams.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Score {
    pub reader: String,
    pub days: u32,
    pub offered: usize,
    /// Dreams with any answer but `carried` and `expired`. Zero reads "no answers yet".
    pub answered: usize,
    pub sent: usize,
    /// `helpful` or a `built` verdict.
    pub adopted: usize,
    pub built: usize,
    pub queued: usize,
    pub partial: usize,
    pub rejected: usize,
    pub ignored: usize,
    /// Dreams with a verdict that said the premise was wrong, whatever the label.
    pub premise_wrong: usize,
    /// Of `rejected`: the ones whose premise was wrong.
    pub rejected_premise_wrong: usize,
    /// The reasons of the rejected dreams, grouped, the most common first: words and count.
    pub reasons: Vec<(String, usize)>,
}

/// The verdict label of an answer row, when it is one.
pub fn verdict_label(answer: &Value) -> Option<&'static str> {
    let label = answer["label"]
        .as_str()
        .or_else(|| {
            let (by, label) = answer["answer"].as_str()?.split_once('_')?;
            AGENTS.contains(&by).then_some(label)
        })
        .or_else(|| (answer["answer"] == "rejected").then_some("rejected"))?;
    LABELS.into_iter().find(|known| *known == label)
}

/// A reason in a few words, always one line: every whitespace run (newlines included) folded to
/// one space, a leading list marker and the quote marks off, cut with "…".
pub fn shorten(words: &str) -> String {
    let folded = words.split_whitespace().collect::<Vec<_>>().join(" ");
    let folded = folded.trim_start_matches(['-', '*', '•', '–', '—', '>', ' ']);
    let folded = folded.trim_matches(|c: char| matches!(c, '"' | '\'' | '“' | '”' | '‘' | '’'));
    if folded.chars().count() <= REASON_CHARS {
        return folded.to_string();
    }
    let cut: String = folded.chars().take(REASON_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

#[derive(Default)]
struct Facts {
    answered: bool,
    sent: bool,
    helpful: bool,
    ignored: bool,
    premise_wrong: bool,
    /// The latest verdict: when, label and the words that came with it.
    verdict: Option<(f64, &'static str, String)>,
}

impl Facts {
    fn take(&mut self, answer: &Value) {
        let at = answer["at"].as_f64().unwrap_or(0.);
        match answer["answer"].as_str().unwrap_or("") {
            "carried" | "expired" => return,
            "sent" => self.sent = true,
            "helpful" => self.helpful = true,
            "ignored" => self.ignored = true,
            _ => {}
        }
        self.answered = true;
        if let Some(label) = verdict_label(answer) {
            // The person's own no (the bare `rejected` row) says nothing of Claude being sent it.
            self.sent |= answer["answer"] != "rejected";
            self.premise_wrong |= answer["premise_wrong"] == true;
            let words = ["words", "said"]
                .into_iter()
                .filter_map(|key| answer[key].as_str())
                .find(|w| !w.trim().is_empty())
                .unwrap_or("");
            if self.verdict.as_ref().is_none_or(|(was, ..)| at >= *was) {
                self.verdict = Some((at, label, words.to_string()));
            }
        }
    }
}

/// The score of one reader's dreams made in the last `days` days before `now` (seconds).
/// `dreams` and `answers` are the log's rows (see [`split`]); rows of other kinds are ignored.
pub fn score(dreams: &[Value], answers: &[Value], now: f64, reader: Reader, days: u32) -> Score {
    let since = now - f64::from(days) * DAY;
    let mut known: HashMap<&str, (Reader, f64)> = HashMap::new();
    for dream in dreams.iter().filter(|d| d["kind"] == "dream") {
        if let Some(id) = dream["id"].as_str() {
            known.insert(id, (Reader::of(dream), dream["at"].as_f64().unwrap_or(0.)));
        }
    }
    let mine = |id: &str| -> bool {
        known
            .get(id)
            .is_some_and(|(by, at)| *by == reader && *at >= since)
    };
    let mut facts: HashMap<&str, Facts> = HashMap::new();
    for answer in answers {
        match answer["id"].as_str() {
            Some(id) if answer["kind"] == "answer" && mine(id) => {
                facts.entry(id).or_default().take(answer);
            }
            _ => {}
        }
    }
    let mut out = Score {
        reader: reader.name().to_string(),
        days,
        offered: known.keys().filter(|id| mine(id)).count(),
        ..Score::default()
    };
    let mut groups: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for fact in facts.values() {
        let label = fact.verdict.as_ref().map(|(_, label, _)| *label);
        out.answered += usize::from(fact.answered);
        out.sent += usize::from(fact.sent);
        out.adopted += usize::from(fact.helpful || label == Some("built"));
        out.ignored += usize::from(fact.ignored && !fact.sent && !fact.helpful);
        out.premise_wrong += usize::from(fact.premise_wrong);
        match label {
            Some("built") => out.built += 1,
            Some("queued") => out.queued += 1,
            Some("partial") => out.partial += 1,
            Some("rejected") => {
                out.rejected += 1;
                out.rejected_premise_wrong += usize::from(fact.premise_wrong);
                let words = shorten(fact.verdict.as_ref().map_or("", |v| v.2.as_str()));
                if !words.is_empty() {
                    // The log's order is the hash map's: the smallest spelling shows, always.
                    let entry = groups
                        .entry(words.to_lowercase())
                        .or_insert_with(|| (words.clone(), 0));
                    entry.0 = entry.0.clone().min(words);
                    entry.1 += 1;
                }
            }
            _ => {}
        }
    }
    let mut reasons: Vec<_> = groups.into_values().collect();
    reasons.sort_by_key(|reason| std::cmp::Reverse(reason.1));
    reasons.truncate(TOP_REASONS);
    out.reasons = reasons;
    out
}

/// The pane draws Neon and Claude, followed by other readers with dreams in the 30-day window.
pub fn all(dreams: &[Value], answers: &[Value], now: f64) -> Vec<Score> {
    let [week, month] = WINDOWS;
    let mut scores = Vec::new();
    for reader in [
        Reader::Neon,
        Reader::Claude,
        Reader::CodexSol,
        Reader::AgyClaude,
        Reader::AgyGpt,
        Reader::Unknown,
    ] {
        let month_score = score(dreams, answers, now, reader, month);
        if matches!(reader, Reader::Neon | Reader::Claude) || month_score.offered > 0 {
            scores.push(score(dreams, answers, now, reader, week));
            scores.push(month_score);
        }
    }
    scores
}

/// One readable line: "Neon 7d: 12 offered, 5 sent, 3 built, 1 rejected (wrong premise)".
/// A reader whose dreams have no answers yet says so; it never shows a rate of nothing.
pub fn learn_line(score: &Score) -> String {
    let who = format!("{} {}d", score.reader, score.days);
    if score.answered == 0 {
        return if score.offered == 0 {
            format!("{who}: no answers yet")
        } else {
            format!("{who}: {} offered, no answers yet", score.offered)
        };
    }
    let wrong = match (score.rejected, score.rejected_premise_wrong) {
        (_, 0) => String::new(),
        (1, 1) => " (wrong premise)".to_string(),
        (_, n) => format!(" ({n} wrong premise)"),
    };
    let other_wrong = score
        .premise_wrong
        .saturating_sub(score.rejected_premise_wrong);
    let parts = [
        (score.sent, "sent".to_string()),
        (
            score.adopted.saturating_sub(score.built),
            "helpful".to_string(),
        ),
        (score.built, "built".to_string()),
        (score.queued, "queued".to_string()),
        (score.partial, "partial".to_string()),
        (score.rejected, format!("rejected{wrong}")),
        (score.ignored, "ignored".to_string()),
        (other_wrong, "wrong premise".to_string()),
    ];
    let shown = (parts.into_iter())
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"));
    let line: Vec<_> = std::iter::once(format!("{} offered", score.offered))
        .chain(shown)
        .collect();
    format!("{who}: {}", line.join(", "))
}

/// The reasons the rejected dreams were rejected for, when there are any:
/// `Neon 30d said no: “already finished” ×2, “built twice” ×1`.
pub fn reasons_line(score: &Score) -> Option<String> {
    if score.reasons.is_empty() {
        return None;
    }
    let said: Vec<_> = (score.reasons.iter())
        .map(|(words, n)| format!("“{}” ×{n}", shorten(words)))
        .collect();
    Some(format!(
        "{} {}d said no: {}",
        score.reader,
        score.days,
        said.join(", ")
    ))
}

/// Split log rows into dream rows and answer rows, in the order written, each kept to the few
/// fields the score reads. A `batch` row's items become dream rows (see the module docs).
pub fn split(records: &[Value]) -> (Vec<Value>, Vec<Value>) {
    let (mut dreams, mut answers) = (vec![], vec![]);
    for row in records {
        absorb(row, &mut dreams, &mut answers);
    }
    (dreams, answers)
}

fn absorb(row: &Value, dreams: &mut Vec<Value>, answers: &mut Vec<Value>) {
    let words = |key: &str| {
        row[key]
            .as_str()
            .map(|w| w.chars().take(300).collect::<String>())
    };
    match row["kind"].as_str() {
        Some("dream") if row["id"].is_string() => dreams.push(json!({
            "kind": "dream", "id": row["id"], "at": row["at"], "reader": row["reader"],
        })),
        Some("batch") => {
            for item in row["dreams"].as_array().into_iter().flatten() {
                let mut item = item.clone();
                for key in ["at", "reader"] {
                    if item[key].is_null() {
                        item[key] = row[key].clone();
                    }
                }
                item["kind"] = json!("dream");
                absorb(&item, dreams, answers);
            }
        }
        Some("answer") if row["answer"] == super::dreams::UNDONE => {
            let taken = answers.iter().rposition(|a| {
                let said = a["answer"].as_str().unwrap_or("");
                a["id"] == row["id"] && super::dreams::takes_back(row, said)
            });
            if let Some(i) = taken {
                answers.remove(i);
            }
        }
        Some("answer") if row["id"].is_string() => answers.push(json!({
            "kind": "answer", "id": row["id"], "answer": row["answer"], "at": row["at"],
            "label": row["label"], "premise_wrong": row["premise_wrong"],
            "words": words("words"), "said": words("said"),
        })),
        _ => {}
    }
}

/// The dream log's dream and answer rows as the pane has read them so far.
struct Seen {
    file: PathBuf,
    tail: Tail,
    dreams: Vec<Value>,
    answers: Vec<Value>,
}

static SEEN: LazyLock<Mutex<Option<Seen>>> = LazyLock::new(|| Mutex::new(None));

/// The score for the pane's data (`data["dream_score"]`): the [`all`] scores as JSON. The
/// whole log is read once, then only what was appended; its other rows are never parsed.
pub fn read(paths: &Paths, now: f64) -> Value {
    let file = paths.keep.join("dreams.jsonl");
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.as_ref().is_none_or(|s| s.file != file) {
        *seen = Some(Seen {
            file: file.clone(),
            tail: Tail::default(),
            dreams: vec![],
            answers: vec![],
        });
    }
    let Some(seen) = seen.as_mut() else {
        return Value::Null;
    };
    let (dreams, answers) = (&mut seen.dreams, &mut seen.answers);
    let _ = seen.tail.poll(
        &file,
        usize::MAX,
        || false,
        |line| {
            let Some(line) = line else {
                dreams.clear();
                answers.clear();
                return;
            };
            let wanted = [&b"\"dream\""[..], b"\"answer\"", b"\"batch\""]
                .iter()
                .any(|needle| memchr::memmem::find(line, needle).is_some());
            if let Some(row) = wanted
                .then(|| sonic_rs::from_slice::<Value>(line).ok())
                .flatten()
            {
                absorb(&row, dreams, answers);
            }
        },
    );
    serde_json::to_value(all(dreams, answers, now)).unwrap_or(Value::Null)
}

#[cfg(test)]
#[path = "dream_score_tests.rs"]
mod tests;
