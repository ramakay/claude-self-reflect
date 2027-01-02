//! Codex CLI adapter for the CSR live bridge:
//! 1. Incremental rollout tailer (`tail_once`) called on a 2 s timer by the
//!    companion relay (`companion/app/pane_cmd.rs`) and `companion bridge tail`.
//!    Reads `$CODEX_HOME/sessions/**/rollout-*.jsonl` incrementally using
//!    `bridge_offsets` (inode + offset), advancing the offset ONLY after commit,
//!    recovering cleanly from rotation/truncation and partial trailing lines,
//!    extracting completed edits and replies, `update_plan`, `token_count`
//!    context-state edges, and subscriber-only full turn transcripts.
//!    Reads `thread_spawn` helper rollouts as child rows (`codex_agents.rs`), skips other
//!    subagents (guardian) and skips injected `hooks.additional_context` / `[[CSR:BRIDGE]]`
//!    messages (echo guard).
//! 2. Codex lifecycle hook handlers (`companion bridge hook codex <event>`):
//!    - `session-start`: enrolls `(codex_pid, started_at_us)` + git room.
//!    - `prompt-submit`: pending lead handoff, first room brief (2,048 B), or Tier 3 push (512 B).
//!    - `post-tool-use` (Tier 1, verified on Codex 0.170.0): fast signal-file
//!      stat on miss; `hookSpecificOutput.additionalContext` ≤ 512 B on hit.
//!    - `stop` (Tier 2 urgent or wake candidate): once per turn when `!stop_hook_active`.
//!    - `stop`, `pre-compact`, `post-compact` and `session-start` with the source `compact` also
//!      drive the compactor (`companion::codex_compact`), with the bridge on or off.

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use super::claude::{read_turn_key, relative_to_worktree, write_turn_key};
use super::goals::duck::hook as duck;
use super::host_memory::Memory;
use super::item::{
    format_turn_body, truncate_utf8, turn_summary_from_prompt, BodyKind, ItemKind, Origin,
    Provider, Trust, TurnToolBrief,
};
use super::scope::{self, room_deadline, RoomBinding, HOOK_ROOM_BUDGET};
use super::store::{self, BridgeStore, PublishRequest};
use super::MAX_BODY_BYTES;
use crate::companion::private;
use crate::extraction::provenance::BRIDGE_SENTINEL;
use crate::hooks::install_codex;
use crate::hooks::post_tool_use::confirmed_edits::HOOK_EVENT;

#[path = "codex_events.rs"]
mod events;
#[path = "codex_agents.rs"]
mod helper;
#[path = "codex_host.rs"]
pub(crate) mod host;
#[path = "codex_reader.rs"]
pub(super) mod reader;

/// Enroll and tail rollouts written within the last 10 minutes only (prevents
/// phantom peers from stale historical rollouts).
const TAIL_MAX_AGE_SECS: f64 = 600.0;
const TAIL_READ_BUDGET_BYTES: u64 = 4 * 1024 * 1024;
/// What one pass gives git on top of a hook's time, all rollouts together. No person waits for a
/// pass, and a git that always needs more than a hook's time would hold every note back.
const TAIL_GIT_PATIENCE: Duration = Duration::from_secs(2);
const MAX_ROLLOUT_LINE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CodexHookInput {
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    pub transcript_path: Option<String>,
    pub cwd: Option<String>,
    pub hook_event_name: Option<String>,
    pub prompt: Option<String>,
    pub tool_name: Option<String>,
    pub tool_input: Option<Value>,
    pub tool_use_id: Option<String>,
    pub tool_response: Option<Value>,
    pub stop_hook_active: Option<bool>,
    pub last_assistant_message: Option<String>,
    pub source: Option<String>,
    pub agent_id: Option<String>,
    /// PreCompact and PostCompact: `manual` or `auto`.
    pub trigger: Option<String>,
}

fn is_subagent_source(source: Option<&str>) -> bool {
    source.is_some_and(|s| s.to_ascii_lowercase().contains("subagent"))
}

/// Extract file paths touched by a Codex `apply_patch` payload.
pub fn parse_apply_patch_paths(patch: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in patch.lines() {
        let trimmed = line.trim();
        for prefix in [
            "*** Update File:",
            "*** Add File:",
            "*** Delete File:",
            "*** Move to:",
        ] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                let p = rest.trim();
                if !p.is_empty() && !paths.iter().any(|existing| existing == p) {
                    paths.push(p.to_string());
                }
            }
        }
    }
    paths
}

#[derive(Default)]
struct RolloutMeta {
    session_id: Option<String>,
    originator: Option<String>,
    cwd: Option<String>,
    completed_edits: bool,
    subagent: bool,
    /// Set for a readable `thread_spawn` helper; it is a child row, never a session.
    helper: Option<helper::Spawn>,
}

fn rollout_cwd(payload: &Value) -> Option<&str> {
    payload["cwd"].as_str().filter(|cwd| !cwd.trim().is_empty())
}

/// Find the latest turn cwd in a bounded window before an older engine's cursor.
/// The caller already has the header cwd to use when this window has no turn cwd.
fn recover_turn_cwd(file: &mut File, offset: u64) -> std::io::Result<Option<String>> {
    let start = offset.saturating_sub(TAIL_READ_BUDGET_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut reader = BufReader::new(file.take(offset - start));
    if start > 0 {
        // The window may begin inside a record.
        reader.skip_until(b'\n')?;
    }
    let mut line = Vec::new();
    let mut cwd = None;
    loop {
        line.clear();
        let read = reader
            .by_ref()
            .take(MAX_ROLLOUT_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            break;
        }
        if !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
            continue;
        }
        if line.len() > MAX_ROLLOUT_LINE_BYTES {
            continue;
        }
        let Ok(val) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        if let Some(path) = rollout_cwd(&val["payload"]).filter(|_| val["type"] == "turn_context") {
            cwd = Some(path.to_owned());
        }
    }
    Ok(cwd)
}

/// Read the leading `session_meta` header from a rollout file so incremental
/// tailing from `offset > 0` still knows `(session_id, cwd, subagent)`.
fn read_rollout_meta(path: &Path) -> RolloutMeta {
    let mut meta = RolloutMeta::default();
    if path.to_string_lossy().contains("/subagents/") {
        meta.subagent = true;
        return meta;
    }
    // A hook waits for this read. A missing transcript or a pipe is an unknown mode.
    let Ok(file) = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    else {
        return meta;
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return meta;
    }
    let mut reader = BufReader::new(file.take(MAX_ROLLOUT_LINE_BYTES as u64));
    let mut line = String::new();
    for _ in 0..8 {
        line.clear();
        let Ok(n) = reader.read_line(&mut line) else {
            break;
        };
        if n == 0 || !line.ends_with('\n') {
            break;
        }
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if val["type"] == "session_meta" {
            let p = &val["payload"];
            meta.originator = p["originator"].as_str().map(str::to_owned);
            meta.session_id = p["id"]
                .as_str()
                .or_else(|| p["session_id"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            meta.cwd = rollout_cwd(p).map(str::to_owned);
            meta.completed_edits = events::has_completed_edits(&p["cli_version"]);
            if p["source"]
                .as_str()
                .is_some_and(|s| s.to_ascii_lowercase().contains("subagent"))
                || p.get("source").and_then(|v| v.get("subagent")).is_some()
            {
                meta.subagent = true;
                meta.helper = helper::spawn(p);
            }
            break;
        }
    }
    meta
}

fn collect_recent_rollouts(sessions_dir: &Path, cutoff: f64) -> Vec<(PathBuf, fs::Metadata)> {
    let mut found = Vec::new();
    let mut stack = vec![sessions_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let mtime = meta.mtime() as f64 + meta.mtime_nsec() as f64 / 1e9;
                if name.starts_with("rollout-") && name.ends_with(".jsonl") && mtime >= cutoff {
                    found.push((path, meta));
                }
            }
        }
    }
    found.sort_by(|a, b| {
        let ma = a.1.mtime() as f64 + a.1.mtime_nsec() as f64 / 1e9;
        let mb = b.1.mtime() as f64 + b.1.mtime_nsec() as f64 / 1e9;
        mb.total_cmp(&ma).then_with(|| a.0.cmp(&b.0))
    });
    found
}

pub(super) fn worker_rollout(
    sessions: &Path,
    sid: &str,
    cutoff: f64,
) -> Option<(PathBuf, fs::Metadata)> {
    let suffix = format!("-{sid}");
    collect_recent_rollouts(sessions, cutoff)
        .into_iter()
        .find(|(path, _)| {
            let matches = path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| {
                    stem.ends_with(&suffix)
                        || stem
                            .rsplit_once('_')
                            .is_some_and(|(prefix, _)| prefix.ends_with(&suffix))
                });
            if !matches {
                return false;
            }
            let meta = read_rollout_meta(path);
            !meta.subagent && meta.session_id.as_deref() == Some(sid)
        })
}

fn is_injected_bridge_record(val: &Value) -> bool {
    let payload = &val["payload"];
    if payload["role"].as_str() == Some("developer")
        && payload["internal_chat_message_metadata_passthrough"]["content_item_kinds"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|k| k == "hooks.additional_context"))
    {
        return true;
    }
    val.to_string().contains(BRIDGE_SENTINEL)
}

/// Run one incremental tail pass over recent Codex rollouts using the default
/// `<keep>` and `$CODEX_HOME` (used by the 2 s relay timer), and reap any dead
/// PID-bound bridge sessions.
pub fn tail_default() -> usize {
    let keep = private::default_root();
    if !scope::is_enabled(&keep) {
        return 0;
    }
    let now = store::now_secs();
    let codex_dir = dirs::home_dir().map(|h| install_codex::codex_home(&h));
    match codex_dir {
        Some(dir) if dir.is_dir() => guarded_tail(&keep, &dir, now, true).unwrap_or_else(|error| {
            tracing::debug!(error = %store::safe_err(&error), "Codex bridge poll deferred");
            0
        }),
        _ => {
            let db_path = store::default_path(&keep);
            if db_path.is_file() {
                if let Ok(store) = BridgeStore::open_for_hook(&db_path) {
                    let _ = store.reap_dead_sessions(None, now);
                }
            }
            0
        }
    }
}

/// Tail active Codex rollouts under `<codex_dir>/sessions/**/rollout-*.jsonl`,
/// persisting newly extracted items and advancing `bridge_offsets` ONLY after
/// each file's items commit. Also reaps dead PID-bound sessions when `bridge.db`
/// already exists. Returns the number of newly published items.
pub fn tail_once(keep: &Path, codex_dir: &Path, now: f64) -> Result<usize> {
    guarded_tail(keep, codex_dir, now, false)
}

fn guarded_tail(keep: &Path, codex_dir: &Path, now: f64, periodic: bool) -> Result<usize> {
    if !scope::is_enabled(keep) {
        return Ok(0);
    }
    let Some(_reader) = reader::claim(keep, codex_dir, periodic)? else {
        return Ok(0);
    };
    tail_once_with_writer(
        keep,
        codex_dir,
        now,
        super::pane_seat::local_writer_is_open_at,
    )
}

fn tail_once_with_writer(
    keep: &Path,
    codex_dir: &Path,
    now: f64,
    writer_is_open: impl Fn(&store::SessionRecord, &Path, Instant) -> bool,
) -> Result<usize> {
    if !scope::is_enabled(keep) {
        return Ok(0);
    }
    let db_path = store::default_path(keep);
    let sessions_dir = codex_dir.join("sessions");
    let files = if sessions_dir.is_dir() && scope::is_provider_enabled(keep, Provider::Codex) {
        collect_recent_rollouts(&sessions_dir, now - TAIL_MAX_AGE_SECS)
    } else {
        Vec::new()
    };
    if files.is_empty() {
        if db_path.is_file() {
            if let Ok(store) = BridgeStore::open_for_hook(&db_path) {
                let _ = store.reap_dead_sessions(None, now);
            }
        }
        return Ok(0);
    }
    let store = BridgeStore::open_for_hook(&db_path)?;
    let _ = store.reap_dead_sessions(None, now);
    let runs = super::run_state::list(keep).unwrap_or_default();
    let mut total_published = 0usize;
    let mut remaining_budget = TAIL_READ_BUDGET_BYTES;
    let mut patience = TAIL_GIT_PATIENCE;

    let mut deferred = 0usize;
    'files: for (path, file_meta) in files {
        // Store failures leave this file at its last committed offset. Still
        // service other feeds before reporting the failure to the caller.
        macro_rules! attempt {
            ($res:expr) => {
                match $res {
                    Ok(value) => value,
                    Err(_) => {
                        deferred += 1;
                        continue 'files;
                    }
                }
            };
        }
        if remaining_budget == 0 {
            break;
        }
        let path_key = path.to_string_lossy().into_owned();
        let inode = file_meta.ino();
        let file_len = file_meta.len();
        let file_mtime = file_meta.mtime() as f64 + file_meta.mtime_nsec() as f64 / 1e9;
        // New file, rotated inode, or truncated file: restart at byte zero.
        let observed = store.rollout_cursor(&path_key)?;
        let original = observed.as_ref().map(|c| (c.inode, c.offset));
        let saved = observed.filter(|saved| saved.inode == inode && file_len >= saved.offset);
        let start_offset = saved.as_ref().map_or(0, |saved| saved.offset);
        if start_offset == file_len {
            continue;
        }

        let mut probe = read_rollout_meta(&path);
        if let Some(sp) = probe.helper.take() {
            // A helper thread is a child row under its parent, never a session or a turn.
            // No live parent yet: leave the offset so the next pass retries.
            let pos = helper::Pos {
                start: start_offset,
                mtime: file_mtime,
            };
            match helper::tail(&store, keep, &path, &sp, &pos, now, &mut remaining_budget) {
                Ok(Some((cursor, published))) => {
                    total_published += published;
                    store.advance_rollout(&path_key, original, inode, cursor, None)?;
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::debug!(error = %store::safe_err(&error), "codex helper tail failed");
                }
            }
            continue;
        }
        let mut header = if start_offset > 0 || probe.subagent {
            probe
        } else {
            RolloutMeta::default()
        };
        if header.subagent {
            store.advance_rollout(&path_key, original, inode, file_len, None)?;
            continue;
        }

        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        if !file
            .metadata()
            .is_ok_and(|meta| meta.ino() == inode && meta.len() >= start_offset)
        {
            continue;
        }
        if start_offset > 0 {
            header.cwd = match saved.and_then(|saved| saved.cwd) {
                Some(cwd) => Some(cwd).filter(|cwd| !cwd.is_empty()).or(header.cwd),
                None => {
                    let Ok(cwd) = recover_turn_cwd(&mut file, start_offset) else {
                        continue;
                    };
                    cwd.or(header.cwd)
                }
            };
        }
        if file.seek(SeekFrom::Start(start_offset)).is_err() {
            continue;
        }

        let mut reader = BufReader::new(file);
        let mut cursor = start_offset;
        let mut raw_buf = Vec::new();
        let mut last_user_prompt: Option<String> = None;
        let mut recent_files: Vec<String> = Vec::new();
        let mut recent_tools: Vec<TurnToolBrief> = Vec::new();
        let mut had_error = false;
        let mut cached_room: Option<RoomBinding> = None;
        let mut turn_hint: Option<String> = None;
        let mut latest_ctx: Option<(String, &'static str, i64)> = None;
        let mut dead_worker_checked = false;
        let mut dead_worker = false;
        let mut enrolled_once = false;
        let mut peer_came: Option<bool> = None;

        while remaining_budget > 0 {
            raw_buf.clear();
            let line_offset = cursor;
            let Ok(read_n) = reader.read_until(b'\n', &mut raw_buf) else {
                break;
            };
            if read_n == 0 {
                break;
            }
            // Partial line without trailing newline: stop WITHOUT advancing cursor
            // so the completed line is read cleanly on the next 2 s tick.
            if !raw_buf.ends_with(b"\n") {
                break;
            }
            cursor += read_n as u64;
            remaining_budget = remaining_budget.saturating_sub(read_n as u64);

            if raw_buf.len() > MAX_ROLLOUT_LINE_BYTES {
                continue;
            }
            let Ok(line_str) = std::str::from_utf8(&raw_buf) else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(line_str) else {
                continue;
            };
            let rec_type = val["type"].as_str().unwrap_or("");
            let payload = &val["payload"];
            let injected = is_injected_bridge_record(&val);
            // A marked routing record still carries the current cwd.
            if injected && !matches!(rec_type, "session_meta" | "turn_context") {
                continue;
            }
            if !injected
                && (rec_type == "turn_context"
                    || (rec_type == "event_msg" && payload["type"] == "task_started"))
            {
                turn_hint = payload["turn_id"].as_str().map(str::to_owned).or(turn_hint);
            }

            let mut previous_binding = None;
            match rec_type {
                "session_meta" => {
                    header.completed_edits = events::has_completed_edits(&payload["cli_version"]);
                    if let Some(id) = payload["id"]
                        .as_str()
                        .or_else(|| payload["session_id"].as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        header.session_id = Some(id.to_string());
                    }
                    if let Some(c) = rollout_cwd(payload) {
                        header.cwd = Some(c.to_string());
                        previous_binding = cached_room.take();
                    }
                    if payload["source"]
                        .as_str()
                        .is_some_and(|s| s.to_ascii_lowercase().contains("subagent"))
                        || payload
                            .get("source")
                            .and_then(|v| v.get("subagent"))
                            .is_some()
                    {
                        header.subagent = true;
                        break;
                    }
                }
                "turn_context" => {
                    if let Some(c) = rollout_cwd(payload) {
                        if header.cwd.as_deref() != Some(c) {
                            header.cwd = Some(c.to_string());
                            previous_binding = cached_room.take();
                        }
                    }
                }
                _ => {}
            }

            let (Some(sid), Some(cwd_str)) = (header.session_id.as_deref(), header.cwd.as_deref())
            else {
                continue;
            };
            if !dead_worker_checked {
                dead_worker_checked = true;
                let matching: Vec<_> = runs
                    .iter()
                    .filter(|r| r.conversation.as_deref() == Some(sid))
                    .collect();
                if !matching.is_empty()
                    && !matching.iter().any(|r| {
                        super::run_state::alive(r)
                            || r.supervisor
                                .is_some_and(|(p, s)| scope::is_agent_process_alive(p, Some(s)))
                    })
                    && !store.session_by_id(sid)?.is_some_and(|session| {
                        session.left_at.is_none()
                            && session.provider == Provider::Codex
                            && session.agent_pid.zip(session.agent_started_at).is_some_and(
                                |(pid, start)| scope::is_agent_process_alive(pid, Some(start)),
                            )
                    })
                {
                    dead_worker = true;
                    host::end_session(&store, keep, sid, now)?;
                    cursor = file_len;
                    break;
                }
            }
            let cwd_path = Path::new(cwd_str);
            if scope::is_neon_workspace(keep, cwd_path) {
                previous_binding = cached_room.take().or(previous_binding);
            } else if cached_room.is_none() {
                let asked = Instant::now();
                let deadline = room_deadline(HOOK_ROOM_BUDGET + patience);
                cached_room = scope::resolve_room_in(keep, cwd_path, deadline)
                    .map(RoomBinding::direct)
                    .or_else(|| {
                        scope::verified_tail_room_for_session(keep, &store, sid, cwd_path, deadline)
                    });
                if cached_room.is_none() && Instant::now() >= deadline {
                    // Git was late. The room of this record is not known, so the next pass reads
                    // it again. Past the cursor its edit would never be told.
                    cursor = line_offset;
                    break;
                }
                patience = patience.saturating_sub(asked.elapsed());
            }
            // Turn text and activity belong to the room that captured them.
            if previous_binding.is_some_and(|previous| {
                cached_room
                    .as_ref()
                    .is_none_or(|current| previous.room != current.room)
            }) {
                last_user_prompt = None;
                recent_files.clear();
                recent_tools.clear();
                had_error = false;
            }
            let Some(RoomBinding {
                room,
                worktree,
                parent_root,
            }) = cached_room.as_ref()
            else {
                continue;
            };
            let origin = Origin {
                provider: Provider::Codex,
                session: sid.to_string(),
                worktree: worktree.clone(),
            };
            if !scope::is_provider_enabled(keep, Provider::Codex) {
                break 'files;
            }
            let enrolled = (enrolled_once
                && attempt!(reader::still_enrolled(
                    &store,
                    &origin,
                    room,
                    parent_root.as_deref(),
                    file_mtime.min(now),
                )))
                || attempt!(store::ensure_enrolled_in(
                    &store,
                    room,
                    &origin,
                    None,
                    file_mtime.min(now),
                    parent_root.as_deref(),
                ));
            enrolled_once = enrolled;
            if !enrolled {
                if injected || parent_root.is_some() {
                    continue;
                }
                let Some(started_at) = fresh_rollout_turn_start(&val, now) else {
                    continue;
                };
                if !host::enroll_rollout_resume(
                    &store,
                    room,
                    &origin,
                    codex_dir,
                    (&path, &file_meta),
                    started_at,
                    &writer_is_open,
                )? {
                    continue;
                }
            }
            if injected {
                continue;
            }
            let has_peer = attempt!(store.has_other_active_peer(room, sid, now));
            // An edit is told to a session that came while git was late: it reads the note when
            // it is in the room.
            let came = !has_peer
                && *peer_came.get_or_insert_with(|| {
                    let hook = super::edit_spool::Hook {
                        keep,
                        provider: Provider::Codex,
                        session: sid,
                        cwd: cwd_path,
                        agent: None,
                        now,
                    };
                    hook.waits_for_a_peer(&store, room)
                });
            if rec_type == "turn_context" {
                let _ = super::lead::observe_model(&store, &origin, payload["model"].as_str());
            }
            let live =
                events::Room::new(&store, keep, room, &origin, now, has_peer).peer_came(came);

            // Capture user prompt text for subscriber-gated `turn` items.
            if let Some(text) = events::user_prompt(&val) {
                let turn = payload["turn_id"].as_str().or(turn_hint.as_deref());
                last_user_prompt = live.prompt(&text, &val, turn)?.then_some(text);
                recent_files.clear();
                recent_tools.clear();
                had_error = false;
            } else if rec_type == "response_item" {
                live.tool(&val, turn_hint.as_deref())?;
            }

            // 1. `apply_patch` (custom_tool_call / function_call) -> file_changed with diff body.
            let is_patch_call = !header.completed_edits
                && rec_type == "response_item"
                && matches!(
                    payload["type"].as_str(),
                    Some("custom_tool_call" | "function_call")
                )
                && payload["name"].as_str() == Some("apply_patch");
            if is_patch_call {
                let patch_text = payload["input"]
                    .as_str()
                    .or_else(|| payload["arguments"].as_str())
                    .unwrap_or("");
                let touched = parse_apply_patch_paths(patch_text);
                if !touched.is_empty() {
                    let body_text = truncate_utf8(patch_text, MAX_BODY_BYTES).to_string();
                    for (idx, raw_p) in touched.iter().enumerate() {
                        let Some(rel) = relative_to_worktree(raw_p, worktree) else {
                            continue;
                        };
                        let _ = store.record_touched_file(sid, &rel, now);
                        if !recent_files.contains(&rel) {
                            recent_files.push(rel.clone());
                        }
                        if has_peer || came {
                            let req = PublishRequest {
                                room: room.clone(),
                                origin: origin.clone(),
                                kind: ItemKind::FileChanged,
                                summary: format!("Edited {rel}"),
                                data: json!({ "path": rel, "tool": "apply_patch" }),
                                to: None,
                                body: Some((BodyKind::Diff, body_text.clone())),
                                enforce_body_cap: false,
                                trust: Trust::Observed,
                                event_key: format!("codex:patch:{line_offset}:{idx}:{rel}"),
                                caused_by: None,
                                observed_at: now,
                                ttl_secs: None,
                            };
                            if attempt!(reader::publish_at_offset(&store, keep, req)) {
                                total_published += 1;
                            }
                        }
                    }
                    recent_tools.push(TurnToolBrief {
                        name: "apply_patch".into(),
                        detail: touched.join(", "),
                    });
                }
            }

            if rec_type == "event_msg" {
                total_published += live.capture(&val, &mut recent_files, &mut recent_tools)?;
            }

            // 2. `update_plan` -> task item.
            let is_plan = has_peer
                && rec_type == "response_item"
                && payload["type"] == "function_call"
                && payload["name"].as_str() == Some("update_plan");
            if is_plan {
                let args_val = payload["arguments"]
                    .as_str()
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .unwrap_or_else(|| payload["arguments"].clone());
                if let Some(steps) = args_val["plan"].as_array() {
                    let active = steps
                        .iter()
                        .find(|s| s["status"] == "in_progress")
                        .or_else(|| steps.iter().find(|s| s["status"] == "pending"));
                    if let Some(step_text) = active.and_then(|s| s["step"].as_str()) {
                        let req = PublishRequest {
                            room: room.clone(),
                            origin: origin.clone(),
                            kind: ItemKind::Task,
                            summary: step_text.to_string(),
                            data: json!({
                                "status": active.and_then(|s| s["status"].as_str()).unwrap_or("pending"),
                                "step_count": steps.len(),
                            }),
                            to: None,
                            body: None,
                            enforce_body_cap: false,
                            trust: Trust::Observed,
                            event_key: format!("codex:plan:{line_offset}"),
                            caused_by: None,
                            observed_at: now,
                            ttl_secs: None,
                        };
                        if attempt!(reader::publish_at_offset(&store, keep, req)) {
                            total_published += 1;
                        }
                    }
                }
            }

            // 3. `token_count` -> amber/red context_state advisory (coalesced to latest per rollout).
            if has_peer && rec_type == "event_msg" && payload["type"] == "token_count" {
                let used = payload["info"]["last_token_usage"]["total_tokens"].as_f64();
                let win = payload["info"]["model_context_window"].as_f64();
                if let (Some(u), Some(w)) = (used, win) {
                    if w > 0.0 {
                        let pct = (u / w) * 100.0;
                        let sev = if pct >= 90.0 {
                            Some("red")
                        } else if pct >= 75.0 {
                            Some("amber")
                        } else {
                            None
                        };
                        if let Some(sev) = sev {
                            latest_ctx = Some((room.clone(), sev, pct.round() as i64));
                        }
                    }
                }
            }

            // Track errors for subscriber-gated `turn` metadata.
            if rec_type == "event_msg"
                && matches!(
                    payload["type"].as_str(),
                    Some("error" | "turn_aborted" | "patch_apply_failed")
                )
            {
                had_error = true;
            }

            // 4. L005 subscriber-gated `turn` capture on `task_complete`.
            if rec_type == "event_msg"
                && payload["type"] == "task_complete"
                && store
                    .has_subscriber(sid, ItemKind::Turn, now)
                    .unwrap_or(false)
            {
                let turn_id = payload["turn_id"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("line-{line_offset}"));
                let reply = payload["last_agent_message"].as_str();
                let summary_src = last_user_prompt
                    .as_deref()
                    .or(reply)
                    .unwrap_or("Codex turn");
                let summary = turn_summary_from_prompt(summary_src, "Codex turn");
                let body = format_turn_body(last_user_prompt.as_deref(), reply, &recent_tools);
                let req = PublishRequest {
                    room: room.clone(),
                    origin: origin.clone(),
                    kind: ItemKind::Turn,
                    summary,
                    data: json!({
                        "turn_id": turn_id,
                        "phase": "complete",
                        "files": recent_files,
                        "has_code_edit": !recent_files.is_empty(),
                        "had_error": had_error,
                    }),
                    to: None,
                    body: Some((BodyKind::Transcript, body)),
                    enforce_body_cap: false,
                    trust: Trust::Observed,
                    event_key: format!("turn:{turn_id}:complete"),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                };
                if attempt!(reader::published(store.publish(req, Some(keep)))) {
                    total_published += 1;
                }
            }
        }

        if !dead_worker {
            if let (
                Some((capture_room, sev, rounded)),
                Some(sid),
                Some(RoomBinding { room, worktree, .. }),
            ) = (
                latest_ctx.filter(|_| (now - file_mtime) <= 120.0),
                header.session_id.as_deref(),
                cached_room.as_ref(),
            ) {
                if &capture_room == room
                    && store.session_by_id(sid).is_ok_and(|row| {
                        row.is_some_and(|row| row.left_at.is_none() && row.room == capture_room)
                    })
                    && store.has_other_active_peer(room, sid, now).unwrap_or(false)
                {
                    let origin = Origin {
                        provider: Provider::Codex,
                        session: sid.to_string(),
                        worktree: worktree.clone(),
                    };
                    let req = PublishRequest {
                        room: capture_room,
                        origin,
                        kind: ItemKind::ContextState,
                        summary: format!("Codex is at {rounded}% of its window"),
                        data: json!({ "sev": sev, "pct": rounded }),
                        to: None,
                        body: None,
                        enforce_body_cap: false,
                        trust: Trust::Observed,
                        event_key: format!("codex:ctx:{sev}:{rounded}"),
                        caused_by: None,
                        observed_at: now,
                        ttl_secs: None,
                    };
                    if attempt!(reader::published(store.publish(req, Some(keep)))) {
                        total_published += 1;
                    }
                }
            }
        }

        // Advance saved offset ONLY after all items from complete lines committed.
        let cwd = (!dead_worker).then_some(header.cwd.as_deref().unwrap_or(""));
        store.advance_rollout(&path_key, original, inode, cursor, cwd)?;
    }

    if deferred > 0 {
        tracing::warn!(
            deferred,
            total_published,
            "Bridge will retry incomplete Codex rollouts"
        );
    }
    Ok(total_published)
}

fn fresh_rollout_turn_start(record: &Value, now: f64) -> Option<f64> {
    let payload = &record["payload"];
    if record["type"] != "event_msg"
        || payload["type"] != "task_started"
        || payload["turn_id"].as_str()?.trim().is_empty()
    {
        return None;
    }
    let started_at = payload["started_at"].as_f64().or_else(|| {
        record["timestamp"]
            .as_str()
            .and_then(crate::companion::paths::epoch)
    })?;
    (started_at.is_finite() && (now - TAIL_MAX_AGE_SECS..=now).contains(&started_at))
        .then_some(started_at)
}

fn extract_message_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_string());
    }
    let arr = content.as_array()?;
    let parts: Vec<&str> = arr
        .iter()
        .filter_map(|part| part["text"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

/// The events the compactor works from with the bridge off too: it is not part of the bridge.
pub(super) const COMPACT_EVENTS: [&str; 3] = ["stop", "pre-compact", "post-compact"];

/// The compactor's share of a main terminal thread's hook (`companion::codex_compact`). Nothing
/// it does can fail the hook.
fn compact_hook(event: &str, input: &CodexHookInput) {
    use crate::companion::{codex_compact as compact, paths::Paths};
    if !(COMPACT_EVENTS.contains(&event) || event == "session-start")
        || input.agent_id.is_some()
        || is_subagent_source(input.source.as_deref())
        || host::mode(input) != store::Mode::Interactive
    {
        return;
    }
    let (Some(thread), Some(rollout)) = (&input.session_id, &input.transcript_path) else {
        return;
    };
    let done = compact::on_hook(
        &Paths::from_env(),
        &compact::Event {
            name: event,
            thread,
            turn: input.turn_id.as_deref(),
            trigger: input.trigger.as_deref(),
            source: input.source.as_deref(),
            rollout: Path::new(rollout),
        },
        store::now_secs(),
        &mut |files, turn| {
            if let Err(error) = compact::spawn(files, compact::runner::By::Stop, turn) {
                tracing::debug!(%error, "Codex compactor did not start");
            }
        },
        &mut |note| write_context(&mut std::io::stdout(), "SessionStart", note),
    );
    if let Err(error) = done {
        tracing::debug!(%error, "Codex compactor hook failed");
    }
}

/// Entrypoint for `csr-engine companion bridge hook codex <event>` reading stdin.
pub fn handle_hook_stdio(keep: &Path, event: &str, memory_enabled: bool) -> Result<()> {
    let bridge = matches!(event, "session-start" | HOOK_EVENT) || scope::is_enabled(keep);
    if !bridge && !memory_enabled && !COMPACT_EVENTS.contains(&event) && event != "stop-what-if" {
        return Ok(());
    }
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let input: CodexHookInput = serde_json::from_str(&raw).unwrap_or_default();
    if matches!(event, "stop" | "stop-what-if")
        && input.stop_hook_active != Some(true)
        && input.agent_id.is_none()
        && !is_subagent_source(input.source.as_deref())
        && host::mode(&input) == store::Mode::Interactive
    {
        if let (Some(sid), Some(cwd)) = (input.session_id.as_deref(), input.cwd.as_deref()) {
            let _ = crate::companion::neon::native::spawn_turn_end(Provider::Codex, sid, cwd);
        }
    }
    if event == "stop-what-if" {
        return Ok(());
    }
    compact_hook(event, &input);
    if event == "post-compact" {
        // Codex runs these hooks in its shared app-server. HERDR_PANE_ID can name another
        // attached thread, so refresh only from Herdr's unique native SID match; never report
        // the inherited pane environment as this thread's identity.
        if bridge {
            refresh_codex_binding_after_compact(
                keep,
                event,
                &input,
                Some(&super::pane_seat::RealHerdr),
                store::now_secs(),
            );
        }
        return Ok(());
    }
    if event == "pre-compact" || (!bridge && !memory_enabled) {
        return Ok(());
    }
    if event == "session-start"
        && input.agent_id.is_none()
        && !is_subagent_source(input.source.as_deref())
        && host::mode(&input) == store::Mode::Interactive
    {
        super::pane_start::start(
            keep,
            Provider::Codex,
            input.session_id.as_deref(),
            input.cwd.as_deref(),
        );
    }
    let mut stdout = std::io::stdout();
    let chain = scope::ancestor_chain(scope::current_ppid());
    let eligible = input.agent_id.is_none() && !is_subagent_source(input.source.as_deref());
    let mut memory = (memory_enabled
        && eligible
        && (event == "prompt-submit"
            || (event == "session-start" && input.source.as_deref() == Some("startup"))))
    .then(|| {
        Memory::new(
            keep,
            Provider::Codex,
            crate::hooks::HookInput {
                session_id: input.session_id.clone(),
                cwd: input.cwd.clone(),
                source: input.source.clone(),
                transcript_path: input.transcript_path.clone(),
                prompt: input.prompt.clone(),
                prompt_id: input.turn_id.clone(),
                ..Default::default()
            },
        )
    })
    .flatten();
    // Finish lookup before reading pending Bridge items so recall cannot extend
    // the interval between selecting a note and flushing its output.
    let mut recall = (event == "prompt-submit")
        .then(|| memory.take().and_then(|memory| memory.prepare_prompt(keep)))
        .flatten();
    let mut emit = |writer: &mut _, bridge: &str, line: Option<&str>| {
        let mut output = |block: &str| {
            !(block.is_empty() && line.is_none()) && write_prompt_answer(writer, block, line)
        };
        match recall.take() {
            Some(recall) => recall.deliver(bridge, output),
            None => output(bridge),
        }
    };
    let _ = handle_hook_with_prompt_context(
        keep,
        event,
        &input,
        &chain,
        Some(&super::pane_seat::RealHerdr),
        &mut stdout,
        store::now_secs(),
        &mut emit,
    );
    if event == "prompt-submit" {
        emit(&mut stdout, "", None);
    } else if let Some(memory) = memory {
        memory.session_start(keep, |block| {
            write_context(&mut stdout, "SessionStart", block)
        });
    }
    Ok(())
}

fn resolve_codex_room(
    keep: &Path,
    sid: &str,
    cwd: &str,
    agent: Option<(u32, i64)>,
    chain: &[scope::ProcInfo],
    store: &mut Option<BridgeStore>,
    deadline: Instant,
) -> Option<RoomBinding> {
    let path = Path::new(cwd);
    if let Some(found) = scope::resolve_room_in(keep, path, deadline) {
        return Some(RoomBinding::direct(found));
    }
    if Instant::now() >= deadline {
        return None;
    }
    let parent_chain = if let Some((pid, _)) = agent {
        // A root thread on the app-server must not borrow its launcher's room.
        if chain
            .iter()
            .find(|process| process.pid == pid)
            .is_some_and(host::is_shared_host_proc)
        {
            return None;
        }
        scope::ancestors_above_pid(chain, pid)
    } else {
        &[]
    };
    if store.is_none() {
        let db_path = store::default_path(keep);
        if db_path.is_file() {
            *store = BridgeStore::open_for_hook(&db_path).ok();
        }
    }
    let db = store.as_ref()?;
    if let Some(found) =
        scope::enrolled_room_for_session(keep, db, sid, Provider::Codex, agent, path, deadline)
    {
        return Some(found);
    }
    if parent_chain.is_empty() {
        return None;
    }
    scope::parent_room_for_cwd(keep, db, path, parent_chain, deadline)
}

/// Injectable core of [`handle_hook_stdio`] for deterministic tests.
pub fn handle_hook_at(
    keep: &Path,
    event: &str,
    input: &CodexHookInput,
    writer: &mut impl Write,
    now: f64,
) -> Result<bool> {
    let chain = scope::ancestor_chain(scope::current_ppid());
    handle_hook_with_chain(keep, event, input, &chain, writer, now)
}

/// Like [`handle_hook_at`] with an injected process ancestor chain for tests.
pub fn handle_hook_with_chain(
    keep: &Path,
    event: &str,
    input: &CodexHookInput,
    chain: &[scope::ProcInfo],
    writer: &mut impl Write,
    now: f64,
) -> Result<bool> {
    handle_hook_with_chain_and_herdr(keep, event, input, chain, None, writer, now)
}

fn is_known_headless(db: &BridgeStore, sid: &str) -> bool {
    use rusqlite::OptionalExtension;
    db.with_conn(|conn| {
        let has_table: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'bridge_presence')",
            [],
            |row| row.get(0),
        )?;
        if !has_table {
            return Ok(false);
        }
        let mode: Option<String> = conn
            .query_row(
                "SELECT mode FROM bridge_presence WHERE session = ?1",
                [sid],
                |row| row.get(0),
            )
            .optional()?;
        Ok(mode.as_deref() == Some("headless"))
    })
    .unwrap_or(false)
}

fn try_bind_codex_pane(
    keep: &Path,
    store: Option<&BridgeStore>,
    sid: &str,
    check_presence_headless: bool,
    herdr: Option<&dyn super::pane_seat::Herdr>,
    now: f64,
) {
    let Some(herdr) = herdr.filter(|h| !super::pane_seat::codex_pane_binding_disabled(*h)) else {
        return;
    };
    let deadline = Instant::now() + super::pane_seat::HOOK_HERDR_BUDGET;
    if let Some(db) = store {
        if check_presence_headless && is_known_headless(db, sid) {
            return;
        }
        super::pane_seat::bind_codex_session_from_herdr(db, sid, herdr, now, deadline);
        return;
    }
    let db_path = store::default_path(keep);
    if db_path.is_file() {
        if let Ok(db) = BridgeStore::open_for_hook(&db_path) {
            if check_presence_headless && is_known_headless(&db, sid) {
                return;
            }
            super::pane_seat::bind_codex_session_from_herdr(&db, sid, herdr, now, deadline);
        }
    }
}

fn refresh_codex_binding_after_compact(
    keep: &Path,
    event: &str,
    input: &CodexHookInput,
    herdr: Option<&dyn super::pane_seat::Herdr>,
    now: f64,
) {
    if event != "post-compact"
        || input.agent_id.is_some()
        || is_subagent_source(input.source.as_deref())
        || host::mode(input) != store::Mode::Interactive
    {
        return;
    }
    if let Some(sid) = input
        .session_id
        .as_deref()
        .filter(|sid| !sid.trim().is_empty())
    {
        try_bind_codex_pane(keep, None, sid, input.transcript_path.is_none(), herdr, now);
    }
}

pub(crate) fn handle_hook_with_chain_and_herdr(
    keep: &Path,
    event: &str,
    input: &CodexHookInput,
    chain: &[scope::ProcInfo],
    herdr: Option<&dyn super::pane_seat::Herdr>,
    writer: &mut impl Write,
    now: f64,
) -> Result<bool> {
    handle_hook_with_prompt_context(
        keep,
        event,
        input,
        chain,
        herdr,
        writer,
        now,
        write_prompt_answer,
    )
}

#[allow(clippy::too_many_arguments)]
fn handle_hook_with_prompt_context<W: Write>(
    keep: &Path,
    event: &str,
    input: &CodexHookInput,
    chain: &[scope::ProcInfo],
    herdr: Option<&dyn super::pane_seat::Herdr>,
    writer: &mut W,
    now: f64,
    // The block for the agent, and a line for the person.
    mut emit: impl FnMut(&mut W, &str, Option<&str>) -> bool,
) -> Result<bool> {
    let cwd = input.cwd.as_deref().filter(|c| !c.trim().is_empty());
    if event == HOOK_EVENT
        && !crate::hooks::host_memory_disabled()
        && !crate::hooks::host_memory_settings::is_off(keep, Provider::Codex)
        && std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() != Ok("1")
        && input.tool_name.as_deref() == Some("apply_patch")
        && input.agent_id.is_none()
        && !is_subagent_source(input.source.as_deref())
        && cwd.is_some_and(|c| !scope::is_neon_workspace(keep, Path::new(c)))
    {
        if let Err(error) = events::record_hook_edit(keep, input) {
            eprintln!("CSR: recording completed Codex edit failed (non-fatal): {error}");
        }
    }
    if !scope::is_provider_enabled(keep, Provider::Codex)
        || input.agent_id.is_some()
        || is_subagent_source(input.source.as_deref())
        || (event != "session-end"
            && cwd.is_some_and(|c| scope::is_neon_workspace(keep, Path::new(c))))
    {
        return Ok(false);
    }
    let Some(sid) = input
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(false);
    };
    let agent = scope::agent_process_from_chain(chain, Provider::Codex);
    let reported_turn = input
        .turn_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let turn_key = reported_turn
        .map(str::to_string)
        .unwrap_or_else(|| read_turn_key(keep, sid, &Default::default(), now));

    match event {
        "session-end" => {
            let path = store::default_path(keep);
            let store = path
                .is_file()
                .then(|| BridgeStore::open_for_hook(&path))
                .transpose()?;
            let recorded_room = store
                .as_ref()
                .and_then(|db| db.session_by_id(sid).ok().flatten())
                .filter(|row| row.provider == Provider::Codex)
                .map(|row| row.room);
            if let Some(ref db) = store {
                let allow_unbind =
                    !herdr.is_some_and(super::pane_seat::codex_pane_binding_disabled);
                host::end_session_with_unbind(db, keep, sid, now, allow_unbind)?;
            }
            let room = recorded_room.or_else(|| {
                cwd.filter(|cwd| !scope::is_neon_workspace(keep, Path::new(cwd)))
                    .and_then(|cwd| {
                        let deadline = room_deadline(HOOK_ROOM_BUDGET);
                        scope::resolve_room_in(keep, Path::new(cwd), deadline).map(|(r, _)| r)
                    })
            });
            if let Some(room) = room {
                super::lead::ended(keep, &room, sid)?;
            }
            Ok(false)
        }
        "session-start" => {
            if let Some(cwd) = cwd {
                let mut store: Option<BridgeStore> = None;
                let deadline = room_deadline(HOOK_ROOM_BUDGET);
                if let Some(RoomBinding {
                    room,
                    worktree,
                    parent_root,
                }) = resolve_codex_room(keep, sid, cwd, agent, chain, &mut store, deadline)
                {
                    let store = match store {
                        Some(db) => db,
                        None => BridgeStore::open_for_hook(&store::default_path(keep))?,
                    };
                    let origin = Origin {
                        provider: Provider::Codex,
                        session: sid.to_string(),
                        worktree,
                    };
                    if host::enroll_hook(
                        &store,
                        &room,
                        &origin,
                        agent,
                        now,
                        parent_root.as_deref(),
                    )? {
                        store.note_presence(sid, host::mode(input), false, now)?;
                    }
                }
            }
            Ok(false)
        }
        "prompt-submit" => {
            write_turn_key(keep, sid, &turn_key);
            let mut store_opt = Some(BridgeStore::open_for_hook(&store::default_path(keep))?);
            let hook = super::edit_spool::Hook {
                keep,
                provider: Provider::Codex,
                session: sid,
                cwd: Path::new(cwd.unwrap_or_default()),
                // The reader of its rollout enrolls a Codex thread.
                agent: None,
                now,
            };
            let deadline = room_deadline(HOOK_ROOM_BUDGET);
            let resolved = cwd.and_then(|c| {
                resolve_codex_room(keep, sid, c, agent, chain, &mut store_opt, deadline)
            });
            if resolved.is_none() && cwd.is_some() && Instant::now() >= deadline {
                hook.came();
            }
            let store = store_opt.expect("prompt-submit store preserved");
            let mut person = None;
            if let Some(RoomBinding {
                room,
                worktree,
                parent_root,
            }) = resolved
            {
                let origin = Origin {
                    provider: Provider::Codex,
                    session: sid.to_string(),
                    worktree,
                };
                if host::enroll_hook(&store, &room, &origin, agent, now, parent_root.as_deref())? {
                    // Before the push below, which can then show an edit that a hook was late with.
                    hook.file_here(&store, (&room, &origin.worktree));
                    let mut flushed = None;
                    let mode = host::mode(input);
                    if mode == store::Mode::Interactive {
                        try_bind_codex_pane(keep, Some(&store), sid, false, herdr, now);
                    }
                    let automated = super::herdr_wake::matches_turn(
                        &store,
                        &room,
                        &origin,
                        super::herdr_wake::Observation::Hook(reported_turn),
                        input.prompt.as_deref(),
                        now,
                    );
                    let human = mode == store::Mode::Interactive && !automated;
                    let delivered = super::brief::deliver_prompt(
                        keep,
                        &store,
                        &room,
                        &origin,
                        (mode, human),
                        now,
                        |block| {
                            let ok = emit(writer, block, None);
                            flushed = Some(ok);
                            ok
                        },
                    );
                    if delivered || flushed.is_some() {
                        return Ok(flushed == Some(true));
                    }
                    person = human.then(|| duck::Prompt {
                        keep: keep.to_owned(),
                        room,
                        session: sid.to_owned(),
                        provider: Provider::Codex,
                        agent: agent.map(|(pid, _)| pid),
                        turn: turn_key.clone(),
                        transcript: input.transcript_path.as_deref().map(PathBuf::from),
                        now,
                    });
                }
            }
            let open = person
                .as_ref()
                .map(|prompt| prompt.tidy(&store, input.prompt.as_deref()));
            let mut push = if person.is_some() && herdr.is_some() {
                store.prepare_human_push(sid, now)?
            } else {
                store.prepare_push(sid, now)?
            };
            if let (Some(prompt), Some(herdr)) = (person, herdr) {
                // `person`: a prompt of Codex's own terminal, which was seen to show the line.
                let open = open.unwrap_or_default();
                if let Some(plan) = prompt.plan(&store, push.as_ref(), open, herdr, true) {
                    let dream = duck::Carrier {
                        db: store,
                        prompt,
                        plan,
                    };
                    let Some(load) = dream.load("") else {
                        return Ok(false);
                    };
                    let flushed = emit(writer, &load.block, Some(&load.line));
                    if flushed {
                        dream.delivered(&load);
                    }
                    return Ok(flushed);
                }
            }
            let Some((block, ids)) = push.take() else {
                return Ok(false);
            };
            if !emit(writer, &block, None) {
                return Ok(false);
            }
            let _ = store.mark_pushed(sid, &ids, now);
            if !store.has_pending_addressed(sid, now).unwrap_or(true) {
                store::clear_addressed_signal(keep, sid);
            }
            Ok(true)
        }
        "post-tool-use" | HOOK_EVENT => {
            let res = store::with_addressed_signal(keep, sid, || {
                let store = BridgeStore::open_for_hook(&store::default_path(keep))?;
                if let Some(flushed) =
                    super::lead::inject_mid_turn(keep, &store, sid, now, |block| {
                        let payload = json!({
                            "hookSpecificOutput": {
                                "hookEventName": "PostToolUse",
                                "additionalContext": block,
                            }
                        });
                        let line = format!("{payload}\n");
                        writer.write_all(line.as_bytes()).is_ok() && writer.flush().is_ok()
                    })
                {
                    return Ok(flushed.then(|| "lead-handoff".to_owned()));
                }
                let Some((block, item_id)) = store.prepare_mid_turn_push(sid, &turn_key, now)?
                else {
                    if !store.has_pending_addressed(sid, now).unwrap_or(true) {
                        store::clear_addressed_signal(keep, sid);
                    }
                    return Ok(None);
                };
                let payload = json!({
                    "hookSpecificOutput": {
                        "hookEventName": "PostToolUse",
                        "additionalContext": block,
                    }
                });
                let line = format!("{payload}\n");
                if writer.write_all(line.as_bytes()).is_err() || writer.flush().is_err() {
                    return Ok(None);
                }
                let _ = store.mark_mid_turn_pushed(sid, &turn_key, &item_id, Some(keep), now);
                Ok(Some(item_id))
            })?;
            Ok(res.is_some())
        }
        "stop" => {
            if input.stop_hook_active == Some(true) {
                return Ok(false);
            }
            let res = store::with_addressed_signal(keep, sid, || {
                let store = BridgeStore::open_for_hook(&store::default_path(keep))?;
                let Some((block, item_id, automatic)) = store.prepare_stop_with_wait_candidates(
                    sid,
                    &turn_key,
                    input.stop_hook_active == Some(true),
                    now,
                    super::wake_setting::enabled(keep),
                )?
                else {
                    return Ok(None);
                };
                let payload = json!({
                    "decision": "block",
                    "reason": block,
                });
                let line = format!("{payload}\n");
                let mut emit =
                    || writer.write_all(line.as_bytes()).is_ok() && writer.flush().is_ok();
                if automatic {
                    if store.mark_stop_blocked_with_wake(
                        sid,
                        &turn_key,
                        &item_id,
                        Some(keep),
                        now,
                        Some(emit),
                    )? == 0
                    {
                        return Ok(None);
                    }
                } else {
                    if !emit() {
                        return Ok(None);
                    }
                    let _ = store.mark_stop_blocked(sid, &turn_key, &item_id, Some(keep), now);
                }
                Ok(Some(item_id))
            })?;
            if input.transcript_path.is_none() || host::mode(input) == store::Mode::Interactive {
                try_bind_codex_pane(keep, None, sid, input.transcript_path.is_none(), herdr, now);
            }
            Ok(res.is_some())
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
fn write_prompt_context(writer: &mut impl Write, block: &str) -> bool {
    write_prompt_answer(writer, block, None)
}

/// `line` is for the person: Codex shows it as a warning beside the prompt.
fn write_prompt_answer(writer: &mut impl Write, block: &str, line: Option<&str>) -> bool {
    let Some(line) = line else {
        return write_context(writer, "UserPromptSubmit", block);
    };
    let mut payload = json!({"systemMessage": line});
    if !block.is_empty() {
        payload["hookSpecificOutput"] = json!({
            "hookEventName": "UserPromptSubmit",
            "additionalContext": block
        });
    }
    writeln!(writer, "{payload}").is_ok() && writer.flush().is_ok()
}

fn write_context(writer: &mut impl Write, event: &str, block: &str) -> bool {
    let payload = json!({"hookSpecificOutput": {
        "hookEventName": event,
        "additionalContext": block
    }});
    writeln!(writer, "{payload}").is_ok() && writer.flush().is_ok()
}

#[cfg(test)]
#[path = "codex_rollout_resume_tests.rs"]
mod rollout_resume_tests;

#[cfg(test)]
mod prompt_output_tests {
    #[test]
    fn full_brief_budget_round_trips_in_one_hook_line() {
        let block = "é\"\n".repeat(crate::bridge::brief::BRIEF_MAX_BYTES / 4);
        assert_eq!(block.len(), 2048);
        let mut bytes = Vec::new();
        assert!(super::write_prompt_context(&mut bytes, &block));
        assert_eq!(bytes.iter().filter(|&&b| b == b'\n').count(), 1);
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(wire["hookSpecificOutput"]["additionalContext"], block);
    }
}
