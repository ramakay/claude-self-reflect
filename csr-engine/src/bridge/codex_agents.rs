//! Codex helper threads (`source.subagent.thread_spawn`) as bridge child rows (SUBAGENTS1).
//!
//! A helper's rollout is read by [`tail`] and nothing else: it never enrolls the helper id,
//! never begins or ends a turn, never reads a model into the parent's lead state and never
//! publishes a plan, context or transcript item. It gives two things. The first is one
//! `bridge_agents` row under the spawning session: nickname and role, the model from the
//! helper's own `turn_context`, and state from `task_started`, `task_complete` and
//! `turn_aborted`. The second is the helper's completed `FileChange` edits as the parent's
//! `file_changed` items, tagged `data.agent` (see `agents::item_tag`).
//!
//! Shapes read here were checked on 8 real Codex 0.170.0 rollouts. `payload.id` is the
//! helper's thread id and `payload.session_id` is the parent's. A forked helper repeats the
//! parent's `session_meta` and history up to `subagent_history_start_ordinal`; those records
//! are the parent's and are skipped. Guardian threads (`subagent.other`) and any
//! `thread_spawn` without a valid string id and parent stay skipped.

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::Path;

use anyhow::Result;
use serde_json::Value;

use super::events::{self, Room};
use super::{is_injected_bridge_record, MAX_ROLLOUT_LINE_BYTES};
use crate::bridge::agents::{self, valid_id, AgentKey, AgentRecord};
use crate::bridge::edit_spool::Hook;
use crate::bridge::item::{Origin, Provider};
use crate::bridge::store::{BridgeStore, SessionRecord};

/// What the first `session_meta` of a `thread_spawn` rollout says about the helper.
#[derive(Debug, Clone)]
pub(super) struct Spawn {
    id: String,
    /// The thread that spawned it: a session, or another helper at depth 2 and deeper.
    parent: String,
    depth: u32,
    nickname: Option<String>,
    role: Option<String>,
    path: Option<String>,
    /// Records before this ordinal replay the parent's history.
    history_start: u64,
    started_at: Option<f64>,
    completed_edits: bool,
}

/// `Some` for a readable `thread_spawn` header, `None` for every other shape.
pub(super) fn spawn(payload: &Value) -> Option<Spawn> {
    let t = payload
        .get("source")?
        .get("subagent")?
        .get("thread_spawn")?;
    let id = payload["id"].as_str()?.trim();
    let parent = t["parent_thread_id"].as_str()?.trim();
    if !valid_id(id) || !valid_id(parent) || id == parent {
        return None;
    }
    let text = |v: &Value| {
        v.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    Some(Spawn {
        id: id.to_string(),
        parent: parent.to_string(),
        depth: t["depth"]
            .as_u64()
            .and_then(|d| u32::try_from(d).ok())
            .filter(|d| *d >= 1)
            .unwrap_or(1),
        nickname: text(&t["agent_nickname"]).or_else(|| text(&payload["agent_nickname"])),
        role: text(&t["agent_role"]).or_else(|| text(&payload["agent_role"])),
        path: text(&t["agent_path"]).or_else(|| text(&payload["agent_path"])),
        history_start: payload["subagent_history_start_ordinal"]
            .as_u64()
            .unwrap_or(0),
        started_at: payload["timestamp"]
            .as_str()
            .and_then(crate::companion::paths::epoch),
        completed_edits: events::has_completed_edits(&payload["cli_version"]),
    })
}

/// Where the tail stands in one rollout file.
pub(super) struct Pos {
    pub start: u64,
    pub mtime: f64,
}

/// What a helper's rollout said since the last pass.
#[derive(Default)]
struct Batch {
    model: Option<String>,
    /// `Some(None)`: a turn is open. `Some(Some(at))`: the last turn ended at `at`.
    state: Option<Option<f64>>,
    last_ts: Option<f64>,
    edits: Vec<(Value, Option<f64>, String)>,
}

impl Batch {
    fn seen(&mut self, at: f64) {
        self.last_ts = Some(self.last_ts.map_or(at, |t| t.max(at)));
    }
}

/// Read one helper rollout from `pos.start` and record what it says. `Ok(None)`: the spawning
/// thread is not a live enrolled session yet, nothing was written and the offset must not
/// move, so the next pass retries. `Ok(Some((cursor, published)))`: the new offset and the
/// number of new parent items.
pub(super) fn tail(
    store: &BridgeStore,
    keep: &Path,
    path: &Path,
    sp: &Spawn,
    pos: &Pos,
    now: f64,
    budget: &mut u64,
) -> Result<Option<(u64, usize)>> {
    let Some((parent, parent_agent)) = resolve_parent(store, sp, now) else {
        return Ok(None);
    };
    let (batch, cursor) = read(path, sp, pos.start, budget)?;
    let last_seen = batch.last_ts.unwrap_or(pos.mtime);

    let key = AgentKey {
        parent_session: parent.session.clone(),
        agent_id: sp.id.clone(),
    };
    let mut rec = AgentRecord::new(key, Provider::Codex, parent.room.clone(), last_seen);
    rec.parent_agent = parent_agent;
    rec.depth = sp.depth;
    rec.agent_type = Some(sp.role.clone().unwrap_or_else(|| "helper".into()));
    rec.description = description(sp);
    rec.model = batch.model.clone();
    rec.record_path = Some(path.to_string_lossy().into_owned());
    rec.started_at = sp.started_at.unwrap_or(last_seen).min(last_seen);
    rec.finished_at = batch.state.flatten();

    let mut published = 0;
    if !batch.edits.is_empty() && sp.completed_edits {
        let origin = Origin {
            provider: Provider::Codex,
            session: parent.session.clone(),
            worktree: parent.worktree.clone(),
        };
        let has_peer = store
            .has_other_active_peer(&parent.room, &parent.session, now)
            .unwrap_or(false);
        let hook = Hook {
            keep,
            provider: Provider::Codex,
            session: &parent.session,
            cwd: Path::new(&parent.worktree),
            agent: None,
            now,
        };
        let came = !has_peer && hook.waits_for_a_peer(store, &parent.room);
        let live = Room::new(store, keep, &parent.room, &origin, now, has_peer)
            .peer_came(came)
            .for_agent(&sp.id, agents::item_tag(&rec));
        let (mut files, mut tools) = (Vec::new(), Vec::new());
        for (item, at, turn) in &batch.edits {
            let at = at.unwrap_or(last_seen);
            published += live.file_changes(item, turn, at, &mut files, &mut tools)?;
        }
    }

    // A batch with no turn event must not reopen a helper that already finished.
    if batch.state.is_some() || !already_done(store, &rec, now) {
        store.upsert_agent(&rec)?;
    }
    Ok(Some((cursor, published)))
}

/// `Kuhn · grok-implementer`: the nickname, then the role or the agent path's last part.
fn description(sp: &Spawn) -> Option<String> {
    let leaf = sp
        .role
        .clone()
        .or_else(|| sp.path.as_deref()?.rsplit('/').next().map(str::to_string))
        .filter(|s| !s.is_empty());
    match (sp.nickname.as_deref(), leaf) {
        (Some(nick), Some(leaf)) => Some(format!("{nick} · {leaf}")),
        (Some(nick), None) => Some(nick.to_string()),
        (None, leaf) => leaf,
    }
}

/// The live enrolled session that owns this helper, and the spawning helper's id when the
/// helper was spawned by another helper (the session is then its root).
fn resolve_parent(
    store: &BridgeStore,
    sp: &Spawn,
    now: f64,
) -> Option<(SessionRecord, Option<String>)> {
    let live = |s: Option<SessionRecord>| s.filter(|s| s.left_at.is_none());
    if let Ok(Some(session)) = store.session_by_id(&sp.parent) {
        return live(Some(session)).map(|s| (s, None));
    }
    let spawner = store
        .room_agents(None, now)
        .ok()?
        .into_iter()
        .find(|r| r.provider == Provider::Codex && r.key.agent_id == sp.parent)?;
    let root = live(store.session_by_id(&spawner.key.parent_session).ok()?)?;
    Some((root, Some(sp.parent.clone())))
}

fn already_done(store: &BridgeStore, rec: &AgentRecord, now: f64) -> bool {
    store
        .room_agents(Some(&rec.room), now)
        .map(|rows| {
            rows.iter()
                .any(|r| r.key == rec.key && r.finished_at.is_some())
        })
        .unwrap_or(false)
}

/// Read complete lines from `start`. Returns what they said and the offset after the last
/// complete line. A partial trailing line is left for the next pass.
fn read(path: &Path, sp: &Spawn, start: u64, budget: &mut u64) -> Result<(Batch, u64)> {
    let mut batch = Batch::default();
    let mut cursor = start;
    let mut file = File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut reader = BufReader::new(file);
    let mut raw = Vec::new();
    while *budget > 0 {
        raw.clear();
        let n = reader.read_until(b'\n', &mut raw)?;
        if n == 0 || !raw.ends_with(b"\n") {
            break;
        }
        cursor += n as u64;
        *budget = budget.saturating_sub(n as u64);
        if raw.len() > MAX_ROLLOUT_LINE_BYTES {
            continue;
        }
        let Ok(val) = serde_json::from_slice::<Value>(&raw) else {
            continue;
        };
        if val["ordinal"]
            .as_u64()
            .is_some_and(|o| o < sp.history_start)
            || val["type"] == "session_meta"
            || is_injected_bridge_record(&val)
        {
            continue;
        }
        note(&mut batch, &val);
    }
    Ok((batch, cursor))
}

fn note(batch: &mut Batch, val: &Value) {
    let payload = &val["payload"];
    let stamp = val["timestamp"]
        .as_str()
        .and_then(crate::companion::paths::epoch);
    if let Some(at) = stamp {
        batch.seen(at);
    }
    match (val["type"].as_str(), payload["type"].as_str()) {
        (Some("turn_context"), _) => {
            if let Some(model) = payload["model"].as_str().filter(|m| !m.trim().is_empty()) {
                batch.model = Some(model.trim().to_string());
            }
        }
        (Some("event_msg"), Some("task_started")) => {
            let at = payload["started_at"].as_f64().or(stamp);
            if let Some(at) = at {
                batch.seen(at);
            }
            batch.state = Some(None);
        }
        (Some("event_msg"), Some("task_complete" | "turn_aborted")) => {
            let at = payload["completed_at"].as_f64().or(stamp);
            if let Some(at) = at {
                batch.seen(at);
            }
            if let Some(at) = at.or(batch.last_ts) {
                batch.state = Some(Some(at));
            }
        }
        (Some("event_msg"), Some("item_completed")) => {
            let at = payload["completed_at_ms"]
                .as_f64()
                .map(|ms| ms / 1000.)
                .or(stamp);
            if let Some(at) = at {
                batch.seen(at);
            }
            let item = &payload["item"];
            if item["type"] == "FileChange"
                && item["status"].as_str().is_none_or(|s| s == "completed")
            {
                if let Some(turn) = payload["turn_id"].as_str().filter(|t| !t.is_empty()) {
                    batch.edits.push((item.clone(), at, turn.to_string()));
                }
            }
        }
        _ => {}
    }
}
