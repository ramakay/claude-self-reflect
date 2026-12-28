//! Subagents as child participants of the bridge (SUBAGENTS1, 10.1.3).
//!
//! A subagent is a child row under its parent session in `bridge_agents`. It never gets a
//! `bridge_sessions` row, so it cannot enroll, lead or hold an inbox. Items a child publishes
//! keep the parent as origin and carry `data.agent` ([`item_tag`]). The store half lives in
//! `store_agents.rs`; the design is `.plans/bridge-card/subagents1/DESIGN.md`.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::item::Provider;
use super::store::BridgeStore;

/// A write in the last 2 minutes reads as `Working`; none reads as `Quiet`.
pub const WORKING_SECS: f64 = 120.0;
/// A child with no write for 30 minutes and no finish reads as done.
pub const STALE_SECS: f64 = 1_800.0;
/// `room_agents` keeps a done child for 30 minutes (`bridge ps`).
pub const KEEP_DONE_SECS: f64 = 1_800.0;
/// The pane drops a done child after 2 minutes.
pub const PANE_DONE_SECS: f64 = 120.0;
/// A refresh with only a newer `last_seen` writes when it moved by 30 s or more.
pub const TOUCH_SECS: f64 = 30.0;
/// `description` is cut to 80 bytes.
pub const MAX_DESCRIPTION_BYTES: usize = 80;
/// `agent_type`, `model` and `last_note` are cut to this many bytes.
pub const MAX_FIELD_BYTES: usize = 160;
/// A child with no write in this window cannot be visible, so a scan skips its files.
pub const SCAN_WINDOW_SECS: f64 = KEEP_DONE_SECS + STALE_SECS;

/// Vendor identity of one child: its parent's session id and the vendor's agent id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AgentKey {
    pub parent_session: String,
    pub agent_id: String,
}

/// One child row in `bridge_agents`.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentRecord {
    pub key: AgentKey,
    pub provider: Provider,
    pub room: String,
    /// The spawning child's agent id when the child is depth 2 or deeper.
    pub parent_agent: Option<String>,
    /// Spawn depth: 1 for a child of the session, 2 for a child of a child.
    pub depth: u32,
    pub agent_type: Option<String>,
    pub description: Option<String>,
    pub model: Option<String>,
    /// `"background"` or `"foreground"`.
    pub shape: Option<String>,
    /// The meta file or the rollout this row was read from.
    pub record_path: Option<String>,
    pub started_at: f64,
    pub last_seen: f64,
    pub finished_at: Option<f64>,
    pub last_note: Option<String>,
}

impl AgentRecord {
    /// A depth-1 record with no optional fields, started and seen at `now`.
    pub fn new(key: AgentKey, provider: Provider, room: impl Into<String>, now: f64) -> Self {
        Self {
            key,
            provider,
            room: room.into(),
            parent_agent: None,
            depth: 1,
            agent_type: None,
            description: None,
            model: None,
            shape: None,
            record_path: None,
            started_at: now,
            last_seen: now,
            finished_at: None,
            last_note: None,
        }
    }
}

/// What the pane and `ps` show for a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentState {
    Working,
    Quiet,
    Done,
}

impl AgentState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Quiet => "quiet",
            Self::Done => "done",
        }
    }
}

/// The child's state and the time it started: `Working` since `started_at`, `Quiet` since
/// `last_seen`, `Done` since `finished_at` (or `last_seen + STALE_SECS` when unfinished and
/// idle for `STALE_SECS`). Age is `now - since`. Pure: rows from `room_agents` already carry
/// a derived `finished_at` when the parent left or was reaped.
pub fn state(rec: &AgentRecord, now: f64) -> (AgentState, f64) {
    match rec.finished_at {
        Some(at) => (AgentState::Done, at),
        None if now - rec.last_seen >= STALE_SECS => (AgentState::Done, rec.last_seen + STALE_SECS),
        None if now - rec.last_seen <= WORKING_SECS => (AgentState::Working, rec.started_at),
        None => (AgentState::Quiet, rec.last_seen),
    }
}

/// `Claude Code (Opus) · subagent · <description>`. The model word comes from the child's own
/// `model` through `lead::label`. No description: the agent type, then nothing. Not cut here.
pub fn label(rec: &AgentRecord) -> String {
    let base = super::lead::label(rec.provider, rec.model.as_deref());
    let tail = rec.description.as_deref().or(rec.agent_type.as_deref());
    match tail.map(str::trim).filter(|s| !s.is_empty()) {
        Some(tail) => format!("{base} · subagent · {tail}"),
        None => format!("{base} · subagent"),
    }
}

/// `data.agent` for an item a child publishes: exactly `id`, `type`, `desc` and `depth`.
/// Only CSR writes it. Text fields pass the bridge sanitizer; a field with a secret is null.
pub fn item_tag(rec: &AgentRecord) -> Value {
    json!({
        "id": rec.key.agent_id,
        "type": clean_text(rec.agent_type.as_deref(), MAX_FIELD_BYTES),
        "desc": clean_text(rec.description.as_deref(), MAX_DESCRIPTION_BYTES),
        "depth": rec.depth,
    })
}

/// Sanitize one child text field and cut it to `max` bytes. A field with a secret hit, a CSR
/// sentinel or no text is dropped (`None`), never redacted in place.
pub(crate) fn clean_text(raw: Option<&str>, max: usize) -> Option<String> {
    match super::sanitize::sanitize_summary_bounded(raw?, max) {
        Ok((text, 0)) => Some(text),
        _ => None,
    }
}

/// A vendor id: 1 to 128 bytes of ASCII letters, digits, `-`, `_`, `:` or `.`.
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
}

pub(crate) fn claude_scan_projects(keep: &Path) -> Option<PathBuf> {
    if !super::scope::is_provider_enabled(keep, Provider::Claude) {
        return None;
    }
    super::claude_agents::projects_dir().filter(|projects| projects.is_dir())
}

/// Scan Claude Code `subagents/agent-<id>.meta.json` files under enrolled parents in `room`
/// (`None`: every room) without writing to `store`. Bridge off or Claude not consented: returns
/// empty before reading a projects folder.
pub fn discover_claude(
    keep: &Path,
    store: &BridgeStore,
    room: Option<&str>,
    now: f64,
) -> anyhow::Result<Vec<AgentRecord>> {
    match claude_scan_projects(keep) {
        Some(projects) => super::claude_agents::discover(&projects, store, room, now),
        None => Ok(Vec::new()),
    }
}

/// Persist the CLI scan. False means SQLite denied a write and `ps` should merge in memory.
pub(crate) fn scan_claude_for_ps(
    keep: &Path,
    store: &BridgeStore,
    now: f64,
) -> anyhow::Result<bool> {
    use rusqlite::{Error, ErrorCode};

    for rec in discover_claude(keep, store, None, now)? {
        // Keep the best-effort scan for other row-level errors.
        if let Err(err) = store.upsert_agent(&rec) {
            if matches!(
                err.downcast_ref::<Error>()
                    .and_then(Error::sqlite_error_code),
                Some(ErrorCode::ReadOnly | ErrorCode::PermissionDenied)
            ) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Scan Claude Code `subagents/agent-<id>.meta.json` files under enrolled parents in `room`
/// (`None`: every room) and upsert their rows. Returns the rows written. Bridge off or Claude
/// not consented: returns before it reads a projects folder.
pub fn scan_claude(keep: &Path, store: &BridgeStore, room: Option<&str>, now: f64) -> usize {
    match claude_scan_projects(keep) {
        Some(projects) => super::claude_agents::scan(&projects, store, room, now),
        None => 0,
    }
}

/// The relay's 2 s timer: scan for Claude children under the default keep. Returns rows
/// written. Opens nothing when the bridge is off, and never creates `bridge.db`.
pub fn scan_default() -> usize {
    let keep = crate::companion::private::default_root();
    let Some(projects) = claude_scan_projects(&keep) else {
        return 0;
    };
    let db = super::store::default_path(&keep);
    if !db.is_file() {
        return 0;
    }
    let Ok(Some(_reader)) = super::codex::reader::claude_scan(&keep, &projects) else {
        return 0;
    };
    match BridgeStore::open_for_hook(&db) {
        Ok(store) => scan_claude(&keep, &store, None, super::store::now_secs()),
        Err(_) => 0,
    }
}
