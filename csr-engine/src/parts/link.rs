//! From a message part to the stored chunk that holds the same message.
//!
//! Verdicts, notes and trust are kept for chunks, and the other tools take a
//! chunk id, so a hit on a part has to be led to its chunk. Both sides number
//! the messages of a conversation the same way. Chunk ids follow from the
//! conversation and a running number, and the messages a chunk covers rise with
//! it, so the chunk is found by halving, with a few reads by key.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};

use super::store::Piece;
use super::Kind;
use crate::import::codex_rollout::chunk_id;
use crate::storage::Storage;

/// Most chunks looked at once the message is found: a long output fills many.
const NEAR: usize = 40;

/// First and last message a chunk covers; `None` for a chunk without receipts
/// or no chunk at all.
fn covers(db: &Connection, chunk: &str) -> Result<Option<(i64, i64)>> {
    let found: Option<(Option<i64>, Option<i64>)> = db
        .prepare_cached(
            "SELECT min(e.seq), max(e.seq) FROM chunk_spans s
             JOIN provenance_events e ON e.event_id = s.event_id WHERE s.chunk_id = ?1",
        )?
        .query_row([chunk], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    Ok(found.and_then(|(first, last)| Some((first?, last?))))
}

/// `text` without white space, for a comparison that no line cut disturbs.
fn letters(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// The id of the chunk that holds `piece`, or the first chunk of its message
/// when none holds its words (the importer shortens calls and outputs).
fn find(db: &Connection, conversation_id: &str, piece: &Piece) -> Result<Option<String>> {
    // A number no receipt proves leads nowhere: a wrong chunk is worse than none.
    if super::mirrored::unproven(piece.body.block) {
        return Ok(None);
    }
    let seq = piece.body.seq;
    let id = |at: usize| chunk_id(conversation_id, at);
    // Double until a chunk lies at or past the message, then halve.
    let mut high = 1;
    loop {
        match covers(db, &id(high - 1))? {
            Some((_, last)) if last < seq => high *= 2,
            _ => break,
        }
        if high > 1 << 24 {
            return Ok(None);
        }
    }
    let mut low = high / 2;
    while low < high {
        let middle = (low + high) / 2;
        match covers(db, &id(middle))? {
            Some((_, last)) if last < seq => low = middle + 1,
            _ => high = middle,
        }
    }
    let words = letters(piece.text());
    // A tool part starts with a label the chunk writes in another way.
    let words = match piece.body.kind {
        Kind::ToolUse | Kind::ToolResult => words.split_once(']').map_or("", |(_, rest)| rest),
        Kind::Text | Kind::Thinking => words.as_str(),
    };
    let sought: String = words.chars().take(48).collect();
    let mut first = None;
    for at in low..low + NEAR {
        let candidate = id(at);
        match covers(db, &candidate)? {
            Some((from, to)) if from <= seq && seq <= to => {
                let content: Option<String> = db
                    .prepare_cached("SELECT content FROM chunks WHERE id = ?1")?
                    .query_row([&candidate], |r| r.get(0))
                    .optional()?;
                let holds = content.is_some_and(|content| letters(&content).contains(&sought));
                if holds && !sought.is_empty() {
                    return Ok(Some(candidate));
                }
                first.get_or_insert(candidate);
            }
            _ => break,
        }
    }
    Ok(first)
}

/// [`find`] in the main database. A conversation that was read from its chunks
/// has no receipts to follow; its parts are the chunks themselves.
pub fn chunk_of(storage: &Storage, conversation_id: &str, piece: &Piece) -> Result<Option<String>> {
    storage.with_connection(|db| {
        if let Some(found) = find(db, conversation_id, piece)? {
            return Ok(Some(found));
        }
        Ok(db
            .prepare_cached(
                "SELECT id FROM chunks WHERE conversation_id = ?1 AND content = ?2 LIMIT 1",
            )?
            .query_row([conversation_id, piece.body.text.as_str()], |r| r.get(0))
            .optional()?)
    })
}
