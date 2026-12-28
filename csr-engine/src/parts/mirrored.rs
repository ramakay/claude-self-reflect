//! A conversation whose transcript is gone, read from the engine's mirror.
//!
//! The mirror keeps every transcript whole, with credentials and images taken
//! out line by line, so it holds what the chunks cut and mixed: each message
//! apart, tool outputs in full. It is read with the same extractor as the
//! original file. A conversation is read from, in this order: its original
//! file, else the mirror, else its stored chunks. What was once read from a
//! file stays when that file goes.
//!
//! A part's message number leads to its chunk and to what is known of it
//! (`link`). From a mirror a number is used only where a receipt of the import
//! proves it; the others carry [`UNPROVEN`] and lead to no message.

use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::Value;

use super::store::{PartRow, PartStore};
use crate::import::codex_rollout::{message_key, message_parts};
use crate::mirror::{ReadFailure, Snapshot};
use crate::storage::Storage;

/// Added to the block number of a part whose message number no receipt proves.
pub(crate) const UNPROVEN: u32 = 1 << 30;

/// Whether the part with this block number must not be led to a message.
pub(crate) fn unproven(block: impl Into<i64>) -> bool {
    block.into() & i64::from(UNPROVEN) != 0
}

/// Of the messages the database holds receipts of, the share a mirror must
/// hold to stand for the conversation.
const HELD_SHARE: (usize, usize) = (9, 10);
/// How far apart, in milliseconds, a row of a normalized snapshot and the
/// receipt of the same words may be written.
const SAME_MOMENT: i64 = 2_000;
/// The channel of the harness's own messages, which a snapshot leaves out.
const HARNESS: &str = "unclassified";

/// Where a conversation without its original file is to be read from.
pub(crate) enum Instead {
    /// The index holds it as read from a file that is gone: it stays.
    Keep,
    Mirror(MirrorSource),
    Chunks,
}

/// One mirrored transcript.
pub(crate) struct MirrorSource {
    file: PathBuf,
    conversation_id: String,
    /// The mirror of a Codex or agy session holds normalized rows, not the
    /// vendor's own lines, and drops some of them.
    normalized: bool,
    pub(crate) stamp: String,
}

/// Where the mirror would keep the transcript of a conversation: a Codex or
/// agy session by its id, a Claude Code one by its place below `projects`.
pub(crate) fn mirror_file(
    data_dir: &Path,
    conversation_id: &str,
    original: Option<&Path>,
) -> Option<PathBuf> {
    let transcripts = crate::mirror::transcripts_dir(data_dir);
    for (prefix, folder) in [("codex:", "agent-codex"), ("agy:", "agent-agy")] {
        if let Some(id) = conversation_id.strip_prefix(prefix) {
            let plain = !id.is_empty() && !id.contains(['/', '\\']) && !id.starts_with('.');
            return plain.then(|| transcripts.join(folder).join(format!("{id}.jsonl.zst")));
        }
    }
    let parts: Vec<Component<'_>> = original?.components().collect();
    let below = parts
        .iter()
        .rposition(|part| part.as_os_str() == "projects")?
        + 1;
    let mut file = transcripts;
    let rest = &parts[below..];
    if rest.is_empty() || rest.iter().any(|p| !matches!(p, Component::Normal(_))) {
        return None;
    }
    file.extend(rest);
    let mut name = file.file_name()?.to_os_string();
    name.push(".zst");
    file.set_file_name(name);
    Some(file)
}

/// The folder of the main database, spelled as the database names itself: the
/// index knows a mirror by this path.
pub(crate) fn data_dir_of(storage: &Storage) -> Option<PathBuf> {
    let db = crate::engine::storage_db_path(storage)?;
    db.parent().map(Path::to_path_buf)
}

/// Where to read a conversation whose original file cannot be read.
pub(crate) fn instead(
    storage: &Storage,
    store: &PartStore,
    conversation_id: &str,
    original: Option<&Path>,
) -> Result<Instead> {
    if let Some(path) = original {
        if store.source_stamp(&path.to_string_lossy())?.is_some() && !path.exists() {
            return Ok(Instead::Keep);
        }
    }
    let Some(data_dir) = data_dir_of(storage) else {
        return Ok(Instead::Chunks);
    };
    let Some(file) = mirror_file(&data_dir, conversation_id, original) else {
        return Ok(Instead::Chunks);
    };
    Ok(match MirrorSource::at(file.clone(), conversation_id) {
        Some(source) => Instead::Mirror(source),
        // A mirror that was read and then purged: its rows stay too.
        None if store.source_stamp(&file.to_string_lossy())?.is_some() => Instead::Keep,
        None => Instead::Chunks,
    })
}

/// A message the import left a receipt of.
pub(crate) struct Receipt {
    pub seq: u32,
    pub at: String,
    /// The message's id, or the hash of its text.
    pub key: String,
    pub channel: String,
}

/// Only receipts a chunk of the conversation stands on: an earlier import may
/// have left others, numbered in another way.
pub(crate) const RECEIPTS: &str = "SELECT DISTINCT e.seq, e.observed_at, e.message_key, e.channel
     FROM chunks c
     JOIN chunk_spans s ON s.chunk_id = c.id
     JOIN provenance_events e ON e.event_id = s.event_id
     WHERE c.conversation_id = ?1 ORDER BY e.seq";

pub(crate) fn receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<Receipt> {
    Ok(Receipt {
        seq: row.get(0)?,
        at: row.get(1)?,
        key: row.get(2)?,
        channel: row.get(3)?,
    })
}

fn receipts(storage: &Storage, conversation_id: &str) -> Result<Vec<Receipt>> {
    storage.with_connection(|db| {
        let mut stmt = db.prepare_cached(RECEIPTS)?;
        let rows = stmt
            .query_map([conversation_id], receipt)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    })
}

/// A row of a mirror that the extractor numbers.
#[derive(Default)]
struct Row {
    at: Option<String>,
    /// For a normalized snapshot: the key its receipt would carry.
    key: Option<String>,
}

/// The number one row of a mirror is filed under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Number {
    seq: u32,
    proven: bool,
}

/// Claude Code: the mirror keeps every line, so the rows count as the
/// original's do. That is proven as far as the receipts agree: each at the
/// row of its number, at the time the row says. `None` when the mirror holds
/// less than the receipts name, or agrees with too few.
fn counted(rows: &[Row], receipts: &[Receipt]) -> Option<Vec<Number>> {
    if receipts
        .last()
        .is_some_and(|last| rows.len() <= last.seq as usize)
    {
        return None;
    }
    let mut agrees: Vec<(u32, bool)> = Vec::new();
    for receipt in receipts {
        let row = rows.get(receipt.seq as usize);
        let agreed = row.is_some_and(|row| row.at.as_deref() == Some(receipt.at.as_str()));
        match agrees.last_mut() {
            Some((seq, any)) if *seq == receipt.seq => *any |= agreed,
            _ => agrees.push((receipt.seq, agreed)),
        }
    }
    let agreed = agrees.iter().filter(|(_, agreed)| *agreed).count();
    if agreed * HELD_SHARE.1 < agrees.len() * HELD_SHARE.0 {
        return None;
    }
    // Past the first receipt that does not agree the count may have slipped,
    // and past the last that does nothing can show it has not.
    let proven_to = agrees
        .iter()
        .take_while(|(_, agreed)| *agreed)
        .last()
        .map(|(seq, _)| *seq);
    Some(
        (0..rows.len())
            .map(|row| {
                let seq = u32::try_from(row).unwrap_or(u32::MAX);
                Number {
                    seq,
                    proven: proven_to.is_some_and(|to| seq <= to),
                }
            })
            .collect(),
    )
}

fn millis(time: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(time)
        .ok()
        .map(|time| time.timestamp_millis())
}

/// A normalized snapshot dropped some of the vendor's messages. A row takes the
/// number of the receipt that has its words and was written at its moment;
/// without one it only keeps its place and leads to no message. `None` when too
/// few of the receipts' words are in the snapshot.
fn matched(rows: &[Row], receipts: &[Receipt]) -> Option<Vec<Number>> {
    let mut by_key: HashMap<&str, Vec<(u32, Option<i64>)>> = HashMap::new();
    let mut said: HashSet<&str> = HashSet::new();
    for receipt in receipts {
        let key = receipt.key.as_str();
        by_key
            .entry(key)
            .or_default()
            .push((receipt.seq, millis(&receipt.at)));
        if receipt.channel != HARNESS {
            said.insert(key);
        }
    }
    let present: HashSet<&str> = rows.iter().filter_map(|row| row.key.as_deref()).collect();
    let held = said.iter().filter(|key| present.contains(*key)).count();
    if held * HELD_SHARE.1 < said.len() * HELD_SHARE.0 {
        return None;
    }
    let mut next = 0u32;
    let numbers = rows
        .iter()
        .map(|row| {
            let at = row.at.as_deref().and_then(millis);
            let proof = row.key.as_deref().zip(at).and_then(|(key, at)| {
                by_key
                    .get(key)?
                    .iter()
                    .filter(|(seq, _)| *seq >= next)
                    .filter_map(|(seq, then)| Some(((then.as_ref()? - at).abs(), *seq)))
                    .filter(|(apart, _)| *apart <= SAME_MOMENT)
                    .min()
                    .map(|(_, seq)| seq)
            });
            let number = Number {
                seq: proof.unwrap_or(next),
                proven: proof.is_some(),
            };
            next = number.seq.saturating_add(1);
            number
        })
        .collect();
    Some(numbers)
}

/// What a Claude Code line says of itself, without reading the rest of it.
#[derive(Deserialize)]
struct Head {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
}

fn numbered(kind: Option<&str>) -> bool {
    matches!(kind, Some("human" | "user" | "assistant"))
}

impl MirrorSource {
    /// The mirror in `file`, if it is there.
    pub(crate) fn at(file: PathBuf, conversation_id: &str) -> Option<Self> {
        let meta = std::fs::metadata(&file)
            .ok()
            .filter(|meta| meta.is_file())?;
        let changed = meta.modified().ok()?;
        let changed = changed.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(Self {
            stamp: format!("mirror:{}:{}", changed.as_nanos(), meta.len()),
            conversation_id: conversation_id.to_owned(),
            normalized: conversation_id.starts_with("codex:")
                || conversation_id.starts_with("agy:"),
            file,
        })
    }

    /// The name the index knows this source by.
    pub(crate) fn path(&self) -> String {
        self.file.to_string_lossy().into_owned()
    }

    /// Hand over the parts of the mirrored transcript. `false`, with nothing
    /// handed over, when it is cut off or holds less than the database knows
    /// of the conversation: the chunks answer for it then.
    pub(crate) fn read(
        &self,
        storage: &Storage,
        take: &mut dyn FnMut(PartRow) -> Result<()>,
    ) -> Result<bool> {
        self.read_with(&receipts(storage, &self.conversation_id)?, take)
    }

    /// What each numbered row says of itself. `None`: the mirror is cut off.
    fn rows(&self, mut reader: impl BufRead, failure: &ReadFailure) -> Option<Vec<Row>> {
        let mut rows = Vec::new();
        let mut names = HashMap::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                // A torn frame: `failure` says so below.
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let Some(text) = std::str::from_utf8(&line).ok().map(str::trim) else {
                continue;
            };
            if self.normalized {
                let Ok(row) = sonic_rs::from_str::<Value>(text) else {
                    continue;
                };
                if numbered(row.get("type").and_then(Value::as_str)) {
                    rows.push(Row {
                        at: row
                            .get("timestamp")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        key: message_key::of(&row, &mut names),
                    });
                }
            } else if let Ok(head) = sonic_rs::from_str::<Head>(text) {
                if numbered(head.kind.as_deref()) {
                    rows.push(Row {
                        at: head.timestamp,
                        key: None,
                    });
                }
            }
        }
        let why = failure.lock().ok().and_then(|slot| slot.clone());
        if let Some(why) = &why {
            tracing::warn!(file = %self.file.display(), "a mirrored transcript is cut off: {why}");
        }
        why.is_none().then_some(rows)
    }

    /// [`Self::read`] with the receipts in hand.
    pub(crate) fn read_with(
        &self,
        receipts: &[Receipt],
        take: &mut dyn FnMut(PartRow) -> Result<()>,
    ) -> Result<bool> {
        // Unpacked twice, once to count and once to hand over: a live session
        // is read at each pass, and a plain copy of it would be written each time.
        let open = || format!("open {}", self.file.display());
        let held = Snapshot::open(&self.file).with_context(open)?;
        let (reader, failure) = held.reader().with_context(open)?;
        let Some(rows) = self.rows(reader, &failure) else {
            return Ok(false);
        };
        let numbers = if self.normalized {
            matched(&rows, receipts)
        } else {
            counted(&rows, receipts)
        };
        let Some(numbers) = numbers else {
            return Ok(false);
        };
        let (reader, _) = held.reader().with_context(open)?;
        message_parts::claude_from(reader, &mut |mut row| {
            let number = numbers
                .get(row.seq as usize)
                .context("a row the count did not see")?;
            row.seq = number.seq;
            if !number.proven {
                row.block |= UNPROVEN;
            }
            take(row)
        })?;
        Ok(true)
    }
}

#[cfg(test)]
#[path = "mirrored_tests.rs"]
pub(super) mod tests;
