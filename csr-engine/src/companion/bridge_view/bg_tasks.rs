//! Background shells and monitors a Claude session holds (SUBAGENTS1 S2b). Only a count is
//! ever kept: no command, no summary, no output path leaves this module.
//!
//! Markers, as read on Claude Code 2.1.332 (the latest release, CHANGELOG.md 2026-11-30):
//! - start: a `user` entry whose `toolUseResult.backgroundTaskId` is the task id (Bash with
//!   `run_in_background`, Monitor). The Agent SDK reference documents that field on the Bash
//!   tool output ("ID of the background task if command is running in background").
//!   Agent subagents carry `agentId` instead and are counted from `bridge_agents`, not here.
//! - start, moved: a command that ran past its timeout is moved to the background and its tool
//!   result says `... was moved to the background (ID: <id>)`. UNVERIFIED in the docs: seen in
//!   2.1.332 transcripts only.
//! - end: a later `user` entry whose `message.content` is a `<task-notification>` holding that
//!   `<task-id>` and a `<status>`. The SDK documents the notification (`task_notification`,
//!   `origin.kind == "task-notification"`, status `completed | failed | stopped`); the XML form
//!   in the transcript is UNVERIFIED in the docs, seen on 2.1.332 only. A notification with
//!   no status is a progress event, not an end.
//! - The official in-flight list is `background_tasks` on Stop hook input (code.claude.com
//!   hooks reference, "Stop input"); it arrives only when a turn ends, so it cannot drive a
//!   live count between turns.
//!
//! The transcript is read incrementally: the first read takes the last `TAIL_BYTES`, later
//! reads only the bytes added since (at most `STEP_BYTES`). Never a full read on the draw path.

use std::{
    collections::{BTreeSet, HashMap},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::UNIX_EPOCH,
};

use serde_json::Value;

/// The first read of a transcript takes this many bytes from its end.
const TAIL_BYTES: u64 = 2 << 20;
/// A later read takes at most this many new bytes.
const STEP_BYTES: u64 = 4 << 20;
/// A session with no transcript write for this long holds no tasks: its end markers never
/// come when it was killed.
pub(crate) const SILENT_SECS: f64 = 600.;
/// Open task ids kept per transcript.
const MAX_OPEN: usize = 256;

#[derive(Default)]
struct Cursor {
    offset: u64,
    open: BTreeSet<String>,
}

static CURSORS: OnceLock<Mutex<HashMap<PathBuf, Cursor>>> = OnceLock::new();

/// Tasks started and not yet ended in this transcript, and when the count stops being
/// valid (`SILENT_SECS` after its last write). `None`: the transcript is missing, or silent
/// for more than `SILENT_SECS`.
pub(crate) fn open_tasks(path: &Path, now: f64) -> Option<(usize, f64)> {
    let meta = std::fs::metadata(path).ok()?;
    let written = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs_f64();
    let until = written + SILENT_SECS;
    if now >= until {
        return None;
    }
    let len = meta.len();
    let mut cursors = CURSORS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cursors.len() > 512 {
        cursors.clear();
    }
    let cursor = cursors.entry(path.to_path_buf()).or_default();
    if len < cursor.offset {
        *cursor = Cursor::default();
    }
    let fresh = cursor.offset == 0 && cursor.open.is_empty();
    let (mut start, cap) = if fresh {
        (len.saturating_sub(TAIL_BYTES), TAIL_BYTES)
    } else {
        (cursor.offset, STEP_BYTES)
    };
    if len - start > cap {
        start = len - cap;
    }
    // A read that starts inside a line drops that partial line.
    let mid_line = start > 0 && (fresh || start != cursor.offset);
    if start < len {
        let mut buf = Vec::with_capacity((len - start) as usize);
        let read = File::open(path).ok().and_then(|mut f| {
            f.seek(SeekFrom::Start(start)).ok()?;
            f.take(len - start).read_to_end(&mut buf).ok()
        });
        if read.is_some() {
            let whole = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            let mut text = &buf[..whole];
            let mut consumed = start;
            if mid_line {
                let skip = text
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(text.len(), |i| i + 1);
                text = &text[skip..];
            }
            consumed += whole as u64;
            for line in text.split(|b| *b == b'\n') {
                apply(&mut cursor.open, line);
            }
            cursor.offset = consumed;
        }
    }
    Some((cursor.open.len(), until))
}

fn apply(open: &mut BTreeSet<String>, line: &[u8]) {
    const START: &[u8] = b"\"backgroundTaskId\"";
    const MOVED: &[u8] = b"moved to the background (ID: ";
    const END: &[u8] = b"<task-notification>";
    let has = |needle: &[u8]| line.windows(needle.len()).any(|w| w == needle);
    let is_start = has(START);
    let is_moved = has(MOVED);
    if !is_start && !is_moved && !has(END) {
        return;
    }
    let Ok(entry) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    if entry["type"] != "user" {
        return;
    }
    if is_start {
        if let Some(id) = entry["toolUseResult"]["backgroundTaskId"]
            .as_str()
            .filter(|id| valid(id))
        {
            if open.len() < MAX_OPEN {
                open.insert(id.to_owned());
            }
        }
    }
    if is_moved {
        // A command that ran past its timeout and was moved to the background: the id is only
        // in the tool result's words.
        let results = entry["message"]["content"].as_array().into_iter().flatten();
        for block in results.filter(|b| b["type"] == "tool_result") {
            let text = match &block["content"] {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
                _ => continue,
            };
            let id = text
                .split_once("moved to the background (ID: ")
                .and_then(|(_, rest)| rest.split_once(')'))
                .map(|(id, _)| id.trim())
                .filter(|id| valid(id));
            if let Some(id) = id.filter(|_| open.len() < MAX_OPEN) {
                open.insert(id.to_owned());
            }
        }
    }
    if let Some(text) = entry["message"]["content"].as_str() {
        if text.starts_with("<task-notification>") {
            let ended = tag(text, "status").is_some_and(|s| !s.trim().is_empty());
            if let (true, Some(id)) = (ended, tag(text, "task-id")) {
                open.remove(id.trim());
            }
        }
    }
}

fn valid(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let from = text.find(&open)? + open.len();
    let to = text[from..].find(&format!("</{name}>"))? + from;
    Some(&text[from..to])
}
