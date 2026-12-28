//! Whether a dream was here before: the list of the dreams seen, and this session's own log.
//!
//! The seen list keeps a question and its title as two fields. It used to keep one text,
//! "question — title", and to cut it at the first " — ": a question that holds one itself (a goal
//! called "Pillar 3 — Release/Mirror Safety") was cut inside and never equalled itself, so it was
//! offered three times in one morning.
//!
//! The seen list is one of 50 for the whole computer, so a busy day pushes this session's dreams
//! out of it. The dream log does not forget: a question asked in this session comes back only when
//! its evidence changed, which is when it cites a receipt (`[session …]`, `[commit …]`) that none
//! of its earlier forms cited.

use super::text::{ends_question, receipts, same_dream, twins, Dream};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// What older versions put between a question and its title. Read, never written.
const OLD_JOIN: &str = " — ";

/// A dream the dreamer has shown, as its lists keep it.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub line: String,
    pub title: Option<String>,
    /// One text from before the two fields: where the question ends is not known.
    old: bool,
}

impl Seen {
    pub fn read(entry: &str) -> Self {
        let fields = entry
            .starts_with('[')
            .then(|| serde_json::from_str::<(String, Option<String>)>(entry).ok())
            .flatten();
        match fields {
            Some((line, title)) => Self {
                line,
                title,
                old: false,
            },
            None => Self {
                line: entry.to_string(),
                title: None,
                old: true,
            },
        }
    }

    /// As a prompt names it: the question, then its title.
    pub fn shown(&self) -> String {
        match &self.title {
            Some(title) => format!("{}{OLD_JOIN}{title}", self.line),
            None => self.line.clone(),
        }
    }

    /// The question alone. Of an old entry, the first cut that ends on a question mark, else the
    /// whole text.
    pub fn question(&self) -> &str {
        self.cuts()
            .find(|cut| ends_question(cut))
            .unwrap_or(&self.line)
    }

    /// Every place an old entry's question can end, the whole text last.
    fn cuts(&self) -> impl Iterator<Item = &str> {
        let ends = self.old.then(|| self.line.match_indices(OLD_JOIN));
        ends.into_iter()
            .flatten()
            .map(|(at, _)| &self.line[..at])
            .chain(std::iter::once(self.line.as_str()))
    }
}

/// How the dreams seen keep a dream: its question and its title, two fields.
pub fn seen_entry(line: &str, title: Option<&str>) -> String {
    json!([line, title.filter(|title| !title.is_empty())]).to_string()
}

/// Whether a dream asks what an entry of the dreams seen asked: the same words, or twins.
pub fn near_dream(line: &str, title: Option<&str>, entry: &str) -> bool {
    let seen = Seen::read(entry);
    let same = seen.cuts().any(|cut| same_dream(line, cut));
    same || twins(line, title.unwrap_or(""), &seen.line, &seen.shown())
}

/// The entries of a seen list as a prompt lists them.
pub fn shown(entries: &[String]) -> Vec<String> {
    entries.iter().map(|e| Seen::read(e).shown()).collect()
}

// ---------------------------------------------------------------- this session's own dreams

/// A question this session was asked, and the receipts it stood on.
#[derive(Clone, Debug, PartialEq)]
pub struct Before {
    pub line: String,
    pub evidence: BTreeSet<String>,
}

impl Before {
    fn of(dream: &Value) -> Option<Self> {
        let line = dream["line"].as_str().filter(|line| !line.is_empty())?;
        Some(Self {
            line: line.to_string(),
            evidence: receipts(dream["text"].as_str().unwrap_or("")),
        })
    }
}

/// This session's dreams in rows of the dream log.
pub fn before<'a>(rows: impl IntoIterator<Item = &'a Value>, sid: &str) -> Vec<Before> {
    let mut asked = Vec::new();
    for row in rows {
        match row["kind"].as_str() {
            Some("dream") if row["session"] == sid => asked.extend(Before::of(row)),
            Some("batch") => asked.extend(
                (row["dreams"].as_array().into_iter().flatten())
                    .filter(|dream| {
                        let own = &dream["session"];
                        *own == sid || own.is_null() && row["session"] == sid
                    })
                    .filter_map(Before::of),
            ),
            _ => {}
        }
    }
    asked
}

/// [`before`] from the log's text: only the lines that name the session are parsed.
pub fn before_in(log: &str, sid: &str) -> Vec<Before> {
    let rows: Vec<Value> = log
        .lines()
        .filter(|line| !sid.is_empty() && line.contains(sid))
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    before(&rows, sid)
}

/// Whether a dream may be offered here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Asked {
    /// Not in this session.
    Never,
    /// Yes, and nothing it stands on is new.
    Before,
    /// Yes, and it cites a receipt no earlier form of it cited.
    NewEvidence,
}

/// `found.text` with its receipts marked (`mark_receipts`): one that was not found is no evidence.
pub fn asked_here(found: &Dream, before: &[Before]) -> Asked {
    let earlier: Vec<&Before> = before
        .iter()
        .filter(|b| same_dream(&found.line, &b.line))
        .collect();
    if earlier.is_empty() {
        return Asked::Never;
    }
    let is_new = receipts(&found.text)
        .iter()
        .any(|receipt| !earlier.iter().any(|b| b.evidence.contains(receipt)));
    if is_new {
        Asked::NewEvidence
    } else {
        Asked::Before
    }
}

/// Whether a dream is a repeat: asked here before on the same evidence, thought of by the person,
/// or a twin of a dream seen in any session. Only a question of this session may come back, and
/// only on new evidence; what the person had thought of never does.
pub fn repeats(found: &Dream, seen: &[String], known: &[String], before: &[Before]) -> bool {
    let near = |list: &[String]| {
        list.iter()
            .any(|entry| near_dream(&found.line, Some(&found.title), entry))
    };
    if near(known) {
        return true;
    }
    match asked_here(found, before) {
        Asked::Before => true,
        Asked::NewEvidence => false,
        Asked::Never => near(seen),
    }
}

#[cfg(test)]
#[path = "again_tests.rs"]
mod tests;
