//! Antigravity (`agy` 1.5.18–1.5.20) hook adapter for the CSR live bridge.
//!
//! Reads camelCase protojson hook JSON on stdin (`conversationId`, `cwd`,
//! `lastUserInput`, `invocationNum`, `toolCall`, `terminationReason`,
//! `fullyIdle` — agy CHANGELOG 1.4.7 line 450, 1.5.4 line 310, 1.5.20 line 7;
//! shipped `hooks.md` lines 149-167, 297-310) and ALWAYS emits valid JSON on
//! stdout (`{"injectSteps":[{"systemMessage":{"systemMessage":"..."}}]}` when
//! injecting — CHANGELOG 1.4.11 line 401, shipped `hooks.md` lines 314-335 —
//! or `{}` when nothing is injected).
//!
//! Critical Probe 1 & L006 invariants enforced here:
//! - Room resolution ALWAYS uses stdin `cwd` (never `std::env::current_dir()`,
//!   because agy runs hooks from `.agents/` or `~/.gemini/config/`).
//! - `invocationNum` is 0-indexed:
//!   - `invocationNum == 0`: enrolls/refreshes `(agy_pid, started_at_us)` + git
//!     room, records presence (`note_presence`) with `mode()`, stores the turn
//!     key, captures subscriber-gated `turn` prompt when subscribed, delivers a
//!     pending lead handoff or once-per-session room brief via
//!     `brief::deliver_once`, and otherwise delivers Tier 3 push (≤ 2 items,
//!     ≤ 512 B, addressed + eligible broadcasts).
//!   - `invocationNum > 0`: Tier 1 mid-turn delivery ONLY for items addressed
//!     `to` this session — checks `<keep>/bridge-pending/<hash>` via one
//!     `stat(2)` first (zero SQLite opens on miss), emits ≤ 1 item/invocation,
//!     ≤ 3/turn, ≤ 512 B, and NEVER delivers broadcasts or the room brief mid-turn.
//! - Marks `pushed` ONLY AFTER stdout flush succeeds (crash/broken-pipe safe).
//! - `PostToolUse`: captures `edit_file` (unified diff ≤ 64 KiB), `write_file`
//!   (file body ≤ 64 KiB), and `run_command` (best-effort `bash_writes`,
//!   `body = None` — never fabricates diffs).
//! - `Stop`: updates liveness, publishes `blocker` on error `terminationReason`,
//!   and captures subscriber-gated `turn` complete item when subscribed.
//! - Subagents (`isSubagent == true` or non-empty `parentConversationId`) and
//!   disabled/kill-switched states emit `{}` without opening `bridge.db`.

use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::claude::{read_turn_key, relative_to_worktree, write_turn_key};
use super::codex::reader::published;
use super::edit_spool::{Edit, Hook};
use super::goals::duck::hook as duck;
use super::host_memory::{digest, nonempty, Memory};
use super::item::{
    format_turn_body, truncate_utf8, turn_summary_from_prompt, BodyKind, ItemKind, Origin,
    Provider, Trust,
};
use super::scope::{self, room_deadline, RoomBinding, HOOK_ROOM_BUDGET};
use super::store::{self, BridgeStore, Mode, PublishRequest};
use super::MAX_BODY_BYTES;
use crate::hooks::bash_writes::bash_writes;
use crate::hooks::post_tool_use::confirmed_edits::HOOK_EVENT;

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AgyToolCall {
    pub id: Option<String>,
    pub name: Option<String>,
    pub args: Option<Value>,
}

impl AgyToolCall {
    fn command(&self) -> Option<&str> {
        let args = self.args.as_ref()?;
        args.get("CommandLine")
            .or_else(|| args.get("command"))?
            .as_str()
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AgyHookInput {
    pub model_name: Option<String>,
    pub conversation_id: Option<String>,
    pub root_conversation_id: Option<String>,
    pub cwd: Option<String>,
    pub workspace_paths: Vec<String>,
    pub invocation_num: Option<u64>,
    pub initial_num_steps: Option<u64>,
    pub stream_json_path: Option<std::path::PathBuf>,
    pub transcript_path: Option<String>,
    pub tool_call: Option<AgyToolCall>,
    pub result: Option<Value>,
    pub error: Option<Value>,
    pub termination_reason: Option<String>,
    pub fully_idle: Option<bool>,
    pub is_subagent: Option<bool>,
    pub parent_conversation_id: Option<String>,
    pub last_user_input: Option<String>,
    pub prompt: Option<String>,
    pub user_message: Option<String>,
    pub response: Option<String>,
    pub assistant_message: Option<String>,
}

fn is_subagent(input: &AgyHookInput) -> bool {
    input.is_subagent == Some(true)
        || input
            .parent_conversation_id
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || input
            .root_conversation_id
            .as_deref()
            .and_then(nonempty)
            .is_some_and(|root| {
                input
                    .conversation_id
                    .as_deref()
                    .and_then(nonempty)
                    .is_some_and(|id| id != root)
            })
}

/// Classify whether the agy session is interactive or headless (`-p`/`--print`).
///
/// AGY-FACTS A4: agy's hook stdin schema has no documented headless-mode field
/// (`~/.gemini/antigravity-cli/cache/CHANGELOG.md` newest entry 1.5.20 line 7;
/// hook stdin fields added in 1.4.7 line 450 and 1.5.4 line 310; shipped
/// `hooks.md` lines 154-167). Read the agy process's own argv by pid instead,
/// verifying `started_at_us` before and after to guard against PID reuse.
/// Unknown = `Mode::Interactive`.
pub fn mode(input: &AgyHookInput, agent: Option<(u32, i64)>) -> Mode {
    let _ = input;
    let Some((pid, started)) = agent else {
        return Mode::Interactive;
    };
    if !scope::is_agent_process_alive(pid, Some(started)) {
        return Mode::Interactive;
    }
    let Some(argv) = process_argv(pid) else {
        return Mode::Interactive;
    };
    if !scope::is_agent_process_alive(pid, Some(started)) {
        return Mode::Interactive;
    }
    mode_from_argv(&argv)
}

/// Inspect `argv[1..]` for agy print/headless flags:
/// - `-p` / `--print` / `--prompt` (CHANGELOG 1.1.20 line 1006, 1.2.11 line 738,
///   1.5.20 line 13)
/// - `--input-format stream-json` (CHANGELOG 1.1.15 line 1063, 1.5.20 line 13)
///
/// `--prompt-interactive` (CHANGELOG 1.1.12 line 1135) does not match `--prompt`.
fn mode_from_argv(argv: &[String]) -> Mode {
    let mut args = argv.iter().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--" {
            break;
        }
        let flag = arg.split('=').next().unwrap_or(arg.as_str());
        if matches!(flag, "-p" | "--print" | "--prompt") {
            return Mode::Headless;
        }
        if arg == "--input-format=stream-json"
            || (arg == "--input-format" && args.next().is_some_and(|v| v == "stream-json"))
        {
            return Mode::Headless;
        }
    }
    Mode::Interactive
}

#[cfg(target_os = "macos")]
pub(super) fn process_argv(pid: u32) -> Option<Vec<String>> {
    let pid_c = libc::c_int::try_from(pid).ok()?;
    if pid_c <= 0 {
        return None;
    }
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid_c];
    let mut size: libc::size_t = 0;
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 || size < std::mem::size_of::<i32>() {
        return None;
    }
    let mut buf = vec![0u8; size];
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 || size < std::mem::size_of::<i32>() {
        return None;
    }
    buf.truncate(size);
    parse_procargs2(&buf)
}

#[cfg(target_os = "macos")]
fn parse_procargs2(buf: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?);
    if argc <= 0 {
        return None;
    }
    let mut i = 4;
    // Skip exec_path and any NUL padding bytes before argv[0].
    while i < buf.len() && buf[i] != 0 {
        i += 1;
    }
    while i < buf.len() && buf[i] == 0 {
        i += 1;
    }
    let mut args = Vec::with_capacity((argc as usize).min(64));
    for _ in 0..(argc as usize) {
        if i >= buf.len() {
            break;
        }
        let start = i;
        while i < buf.len() && buf[i] != 0 {
            i += 1;
        }
        args.push(String::from_utf8_lossy(&buf[start..i]).into_owned());
        if i < buf.len() {
            i += 1;
        }
    }
    Some(args)
}

#[cfg(target_os = "linux")]
pub(super) fn process_argv(pid: u32) -> Option<Vec<String>> {
    if pid == 0 {
        return None;
    }
    let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    if raw.is_empty() {
        return None;
    }
    let raw = raw.strip_suffix(&[0]).unwrap_or(&raw);
    Some(
        raw.split(|&b| b == 0)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect(),
    )
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn process_argv(_pid: u32) -> Option<Vec<String>> {
    None
}

impl AgyHookInput {
    fn prompt_text(&self) -> Option<&str> {
        [
            self.last_user_input.as_deref(),
            self.prompt.as_deref(),
            self.user_message.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|text| !text.is_empty())
    }

    fn raw_prompt_text(&self) -> Option<&str> {
        [
            self.last_user_input.as_deref(),
            self.prompt.as_deref(),
            self.user_message.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|text| !text.trim().is_empty())
    }

    fn workspace(&self) -> Option<&str> {
        self.cwd
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                let [only] = self.workspace_paths.as_slice() else {
                    return None;
                };
                (!only.trim().is_empty()).then_some(only.as_str())
            })
    }
}

fn write_empty(writer: &mut impl Write) {
    let _ = writer.write_all(b"{}\n");
    let _ = writer.flush();
}

/// Emit one `PreInvocation` `injectSteps` `systemMessage` (nested object per
/// shipped agy 1.5.20 `hooks.md` lines 314-335; CHANGELOG 1.4.11 line 401,
/// 1.5.20 line 7). Returns `true` only after stdout flushes cleanly.
fn write_inject_steps(writer: &mut impl Write, block: &str) -> bool {
    let payload = json!({
        "injectSteps": [
            {
                "systemMessage": {
                    "systemMessage": block,
                }
            }
        ]
    });
    let line = format!("{payload}\n");
    writer.write_all(line.as_bytes()).is_ok() && writer.flush().is_ok()
}

fn build_single_edit_diff(rel_path: &str, target: &str, replacement: &str) -> Option<String> {
    if target.is_empty() && replacement.is_empty() {
        return None;
    }
    let mut out = format!("--- {rel_path}\n+++ {rel_path}\n");
    for line in target.lines() {
        out.push('-');
        out.push_str(line);
        out.push('\n');
        if out.len() >= MAX_BODY_BYTES {
            return Some(truncate_utf8(&out, MAX_BODY_BYTES).to_string());
        }
    }
    for line in replacement.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
        if out.len() >= MAX_BODY_BYTES {
            return Some(truncate_utf8(&out, MAX_BODY_BYTES).to_string());
        }
    }
    Some(truncate_utf8(&out, MAX_BODY_BYTES).to_string())
}

fn resolve_stdin_room<'a>(
    keep: &Path,
    sid: &str,
    input: &'a AgyHookInput,
    agent: Option<(u32, i64)>,
    parent_chain: &[scope::ProcInfo],
    store: &mut Option<BridgeStore>,
) -> Option<(RoomBinding, &'a str)> {
    let deadline = room_deadline(HOOK_ROOM_BUDGET);
    resolve_stdin_room_by(keep, sid, input, agent, parent_chain, store, deadline)
}

fn resolve_stdin_room_by<'a>(
    keep: &Path,
    sid: &str,
    input: &'a AgyHookInput,
    agent: Option<(u32, i64)>,
    parent_chain: &[scope::ProcInfo],
    store: &mut Option<BridgeStore>,
    deadline: Instant,
) -> Option<(RoomBinding, &'a str)> {
    let cwd = input.workspace()?;
    let path = Path::new(cwd);
    if let Some(found) = scope::resolve_room_in(keep, path, deadline) {
        return Some((RoomBinding::direct(found), cwd));
    }
    if Instant::now() >= deadline {
        return None;
    }
    if store.is_none() {
        let db_path = store::default_path(keep);
        if db_path.is_file() {
            *store = BridgeStore::open_for_hook(&db_path).ok();
        }
    }
    let db = store.as_ref()?;
    if let Some(found) =
        scope::enrolled_room_for_session(keep, db, sid, Provider::Agy, agent, path, deadline)
    {
        return Some((found, cwd));
    }
    if parent_chain.is_empty() {
        return None;
    }
    scope::parent_room_for_cwd(keep, db, path, parent_chain, deadline).map(|found| (found, cwd))
}

/// Entrypoint for `csr-engine companion bridge hook agy <event>` reading stdin.
/// Always prints valid JSON (`{}` or `{"injectSteps": ...}`) to stdout.
pub fn handle_hook_stdio(keep: &Path, event: &str, memory_enabled: bool) -> Result<()> {
    let mut stdout = std::io::stdout();
    if !matches!(
        event,
        "session-start" | HOOK_EVENT | "stop" | "stop-what-if"
    ) && !memory_enabled
        && !scope::is_enabled(keep)
    {
        write_empty(&mut stdout);
        return Ok(());
    }
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let input: AgyHookInput = serde_json::from_str(&raw).unwrap_or_default();
    if matches!(event, "stop" | "stop-what-if")
        && input.fully_idle == Some(true)
        && !is_subagent(&input)
        && scope::agent_process_for_hook(Provider::Agy)
            .is_some_and(|agent| mode(&input, Some(agent)) == Mode::Interactive)
    {
        if let (Some(sid), Some(cwd)) = (input.conversation_id.as_deref(), input.workspace()) {
            let _ = crate::companion::neon::native::spawn_turn_end(Provider::Agy, sid, cwd);
        }
    }
    if event == "stop-what-if" {
        write_empty(&mut stdout);
        return Ok(());
    }
    if event == "session-start" && !is_subagent(&input) {
        super::pane_start::start(
            keep,
            Provider::Agy,
            input.conversation_id.as_deref(),
            input.workspace(),
        );
    }
    let chain = scope::ancestor_chain(scope::current_ppid());
    let now = store::now_secs();
    let prompt_id = (input.invocation_num == Some(0))
        .then(|| {
            let prompt = nonempty(input.last_user_input.as_deref()?)?;
            Some(digest(
                format!("{}:{prompt}", input.initial_num_steps?).as_bytes(),
            ))
        })
        .flatten();
    let memory = (memory_enabled
        && !is_subagent(&input)
        && (event == "session-start" || prompt_id.is_some()))
    .then(|| {
        Memory::new(
            keep,
            Provider::Agy,
            crate::hooks::HookInput {
                session_id: input.conversation_id.clone(),
                cwd: input.workspace().map(str::to_owned),
                source: (event == "session-start").then(|| "startup".to_owned()),
                transcript_path: input.transcript_path.clone(),
                prompt: input.last_user_input.clone(),
                prompt_id,
                ..Default::default()
            },
        )
    })
    .flatten();
    match event {
        "session-start" => {
            let _ = handle_hook_with_chain(keep, event, &input, &chain, &mut std::io::sink(), now);
            if !memory.is_some_and(|memory| {
                memory.session_start(keep, |text| write_inject_steps(&mut stdout, text))
            }) {
                write_empty(&mut stdout);
            }
        }
        "pre-invocation" => {
            let mut recall = memory.and_then(|memory| memory.prepare_prompt(keep));
            let mut attempted = false;
            let mut emit = |writer: &mut _, bridge: &str| {
                if attempted {
                    return false;
                }
                attempted = true;
                let mut output = |block: &str| write_prompt_context(writer, block);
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
                &mut stdout,
                now,
                &mut emit,
            );
            emit(&mut stdout, "");
        }
        _ if handle_hook_with_chain(keep, event, &input, &chain, &mut stdout, now).is_err() => {
            write_empty(&mut stdout);
        }
        _ => {}
    }
    Ok(())
}

fn write_prompt_context(writer: &mut impl Write, block: &str) -> bool {
    if block.is_empty() {
        write_empty(writer);
        false
    } else {
        write_inject_steps(writer, block)
    }
}

/// Injectable core of [`handle_hook_stdio`] for deterministic tests.
/// Returns `Ok(true)` when a `[[CSR:BRIDGE]]` block was flushed to `writer`,
/// `Ok(false)` when `{}` was written (or skipped).
pub fn handle_hook_at(
    keep: &Path,
    event: &str,
    input: &AgyHookInput,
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
    input: &AgyHookInput,
    chain: &[scope::ProcInfo],
    writer: &mut impl Write,
    now: f64,
) -> Result<bool> {
    handle_hook_with_prompt_context(keep, event, input, chain, writer, now, write_prompt_context)
}

fn handle_hook_with_prompt_context<W: Write>(
    keep: &Path,
    event: &str,
    input: &AgyHookInput,
    chain: &[scope::ProcInfo],
    writer: &mut W,
    now: f64,
    mut emit: impl FnMut(&mut W, &str) -> bool,
) -> Result<bool> {
    if event == HOOK_EVENT
        && !crate::hooks::host_memory_disabled()
        && !crate::hooks::host_memory_settings::is_off(keep, Provider::Agy)
        && std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() != Ok("1")
        && input
            .tool_call
            .as_ref()
            .is_some_and(|call| matches!(call.name.as_deref(), Some("edit_file" | "write_file")))
        && !is_subagent(input)
        && input
            .workspace()
            .is_some_and(|cwd| !scope::is_neon_workspace(keep, Path::new(cwd)))
    {
        if let Err(error) = record_local_edit(keep, input) {
            eprintln!("CSR: recording completed agy edit failed (non-fatal): {error}");
        }
    }
    // The managed-run guard observes local commands independently of room consent.
    if matches!(event, "post-tool-use" | HOOK_EVENT) && scope::is_enabled(keep) {
        let command = input
            .tool_call
            .as_ref()
            .filter(|c| c.name.as_deref() == Some("run_command"))
            .and_then(AgyToolCall::command);
        if let (Some(cmd), Some(run)) = (command, super::run_state::env_run_id()) {
            if let Err(e) = super::guard::observe_agy(keep, &run, cmd) {
                eprintln!("bridge: checking completed agy command: {e:#}");
            }
        }
    }
    if !scope::is_provider_enabled(keep, Provider::Agy)
        || is_subagent(input)
        || input
            .workspace()
            .is_some_and(|cwd| scope::is_neon_workspace(keep, Path::new(cwd)))
    {
        if event == "pre-invocation" {
            return Ok(emit(writer, ""));
        }
        write_empty(writer);
        return Ok(false);
    }
    let Some(sid) = input
        .conversation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        if event == "pre-invocation" {
            return Ok(emit(writer, ""));
        }
        write_empty(writer);
        return Ok(false);
    };
    let agent = scope::agent_process_from_chain(chain, Provider::Agy);
    let parent_chain = agent
        .map(|(pid, _)| scope::ancestors_above_pid(chain, pid))
        .unwrap_or(&[]);
    if matches!(event, "session-start" | "pre-invocation")
        && input.invocation_num.unwrap_or(0) == 0
        && super::run_state::env_run_id().is_none()
    {
        if let Some(process) = agent {
            if let Err(e) = super::loop_watch::declare(
                keep,
                sid,
                process,
                input.stream_json_path.as_deref(),
                input.initial_num_steps,
            ) {
                eprintln!("bridge: recording agy loop source: {e:#}");
            }
        }
    }

    match event {
        "session-start" => {
            let mut store: Option<BridgeStore> = None;
            if let Some((
                RoomBinding {
                    room,
                    worktree,
                    parent_root,
                },
                _,
            )) = resolve_stdin_room(keep, sid, input, agent, parent_chain, &mut store)
            {
                let store =
                    store.or_else(|| BridgeStore::open_for_hook(&store::default_path(keep)).ok());
                if let Some(store) = store {
                    let origin = Origin {
                        provider: Provider::Agy,
                        session: sid.to_string(),
                        worktree,
                    };
                    if super::independent::enroll_hook(
                        &store,
                        &room,
                        &origin,
                        agent,
                        now,
                        parent_root.as_deref(),
                    )
                    .unwrap_or(false)
                    {
                        let _ = super::lead::observe_model(
                            &store,
                            &origin,
                            input.model_name.as_deref(),
                        );
                        let _ = store.note_presence(sid, mode(input, agent), false, now);
                    }
                }
            }
            write_empty(writer);
            Ok(false)
        }
        "pre-invocation" => {
            handle_pre_invocation(keep, sid, input, agent, parent_chain, writer, now, emit)
        }
        "post-tool-use" | HOOK_EVENT => {
            handle_post_tool_use(keep, sid, input, agent, parent_chain, now);
            write_empty(writer);
            Ok(false)
        }
        "stop" => {
            handle_stop(keep, sid, input, agent, parent_chain, now);
            write_empty(writer);
            Ok(false)
        }
        _ => {
            write_empty(writer);
            Ok(false)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_pre_invocation<W: Write>(
    keep: &Path,
    sid: &str,
    input: &AgyHookInput,
    agent: Option<(u32, i64)>,
    parent_chain: &[scope::ProcInfo],
    writer: &mut W,
    now: f64,
    mut emit_context: impl FnMut(&mut W, &str) -> bool,
) -> Result<bool> {
    let inv = input.invocation_num.unwrap_or(0);

    // Tier 1 (mid-turn, invocationNum > 0): enroll once if this conversation
    // started before bridge was turned on (or on a long single turn), guarded by
    // a per-session marker file so steady-state misses stay 1-stat SQLite-free.
    if inv > 0 {
        let mut store_opt: Option<BridgeStore> = None;
        if !store::has_enrolled_marker(keep, sid) {
            if let Some((
                RoomBinding {
                    room,
                    worktree,
                    parent_root,
                },
                _,
            )) = resolve_stdin_room(keep, sid, input, agent, parent_chain, &mut store_opt)
            {
                if store_opt.is_none() {
                    store_opt = BridgeStore::open_for_hook(&store::default_path(keep)).ok();
                }
                if let Some(ref store) = store_opt {
                    let origin = Origin {
                        provider: Provider::Agy,
                        session: sid.to_string(),
                        worktree,
                    };
                    if matches!(
                        super::independent::enroll_hook(
                            store,
                            &room,
                            &origin,
                            agent,
                            now,
                            parent_root.as_deref(),
                        ),
                        Ok(true)
                    ) {
                        let _ = store.note_presence(sid, mode(input, agent), false, now);
                        store::touch_enrolled_marker(keep, sid);
                    }
                }
            }
        }
        let turn_key = read_turn_key(keep, sid, &Default::default(), now);
        if let Some(tool) = input
            .tool_call
            .as_ref()
            .and_then(|call| call.name.as_deref())
        {
            if let Some((RoomBinding { room, worktree, .. }, _)) =
                resolve_stdin_room(keep, sid, input, agent, parent_chain, &mut store_opt)
            {
                if store_opt.is_none() {
                    store_opt = BridgeStore::open_for_hook(&store::default_path(keep)).ok();
                }
                if let Some(ref store) = store_opt {
                    let origin = Origin {
                        provider: Provider::Agy,
                        session: sid.into(),
                        worktree,
                    };
                    let _ = store.record_turn_tool(&room, &origin, &turn_key, Some(tool), now);
                }
            }
        }
        let mut attempted_output = false;
        let mut emit = |block: &str| {
            attempted_output = true;
            emit_context(writer, block)
        };
        let delivered = store::with_addressed_signal(keep, sid, || {
            let opened;
            let store = match store_opt.as_ref() {
                Some(s) => s,
                None => {
                    opened = BridgeStore::open_for_hook(&store::default_path(keep))?;
                    &opened
                }
            };
            if let Some(flushed) = super::lead::inject_mid_turn(keep, store, sid, now, &mut emit) {
                return Ok(flushed.then(|| "lead-handoff".to_owned()));
            }
            let Some((block, item_id)) = store.prepare_mid_turn_push(sid, &turn_key, now)? else {
                if !store.has_pending_addressed(sid, now).unwrap_or(true) {
                    store::clear_addressed_signal(keep, sid);
                }
                return Ok(None);
            };
            if !emit(&block) {
                return Ok(None);
            }
            let _ = store.mark_mid_turn_pushed(sid, &turn_key, &item_id, Some(keep), now);
            Ok(Some(item_id))
        })?;
        if delivered.is_none() && !attempted_output {
            emit_context(writer, "");
        }
        return Ok(delivered.is_some());
    }

    // Turn start (invocationNum == 0): start a fresh turn key, enroll/refresh
    // from stdin `cwd`, record presence (`note_presence`), capture
    // subscriber-gated `turn` prompt if subscribed, deliver a pending lead
    // handoff or once-per-session room brief via `brief::deliver_once` in ONE
    // `injectSteps` systemMessage (AGY-FACTS A2/A3; shipped `hooks.md` lines
    // 297-335; CHANGELOG 1.4.11 line 401, 1.5.20 line 7), and otherwise
    // deliver Tier 3 push (≤ 2 items / ≤ 512 B, addressed + eligible broadcasts).
    let steps = input.initial_num_steps.unwrap_or(0);
    let turn_key = format!("agy:{sid}:s{steps}:{}", (now * 1000.0) as u64);
    write_turn_key(keep, sid, &turn_key);

    let Ok(store) = BridgeStore::open_for_hook(&store::default_path(keep)) else {
        emit_context(writer, "");
        return Ok(false);
    };
    let mut store_opt = Some(store);
    let hook = Hook {
        keep,
        provider: Provider::Agy,
        session: sid,
        cwd: Path::new(input.workspace().unwrap_or_default()),
        agent,
        now,
    };
    let deadline = room_deadline(HOOK_ROOM_BUDGET);
    let store_in = &mut store_opt;
    let resolved = resolve_stdin_room_by(keep, sid, input, agent, parent_chain, store_in, deadline);
    if resolved.is_none() && input.workspace().is_some() && Instant::now() >= deadline {
        hook.came();
    }
    let store = store_opt.expect("pre-invocation store preserved");
    let mut person = None;

    if let Some((
        RoomBinding {
            room,
            worktree,
            parent_root,
        },
        _,
    )) = resolved
    {
        let origin = Origin {
            provider: Provider::Agy,
            session: sid.to_string(),
            worktree: worktree.clone(),
        };
        let enrolled = matches!(
            super::independent::enroll_hook(
                &store,
                &room,
                &origin,
                agent,
                now,
                parent_root.as_deref()
            ),
            Ok(true)
        );
        if enrolled {
            // Before the push below, which can then show an edit that a hook was late with.
            hook.file_here(&store, (&room, &worktree));
        }
        let session_mode = mode(input, agent);
        let herdr_wake = enrolled
            && super::herdr_wake::matches_turn(
                &store,
                &room,
                &origin,
                super::herdr_wake::Observation::Hook(Some(&turn_key)),
                input.raw_prompt_text(),
                now,
            );
        let prompt = (!herdr_wake).then(|| input.prompt_text()).flatten();
        if enrolled {
            let _ = super::lead::observe_model(&store, &origin, input.model_name.as_deref());
            let _ = store.begin_turn(&room, &origin, &turn_key, prompt, now);
        }
        if enrolled
            && !herdr_wake
            && store
                .has_subscriber(sid, ItemKind::Turn, now)
                .unwrap_or(false)
        {
            if let Some(prompt_text) = prompt {
                let summary = turn_summary_from_prompt(prompt_text, "agy turn");
                let body = format_turn_body(Some(prompt_text), None, &[]);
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
            // Only an interactive turn typed by the owner is the owner's window; a headless `agy -p`
            // run or an automated herdr wake is not.
            let human = session_mode == Mode::Interactive && !herdr_wake;
            if super::brief::deliver_prompt(
                keep,
                &store,
                &room,
                &origin,
                (session_mode, human),
                now,
                |block| emit_context(writer, block),
            ) {
                return Ok(true);
            }
            person = human.then(|| duck::Prompt {
                keep: keep.to_owned(),
                room,
                session: sid.to_owned(),
                provider: Provider::Agy,
                agent: agent.map(|(pid, _)| pid),
                turn: turn_key.clone(),
                transcript: input
                    .transcript_path
                    .as_deref()
                    .map(std::path::PathBuf::from),
                now,
            });
        }
    }

    let push = if person.is_some() {
        store.prepare_human_push(sid, now)?
    } else {
        store.prepare_push(sid, now)?
    };
    if let Some(prompt) = person {
        // The turn-start hook can carry a queued human Ask. The editor grammar has not been
        // verified here, and this path never plans an automatic dream.
        if let Some(plan @ duck::Plan::Waiting(_)) = prompt.plan(
            &store,
            push.as_ref(),
            Vec::new(),
            &super::pane_seat::RealHerdr,
            false,
        ) {
            let carrier = duck::Carrier {
                db: store,
                prompt,
                plan,
            };
            let Some(load) = carrier.load("") else {
                emit_context(writer, "");
                return Ok(false);
            };
            let flushed = emit_context(writer, &load.block);
            if flushed {
                carrier.delivered(&load);
            }
            return Ok(flushed);
        }
    }
    let Some((block, ids)) = push else {
        emit_context(writer, "");
        return Ok(false);
    };
    if !emit_context(writer, &block) {
        return Ok(false);
    }
    let _ = store.mark_pushed(sid, &ids, now);
    if !store.has_pending_addressed(sid, now).unwrap_or(true) {
        store::clear_addressed_signal(keep, sid);
    }
    Ok(true)
}

fn record_local_edit(keep: &Path, input: &AgyHookInput) -> Result<()> {
    use crate::hooks::post_tool_use::confirmed_edits::{self, After, EditCall};

    let (Some(session), Some(cwd), Some(tc), Some(result)) = (
        input.conversation_id.as_deref(),
        input.workspace(),
        input.tool_call.as_ref(),
        input.result.as_ref().and_then(Value::as_str),
    ) else {
        return Ok(());
    };
    if input
        .root_conversation_id
        .as_deref()
        .is_some_and(|root| root != session)
        || input
            .error
            .as_ref()
            .is_some_and(|e| !e.is_null() && e.as_str() != Some(""))
    {
        return Ok(());
    }
    let (Some(call), Some(args)) = (tc.id.as_deref(), tc.args.as_ref()) else {
        return Ok(());
    };
    let Some(path) = args
        .get("Path")
        .and_then(Value::as_str)
        .filter(|p| Path::new(p).is_absolute())
    else {
        return Ok(());
    };
    let after = match tc.name.as_deref() {
        Some("write_file")
            if matches!(
                result,
                "Created file." | "Overwrote file." | "Updated file."
            ) =>
        {
            let Some(content) = args["Content"].as_str() else {
                return Ok(());
            };
            After::Exact(content)
        }
        Some("edit_file") if agy_replaced_text(result) => {
            let (Some(target), Some(replacement)) =
                (args["Target"].as_str(), args["Replacement"].as_str())
            else {
                return Ok(());
            };
            if target.is_empty() || target == replacement {
                return Ok(());
            }
            After::Replacement {
                target,
                replacement,
            }
        }
        _ => return Ok(()),
    };
    confirmed_edits::record(
        keep,
        cwd,
        EditCall {
            vendor: "agy",
            session,
            turn: "",
            id: call,
            completed_by: None,
        },
        [(path, after)],
    )
}

fn agy_replaced_text(result: &str) -> bool {
    let Some((count, detail)) = result.strip_prefix("Made ").and_then(|s| s.split_once(' ')) else {
        return false;
    };
    count.parse::<u64>().is_ok_and(|n| n > 0)
        && (detail.starts_with("replacement in ") || detail.starts_with("replacements in "))
}

fn handle_post_tool_use(
    keep: &Path,
    sid: &str,
    input: &AgyHookInput,
    agent: Option<(u32, i64)>,
    parent_chain: &[scope::ProcInfo],
    now: f64,
) {
    let Some(tc) = input.tool_call.as_ref() else {
        return;
    };
    let Some(tool_name) = tc.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(cwd) = input.workspace().map(Path::new) else {
        return;
    };
    let files = written_files(tool_name, tc, cwd);
    let hook = Hook {
        keep,
        provider: Provider::Agy,
        session: sid,
        cwd,
        agent,
        now,
    };
    let late = |room: Option<(&str, &str)>| {
        if !files.is_empty() {
            hook.defer(room, Edit::agy(tc, &files));
        }
    };
    let mut store: Option<BridgeStore> = None;
    let deadline = room_deadline(HOOK_ROOM_BUDGET);
    let Some((
        RoomBinding {
            room,
            worktree,
            parent_root,
        },
        _,
    )) = resolve_stdin_room_by(keep, sid, input, agent, parent_chain, &mut store, deadline)
    else {
        // Git was late, or this folder has no room.
        if Instant::now() >= deadline {
            late(None);
        }
        return;
    };
    let place = (room.as_str(), worktree.as_str());
    let Some(store) = store.or_else(|| BridgeStore::open_for_hook(&store::default_path(keep)).ok())
    else {
        return late(Some(place));
    };
    let origin = Origin {
        provider: Provider::Agy,
        session: sid.to_string(),
        worktree: worktree.clone(),
    };
    match store::ensure_enrolled_in(&store, &room, &origin, agent, now, parent_root.as_deref()) {
        Ok(true) => {}
        Err(error) if store::is_busy_error(&error) => return late(Some(place)),
        _ => return,
    }
    hook.file_here(&store, place);
    let turn_key = read_turn_key(keep, sid, &Default::default(), now);
    let _ = store.record_turn_tool(&room, &origin, &turn_key, None, now);
    if hook.waits_for_a_peer(&store, &room)
        || publish_edits(&store, keep, sid, tc, &files, place, (now, now)).is_err()
    {
        late(Some(place));
    }
}

/// The files a completed call wrote, as the call names them.
fn written_files(tool_name: &str, call: &AgyToolCall, cwd: &Path) -> Vec<String> {
    match tool_name {
        "edit_file" | "write_file" => call
            .args
            .as_ref()
            .and_then(|args| args.get("Path").or_else(|| args.get("path"))?.as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(|path| vec![path.to_owned()])
            .unwrap_or_default(),
        "run_command" => call
            .command()
            .map(|command| bash_writes(command.trim(), cwd))
            .unwrap_or_default()
            .into_iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        _ => Vec::new(),
    }
}

/// One `file_changed` note for each file a call wrote, made at `at` and told at `now`. An error
/// means that the database did not take them all. They can be told again: the call's id (or
/// `at`) makes their keys.
pub(super) fn publish_edits(
    store: &BridgeStore,
    keep: &Path,
    sid: &str,
    call: &AgyToolCall,
    files: &[String],
    (room, worktree): (&str, &str),
    (at, now): (f64, f64),
) -> Result<usize> {
    let tool = call.name.as_deref().unwrap_or_default().trim();
    if files.is_empty() || !store.has_other_active_peer(room, sid, now)? {
        return Ok(0);
    }
    let text = |names: [&str; 2]| {
        let args = call.args.as_ref()?;
        args.get(names[0]).or_else(|| args.get(names[1]))?.as_str()
    };
    let call_key = call
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}", (at * 1_000_000.0) as u64));
    let mut told = 0;
    for (idx, raw_path) in files.iter().enumerate() {
        let Some(rel) = relative_to_worktree(raw_path, worktree) else {
            continue;
        };
        let _ = store.record_touched_file(sid, &rel, at);
        let mut verb = "Edited";
        let mut event_key = format!("agy:post:{tool}:{call_key}:{rel}");
        let body = match tool {
            "edit_file" => {
                let old = text(["Target", "old_string"]).unwrap_or_default();
                let new = text(["Replacement", "new_string"]).unwrap_or_default();
                build_single_edit_diff(&rel, old, new).map(|diff| (BodyKind::Diff, diff))
            }
            "write_file" => {
                verb = "Wrote";
                text(["Content", "content"])
                    .filter(|s| !s.is_empty())
                    .map(|c| (BodyKind::File, truncate_utf8(c, MAX_BODY_BYTES).to_string()))
            }
            // Shell commands NEVER fabricate a diff body.
            _ => {
                event_key = format!("agy:post:{tool}:{call_key}:{idx}:{rel}");
                None
            }
        };
        let req = PublishRequest {
            room: room.to_owned(),
            origin: Origin {
                provider: Provider::Agy,
                session: sid.to_owned(),
                worktree: worktree.to_owned(),
            },
            kind: ItemKind::FileChanged,
            summary: format!("{verb} {rel}"),
            data: json!({ "path": rel, "tool": tool }),
            to: None,
            body,
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key,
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

fn handle_stop(
    keep: &Path,
    sid: &str,
    input: &AgyHookInput,
    agent: Option<(u32, i64)>,
    parent_chain: &[scope::ProcInfo],
    now: f64,
) {
    let mut store = None;
    let resolved = resolve_stdin_room(keep, sid, input, agent, parent_chain, &mut store);
    let path = store::default_path(keep);
    if resolved.is_none() && !path.is_file() {
        return;
    }
    let Some(store) = store.or_else(|| BridgeStore::open_for_hook(&path).ok()) else {
        return;
    };

    let (binding, already_enrolled) = if let Some((binding, _)) = resolved {
        (binding, false)
    } else {
        // Stop can lack a single cwd. Only then use the existing row to finish the turn
        // without changing its enrollment or its inherited parent root. A cwd that no
        // longer resolves (e.g. its named room was removed) publishes nothing.
        if input.workspace().is_some() {
            return;
        }
        let Some(row) = store
            .session_by_id(sid)
            .ok()
            .flatten()
            .filter(|row| row.provider == Provider::Agy && row.left_at.is_none())
        else {
            return;
        };
        (RoomBinding::direct((row.room, row.worktree)), true)
    };
    let RoomBinding {
        room,
        worktree,
        parent_root,
    } = binding;
    let origin = Origin {
        provider: Provider::Agy,
        session: sid.to_owned(),
        worktree,
    };
    if !already_enrolled
        && !store::ensure_enrolled_in(&store, &room, &origin, agent, now, parent_root.as_deref())
            .unwrap_or(false)
    {
        return;
    }
    let turn_key = read_turn_key(keep, sid, &Default::default(), now);
    let reply = input
        .response
        .as_deref()
        .or(input.assistant_message.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let reason = input
        .termination_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let had_error = reason.is_some_and(|r| {
        let u = r.to_ascii_uppercase();
        u.contains("ERROR") || u.contains("FAIL")
    });
    let has_peer = store
        .has_other_active_peer(&room, sid, now)
        .unwrap_or(false);
    if let Some(r) = reason.filter(|_| has_peer && had_error) {
        let req = PublishRequest {
            room: room.clone(),
            origin: origin.clone(),
            kind: ItemKind::Blocker,
            summary: format!("agy stopped with {r}"),
            data: json!({ "termination_reason": r }),
            to: None,
            body: None,
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!("agy:stop:err:{turn_key}:{r}"),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        };
        let _ = store.publish(req, Some(keep));
    }
    let _ = store.finish_turn(&room, &origin, &turn_key, reply, now);

    // L005: capture `turn` complete item ONLY when an active subscriber exists.
    if store
        .has_subscriber(sid, ItemKind::Turn, now)
        .unwrap_or(false)
    {
        let prompt = input.prompt_text();
        let summary_src = prompt.or(reply).unwrap_or("agy turn");
        let summary = turn_summary_from_prompt(summary_src, "agy turn");
        let body = format_turn_body(prompt, reply, &[]);
        let req = PublishRequest {
            room,
            origin,
            kind: ItemKind::Turn,
            summary,
            data: json!({
                "turn_id": turn_key,
                "phase": "complete",
                "had_error": had_error,
                "fully_idle": input.fully_idle.unwrap_or(true),
            }),
            to: None,
            body: Some((BodyKind::Transcript, body)),
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!("turn:{turn_key}:complete"),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        };
        let _ = store.publish(req, Some(keep));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn mode_from_argv_classifies_print_and_stream_json_as_headless() {
        assert_eq!(mode_from_argv(&argv(&["agy", "-p", "hi"])), Mode::Headless);
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--print", "hi"])),
            Mode::Headless
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--print=hi"])),
            Mode::Headless
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--prompt", "hi"])),
            Mode::Headless
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--input-format", "stream-json"])),
            Mode::Headless
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--input-format=stream-json"])),
            Mode::Headless
        );
    }

    #[test]
    fn mode_from_argv_keeps_interactive_and_ignores_post_separator_args() {
        assert_eq!(mode_from_argv(&argv(&[])), Mode::Interactive);
        assert_eq!(mode_from_argv(&argv(&["agy"])), Mode::Interactive);
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--model", "neon", "-r", "conv-1"])),
            Mode::Interactive
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--prompt-interactive", "check -p"])),
            Mode::Interactive
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--input-format", "text"])),
            Mode::Interactive
        );
        assert_eq!(
            mode_from_argv(&argv(&["agy", "--", "-p"])),
            Mode::Interactive
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn parse_procargs2_reads_exact_argc_and_stops_before_envp() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&3i32.to_ne_bytes());
        buf.extend_from_slice(b"/usr/local/bin/agy\0\0\0");
        buf.extend_from_slice(b"agy\0--model\0neon\0");
        // Trailing environment entries must not be parsed as argv.
        buf.extend_from_slice(b"EXTRA=-p\0-p\0");

        let parsed = parse_procargs2(&buf).expect("valid procargs2 buffer");
        assert_eq!(parsed, argv(&["agy", "--model", "neon"]));
        assert_eq!(mode_from_argv(&parsed), Mode::Interactive);
    }
}
