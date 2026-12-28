//! Old skill-body rows: the proof that a stored event is one.
//!
//! Before the importer cut them, the text of a loaded skill (a row Claude Code
//! writes with `isMeta: true`) was indexed as the person's own words. This
//! module holds the rules that prove a stored event is such a row, against
//! its source transcript, and the reads that list the events to look at. It
//! writes nothing. [`lower`] is its one caller outside the tests: it adds its
//! own guards and lowers what passes. [`cli`] is the command over that.
//!
//! The stored text only picks the events to look at. An event counts only when
//! its source row says so itself; anything else is a skip under one named
//! reason ([`Skip`]):
//!
//! 1. the receipt is `jsonl` and reads `path#byte=N`;
//! 2. the path is a regular `.jsonl` file whose real location is inside the
//!    projects root the caller passes, named after the event's conversation;
//! 3. byte `N` starts a line no longer than the row cap, and the line parses;
//! 4. the row is a `user` or `human` row with `isMeta: true`, not one the
//!    harness or a peer wrote, and its `uuid` is the event's message key;
//! 5. its text opens as a skill body and holds nothing the importer rewrote (a
//!    credential, a privacy tag, a hook wrapper);
//! 6. the chunks that hold the event are stored under the project the path
//!    gives;
//! 7. every stored span of the event hashes to the same characters of the row.
//!
//! A chunk of a proven event is pure when that span is its only span and the
//! chunk's text hashes to it. The mirror is never read: a source that is gone
//! is a skip.
//!
//! The run that only counts what these rules prove, with none of the guards of
//! a lowering, is built for the tests alone and is in their file.
//!
//! Known limit: an event is looked at only when one of its chunks opens with
//! the skill-body words. A body so short that it was stored behind another
//! message in the same chunk is never looked at, so it is never counted.

pub mod cli;
pub mod lower;

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use rusqlite::{params, Connection};
use serde_json::Value;

use crate::provenance::{content_hash, TrustTier};

/// How a loaded skill's text opens. The importer's own cut reads the same words.
const SKILL_BODY_PREFIX: &str = "Base directory for this skill:";

/// Chunk rows one candidate query covers. The clock is read between two.
const CHUNK_WINDOW: i64 = 20_000;

/// What one run may do before it stops and says so. A run keeps no cursor: a
/// run that stopped early covered the first part of the same order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillRowBounds {
    /// Events examined.
    pub max_events: usize,
    /// Bytes of one source row.
    pub max_row_bytes: usize,
    /// Stored spans read, over the whole run.
    pub max_spans: usize,
    /// Wall clock.
    pub budget: Duration,
}

impl Default for SkillRowBounds {
    fn default() -> Self {
        Self {
            max_events: 5_000,
            max_row_bytes: 2 * 1024 * 1024,
            max_spans: 50_000,
            budget: Duration::from_secs(60),
        }
    }
}

/// Why an event was left out. Each has its own counter in the report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Skip {
    ReceiptShape,
    SourceMissing,
    OutsideRoot,
    NotTranscriptFile,
    SessionMismatch,
    SourceUnreadable,
    ReceiptOutOfRange,
    NotLineStart,
    RowTooLarge,
    RowUnparsed,
    NotUserRow,
    NotHidden,
    HarnessRow,
    KeyMismatch,
    NotSkillBody,
    ChangedByImport,
    NoSpans,
    ProjectMismatch,
    SpanMismatch,
}

impl Skip {
    pub fn label(self) -> &'static str {
        match self {
            Self::ReceiptShape => "receipt is not path#byte=N",
            Self::SourceMissing => "source file cannot be resolved",
            Self::OutsideRoot => "source file is outside the projects root",
            Self::NotTranscriptFile => "source is not a regular .jsonl file",
            Self::SessionMismatch => "source file is another conversation",
            Self::SourceUnreadable => "source file cannot be read",
            Self::ReceiptOutOfRange => "receipt byte is past the end of the file",
            Self::NotLineStart => "receipt byte is not a line start",
            Self::RowTooLarge => "row is over the size cap",
            Self::RowUnparsed => "row does not parse",
            Self::NotUserRow => "row is not a user row",
            Self::NotHidden => "row is not marked isMeta",
            Self::HarnessRow => "row came from the harness or a peer",
            Self::KeyMismatch => "row uuid is not the message key",
            Self::NotSkillBody => "row text does not open as a skill body",
            Self::ChangedByImport => "import rewrote the row text",
            Self::NoSpans => "event has no stored span",
            Self::ProjectMismatch => "chunk is stored under another project",
            Self::SpanMismatch => "a stored span does not match the row",
        }
    }
}

fn push_count(out: &mut String, name: &str, count: usize) {
    out.push_str(&format!("{name}: {count}\n"));
}

/// A stored event that may be a skill body: one of its chunks opens that way.
struct Candidate {
    event_id: String,
    conversation_id: String,
    message_key: String,
    receipt_ref: Option<String>,
}

/// One stored span of an event, with the chunk that holds it.
struct StoredSpan {
    chunk_id: String,
    start_char: usize,
    end_char: usize,
    content_hash: String,
    chunk_text: String,
    chunk_project: String,
    chunk_floor: TrustTier,
    /// Spans the chunk holds, of any event.
    chunk_spans: usize,
    /// Read by the run that only counts, which the tests alone build.
    #[cfg(test)]
    chunk_author: Option<String>,
}

type Checked<T> = std::result::Result<T, Skip>;

/// `path#byte=N` the way the importer writes it: an absolute path, plain digits.
fn receipt_parts(receipt: &str) -> Option<(&Path, u64)> {
    let (path, offset) = receipt.rsplit_once("#byte=")?;
    let path = Path::new(path);
    let plain = offset.bytes().all(|byte| byte.is_ascii_digit());
    if !plain || !path.is_absolute() {
        return None;
    }
    Some((path, offset.parse().ok()?))
}

/// The receipt's file, only when its real location is a transcript of the
/// event's conversation inside the projects root. Nothing in it is read here.
fn trusted_source(root: &Path, candidate: &Candidate) -> Checked<(PathBuf, u64)> {
    let receipt = candidate.receipt_ref.as_deref().unwrap_or_default();
    let (path, offset) = receipt_parts(receipt).ok_or(Skip::ReceiptShape)?;
    let file = path.canonicalize().map_err(|_| Skip::SourceMissing)?;
    if !file.starts_with(root) {
        return Err(Skip::OutsideRoot);
    }
    let named = file.extension().is_some_and(|ext| ext == "jsonl");
    if !named || !file.is_file() {
        return Err(Skip::NotTranscriptFile);
    }
    let stem = file.file_stem().and_then(|stem| stem.to_str());
    if stem != Some(candidate.conversation_id.as_str()) {
        return Err(Skip::SessionMismatch);
    }
    Ok((file, offset))
}

/// The one line that starts at `offset`, parsed. Reads no more than the row cap.
fn read_row(file: &Path, offset: u64, max_row_bytes: usize) -> Checked<Value> {
    let failed = |_: std::io::Error| Skip::SourceUnreadable;
    let mut source = File::open(file).map_err(failed)?;
    let length = source.metadata().map_err(failed)?.len();
    if offset >= length {
        return Err(Skip::ReceiptOutOfRange);
    }
    if offset > 0 {
        let mut before = [0u8; 1];
        source.seek(SeekFrom::Start(offset - 1)).map_err(failed)?;
        source.read_exact(&mut before).map_err(failed)?;
        if before[0] != b'\n' {
            return Err(Skip::NotLineStart);
        }
    }
    let cap = u64::try_from(max_row_bytes).unwrap_or(u64::MAX);
    let mut line = Vec::new();
    let mut reader = BufReader::new(source.take(cap.saturating_add(1)));
    reader.read_until(b'\n', &mut line).map_err(failed)?;
    if line.last() != Some(&b'\n') && line.len() > max_row_bytes {
        return Err(Skip::RowTooLarge);
    }
    let line = String::from_utf8(line).map_err(|_| Skip::RowUnparsed)?;
    let line = line.trim_end_matches(['\n', '\r']);
    sonic_rs::from_str::<Value>(line).map_err(|_| Skip::RowUnparsed)
}

/// The row's raw text, only when the row itself says it is a loaded skill's
/// body and the importer stored that text as it is written in the row.
fn skill_body_text(row: &Value, message_key: &str) -> Checked<String> {
    let kind = row.get("type").and_then(Value::as_str);
    if !matches!(kind, Some("user" | "human")) {
        return Err(Skip::NotUserRow);
    }
    if row.get("isMeta").and_then(Value::as_bool) != Some(true) {
        return Err(Skip::NotHidden);
    }
    if crate::import::is_harness_written_row(row) {
        return Err(Skip::HarnessRow);
    }
    if row.get("uuid").and_then(Value::as_str) != Some(message_key) {
        return Err(Skip::KeyMismatch);
    }
    // The importer's own cut looks for the body behind a hook wrapper too.
    let text = crate::import::extract_message_text_raw(row);
    let mut wrappers = 0;
    let unwrapped = crate::import::contamination::remove_hook_wrappers(&text, &mut wrappers);
    if !unwrapped.trim_start().starts_with(SKILL_BODY_PREFIX) {
        return Err(Skip::NotSkillBody);
    }
    // The stored spans were measured against the text after these rewrites.
    // They are not replayed here: a row any of them changes is left out.
    let private = crate::import::strip_private_tags(&text) != text;
    let secret = matches!(crate::redact::redact_secrets(&text), Cow::Owned(_));
    if unwrapped != text || private || secret {
        return Err(Skip::ChangedByImport);
    }
    Ok(text)
}

/// Every span is in range and hashes to the same characters of `text`.
fn spans_match(text: &str, spans: &[StoredSpan]) -> bool {
    // The byte each character starts at, and the end of the text.
    let mut starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    starts.push(text.len());
    spans.iter().all(|span| {
        let from = starts.get(span.start_char).copied();
        let to = starts.get(span.end_char).copied();
        match (from, to) {
            (Some(from), Some(to)) if from <= to => {
                content_hash(&text[from..to]) == span.content_hash
            }
            _ => false,
        }
    })
}

/// The lowest chunk row at `from` or above it, if one is left. A row id can be
/// any 64-bit number, the lowest one too: a walk of the rows starts at
/// `i64::MIN` and goes on from one past the last row it read.
fn next_chunk(conn: &Connection, from: i64) -> Result<Option<i64>> {
    let sql = "SELECT MIN(rowid) FROM chunks WHERE rowid >= ?1";
    let mut statement = conn.prepare_cached(sql)?;
    let next = statement.query_row([from], |row| row.get(0))?;
    Ok(next)
}

/// Events on the person's channel with a `jsonl` receipt and a span in a chunk
/// of rows `first..=through` that opens with the skill-body words.
fn candidates(conn: &Connection, first: i64, through: i64) -> Result<Vec<Candidate>> {
    let mut statement = conn.prepare_cached(
        "SELECT DISTINCT e.event_id, e.conversation_id, e.message_key, e.receipt_ref
           FROM chunks c
          CROSS JOIN chunk_spans s ON s.chunk_id = c.id
          CROSS JOIN provenance_events e ON e.event_id = s.event_id
          WHERE c.rowid >= ?1 AND c.rowid <= ?2
            AND substr(c.content, 1, ?3) = ?4
            AND e.conversation_id = c.conversation_id
            AND e.channel = 'user_message'
            AND e.receipt_kind = 'jsonl'
          ORDER BY e.event_id",
    )?;
    let prefix = SKILL_BODY_PREFIX;
    let width = i64::try_from(prefix.chars().count()).unwrap_or(i64::MAX);
    let rows = statement
        .query_map(params![first, through, width, prefix], read_candidate)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn read_candidate(row: &rusqlite::Row<'_>) -> rusqlite::Result<Candidate> {
    Ok(Candidate {
        event_id: row.get(0)?,
        conversation_id: row.get(1)?,
        message_key: row.get(2)?,
        receipt_ref: row.get(3)?,
    })
}

fn read_span(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSpan> {
    Ok(StoredSpan {
        chunk_id: row.get(0)?,
        start_char: stored_count(row.get(1)?),
        end_char: stored_count(row.get(2)?),
        content_hash: row.get(3)?,
        chunk_text: row.get(4)?,
        chunk_project: row.get(5)?,
        chunk_floor: TrustTier::from_db(row.get(6)?),
        chunk_spans: stored_count(row.get(7)?),
        #[cfg(test)]
        chunk_author: row.get(8)?,
    })
}

/// A stored offset or count. One that cannot be right matches nothing.
fn stored_count(stored: i64) -> usize {
    usize::try_from(stored).unwrap_or(usize::MAX)
}

#[cfg(test)]
#[path = "skill_rows_tests.rs"]
mod tests;
