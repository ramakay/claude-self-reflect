//! Claude Code hook adapter for the CSR live bridge.
//!
//! Covers all three delivery tiers (L006) plus automatic capture:
//! - Capture on `PostToolUse`: `file_changed` with diff/file body from
//!   `tool_input` (`Edit`, `MultiEdit`, `Write`, ≤ 64 KiB; `Bash` writes carry
//!   `body = None`), plus `record_touched_file` for Fable G4 file-collision push.
//! - Capture on `Stop` (`stop_work::Runner::run_one`): episode blockers, plans,
//!   open tasks, and (ONLY when a subscriber exists) `turn` reply items.
//! - Tier 1 (mid-turn `PostToolUse`): fast per-session signal file check first
//!   (one `stat(2)`, zero SQLite on miss); on hit emits at most 1 addressed item
//!   per tool call (≤ 3 per turn, ≤ 512 B) as `hookSpecificOutput.additionalContext`,
//!   marking `pushed` ONLY after stdout flush succeeds.
//! - Tier 2 (end-of-turn `Stop`, urgent only): fast signal file check first;
//!   never blocks when `stop_hook_active` is true; emits at most 1 urgent
//!   addressed item per turn as `{"decision":"block","reason":...}`, counted in
//!   `bridge_turn_guards`.
//! - Tier 3 (next prompt `UserPromptSubmit`): records turn key, rebinds any
//!   active subscriptions across `/clear`, captures subscriber-gated `turn`
//!   prompt if subscribed, and emits ≤ 2 items / ≤ 512 B `[[CSR:BRIDGE]]` block,
//!   marking `pushed` ONLY after stdout flush succeeds.
//!
//! Always fail-open, 10 ms SQLite busy wait. A subagent's `PostToolUse` branches to
//! `claude_agents` (child capture and child delivery); every other path skips subagents.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::item::{
    format_turn_body, truncate_utf8, turn_summary_from_prompt, BodyKind, ItemKind, Origin,
    Provider, Trust, TurnToolBrief,
};
use super::scope;
use super::store::{self, BridgeStore, PublishRequest};
use super::MAX_BODY_BYTES;
use crate::companion::private;
use crate::hooks::HookInput;

const ROOM_BUDGET: Duration = Duration::from_millis(150);

/// Resolve `<keep>` (`<data_dir>/csr-companion`) from a hook's `--db-path`.
pub fn keep_for_db(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|d| d.join("csr-companion"))
        .unwrap_or_else(private::default_root)
}

fn turn_key_path(keep: &Path, session: &str) -> PathBuf {
    let hash = blake3::hash(session.as_bytes()).to_hex();
    keep.join("bridge-turn").join(&hash[..16])
}

/// Record the active turn key for `session` so `PostToolUse` and `Stop` within
/// the same turn share a single guard key.
pub fn write_turn_key(keep: &Path, session: &str, turn_key: &str) {
    let path = turn_key_path(keep, session);
    let _ = private::write_atomic(&path, turn_key, keep);
}

/// Read the active turn key for `session` (falling back to a coarse time bucket
/// if no `UserPromptSubmit` wrote one yet).
pub fn read_turn_key(keep: &Path, session: &str, input: &HookInput, now: f64) -> String {
    if let Some(pid) = input
        .prompt_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return pid.to_string();
    }
    if input.bridge_stop_at.is_none() {
        if let Some(saved) = saved_turn_key(keep, session) {
            return saved;
        }
    }
    format!("turn:{}", (now / 300.0).floor() as i64)
}

/// Save the prompt key alongside a detached Stop, before a newer prompt can
/// replace it. The Stop's own timestamp also fences transcript fallback.
pub(crate) fn stop_input_with_turn(
    keep: &Path,
    input: &HookInput,
    blocked: bool,
) -> Option<HookInput> {
    if !scope::is_provider_enabled(keep, Provider::Claude) {
        return None;
    }
    let sid = session_id(input)?;
    let mut saved = input.clone();
    saved.bridge_stop_at = Some(store::now_secs());
    saved.bridge_stop_blocked = blocked;
    if saved.prompt_id.is_none() {
        saved.prompt_id = saved_turn_key(keep, sid);
    }
    Some(saved)
}

fn saved_turn_key(keep: &Path, sid: &str) -> Option<String> {
    let key = std::fs::read_to_string(turn_key_path(keep, sid)).ok()?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_owned())
}

fn session_id(input: &HookInput) -> Option<&str> {
    if input.subagent().is_some() {
        return None;
    }
    input
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    Some(out)
}

/// Return `file_path` relative to `worktree` ONLY when it resolves strictly
/// inside `worktree`. Paths outside the worktree (e.g. `/tmp/...`, `~/.claude/...`,
/// or `..` escapes) return `None` so hooks never publish out-of-repo file edits.
pub(crate) fn relative_to_worktree(file_path: &str, worktree: &str) -> Option<String> {
    let trimmed = file_path.trim();
    let wt_trimmed = worktree.trim();
    if trimmed.is_empty() || wt_trimmed.is_empty() || wt_trimmed == "/" {
        return None;
    }
    let wt = Path::new(wt_trimmed);
    let fp = Path::new(trimmed);
    let joined = if fp.is_absolute() {
        fp.to_path_buf()
    } else {
        wt.join(fp)
    };
    let norm_wt = normalize_lexical(wt)?;
    let norm_fp = normalize_lexical(&joined)?;
    if let Ok(rel) = norm_fp.strip_prefix(&norm_wt) {
        let s = rel.to_string_lossy();
        if !s.is_empty() {
            return Some(s.into_owned());
        }
    }
    if let Ok(cwt) = wt.canonicalize() {
        if let Ok(cfp) = norm_fp.canonicalize() {
            if let Ok(rel) = cfp.strip_prefix(&cwt) {
                let s = rel.to_string_lossy();
                if !s.is_empty() {
                    return Some(s.into_owned());
                }
            }
        } else {
            let mut tail = Vec::new();
            let mut cur = Some(norm_fp.as_path());
            while let Some(p) = cur {
                if let Ok(canon) = p.canonicalize() {
                    let mut full = canon;
                    for comp in tail.into_iter().rev() {
                        full.push(comp);
                    }
                    if let Ok(rel) = full.strip_prefix(&cwt) {
                        let s = rel.to_string_lossy();
                        if !s.is_empty() {
                            return Some(s.into_owned());
                        }
                    }
                    break;
                }
                if let Some(name) = p.file_name() {
                    tail.push(name.to_os_string());
                }
                cur = p.parent();
            }
        }
    }
    None
}

fn build_diff_from_pairs(path: &str, pairs: &[(String, String)]) -> Option<String> {
    if pairs.is_empty() {
        return None;
    }
    let mut out = format!("--- {path}\n+++ {path}\n");
    for (idx, (old, new)) in pairs.iter().enumerate() {
        if idx > 0 {
            out.push_str("@@\n");
        }
        for line in old.lines() {
            out.push('-');
            out.push_str(line);
            out.push('\n');
            if out.len() >= MAX_BODY_BYTES {
                return Some(truncate_utf8(&out, MAX_BODY_BYTES).to_string());
            }
        }
        for line in new.lines() {
            out.push('+');
            out.push_str(line);
            out.push('\n');
            if out.len() >= MAX_BODY_BYTES {
                return Some(truncate_utf8(&out, MAX_BODY_BYTES).to_string());
            }
        }
    }
    Some(truncate_utf8(&out, MAX_BODY_BYTES).to_string())
}

/// Extract optional `(BodyKind, body_text)` from Claude Code's `PostToolUse` `tool_input`.
/// `Bash` writes ALWAYS return `None` (no fabricated diffs).
pub fn body_from_tool_input(
    tool_name: &str,
    rel_path: &str,
    tool_input: Option<&Value>,
) -> Option<(BodyKind, String)> {
    let ti = tool_input?;
    match tool_name {
        "Edit" => {
            let old = ti
                .get("old_string")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let new = ti
                .get("new_string")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if old.is_empty() && new.is_empty() {
                return None;
            }
            let diff = build_diff_from_pairs(rel_path, &[(old.to_string(), new.to_string())])?;
            Some((BodyKind::Diff, diff))
        }
        "MultiEdit" => {
            let edits = ti.get("edits").and_then(Value::as_array)?;
            let pairs: Vec<(String, String)> = edits
                .iter()
                .map(|e| {
                    let old = e
                        .get("old_string")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let new = e
                        .get("new_string")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    (old, new)
                })
                .filter(|(o, n)| !o.is_empty() || !n.is_empty())
                .collect();
            let diff = build_diff_from_pairs(rel_path, &pairs)?;
            Some((BodyKind::Diff, diff))
        }
        "Write" => {
            let content = ti.get("content").and_then(Value::as_str)?;
            if content.is_empty() {
                return None;
            }
            Some((
                BodyKind::File,
                truncate_utf8(content, MAX_BODY_BYTES).to_string(),
            ))
        }
        _ => None,
    }
}

/// Capture `file_changed` events from Claude Code's `PostToolUse` hook.
pub fn on_post_tool_use(input: &HookInput, touched_paths: &[String]) {
    let keep = private::default_root();
    on_post_tool_use_at(&keep, input, touched_paths, store::now_secs());
}

/// Injectable core of [`on_post_tool_use`] for deterministic tests.
pub fn on_post_tool_use_at(
    keep: &Path,
    input: &HookInput,
    touched_paths: &[String],
    now: f64,
) -> usize {
    if input.subagent().is_some() {
        return super::claude_agents::on_post_tool_use(keep, input, touched_paths, now);
    }
    let Some(sid) = session_id(input) else {
        return 0;
    };
    if !scope::is_provider_enabled(keep, Provider::Claude) || touched_paths.is_empty() {
        return 0;
    }
    let cwd_hint = input
        .cwd
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            touched_paths
                .first()
                .and_then(|p| Path::new(p).parent().map(Path::to_path_buf))
        });
    let Some(cwd_path) = cwd_hint else {
        return 0;
    };
    let Some((room, worktree)) = scope::resolve_room(&cwd_path, Instant::now() + ROOM_BUDGET)
    else {
        return 0;
    };
    let Ok(store) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
        return 0;
    };
    let origin = Origin {
        provider: Provider::Claude,
        session: sid.to_string(),
        worktree: worktree.clone(),
    };
    let agent = scope::agent_process_for_hook(Provider::Claude);
    if !matches!(
        store::ensure_enrolled(&store, &room, &origin, agent, now),
        Ok(true)
    ) {
        return 0;
    }
    if !store
        .has_other_active_peer(&room, sid, now)
        .unwrap_or(false)
    {
        return 0;
    }

    let tool_name = input.tool_name.as_deref().unwrap_or("Edit");
    let mut published = 0usize;
    let nonce = (now * 1_000_000.0) as u64;
    for (idx, raw_path) in touched_paths.iter().enumerate() {
        let Some(rel) = relative_to_worktree(raw_path, &worktree) else {
            continue;
        };
        let _ = store.record_touched_file(sid, &rel, now);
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
            room: room.clone(),
            origin: origin.clone(),
            kind: ItemKind::FileChanged,
            summary: format!("{verb} {rel}"),
            data: json!({ "path": rel, "tool": tool_name }),
            to: None,
            body,
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!("claude:post:{tool_name}:{nonce}:{idx}:{rel}"),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        };
        if store.publish(req, Some(keep)).is_ok() {
            published += 1;
        }
    }
    published
}

/// Tier 1 (mid-turn `PostToolUse`): deliver at most 1 pending addressed item
/// using Claude's `hookSpecificOutput.additionalContext` JSON envelope.
/// Miss path checks `<keep>/bridge-pending/<hash>` with one `stat(2)` and
/// never opens SQLite.
pub fn deliver_mid_turn_from_hook(input: &HookInput) -> bool {
    let keep = private::default_root();
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    deliver_mid_turn_at(&keep, input, &mut lock, store::now_secs())
}

/// Injectable core of [`deliver_mid_turn_from_hook`] for deterministic latency
/// and flush-failure tests.
pub fn deliver_mid_turn_at(
    keep: &Path,
    input: &HookInput,
    writer: &mut impl Write,
    now: f64,
) -> bool {
    if input.subagent().is_some() {
        return super::claude_agents::deliver_mid_turn(keep, input, writer, now);
    }
    let Some(sid) = session_id(input) else {
        return false;
    };
    if !scope::is_provider_enabled(keep, Provider::Claude) {
        return false;
    }
    let result = store::with_addressed_signal(keep, sid, || {
        let store = BridgeStore::open_for_hook(&store::default_path(keep))?;
        if let Some(flushed) = super::lead::inject_mid_turn(keep, &store, sid, now, |block| {
            let payload = json!({
                "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": block,
                }
            });
            let line = format!("{payload}\n");
            writer.write_all(line.as_bytes()).is_ok() && writer.flush().is_ok()
        }) {
            return Ok(flushed.then(|| "lead-handoff".to_owned()));
        }
        let turn_key = read_turn_key(keep, sid, input, now);
        let Some((block, item_id)) = store.prepare_mid_turn_push(sid, &turn_key, now)? else {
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
    });
    matches!(result, Ok(Some(_)))
}

/// Tier 2 (`Stop`, urgent only): block at most once per turn when an addressed
/// `urgent` item is waiting and `stop_hook_active` is NOT true.
pub fn deliver_stop_urgent(db_path: &Path, input: &HookInput) -> bool {
    let keep = keep_for_db(db_path);
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    deliver_stop_urgent_at(&keep, input, &mut lock, store::now_secs())
}

/// Injectable core of [`deliver_stop_urgent`] for tests.
pub fn deliver_stop_urgent_at(
    keep: &Path,
    input: &HookInput,
    writer: &mut impl Write,
    now: f64,
) -> bool {
    let Some(sid) = session_id(input) else {
        return false;
    };
    if input.stop_hook_active == Some(true) || !scope::is_provider_enabled(keep, Provider::Claude) {
        return false;
    }
    let result = store::with_addressed_signal(keep, sid, || {
        let store = BridgeStore::open_for_hook(&store::default_path(keep))?;
        let turn_key = read_turn_key(keep, sid, input, now);
        let Some((block, item_id)) =
            store.prepare_stop_urgent(sid, &turn_key, input.stop_hook_active == Some(true), now)?
        else {
            return Ok(None);
        };
        let payload = json!({
            "decision": "block",
            "reason": block,
        });
        let line = format!("{payload}\n");
        if writer.write_all(line.as_bytes()).is_err() || writer.flush().is_err() {
            return Ok(None);
        }
        let _ = store.mark_stop_blocked(sid, &turn_key, &item_id, Some(keep), now);
        Ok(Some(item_id))
    });
    matches!(result, Ok(Some(_)))
}

/// Whether a person or a script drives this Claude session (NEWSESSION1).
///
/// The hook input carries no such field (Claude Code 2.1.332 common input fields: session id,
/// transcript path, cwd, event name). So the answer comes from the process. A managed run
/// (`CSR_BRIDGE_RUN`) is headless. Else an agent process whose argv holds `-p` or `--print`
/// is headless: `claude -p` is the non-interactive mode (Claude Code CLI reference, `--print`,
/// `-p`). Headless only on that positive evidence. No agent process, or a failed `ps`, reads as
/// interactive: a session the owner types in is never marked headless by a failed lookup.
/// An interactive answer is cached in `bridge_presence`, so later prompts spawn nothing.
fn prompt_mode(keep: &Path, room: &str, sid: &str, agent: Option<(u32, i64)>) -> store::Mode {
    if std::env::var_os("CSR_BRIDGE_RUN").is_some() {
        return store::Mode::Headless;
    }
    let cached = store::read_presence(&store::default_path(keep), room)
        .ok()
        .and_then(|rows| rows.into_iter().find(|p| p.session == sid));
    if cached.is_some_and(|p| p.mode == store::Mode::Interactive) {
        return store::Mode::Interactive;
    }
    // `process_mode` reads the agent's argv for `-p` or `--print`; unknown reads as interactive.
    agent.map_or(store::Mode::Interactive, |(pid, _)| {
        super::standing::process_mode(Provider::Claude, pid)
    })
}

/// Tier 3 (`UserPromptSubmit`): enroll session, rebind any duck subscription on
/// `/clear`, write turn key, capture subscriber-gated `turn` prompt if subscribed,
/// and emit ≤ 2 items / ≤ 512 B `[[CSR:BRIDGE]]` block (flush BEFORE `mark_pushed`).
pub fn deliver_on_prompt(db_path: &Path, input: &HookInput) -> bool {
    deliver_on_prompt_with_source(db_path, input).wrote
}

pub(crate) fn deliver_on_prompt_with_source(db_path: &Path, input: &HookInput) -> PromptDelivery {
    let keep = keep_for_db(db_path);
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    deliver_prompt(&keep, input, &mut lock, store::now_secs())
}

/// Injectable core of [`deliver_on_prompt`] for tests.
pub fn deliver_on_prompt_at(
    keep: &Path,
    input: &HookInput,
    writer: &mut impl Write,
    now: f64,
) -> bool {
    deliver_prompt(keep, input, writer, now).wrote
}

#[derive(Default)]
pub(crate) struct PromptDelivery {
    wrote: bool,
    pub herdr_wake: bool,
}

fn deliver_prompt(
    keep: &Path,
    input: &HookInput,
    writer: &mut impl Write,
    now: f64,
) -> PromptDelivery {
    let Some(sid) = session_id(input) else {
        return PromptDelivery::default();
    };
    if !scope::is_provider_enabled(keep, Provider::Claude) {
        return PromptDelivery::default();
    }
    let turn_key = input
        .prompt_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("p:{}", (now * 1_000.0) as u64));
    write_turn_key(keep, sid, &turn_key);

    let Ok(store) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
        return PromptDelivery::default();
    };
    let mut result = PromptDelivery::default();

    // Enroll or refresh this session if inside a git repository.
    let agent = scope::agent_process_for_hook(Provider::Claude);
    if let Some((room, worktree)) = input
        .cwd
        .as_deref()
        .filter(|c| !c.trim().is_empty())
        .and_then(|c| scope::resolve_room(Path::new(c), Instant::now() + ROOM_BUDGET))
    {
        // If this Claude PID previously ran another session (e.g. before `/clear`),
        // carry forward any active duck subscriptions (Charter r3 Rule 6).
        if let Some((pid, started)) = agent {
            if let Ok(prev_rows) = store.sessions_for_pid(pid) {
                for prev in prev_rows {
                    if prev.session != sid && prev.agent_started_at == Some(started) {
                        let _ = store.rebind_subscription_source(&prev.session, sid);
                    }
                }
            }
        }
        let origin = Origin {
            provider: Provider::Claude,
            session: sid.to_string(),
            worktree,
        };
        let enrolled = matches!(
            store::ensure_enrolled(&store, &room, &origin, agent, now),
            Ok(true)
        );
        // Every prompt that carries a model records it, so the row follows a `/model` switch.
        let _ = super::lead::observe_model(&store, &origin, input.model.as_deref());
        if enrolled {
            result.herdr_wake = super::herdr_wake::matches_turn(
                &store,
                &room,
                &origin,
                super::herdr_wake::Observation::Hook(Some(&turn_key)),
                input.prompt.as_deref(),
                now,
            );
            let prompt = if result.herdr_wake {
                None
            } else {
                input.prompt.as_deref()
            };
            let _ = store.begin_turn(&room, &origin, &turn_key, prompt, now);
        }

        // L005: capture `turn` prompt ONLY when an active subscriber exists.
        if enrolled
            && !result.herdr_wake
            && store
                .has_subscriber(sid, ItemKind::Turn, now)
                .unwrap_or(false)
        {
            if let Some(prompt) = input
                .prompt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let summary = turn_summary_from_prompt(prompt, "User prompt");
                let body = format_turn_body(Some(prompt), None, &[]);
                let req = PublishRequest {
                    room: room.clone(),
                    origin: origin.clone(),
                    kind: ItemKind::Turn,
                    summary,
                    data: json!({
                        "turn_id": turn_key,
                        "phase": "prompt",
                    }),
                    to: None,
                    body: Some((BodyKind::Transcript, body)),
                    enforce_body_cap: false,
                    trust: Trust::Observed,
                    event_key: format!("turn:{turn_key}:prompt"),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                };
                let _ = store.publish(req, Some(keep));
            }
        }
        if enrolled {
            // A handoff or first room brief takes priority over the inbox push below.
            let mode = prompt_mode(keep, &room, sid, agent);
            let human = mode == store::Mode::Interactive && !result.herdr_wake;
            if super::brief::deliver_prompt(
                keep,
                &store,
                &room,
                &origin,
                (mode, human),
                now,
                |block| writeln!(writer, "{block}").is_ok() && writer.flush().is_ok(),
            ) {
                result.wrote = true;
                return result;
            }
        }
    }

    let Ok(Some((block, ids))) = store.prepare_push(sid, now) else {
        return result;
    };
    let line = format!("{block}\n");
    if writer.write_all(line.as_bytes()).is_err() || writer.flush().is_err() {
        return result;
    }
    let _ = store.mark_pushed(sid, &ids, now);
    if !store.has_pending_addressed(sid, now).unwrap_or(true) {
        store::clear_addressed_signal(keep, sid);
    }
    result.wrote = true;
    result
}

/// Capture structured episode signals (blockers, decisions, open tasks, plus
/// subscriber-gated `turn` reply) after `stop::handle_with` finishes in `stop_work`.
pub fn on_stop_episode(db_path: &Path, input: &HookInput, cwd: &Path) {
    let keep = keep_for_db(db_path);
    on_stop_episode_at(&keep, input, cwd, store::now_secs());
}

/// Injectable core of [`on_stop_episode`] for tests.
pub fn on_stop_episode_at(keep: &Path, input: &HookInput, cwd: &Path, now: f64) -> usize {
    let Some(sid) = session_id(input) else {
        return 0;
    };
    if input.bridge_stop_blocked || !scope::is_provider_enabled(keep, Provider::Claude) {
        return 0;
    }
    let Some((room, worktree)) = scope::resolve_room(cwd, Instant::now() + ROOM_BUDGET) else {
        return 0;
    };
    let Ok(store) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
        return 0;
    };
    let origin = Origin {
        provider: Provider::Claude,
        session: sid.to_string(),
        worktree: worktree.clone(),
    };
    if !matches!(
        store::ensure_enrolled(&store, &room, &origin, None, now),
        Ok(true)
    ) {
        return 0;
    }
    let stopped_at = input.bridge_stop_at.unwrap_or(now);
    let turn_key = read_turn_key(keep, sid, input, stopped_at);
    let transcript = input.transcript_path.as_deref().map(Path::new);

    let has_peer = store
        .has_other_active_peer(&room, sid, now)
        .unwrap_or(false);
    let has_turn_sub = store
        .has_subscriber(sid, ItemKind::Turn, now)
        .unwrap_or(false);
    if !has_peer && !has_turn_sub {
        let _ = store.finish_turn(&room, &origin, &turn_key, None, stopped_at);
        return 0;
    }

    let reply = input
        .last_assistant_message
        .as_deref()
        .filter(|s| !s.trim().is_empty());
    let from_transcript = if reply.is_none() {
        transcript.and_then(|path| turn_text::last_reply(path, input.bridge_stop_at))
    } else {
        None
    };
    let _ = store.finish_turn(
        &room,
        &origin,
        &turn_key,
        reply.or(from_transcript.as_deref()),
        stopped_at,
    );
    if input.bridge_stop_at.is_some()
        && saved_turn_key(keep, sid).is_some_and(|current| current != turn_key)
    {
        return 0;
    }
    let Some(transcript_path) = transcript.filter(|path| path.is_file()) else {
        return 0;
    };
    let project = crate::search::cross_project::resolve_project_from_cwd(&cwd.to_string_lossy())
        .unwrap_or_else(|| "unknown".to_string());
    let Ok(episode) = crate::hooks::stop::extract_episode_from_file(
        transcript_path,
        32 * 1024 * 1024,
        sid,
        &project,
    ) else {
        return 0;
    };
    if input.bridge_stop_at.is_some()
        && saved_turn_key(keep, sid).is_some_and(|current| current != turn_key)
    {
        return 0;
    }

    let mut count = 0usize;

    if has_peer {
        if let Some(blocker) = episode
            .blockers
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let h = &blake3::hash(blocker.as_bytes()).to_hex()[..8];
            let req = PublishRequest {
                room: room.clone(),
                origin: origin.clone(),
                kind: ItemKind::Blocker,
                summary: blocker.to_string(),
                data: json!({
                    "turn_id": turn_key,
                    "errors": episode.error_signatures.iter().take(3).collect::<Vec<_>>(),
                }),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: format!("claude:stop:blocker:{h}"),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            };
            if store.publish(req, Some(keep)).is_ok() {
                count += 1;
            }
        }

        if let Some(plan) = episode
            .approved_plan
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let h = &blake3::hash(plan.as_bytes()).to_hex()[..8];
            let req = PublishRequest {
                room: room.clone(),
                origin: origin.clone(),
                kind: ItemKind::Decision,
                summary: format!("Plan: {plan}"),
                data: json!({ "turn_id": turn_key }),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: format!("claude:stop:plan:{h}"),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            };
            if store.publish(req, Some(keep)).is_ok() {
                count += 1;
            }
        }

        if let Some(open_todo) = episode
            .todos
            .iter()
            .find(|t| matches!(t.status.as_str(), "in_progress" | "pending"))
        {
            let text = open_todo.content.trim();
            if !text.is_empty() {
                let h = &blake3::hash(text.as_bytes()).to_hex()[..8];
                let req = PublishRequest {
                    room: room.clone(),
                    origin: origin.clone(),
                    kind: ItemKind::Task,
                    summary: text.to_string(),
                    data: json!({ "turn_id": turn_key, "status": open_todo.status }),
                    to: None,
                    body: None,
                    enforce_body_cap: false,
                    trust: Trust::Observed,
                    event_key: format!("claude:stop:task:{h}"),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                };
                if store.publish(req, Some(keep)).is_ok() {
                    count += 1;
                }
            }
        }
    }

    // L005: capture `turn` reply ONLY when an active subscriber exists.
    if has_turn_sub {
        let rel_files: Vec<String> = episode
            .files_modified
            .iter()
            .take(16)
            .filter_map(|f| relative_to_worktree(f, &worktree))
            .collect();
        let tools: Vec<TurnToolBrief> = episode
            .tools_used
            .iter()
            .take(16)
            .map(|t| TurnToolBrief {
                name: t.clone(),
                detail: String::new(),
            })
            .collect();
        let reply_text = if !episode.completed.trim().is_empty() {
            episode.completed.as_str()
        } else {
            episode.next_steps.as_deref().unwrap_or("")
        };
        let summary = turn_summary_from_prompt(
            if !episode.request.trim().is_empty() {
                &episode.request
            } else {
                reply_text
            },
            "Completed turn",
        );
        let body = format_turn_body(
            (!episode.request.trim().is_empty()).then_some(episode.request.as_str()),
            (!reply_text.trim().is_empty()).then_some(reply_text),
            &tools,
        );
        let had_error =
            episode.error_count.unwrap_or(0) > 0 || !episode.error_signatures.is_empty();
        let req = PublishRequest {
            room,
            origin,
            kind: ItemKind::Turn,
            summary,
            data: json!({
                "turn_id": turn_key,
                "phase": "reply",
                "files": rel_files,
                "has_code_edit": !episode.files_modified.is_empty(),
                "had_error": had_error,
            }),
            to: None,
            body: Some((BodyKind::Transcript, body)),
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!("turn:{turn_key}:reply"),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        };
        if store.publish(req, Some(keep)).is_ok() {
            count += 1;
        }
    }

    count
}

#[path = "claude_turn_text.rs"]
mod turn_text;
