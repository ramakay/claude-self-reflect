//! Delivery into a subagent's turn, and the stamp that names a child on an MCP publish
//! (SUBAGENTS1 S3, DESIGN.md sections 2 and 3).
//!
//! A peer addresses a child by publishing an item with `to = <parent session>` and
//! `data.to_agent = <agent id>`. The child receives it after its next tool call, through the
//! same `additionalContext` envelope a session gets. Rules:
//!
//! - Only items addressed to that child. Nothing else in the parent's inbox.
//! - 1 item per tool call, 2 per child run, at most 512 bytes each, ending in `[[CSR:BRIDGE]]`.
//! - The guard row is `bridge_turn_guards (session = parent, turn_key = "agent:<id>")`. The
//!   child's `prompt_id` is the parent's, so it never feeds a key.
//! - A live child holds its items from the parent (`NOT_HELD_FOR_LIVE_CHILD` in
//!   `store_delivery.rs`). A finished child hands them back.
//! - A muted or departed parent gets nothing, and neither do its children.
//! - An item a child itself published (`data.agent`), and an echo (`chain` holds the parent),
//!   never come back.
//! - The miss path is two `stat(2)` calls and no SQLite: a per-child marker, touched when such
//!   an item is published, and the parent's addressed-signal file.

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::agents::{item_tag, valid_id, AgentKey};
use super::item::{BridgeItem, Provider};
use super::scope;
use super::store::{self, BridgeStore};
use crate::companion::private;

/// A child run gets at most this many items.
pub const CHILD_MAX_PER_RUN: i64 = 2;

/// How much of a sidechain's end the stamp reads.
const TAIL_BYTES: u64 = 256 * 1024;

/// `bridge_turn_guards.turn_key` for one child run.
pub(crate) fn guard_key(agent_id: &str) -> String {
    format!("agent:{agent_id}")
}

/// `<keep>/bridge-agent-pending/<hash>`: an item for this child may be waiting.
pub fn child_marker_path(keep: &Path, key: &AgentKey) -> PathBuf {
    let hash =
        blake3::hash(format!("{}\0{}", key.parent_session, key.agent_id).as_bytes()).to_hex();
    keep.join("bridge-agent-pending").join(&hash[..16])
}

/// One `stat(2)`.
pub fn has_child_marker(keep: &Path, key: &AgentKey) -> bool {
    child_marker_path(keep, key).is_file()
}

pub fn touch_child_marker(keep: &Path, key: &AgentKey) {
    let _ = private::write_atomic(&child_marker_path(keep, key), "1", keep);
}

pub fn clear_child_marker(keep: &Path, key: &AgentKey) {
    let _ = fs::remove_file(child_marker_path(keep, key));
}

/// The child an item is addressed to: `to = <parent>` and a valid `data.to_agent`.
pub(crate) fn addressed_child(item: &BridgeItem) -> Option<AgentKey> {
    let parent = item.to.as_deref().filter(|p| valid_id(p))?;
    let agent = item
        .data
        .get("to_agent")?
        .as_str()
        .filter(|a| valid_id(a))?;
    Some(AgentKey {
        parent_session: parent.to_owned(),
        agent_id: agent.to_owned(),
    })
}

/// Publish-time half of the miss path: mark the child so its hook looks.
pub(crate) fn mark_item_for_child(keep: &Path, item: &BridgeItem) {
    if let Some(key) = addressed_child(item) {
        touch_child_marker(keep, &key);
    }
}

/// Write at most one addressed item into the child's turn. True when it wrote one.
///
/// Checks, in order: the bridge is on and Claude is consented (a kill switch counts); the
/// child marker and the parent's signal exist (two `stat`s, no SQLite); then one store read.
/// The inbox row is marked only after the write and flush succeed.
pub fn deliver_to_child(keep: &Path, key: &AgentKey, w: &mut impl Write, now: f64) -> bool {
    if !scope::is_provider_enabled(keep, Provider::Claude) {
        return false;
    }
    if !has_child_marker(keep, key) || !store::has_addressed_signal(keep, &key.parent_session) {
        return false;
    }
    let Ok(db) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
        return false;
    };
    let (parent, agent) = (key.parent_session.as_str(), key.agent_id.as_str());
    let picked = match db.prepare_child_push(parent, agent, CHILD_MAX_PER_RUN, now) {
        Ok(picked) => picked,
        Err(_) => return false,
    };
    let Some((block, item_id)) = picked else {
        if !db
            .child_backlog(parent, agent, CHILD_MAX_PER_RUN, now)
            .unwrap_or(true)
        {
            clear_child_marker(keep, key);
        }
        return false;
    };
    let payload = json!({
        "hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": block,
        }
    });
    if w.write_all(format!("{payload}\n").as_bytes()).is_err() || w.flush().is_err() {
        return false;
    }
    let _ = db.mark_mid_turn_pushed(parent, &guard_key(agent), &item_id, Some(keep), now);
    if !db
        .child_backlog(parent, agent, CHILD_MAX_PER_RUN, now)
        .unwrap_or(true)
    {
        clear_child_marker(keep, key);
    }
    true
}

/// The last `TAIL_BYTES` of a file, as text (lossy).
fn tail_text(path: &Path) -> Option<String> {
    let mut file = fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let len = file.metadata().ok()?.len();
    if len > TAIL_BYTES {
        file.seek(SeekFrom::Start(len - TAIL_BYTES)).ok()?;
    }
    let mut buf = Vec::with_capacity(TAIL_BYTES as usize);
    file.take(TAIL_BYTES).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// `data.agent` for an MCP publish made inside a subagent, or `None`.
///
/// `tool_use_id` is the request's `_meta["claudecode/toolUseId"]`. It names the tool call, not
/// the caller: the caller binds to the parent through the process chain. The stamp proves the
/// child by finding that id in the tail of exactly one live child's sidechain file
/// (`agent-<id>.jsonl` beside the row's meta file). Not found, found twice, or any other
/// failure: no stamp, and the item stays the parent's own.
pub(crate) fn stamp_for(
    db: &BridgeStore,
    parent: &str,
    room: &str,
    tool_use_id: &str,
    now: f64,
) -> Option<Value> {
    if tool_use_id.len() < 8 || !valid_id(tool_use_id) {
        return None;
    }
    let rows = db.room_agents(Some(room), now).ok()?;
    let mut found = rows.iter().filter(|rec| {
        rec.provider == Provider::Claude
            && rec.key.parent_session == parent
            && rec
                .record_path
                .as_deref()
                .and_then(|p| p.strip_suffix(".meta.json"))
                .is_some_and(|stem| {
                    tail_text(Path::new(&format!("{stem}.jsonl")))
                        .is_some_and(|tail| tail.contains(tool_use_id))
                })
    });
    let rec = found.next()?;
    found.next().is_none().then(|| item_tag(rec))
}
