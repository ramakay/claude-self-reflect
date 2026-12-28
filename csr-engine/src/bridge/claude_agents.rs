//! Claude Code subagents on the bridge (SUBAGENTS1): hook capture and the meta-file record.
//!
//! A hook that fires inside a subagent carries `agent_id` and `agent_type`; its `session_id`,
//! `transcript_path` and `prompt_id` are the PARENT's (probe P1, Claude Code 2.1.332). The
//! child's record is `<parent transcript stem>/subagents/agent-<id>.meta.json`, read each time.
//! A child event never enrolls: without a live parent row it does nothing. Its items keep the
//! parent as origin and carry `data.agent`; the parent's turn key, guards and inbox are never
//! touched here.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde_json::{json, Value};

use super::agents::{self, valid_id, AgentKey, AgentRecord, SCAN_WINDOW_SECS, TOUCH_SECS};
use super::claude::{body_from_tool_input, relative_to_worktree};
use super::codex::reader::published;
use super::edit_spool::{Edit, Hook};
use super::item::{ItemKind, Origin, Provider, Trust};
use super::scope::{self, room_deadline, HOOK_ROOM_BUDGET};
use super::store::{self, BridgeStore, PublishRequest};
use crate::hooks::HookInput;

/// A meta file is a few hundred bytes; anything over this is not one.
const MAX_META_BYTES: u64 = 64 * 1024;

/// The child's key, when this hook fired inside a subagent with a vendor id. The id comes
/// from `agent_id`, else from a `.../subagents/agent-<id>.jsonl` transcript path.
pub(crate) fn child_key(input: &HookInput) -> Option<AgentKey> {
    input.subagent()?;
    let parent = input.session_id.as_deref().map(str::trim)?;
    let by_field = input
        .agent_id
        .as_deref()
        .map(str::trim)
        .map(|id| id.strip_prefix("agent-").unwrap_or(id));
    let by_path = || {
        let path = Path::new(input.transcript_path.as_deref()?);
        let name = path.file_name()?.to_str()?;
        name.strip_prefix("agent-")?.strip_suffix(".jsonl")
    };
    let id = by_field.filter(|id| !id.is_empty()).or_else(by_path)?;
    (valid_id(parent) && valid_id(id)).then(|| AgentKey {
        parent_session: parent.to_owned(),
        agent_id: id.to_owned(),
    })
}

/// `<proj>/<sid>.jsonl` gives `<proj>/<sid>/subagents`; a sidechain path gives its folder.
pub(crate) fn subagents_dir_from_transcript(transcript: &str) -> Option<PathBuf> {
    let path = Path::new(transcript);
    let parent = path.parent()?;
    if parent.file_name().is_some_and(|n| n == "subagents") {
        return Some(parent.to_path_buf());
    }
    let stem = path.file_stem()?;
    Some(parent.join(stem).join("subagents"))
}

fn secs(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

/// `(modified, created)` in Unix seconds; `created` falls back to `modified`.
fn file_times(path: &Path) -> Option<(f64, f64)> {
    let meta = fs::metadata(path).ok()?;
    let modified = secs(meta.modified().ok()?);
    let created = meta.created().map_or(modified, secs);
    Some((modified, created.min(modified)))
}

fn text(meta: &Value, key: &str) -> Option<String> {
    meta.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// The child's record from `dir/agent-<id>.meta.json` and the mtime of `agent-<id>.jsonl`.
/// `last_seen` is the newer mtime. `finished: true` reads as done at the meta file's mtime,
/// unless the transcript was written `TOUCH_SECS` or more after it (a resumed child whose meta
/// file was not rewritten). `None` when the meta file is missing or is not a JSON object.
pub(crate) fn record_from_files(key: &AgentKey, room: &str, dir: &Path) -> Option<AgentRecord> {
    let meta_path = dir.join(format!("agent-{}.meta.json", key.agent_id));
    if fs::metadata(&meta_path).ok()?.len() > MAX_META_BYTES {
        return None;
    }
    let meta: Value = serde_json::from_slice(&fs::read(&meta_path).ok()?).ok()?;
    if !meta.is_object() {
        tracing::debug!("bridge: subagent meta is not an object");
        return None;
    }
    let (meta_mtime, meta_created) = file_times(&meta_path)?;
    let jsonl = file_times(&dir.join(format!("agent-{}.jsonl", key.agent_id)));
    let last_seen = jsonl.map_or(meta_mtime, |(m, _)| m.max(meta_mtime));
    let started_at = jsonl.map_or(meta_created, |(_, c)| c.min(meta_created));
    let finished = meta.get("finished") == Some(&Value::Bool(true))
        && jsonl.is_none_or(|(m, _)| m < meta_mtime + TOUCH_SECS);
    let mut rec = AgentRecord::new(key.clone(), Provider::Claude, room, last_seen);
    rec.started_at = started_at.min(last_seen);
    rec.parent_agent = text(&meta, "parentAgentId");
    rec.depth = meta
        .get("spawnDepth")
        .and_then(Value::as_u64)
        .and_then(|d| u32::try_from(d).ok())
        .filter(|d| *d >= 1)
        .unwrap_or(1);
    rec.agent_type = text(&meta, "agentType");
    rec.description = text(&meta, "description");
    rec.model = text(&meta, "model").or_else(|| text(&meta, "pickedEffortModel"));
    rec.shape = text(&meta, "requestShape");
    rec.record_path = Some(meta_path.to_string_lossy().into_owned());
    rec.finished_at = finished.then_some(meta_mtime);
    Some(rec)
}

/// The record a hook event proves: alive at `now`, never finished.
fn hook_record(key: &AgentKey, room: &str, input: &HookInput, now: f64) -> AgentRecord {
    let dir = input
        .transcript_path
        .as_deref()
        .and_then(subagents_dir_from_transcript);
    let mut rec = dir
        .and_then(|dir| record_from_files(key, room, &dir))
        .unwrap_or_else(|| AgentRecord::new(key.clone(), Provider::Claude, room, now));
    if rec.agent_type.is_none() {
        rec.agent_type = input
            .agent_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
    }
    rec.finished_at = None;
    rec.last_seen = now;
    rec.started_at = rec.started_at.min(now);
    rec
}

/// A parent row that can adopt a child: in `room`, not left, and alive when PID-bound.
fn parent_is_live(store: &BridgeStore, parent: &str, room: &str) -> bool {
    matches!(
        store.session_by_id(parent),
        Ok(Some(rec)) if rec.room == room
            && rec.left_at.is_none()
            && rec
                .agent_pid
                .is_none_or(|pid| scope::is_agent_process_alive(pid, rec.agent_started_at))
    )
}

/// `PostToolUse` inside a subagent: refresh the child row and publish one `file_changed`
/// per touched file, with the parent as origin and `data.agent` naming the child. The path
/// enters the parent's touched-file list. Returns the items published.
pub(crate) fn on_post_tool_use(
    keep: &Path,
    input: &HookInput,
    touched_paths: &[String],
    now: f64,
) -> usize {
    let Some(key) = child_key(input) else {
        return 0;
    };
    if touched_paths.is_empty() || !scope::is_provider_enabled(keep, Provider::Claude) {
        return 0;
    }
    let cwd = input
        .cwd
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            touched_paths
                .first()
                .and_then(|p| Path::new(p).parent().map(Path::to_path_buf))
        });
    let Some(cwd) = cwd else {
        return 0;
    };
    let hook = Hook {
        keep,
        provider: Provider::Claude,
        session: &key.parent_session,
        cwd: &cwd,
        // The parent's own hook enrolls the parent.
        agent: None,
        now,
    };
    let late = |room: Option<(&str, &str)>| {
        hook.defer(room, Edit::claude(input, touched_paths));
        0
    };
    let deadline = room_deadline(HOOK_ROOM_BUDGET);
    let Some((room, worktree)) = scope::resolve_room(&cwd, deadline) else {
        // Git was late, or this folder has no room.
        return if Instant::now() < deadline {
            0
        } else {
            late(None)
        };
    };
    let place = (room.as_str(), worktree.as_str());
    let Ok(store) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
        return late(Some(place));
    };
    if !parent_is_live(&store, &key.parent_session, &room) {
        // A parent whose own hooks were all late has no row yet. Its next one makes it.
        return match store.session_by_id(&key.parent_session) {
            Ok(None) | Err(_) => late(Some(place)),
            Ok(Some(_)) => 0,
        };
    }
    let rec = hook_record(&key, &room, input, now);
    match store.upsert_agent(&rec) {
        Ok(_) => {}
        Err(error) if store::is_busy_error(&error) => return late(Some(place)),
        Err(_) => return 0,
    }
    hook.file_here(&store, place);
    if hook.waits_for_a_peer(&store, &room) {
        return late(Some(place));
    }
    publish_edits(&store, keep, input, touched_paths, place, (now, now))
        .unwrap_or_else(|_| late(Some(place)))
}

/// One `file_changed` note of the parent for each file its child touched, made at `at` and told
/// at `now`, as `claude::publish_edits`. The child's row is left alone: it can have ended since.
pub(super) fn publish_edits(
    store: &BridgeStore,
    keep: &Path,
    input: &HookInput,
    touched_paths: &[String],
    (room, worktree): (&str, &str),
    (at, now): (f64, f64),
) -> Result<usize> {
    let Some(key) = child_key(input) else {
        return Ok(0);
    };
    if !store.has_other_active_peer(room, &key.parent_session, now)? {
        return Ok(0);
    }
    let origin = Origin {
        provider: Provider::Claude,
        session: key.parent_session.clone(),
        worktree: worktree.to_owned(),
    };
    let tag = agents::item_tag(&hook_record(&key, room, input, at));
    let tool_name = input.tool_name.as_deref().unwrap_or("Edit");
    let nonce = (at * 1_000_000.0) as u64;
    let mut told = 0;
    for (idx, raw_path) in touched_paths.iter().enumerate() {
        let Some(rel) = relative_to_worktree(raw_path, worktree) else {
            continue;
        };
        let _ = store.record_touched_file(&key.parent_session, &rel, at);
        let body = if tool_name == "Bash" {
            None
        } else {
            body_from_tool_input(tool_name, &rel, input.tool_input.as_ref())
        };
        let verb = if tool_name == "Write" {
            "Wrote"
        } else {
            "Edited"
        };
        let req = PublishRequest {
            room: room.to_owned(),
            origin: origin.clone(),
            kind: ItemKind::FileChanged,
            summary: format!("{verb} {rel}"),
            data: json!({ "path": rel, "tool": tool_name, "agent": tag }),
            to: None,
            body,
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!(
                "claude:agent:{}:post:{tool_name}:{nonce}:{idx}:{rel}",
                key.agent_id
            ),
            caused_by: None,
            observed_at: at,
            ttl_secs: None,
        };
        if published(store.publish_at(req, Some(keep), None, now))? {
            told += 1;
        }
    }
    Ok(told)
}

/// Mid-turn delivery inside a subagent: only the child's own addressed items, never the
/// parent's inbox. `agent_delivery` owns the rules (S3).
pub(crate) fn deliver_mid_turn(
    keep: &Path,
    input: &HookInput,
    writer: &mut impl Write,
    now: f64,
) -> bool {
    match child_key(input) {
        Some(key) => super::agent_delivery::deliver_to_child(keep, &key, writer, now),
        None => false,
    }
}

/// `$CLAUDE_CONFIG_DIR/projects`, else `~/.claude/projects`.
pub(crate) fn projects_dir() -> Option<PathBuf> {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => Some(PathBuf::from(dir).join("projects")),
        _ => dirs::home_dir().map(|home| home.join(".claude").join("projects")),
    }
}

/// Discover recent `agent-<id>.meta.json` records under each live Claude parent in `room`
/// (`None`: all rooms) without writing to `store`. Files with no write in `SCAN_WINDOW_SECS` are
/// only stat'ed.
pub(crate) fn discover(
    projects: &Path,
    store: &BridgeStore,
    room: Option<&str>,
    now: f64,
) -> anyhow::Result<Vec<AgentRecord>> {
    let parents = store.live_parents(Provider::Claude, room)?;
    let mut records = Vec::new();
    for (parent, room) in parents {
        if !valid_id(&parent) {
            continue;
        }
        let Some(dir) = subagents_dir(projects, &parent, now) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|n| n.strip_prefix("agent-")?.strip_suffix(".meta.json"))
            else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            let newest = [entry.path(), dir.join(format!("agent-{id}.jsonl"))]
                .iter()
                .filter_map(|p| fs::metadata(p).ok()?.modified().ok())
                .map(secs)
                .fold(0.0, f64::max);
            if newest < now - SCAN_WINDOW_SECS {
                continue;
            }
            let key = AgentKey {
                parent_session: parent.clone(),
                agent_id: id.to_owned(),
            };
            if let Some(rec) = record_from_files(&key, &room, &dir) {
                records.push(rec);
            }
        }
    }
    Ok(records)
}

/// Upsert a row for every recent `agent-<id>.meta.json` under each live Claude parent in
/// `room` (`None`: all rooms). Files with no write in `SCAN_WINDOW_SECS` are only stat'ed.
/// Returns the rows written; an unchanged child writes nothing.
pub(crate) fn scan(projects: &Path, store: &BridgeStore, room: Option<&str>, now: f64) -> usize {
    discover(projects, store, room, now)
        .unwrap_or_default()
        .into_iter()
        .filter(|rec| store.upsert_agent(rec).unwrap_or(false))
        .count()
}

/// The project folder holding each parent's transcript, and misses with their time, per
/// `(projects, parent)`.
type DirCache = HashMap<(PathBuf, String), (Option<PathBuf>, f64)>;
static DIRS: OnceLock<Mutex<DirCache>> = OnceLock::new();
/// A parent with no transcript in any project folder is looked for again after this long.
const MISS_RETRY_SECS: f64 = 30.0;

/// `<project>/<parent>/subagents`, where `<project>` holds `<parent>.jsonl` (or the
/// `<parent>` folder). The project folder is cached; the `subagents` folder is stat'ed on
/// every call, so a session's first child shows on the next tick. A parent with no
/// transcript yet is looked for again after `MISS_RETRY_SECS`.
fn subagents_dir(projects: &Path, parent: &str, now: f64) -> Option<PathBuf> {
    let cache = DIRS.get_or_init(Mutex::default);
    let key = (projects.to_path_buf(), parent.to_owned());
    let cached = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    let project = match cached {
        Some((Some(project), _)) if project.is_dir() => Some(project),
        Some((None, at)) if (now - at).abs() < MISS_RETRY_SECS => return None,
        _ => {
            let found = fs::read_dir(projects)
                .ok()?
                .flatten()
                .map(|e| e.path())
                .find(|p| p.join(format!("{parent}.jsonl")).is_file() || p.join(parent).is_dir());
            let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache.len() > 4096 {
                cache.clear();
            }
            cache.insert(key, (found.clone(), now));
            found
        }
    };
    let dir = project?.join(parent).join("subagents");
    dir.is_dir().then_some(dir)
}

#[cfg(test)]
#[path = "claude_agents_tests.rs"]
mod tests;
