//! The `Open [...]:` block of a startup or resume SessionStart: the pending
//! items of the predecessor's newest compact summary, as history to check.
//!
//! The summary comes from the `native_compact` row PostCompact stored, else
//! from the last `isCompactSummary` row in a bounded tail of the transcript.
//! Nothing else is read, so the hook stays cheap on a transcript of any size.
//! Every item is one short line; none is an instruction. The header is a
//! registered emission (`extraction::provenance::OPEN_BLOCK_HEADER`), so the
//! block is never re-imported as memory.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::extraction::provenance::OPEN_BLOCK_HEADER;

/// Most items the block carries.
pub(crate) const MAX_ITEMS: usize = 5;
/// Longest bullet line, `- ` included, in characters (the item is under 140).
pub(crate) const MAX_LINE_CHARS: usize = 139;
/// Longest block, in characters.
pub(crate) const MAX_BLOCK_CHARS: usize = 700;
/// How much of a transcript's end is searched for the summary row. The row is
/// followed by everything the session did after its compaction.
const TRANSCRIPT_TAIL: u64 = 8 * 1024 * 1024;
/// Opening of the line that ends a compact summary's own text: the receipt CSR
/// appends lists past requests and errors, none of them pending.
const RECEIPT_LINE: &str = "Compact receipt:";

/// Text of a transcript row's `message.content`.
fn row_text(row: &serde_json::Value) -> String {
    let content = &row["message"]["content"];
    if let Some(text) = content.as_str() {
        return text.to_string();
    }
    content
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|block| block["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

/// The newest compact summary in the last [`TRANSCRIPT_TAIL`] bytes of a
/// transcript. `None` when the tail holds none or cannot be read.
pub(crate) fn summary_from_transcript(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TRANSCRIPT_TAIL);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(TRANSCRIPT_TAIL).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // A tail that starts mid-file begins inside a row: skip it.
    let rows: Vec<serde_json::Value> = text
        .lines()
        .skip(usize::from(start > 0))
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect();
    let at = rows
        .iter()
        .rposition(|row| row["isCompactSummary"].as_bool() == Some(true))?;
    // A newer typed directive or assistant reply may have closed or replaced
    // what the compact summary left pending. Neither can be a new open item.
    if rows[at + 1..].iter().any(|row| {
        row["type"] == "assistant"
            || (row["type"] == "user"
                && row["isMeta"] != true
                && row["isSidechain"] != true
                && row["promptSource"] != "system"
                && crate::extraction::provenance::extractable(&row_text(row)).is_some())
    }) {
        return None;
    }
    Some(row_text(&rows[at])).filter(|text| !text.trim().is_empty())
}

/// `text` cut to `max` characters at a word boundary, with an ellipsis.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let keep: String = text.chars().take(max - 1).collect();
    let cut = keep
        .rfind(' ')
        .filter(|at| *at >= max / 2)
        .unwrap_or(keep.len());
    format!(
        "{}\u{2026}",
        keep[..cut].trim_end_matches([' ', ',', ';', ':', '-'])
    )
}

/// The pending items of a compact summary, each a single clean line. The
/// receipt CSR appends to the summary is cut off first, so a past request or a
/// historical error listed there never counts as an item.
pub(crate) fn items(summary: &str) -> Vec<String> {
    let own = match summary.find(RECEIPT_LINE) {
        Some(at) if at == 0 || summary[..at].ends_with('\n') => &summary[..at],
        _ => summary,
    };
    let own = crate::extraction::provenance::strip_host_memory(own);
    let own = crate::import::contamination::strip_hits(&own);
    let mut out: Vec<String> = Vec::new();
    for (head, _nested) in crate::companion::lost::summary_items(&own) {
        let line = head.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.chars().count() < 8
            || crate::import::contamination::has_csr_text(&line)
            || crate::extraction::provenance::is_csr_emission(&line)
        {
            continue;
        }
        let bullet = format!("- {}", clip(&line, MAX_LINE_CHARS - 2));
        if !out.contains(&bullet) {
            out.push(bullet);
        }
    }
    out
}

/// The block: header, then up to [`MAX_ITEMS`] bullets inside
/// [`MAX_BLOCK_CHARS`]. `None` without an item.
pub(crate) fn block(summary: &str) -> Option<String> {
    let mut text = String::from(OPEN_BLOCK_HEADER);
    let mut shown = 0;
    for bullet in items(summary).into_iter().take(MAX_ITEMS) {
        if text.chars().count() + 1 + bullet.chars().count() > MAX_BLOCK_CHARS {
            break;
        }
        text.push('\n');
        text.push_str(&bullet);
        shown += 1;
    }
    (shown > 0).then(|| {
        text.push('\n');
        text
    })
}
