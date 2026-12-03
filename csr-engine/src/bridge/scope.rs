//! Bridge consent switch, repository room resolution, process-start-time
//! verification, and strict MCP caller binding.
//!
//! Security invariants:
//! - Consent lives in `<keep>/bridge.json`. Setup writes it on by default (a
//!   notice names the files written; only an explicit no or `CSR_NO_BRIDGE`
//!   records off); with no file the bridge is off. `CSR_NO_BRIDGE=1` kills all
//!   capture and delivery immediately.
//! - Room identity is `GitPlace.common_dir` (`extraction::repo_root`), so main
//!   checkouts and linked worktrees share one room while other repos have
//!   their own. A non-git folder has no room unless the person named it
//!   (`bridge room add`, see `folder_rooms`); git always wins over a name.
//! - MCP caller identity is NEVER read from tool arguments and NEVER guessed
//!   from rollout mtimes. Binding stops at the nearest recognized agent and
//!   verifies BOTH `agent_pid` AND `agent_started_at` (process start time from
//!   macOS `sysctl KERN_PROC_PID` / Linux `/proc/<pid>/stat`) so a reused PID
//!   cannot impersonate a dead session.
//! - Never trusts `ANTIGRAVITY_CONVERSATION_ID` (inherited stale in agy MCP
//!   children) and never falls back to `CLAUDE_CODE_SESSION_ID` when an `agy`
//!   or `codex` ancestor is present.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::OptionalExtension;
use serde_json::json;

use super::item::{room_id, Origin, Provider};
use super::store::{BridgeStore, SessionRecord};
use crate::companion::{paths, private};
use crate::extraction::repo_root::git_place_cached;

/// Consent switch file inside `<keep>` (`~/.claude-self-reflect/csr-companion/bridge.json`).
pub const SWITCH: &str = "bridge.json";

/// Maximum ancestor hops walked when correlating a hook or MCP child to its host agent.
const MAX_ANCESTOR_HOPS: usize = 16;

/// Deadline for git room resolution inside hooks/MCP.
const GIT_PLACE_BUDGET: Duration = Duration::from_millis(250);

#[cfg(test)]
thread_local! {
    static TEST_KILL_SWITCH: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Thread-local override of `CSR_NO_BRIDGE` for isolated parallel tests.
#[cfg(test)]
pub struct KillSwitchForTest(Option<bool>);

#[cfg(test)]
impl KillSwitchForTest {
    pub fn set(killed: bool) -> Self {
        Self(TEST_KILL_SWITCH.with(|c| c.replace(Some(killed))))
    }
}

#[cfg(test)]
impl Drop for KillSwitchForTest {
    fn drop(&mut self) {
        TEST_KILL_SWITCH.with(|c| c.set(self.0));
    }
}

/// True when `CSR_NO_BRIDGE` disables the bridge globally.
pub fn kill_switched() -> bool {
    #[cfg(test)]
    if let Some(forced) = TEST_KILL_SWITCH.with(|c| c.get()) {
        return forced;
    }
    std::env::var("CSR_NO_BRIDGE")
        .ok()
        .is_some_and(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false"))
}

/// True when the person opted in (`<keep>/bridge.json` `"on": true`) and
/// `CSR_NO_BRIDGE` is not set.
pub fn is_enabled(keep: &Path) -> bool {
    !kill_switched() && paths::read_json(&keep.join(SWITCH))["on"] == true
}

/// Read the raw consent switch value (`Some(true)` / `Some(false)` / `None` if unanswered).
pub fn consent_state(keep: &Path) -> Option<bool> {
    paths::read_json(&keep.join(SWITCH))["on"].as_bool()
}

fn vendors_from(consent: &serde_json::Value) -> Vec<Provider> {
    consent["vendors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|vendor| Provider::parse(vendor.as_str()?))
        .collect()
}

pub(crate) fn consented_vendors(keep: &Path) -> Vec<Provider> {
    let consent = paths::read_json(&keep.join(SWITCH));
    if consent["on"] == true {
        vendors_from(&consent)
    } else {
        Vec::new()
    }
}

/// Automatic capture and delivery require consent for the receiving vendor.
pub(crate) fn is_provider_enabled(keep: &Path, provider: Provider) -> bool {
    !kill_switched() && consented_vendors(keep).contains(&provider)
}

/// Write `<keep>/bridge.json` atomically with `0700`/`0600` permissions.
pub fn set_enabled(keep: &Path, on: bool, from: &str, vendors: &[Provider]) -> Result<()> {
    if on {
        super::handoff_config::ensure_default(keep)?;
    }
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let vendor_names: Vec<&str> = vendors.iter().map(|v| v.as_str()).collect();
    let body = json!({
        "on": on,
        "at": at,
        "from": from,
        "vendors": vendor_names,
    });
    private::write_atomic(&keep.join(SWITCH), &body.to_string(), keep)?;
    Ok(())
}

/// Detect which supported agent CLIs are installed under `home` or on `PATH`.
pub fn installed_vendors(home: &Path) -> Vec<Provider> {
    let on_path = |name: &str| {
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).any(|d| d.join(name).is_file()))
            .unwrap_or(false)
    };
    let mut out = Vec::new();
    if home.join(".claude").is_dir()
        || on_path("claude")
        || home.join(".local/bin/claude").is_file()
    {
        out.push(Provider::Claude);
    }
    if crate::hooks::install_codex::codex_home(home).is_dir() || on_path("codex") {
        out.push(Provider::Codex);
    }
    if super::setup_agy::is_agy_installed(home)
        || on_path("agy")
        || home.join(".local/bin/agy").is_file()
    {
        out.push(Provider::Agy);
    }
    out
}

/// Human-readable vendor names matching `installed_vendors` (for consent copy).
pub fn vendor_disclosure(providers: &[Provider]) -> String {
    let mut names = Vec::new();
    for p in providers {
        let label = match p {
            Provider::Claude => "Anthropic (Claude Code)",
            Provider::Codex => "OpenAI (Codex)",
            Provider::Agy => "Google (agy / Neon)",
        };
        if !names.contains(&label) {
            names.push(label);
        }
    }
    if names.is_empty() {
        "no vendors detected".to_string()
    } else {
        names.join(", ")
    }
}

#[path = "folder_rooms.rs"]
pub mod folder_rooms;

/// Resolve `(room_id, canonical_worktree_toplevel)` for `cwd`. A git repository
/// always wins; outside git, a folder the person named with
/// `bridge room add` gives the room (its folder is the toplevel). Returns
/// `None` for any other directory.
pub fn resolve_room(cwd: &Path, deadline: Instant) -> Option<(String, String)> {
    resolve_room_in(&private::default_root(), cwd, deadline)
}

/// [`resolve_room`] against an explicit `<keep>` (tests point it at a temp dir).
pub fn resolve_room_in(keep: &Path, cwd: &Path, deadline: Instant) -> Option<(String, String)> {
    if let Some(place) = git_place_cached(cwd, deadline) {
        return Some((
            room_id(&place.common_dir),
            place.toplevel.to_string_lossy().into_owned(),
        ));
    }
    folder_rooms::named_room(keep, cwd)
}

/// Slice `chain` strictly above `pid` (its parent and earlier ancestors),
/// or empty if `pid` is absent or has no ancestors above it.
pub fn ancestors_above_pid(chain: &[ProcInfo], pid: u32) -> &[ProcInfo] {
    chain
        .iter()
        .position(|p| p.pid == pid)
        .and_then(|idx| chain.get(idx + 1..))
        .unwrap_or(&[])
}

/// True when `cwd` (after symlink resolution) sits inside `<keep>/neon/work`.
pub(crate) fn is_neon_workspace(keep: &Path, cwd: &Path) -> bool {
    paths::realpath(cwd).starts_with(paths::realpath(&keep.join("neon/work")))
}

fn is_git_dir(dir: &Path) -> bool {
    dir.join(".git").exists()
        || (dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir())
}

fn parent_room_from_chain(
    store: &BridgeStore,
    ancestors: &[ProcInfo],
    deadline: Instant,
) -> Option<String> {
    for proc in ancestors {
        if Instant::now() >= deadline {
            return None;
        }
        if super::codex::host::is_shared_host_proc(proc) {
            return None;
        }
        let Ok(rows) = store.sessions_for_pid(proc.pid) else {
            return None;
        };
        let mut live = rows.into_iter().filter(|row| {
            row.left_at.is_none() && row.agent_started_at == Some(proc.started_at_us)
        });
        let Some(first) = live.next() else {
            continue;
        };
        if live.next().is_some() {
            // Ambiguous shared-host PID (2+ live rows): stop and decline inheritance.
            return None;
        }
        if first.provider == Provider::Codex && super::codex::host::shared_host(proc.pid) {
            return None;
        }
        return Some(first.room);
    }
    None
}

/// Return the room already recorded on `sid`'s own active row ONLY when `cwd` is
/// outside any git repository, both `(pid, started_at_us)` bindings are present
/// and match, and the recorded row's worktree is the same canonical path.
pub(crate) fn enrolled_room_for_session(
    store: &BridgeStore,
    sid: &str,
    provider: Provider,
    agent: Option<(u32, i64)>,
    cwd: &Path,
) -> Option<(String, String)> {
    let here = cwd.canonicalize().ok()?;
    if here.ancestors().any(is_git_dir) {
        return None;
    }
    let (pid, started) = agent?;
    let row = store.session_by_id(sid).ok().flatten()?;
    if row.provider != provider || row.left_at.is_some() {
        return None;
    }
    if row.agent_pid != Some(pid) || row.agent_started_at != Some(started) {
        return None;
    }
    if row.worktree.trim().is_empty() {
        return None;
    }
    let row_wt = Path::new(&row.worktree).canonicalize().ok()?;
    if row_wt != here {
        return None;
    }
    Some((row.room, here.to_string_lossy().into_owned()))
}

/// Tailer-side room reuse: requires a recorded live `(pid, started_at_us)` on the
/// row itself, checks `is_agent_process_alive`, and enforces same canonical worktree.
pub(crate) fn verified_tail_room_for_session(
    store: &BridgeStore,
    sid: &str,
    provider: Provider,
    cwd: &Path,
) -> Option<(String, String)> {
    let row = store.session_by_id(sid).ok().flatten()?;
    let (pid, started) = (row.agent_pid?, row.agent_started_at?);
    if !is_agent_process_alive(pid, Some(started)) {
        return None;
    }
    enrolled_room_for_session(store, sid, provider, Some((pid, started)), cwd)
}

/// Fall back to an enrolled ancestor process's room when `cwd` is outside any
/// git repository and named folder, keeping the worker's own canonical `cwd`
/// as worktree. Fails closed on expired deadline, broken canonicalize, git
/// checkout/bare repo, ambiguous shared host, or lookup error.
pub fn parent_room_for_cwd(
    store: &BridgeStore,
    cwd: &Path,
    ancestors: &[ProcInfo],
    deadline: Instant,
) -> Option<(String, String)> {
    if Instant::now() >= deadline {
        return None;
    }
    let here = cwd.canonicalize().ok()?;
    if here.ancestors().any(is_git_dir) {
        return None;
    }
    let room = parent_room_from_chain(store, ancestors, deadline)?;
    Some((room, here.to_string_lossy().into_owned()))
}

/// Like [`resolve_room_or_parent`] against an explicit `<keep>` and pre-collected `ancestors`.
pub fn resolve_room_or_parent_with_chain(
    keep: &Path,
    store: &BridgeStore,
    cwd: &Path,
    ancestors: &[ProcInfo],
    deadline: Instant,
) -> Option<(String, String)> {
    resolve_room_in(keep, cwd, deadline)
        .or_else(|| parent_room_for_cwd(store, cwd, ancestors, deadline))
}

/// Resolve `(room_id, canonical_worktree_toplevel)` for `cwd`, falling back
/// when `None` to the nearest enrolled ancestor strictly above `agent_pid`.
pub fn resolve_room_or_parent(
    store: &BridgeStore,
    cwd: &Path,
    agent_pid: Option<u32>,
    deadline: Instant,
) -> Option<(String, String)> {
    let keep = store
        .path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(private::default_root);
    if let Some(found) = resolve_room_in(&keep, cwd, deadline) {
        return Some(found);
    }
    let chain = agent_pid.map(ancestor_chain).unwrap_or_default();
    let ancestors = agent_pid
        .map(|pid| ancestors_above_pid(&chain, pid))
        .unwrap_or(&[]);
    parent_room_for_cwd(store, cwd, ancestors, deadline)
}

/// Verified OS process metadata for ancestor correlation and PID-reuse defense.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: u32,
    /// Process start time (epoch microseconds on macOS; kernel ticks on Linux).
    pub started_at_us: i64,
    pub comm: String,
}

/// Inspect process `pid` without spawning any external binary.
#[cfg(target_os = "macos")]
pub fn proc_info(pid: u32) -> Option<ProcInfo> {
    if pid == 0 {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let ret = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if ret != size {
        return None;
    }
    let info = unsafe { info.assume_init() };
    // BSD SZOMB == 5: process already exited and is awaiting parent wait().
    if info.pbi_status == 5 {
        return None;
    }
    let started_at_us = (info.pbi_start_tvsec as i64)
        .saturating_mul(1_000_000)
        .saturating_add(info.pbi_start_tvusec as i64);
    let read_c = |buf: &[libc::c_char]| -> String {
        let bytes: Vec<u8> = buf
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| b as u8)
            .collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let name = read_c(&info.pbi_name);
    let bsd_comm = read_c(&info.pbi_comm);
    let mut path_buf = [0u8; 4096];
    let path_len = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            path_buf.as_mut_ptr().cast(),
            path_buf.len() as u32,
        )
    };
    let pid_path = if path_len > 0 {
        String::from_utf8_lossy(&path_buf[..path_len as usize]).into_owned()
    } else {
        String::new()
    };
    let comm = if provider_of_comm(&bsd_comm).is_some() {
        bsd_comm
    } else if provider_of_comm(&name).is_some() {
        name
    } else if provider_of_comm(&pid_path).is_some() {
        pid_path
    } else if !name.is_empty() {
        name
    } else {
        bsd_comm
    };
    Some(ProcInfo {
        pid,
        ppid: info.pbi_ppid,
        started_at_us,
        comm,
    })
}

#[cfg(target_os = "linux")]
pub fn proc_info(pid: u32) -> Option<ProcInfo> {
    if pid == 0 {
        return None;
    }
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let comm = stat[open + 1..close].to_string();
    let rest: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    // After ')': index 0 is state, index 1 is ppid, index 19 is starttime (field 22).
    if matches!(rest.first().copied(), Some("Z" | "X" | "x")) {
        return None;
    }
    let ppid: u32 = rest.get(1)?.parse().ok()?;
    let started_at_us: i64 = rest.get(19)?.parse().ok()?;
    Some(ProcInfo {
        pid,
        ppid,
        started_at_us,
        comm,
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn proc_info(_pid: u32) -> Option<ProcInfo> {
    None
}

/// True when `pid` is currently alive with the exact recorded process start time.
/// Returns `false` if the process exited, its PID was reused by a newer process,
/// or no start time was recorded to verify identity.
pub fn is_agent_process_alive(pid: u32, started_at_us: Option<i64>) -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let Some(expected) = started_at_us else {
            return false;
        };
        proc_info(pid).is_some_and(|info| info.started_at_us == expected)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (pid, started_at_us);
        true
    }
}

/// Walk the process tree starting at `start_pid` upward (nearest-first).
pub fn ancestor_chain(start_pid: u32) -> Vec<ProcInfo> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cur = start_pid;
    for _ in 0..MAX_ANCESTOR_HOPS {
        if cur <= 1 || !seen.insert(cur) {
            break;
        }
        let Some(info) = proc_info(cur) else {
            break;
        };
        let next = info.ppid;
        out.push(info);
        cur = next;
    }
    out
}

/// Parent PID of the current process.
pub fn current_ppid() -> u32 {
    #[cfg(unix)]
    {
        unsafe { libc::getppid() as u32 }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Infer agent provider from a process's command name or executable path.
pub fn provider_of_comm(comm: &str) -> Option<Provider> {
    let trimmed = comm.trim();
    if trimmed.is_empty() {
        return None;
    }
    let base = Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    if base == "claude" || base.starts_with("claude-") {
        return Some(Provider::Claude);
    }
    if base == "codex" || (base.starts_with("codex-") && !base.contains("host")) {
        return Some(Provider::Codex);
    }
    if base == "agy" || base.starts_with("agy-") {
        return Some(Provider::Agy);
    }
    // macOS symlink targets for versioned Claude Code binaries
    // (e.g. ~/.local/share/claude/versions/2.1.332).
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("/claude/versions/") || lower.contains("/claude-code/") {
        return Some(Provider::Claude);
    }
    None
}

fn is_shell_wrapper(comm: &str) -> bool {
    let base = Path::new(comm.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(comm)
        .trim_start_matches('-')
        .to_ascii_lowercase();
    matches!(
        base.as_str(),
        "sh" | "zsh" | "bash" | "dash" | "fish" | "ksh" | "csh" | "tcsh" | "env"
    )
}

/// Find the nearest ancestor process matching `provider` by name/path for hooks.
/// Never binds a short-lived parent shell wrapper.
pub fn agent_process_for_hook(provider: Provider) -> Option<(u32, i64)> {
    let chain = ancestor_chain(current_ppid());
    agent_process_from_chain(&chain, provider)
}

/// Find the nearest ancestor process matching `provider` strictly by name/path
/// for explicit `bridge join`. Never falls back to an unrelated parent process
/// or shell wrapper.
pub fn agent_process_for_join(provider: Provider) -> Option<(u32, i64)> {
    let chain = ancestor_chain(current_ppid());
    agent_process_from_chain_strict(&chain, provider)
}

pub fn agent_process_from_chain_strict(
    chain: &[ProcInfo],
    provider: Provider,
) -> Option<(u32, i64)> {
    chain
        .iter()
        .find(|p| provider_of_comm(&p.comm) == Some(provider))
        .map(|p| (p.pid, p.started_at_us))
}

pub fn agent_process_from_chain(chain: &[ProcInfo], provider: Provider) -> Option<(u32, i64)> {
    agent_process_from_chain_strict(chain, provider).or_else(|| {
        chain
            .iter()
            .find(|p| !is_shell_wrapper(&p.comm))
            .map(|p| (p.pid, p.started_at_us))
    })
}

/// A verified bound caller identity for an MCP server process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundCaller {
    pub room: String,
    pub origin: Origin,
}

/// Outcome of binding an MCP call to its originating session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindResult {
    Bound(BoundCaller),
    Unbound { reason: String },
}

pub const UNBOUND_HELP: &str = "Session is not bound to the CSR bridge. Enable the bridge hook for your agent (approve Codex hook trust once if prompted), or run `csr-engine companion bridge join --provider <claude|codex|agy> --session <id> --cwd <path>`.";

/// Bind the current MCP process dynamically on each tool call.
pub fn bind_mcp(store: &BridgeStore) -> BindResult {
    let chain = ancestor_chain(current_ppid());
    let claude_dir = crate::claude_sessions::sessions_dir();
    let claude_env = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cwd = std::env::current_dir().ok();
    let now = super::store::now_secs();
    bind_mcp_with(
        store,
        &chain,
        claude_dir.as_deref(),
        claude_env.as_deref(),
        cwd.as_deref(),
        now,
    )
}

/// Injectable core of [`bind_mcp`] for deterministic impersonation and PID-reuse tests.
pub fn bind_mcp_with(
    store: &BridgeStore,
    chain: &[ProcInfo],
    claude_sessions_dir: Option<&Path>,
    claude_env_sid: Option<&str>,
    fallback_cwd: Option<&Path>,
    now: f64,
) -> BindResult {
    // An unenrolled inner agent cannot use an outer agent's identity. On a
    // shared Codex host, request metadata also selects the thread on that host.
    let host = chain
        .iter()
        .find_map(|proc| Some((proc, provider_of_comm(&proc.comm)?)));
    let (candidates, host_provider) = host.map_or((chain, None), |(proc, provider)| {
        (std::slice::from_ref(proc), Some(provider))
    });
    let use_claude_identity = matches!(host_provider, None | Some(Provider::Claude));

    for proc in candidates {
        // 1. Check Claude Code's own PID session file first when this ancestor has one
        //    (tracks `/clear` and `claude -c` immediately on the live PID).
        if let Some(dir) = claude_sessions_dir.filter(|_| use_claude_identity) {
            if let Some(cs) = crate::claude_sessions::session_of(dir, proc.pid) {
                if let Ok(Some(existing)) = store.session_by_id(&cs.session_id) {
                    if existing.left_at.is_some() {
                        return BindResult::Unbound {
                            reason: format!(
                                "Session {} left the bridge. Run `csr-engine companion bridge join` to rejoin.",
                                cs.session_id
                            ),
                        };
                    }
                    let _ = store.touch_session(
                        &cs.session_id,
                        Some(proc.pid),
                        Some(proc.started_at_us),
                        now,
                    );
                    return BindResult::Bound(BoundCaller {
                        room: existing.room,
                        origin: Origin {
                            provider: existing.provider,
                            session: existing.session,
                            worktree: existing.worktree,
                        },
                    });
                }
                let cwd_path: Option<PathBuf> = cs
                    .cwd
                    .as_deref()
                    .map(PathBuf::from)
                    .or_else(|| fallback_cwd.map(Path::to_path_buf));
                if let Some((room, worktree)) = cwd_path
                    .as_deref()
                    .and_then(|c| resolve_room(c, Instant::now() + GIT_PLACE_BUDGET))
                {
                    let rec = SessionRecord {
                        session: cs.session_id.clone(),
                        provider: Provider::Claude,
                        room: room.clone(),
                        worktree: worktree.clone(),
                        agent_pid: Some(proc.pid),
                        agent_started_at: Some(proc.started_at_us),
                        last_seen: now,
                        muted_until: None,
                        left_at: None,
                    };
                    if matches!(store.upsert_session(&rec, false), Ok(true)) {
                        return BindResult::Bound(BoundCaller {
                            room,
                            origin: Origin {
                                provider: Provider::Claude,
                                session: cs.session_id,
                                worktree,
                            },
                        });
                    }
                }
                return BindResult::Unbound {
                    reason:
                        "Current Claude session is not inside a git repository or a named folder."
                            .into(),
                };
            }
        }

        // 2. Check `bridge_sessions` by (agent_pid, agent_started_at).
        if let Ok(rows) = store.sessions_for_pid(proc.pid) {
            for row in super::codex::host::caller_rows(rows, proc, host_provider) {
                if row.left_at.is_some() || host_provider.is_some_and(|p| p != row.provider) {
                    continue;
                }
                match row.agent_started_at {
                    Some(started) if started == proc.started_at_us => {
                        let _ = store.touch_session(
                            &row.session,
                            Some(proc.pid),
                            Some(proc.started_at_us),
                            now,
                        );
                        return BindResult::Bound(BoundCaller {
                            room: row.room,
                            origin: Origin {
                                provider: row.provider,
                                session: row.session,
                                worktree: row.worktree,
                            },
                        });
                    }
                    _ => {
                        // PID was reused by a different process (or row lacked start time):
                        // Reap it after rechecking its current binding under the write lock.
                        let _ = store.reap_dead_sessions(Some(&row.room), now);
                    }
                }
            }
        }
    }

    // 3. A verified Codex ancestor and current request thread can enroll on
    // first use. Never use the server's startup environment or cwd for this.
    if let Some((proc, Provider::Codex)) = host {
        if let Some(thread) = super::codex::host::request_thread() {
            return bind_codex_first_call(store, proc, &thread, now, || {
                let codex_home = crate::hooks::install_codex::codex_home(&dirs::home_dir()?);
                super::codex::host::thread_cwd(&codex_home, &thread)
            });
        }
    }

    // 4. Claude's env may be stale after /clear and may be inherited by other agents.
    if use_claude_identity {
        if let Some(sid) = claude_env_sid.map(str::trim).filter(|s| !s.is_empty()) {
            if let Ok(Some(existing)) = store.session_by_id(sid) {
                if existing.left_at.is_some() {
                    return BindResult::Unbound {
                        reason: format!(
                            "Session {sid} left the bridge. Run `csr-engine companion bridge join` to rejoin."
                        ),
                    };
                }
                return BindResult::Bound(BoundCaller {
                    room: existing.room,
                    origin: Origin {
                        provider: existing.provider,
                        session: existing.session,
                        worktree: existing.worktree,
                    },
                });
            }
            if let Some((room, worktree)) =
                fallback_cwd.and_then(|c| resolve_room(c, Instant::now() + GIT_PLACE_BUDGET))
            {
                let rec = SessionRecord {
                    session: sid.to_string(),
                    provider: Provider::Claude,
                    room: room.clone(),
                    worktree: worktree.clone(),
                    agent_pid: host.map(|(proc, _)| proc.pid),
                    agent_started_at: host.map(|(proc, _)| proc.started_at_us),
                    last_seen: now,
                    muted_until: None,
                    left_at: None,
                };
                if matches!(store.upsert_session(&rec, false), Ok(true)) {
                    return BindResult::Bound(BoundCaller {
                        room,
                        origin: Origin {
                            provider: Provider::Claude,
                            session: sid.to_string(),
                            worktree,
                        },
                    });
                }
            }
        }
    }

    BindResult::Unbound {
        reason: UNBOUND_HELP.to_string(),
    }
}

fn bind_codex_first_call(
    store: &BridgeStore,
    proc: &ProcInfo,
    thread: &str,
    now: f64,
    thread_cwd: impl FnOnce() -> Option<PathBuf>,
) -> BindResult {
    let unbound = |reason: &str| BindResult::Unbound {
        reason: reason.into(),
    };
    let Some(keep) = store.path().parent() else {
        return unbound(UNBOUND_HELP);
    };
    if !is_provider_enabled(keep, Provider::Codex)
        || !is_agent_process_alive(proc.pid, Some(proc.started_at_us))
    {
        return unbound(UNBOUND_HELP);
    }
    if store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT 1 FROM bridge_sessions
                     WHERE session = ?1 AND provider = 'codex'
                       AND left_at IS NOT NULL AND reaped = 0",
                    [thread],
                    |_| Ok(()),
                )
                .optional()?
                .is_some())
        })
        .unwrap_or(false)
    {
        return unbound(
            "This Codex thread left the bridge. Run `csr-engine companion bridge join` to rejoin.",
        );
    }
    let Some(cwd) = thread_cwd() else {
        return unbound(UNBOUND_HELP);
    };
    let Some((room, worktree)) = resolve_room_in(keep, &cwd, Instant::now() + GIT_PLACE_BUDGET)
    else {
        return unbound("Current Codex thread is not inside a git repository or a named folder.");
    };
    let rec = SessionRecord {
        session: thread.to_owned(),
        provider: Provider::Codex,
        room: room.clone(),
        worktree: worktree.clone(),
        agent_pid: Some(proc.pid),
        agent_started_at: Some(proc.started_at_us),
        last_seen: now,
        muted_until: None,
        left_at: None,
    };
    if !matches!(store.claim_mcp_session(&rec), Ok(true)) {
        return unbound(UNBOUND_HELP);
    }
    BindResult::Bound(BoundCaller {
        room,
        origin: Origin {
            provider: Provider::Codex,
            session: rec.session,
            worktree,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn init_git_repo(dir: &Path) {
        let mut cmd = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&k);
            }
        }
        assert!(cmd
            .arg("init")
            .arg("-q")
            .arg(dir)
            .status()
            .unwrap()
            .success());
    }

    #[test]
    fn codex_first_calls_in_one_process_keep_distinct_rooms() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let proc = proc_info(std::process::id()).unwrap();

        let enroll = |thread: &str| {
            let cwd = tmp.path().join(thread);
            std::fs::create_dir(&cwd).unwrap();
            init_git_repo(&cwd);
            let BindResult::Bound(caller) =
                bind_codex_first_call(&store, &proc, thread, 10., || Some(cwd.clone()))
            else {
                panic!("first call should enroll its own thread");
            };
            assert_eq!(caller.origin.session, thread);
            assert_eq!(
                Path::new(&caller.origin.worktree),
                cwd.canonicalize().unwrap()
            );
            let row = store.session_by_id(thread).unwrap().unwrap();
            assert_eq!(row.agent_pid, Some(proc.pid));
            assert_eq!(row.agent_started_at, Some(proc.started_at_us));
            assert_eq!(row.room, caller.room);
            caller.room
        };
        assert_ne!(enroll("thread-a"), enroll("thread-b"));
    }

    #[test]
    fn codex_first_call_checks_consent_process_room_and_existing_binding() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let proc = proc_info(std::process::id()).unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo);
        let call = |proc: &ProcInfo, thread, cwd: Option<PathBuf>| {
            bind_codex_first_call(&store, proc, thread, 20., || cwd)
        };

        assert!(matches!(
            call(&proc, "thread", Some(repo.clone())),
            BindResult::Unbound { .. }
        ));
        set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
        {
            let _kill = KillSwitchForTest::set(true);
            assert!(matches!(
                call(&proc, "thread", Some(repo.clone())),
                BindResult::Unbound { .. }
            ));
        }
        let stale = ProcInfo {
            started_at_us: proc.started_at_us - 1,
            ..proc.clone()
        };
        assert!(matches!(
            call(&stale, "thread", Some(repo.clone())),
            BindResult::Unbound { .. }
        ));
        assert!(matches!(
            call(&proc, "thread", None),
            BindResult::Unbound { .. }
        ));
        assert!(matches!(
            call(&proc, "thread", Some(tmp.path().to_owned())),
            BindResult::Unbound { .. }
        ));
        assert!(store.session_by_id("thread").unwrap().is_none());

        let room = room_id("/prior/.git");
        let origin = Origin {
            provider: Provider::Codex,
            session: "thread".into(),
            worktree: "/prior".into(),
        };
        super::super::store::explicit_join(&store, &room, &origin, None, 1.).unwrap();
        assert!(matches!(
            call(&proc, "thread", Some(repo.clone())),
            BindResult::Bound(_)
        ));
        store.mark_session_left("thread", 25.).unwrap();
        assert!(matches!(
            call(&proc, "thread", Some(repo.clone())),
            BindResult::Unbound { .. }
        ));
        assert_eq!(
            store.session_by_id("thread").unwrap().unwrap().left_at,
            Some(25.)
        );

        super::super::store::explicit_join(
            &store,
            &room,
            &origin,
            Some((stale.pid, stale.started_at_us)),
            30.,
        )
        .unwrap();
        assert!(matches!(
            call(&proc, "thread", Some(repo.clone())),
            BindResult::Unbound { .. }
        ));
        let row = store.session_by_id("thread").unwrap().unwrap();
        assert_eq!(row.agent_started_at, Some(stale.started_at_us));
        assert_eq!(row.room, room);

        // Live different process cannot hijack; reaped row revives on a new live PID.
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        let other = proc_info(child.id()).unwrap();
        super::super::store::explicit_join(
            &store,
            &room,
            &origin,
            Some((other.pid, other.started_at_us)),
            35.,
        )
        .unwrap();
        assert!(matches!(
            call(&proc, "thread", Some(repo.clone())),
            BindResult::Unbound { .. }
        ));
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(store.reap_dead_sessions(Some(&room), 40.).unwrap(), 1);
        assert!(matches!(
            call(&proc, "thread", Some(repo)),
            BindResult::Bound(_)
        ));
        let revived = store.session_by_id("thread").unwrap().unwrap();
        assert_eq!(revived.agent_pid, Some(proc.pid));
        assert_eq!(revived.agent_started_at, Some(proc.started_at_us));
        assert_eq!(revived.left_at, None);
    }

    #[test]
    fn consent_switch_defaults_off_and_kill_switch_overrides_on() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        assert!(!is_enabled(&keep));
        assert_eq!(consent_state(&keep), None);

        set_enabled(&keep, true, "setup", &[Provider::Claude, Provider::Agy]).unwrap();
        assert!(is_enabled(&keep));
        assert_eq!(consent_state(&keep), Some(true));

        {
            let _kill = KillSwitchForTest::set(true);
            assert!(!is_enabled(&keep));
        }
        assert!(is_enabled(&keep));
    }

    #[test]
    fn pid_reuse_with_different_start_time_marks_dead_session_left_and_refuses_bind() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();
        let room = room_id("/repo/.git");
        store
            .upsert_session(
                &SessionRecord {
                    session: "dead-codex-sess".into(),
                    provider: Provider::Codex,
                    room: room.clone(),
                    worktree: "/repo".into(),
                    agent_pid: Some(42424),
                    agent_started_at: Some(1_000_000),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();

        // New process reused PID 42424 with a newer start time.
        let chain = vec![ProcInfo {
            pid: 42424,
            ppid: 1,
            started_at_us: 2_000_000,
            comm: "codex".into(),
        }];
        let res = bind_mcp_with(&store, &chain, None, None, None, 200.0);
        assert!(matches!(res, BindResult::Unbound { .. }), "{res:?}");
        let dead = store.session_by_id("dead-codex-sess").unwrap().unwrap();
        assert!(
            dead.left_at.is_some(),
            "dead session whose PID was reused must be marked left"
        );
    }

    #[test]
    fn agy_child_inheriting_stale_claude_env_never_impersonates_claude() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        let store = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();

        let chain = vec![
            ProcInfo {
                pid: 60076,
                ppid: 59981,
                started_at_us: 5000,
                comm: "csr-engine".into(),
            },
            ProcInfo {
                pid: 59981,
                ppid: 25285,
                started_at_us: 4000,
                comm: "agy".into(),
            },
        ];
        // Even with CLAUDE_CODE_SESSION_ID inherited from outer shell, unbound agy stays unbound!
        let res = bind_mcp_with(
            &store,
            &chain,
            None,
            Some("e8804001-outer-claude"),
            Some(&repo),
            300.0,
        );
        assert!(matches!(res, BindResult::Unbound { .. }), "{res:?}");

        // Once agy's hook enrolls PID 59981 with start_time 4000, binding succeeds as agy.
        let (room, wt) = resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        store
            .upsert_session(
                &SessionRecord {
                    session: "ad6a4337-real-agy".into(),
                    provider: Provider::Agy,
                    room: room.clone(),
                    worktree: wt.clone(),
                    agent_pid: Some(59981),
                    agent_started_at: Some(4000),
                    last_seen: 301.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        let bound = bind_mcp_with(
            &store,
            &chain,
            None,
            Some("e8804001-outer-claude"),
            Some(&repo),
            302.0,
        );
        assert_eq!(
            bound,
            BindResult::Bound(BoundCaller {
                room,
                origin: Origin {
                    provider: Provider::Agy,
                    session: "ad6a4337-real-agy".into(),
                    worktree: wt,
                },
            })
        );
    }

    #[test]
    fn claude_pid_file_follows_clear_and_two_sessions_in_one_cwd_stay_separate() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let sessions_dir = tmp.path().join("claude-sessions");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&sessions_dir).unwrap();
        init_git_repo(&repo);
        let store = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();

        std::fs::write(
            sessions_dir.join("1111.json"),
            serde_json::json!({"pid": 1111, "sessionId": "claude-A", "cwd": repo}).to_string(),
        )
        .unwrap();
        std::fs::write(
            sessions_dir.join("2222.json"),
            serde_json::json!({"pid": 2222, "sessionId": "claude-B", "cwd": repo}).to_string(),
        )
        .unwrap();

        let chain_a = vec![ProcInfo {
            pid: 1111,
            ppid: 1,
            started_at_us: 100,
            comm: "claude".into(),
        }];
        let chain_b = vec![ProcInfo {
            pid: 2222,
            ppid: 1,
            started_at_us: 200,
            comm: "claude".into(),
        }];

        let a = bind_mcp_with(
            &store,
            &chain_a,
            Some(&sessions_dir),
            Some("stale"),
            None,
            10.0,
        );
        let b = bind_mcp_with(
            &store,
            &chain_b,
            Some(&sessions_dir),
            Some("stale"),
            None,
            10.0,
        );
        match (&a, &b) {
            (BindResult::Bound(ca), BindResult::Bound(cb)) => {
                assert_eq!(ca.origin.session, "claude-A");
                assert_eq!(cb.origin.session, "claude-B");
                assert_eq!(ca.room, cb.room);
            }
            _ => panic!("expected both bound: a={a:?} b={b:?}"),
        }

        // Simulate `/clear` on PID 1111: pid file updates to claude-A2 while env stays stale.
        std::fs::write(
            sessions_dir.join("1111.json"),
            serde_json::json!({"pid": 1111, "sessionId": "claude-A2", "cwd": repo}).to_string(),
        )
        .unwrap();
        let a2 = bind_mcp_with(
            &store,
            &chain_a,
            Some(&sessions_dir),
            Some("claude-A"),
            None,
            20.0,
        );
        match a2 {
            BindResult::Bound(c) => assert_eq!(c.origin.session, "claude-A2"),
            other => panic!("expected claude-A2, got {other:?}"),
        }
    }

    #[test]
    fn current_process_info_reads_real_pid_and_start_time() {
        let me = std::process::id();
        let info = proc_info(me).expect("proc_info works for current process");
        assert_eq!(info.pid, me);
        assert!(info.started_at_us > 0);
        assert!(!info.comm.is_empty());
    }

    #[test]
    fn bridge_join_walks_past_shell_to_provider_and_never_binds_zsh() {
        let chain_versioned_claude = vec![
            ProcInfo {
                pid: 78863,
                ppid: 99055,
                started_at_us: 100,
                comm: "zsh".into(),
            },
            ProcInfo {
                pid: 99055,
                ppid: 71788,
                started_at_us: 50,
                comm: "/Users/owner/.local/share/claude/versions/2.1.332".into(),
            },
        ];
        assert_eq!(
            agent_process_from_chain_strict(&chain_versioned_claude, Provider::Claude),
            Some((99055, 50))
        );
        assert_eq!(
            agent_process_from_chain(&chain_versioned_claude, Provider::Claude),
            Some((99055, 50))
        );

        let chain_shell_only = vec![
            ProcInfo {
                pid: 78863,
                ppid: 100,
                started_at_us: 100,
                comm: "zsh".into(),
            },
            ProcInfo {
                pid: 100,
                ppid: 1,
                started_at_us: 10,
                comm: "login".into(),
            },
        ];
        assert_eq!(
            agent_process_from_chain_strict(&chain_shell_only, Provider::Claude),
            None,
            "bridge join must never bind a parent shell or non-provider ancestor"
        );

        let chain_agy = vec![
            ProcInfo {
                pid: 51231,
                ppid: 73866,
                started_at_us: 200,
                comm: "zsh".into(),
            },
            ProcInfo {
                pid: 73866,
                ppid: 1,
                started_at_us: 10,
                comm: "agy".into(),
            },
        ];
        assert_eq!(
            agent_process_from_chain_strict(&chain_agy, Provider::Agy),
            Some((73866, 10))
        );

        let chain_codex = vec![
            ProcInfo {
                pid: 12000,
                ppid: 8262,
                started_at_us: 300,
                comm: "bash".into(),
            },
            ProcInfo {
                pid: 8262,
                ppid: 7887,
                started_at_us: 20,
                comm: "codex".into(),
            },
        ];
        assert_eq!(
            agent_process_from_chain_strict(&chain_codex, Provider::Codex),
            Some((8262, 20))
        );
    }

    #[test]
    fn parent_room_fallback_joins_matching_ancestor_and_keeps_worker_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo = tmp.path().join("repo");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        init_git_repo(&repo);
        let (room, wt) = resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5))
            .expect("git repo room");
        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        store
            .upsert_session(
                &SessionRecord {
                    session: "claude-parent".into(),
                    provider: Provider::Claude,
                    room: room.clone(),
                    worktree: wt,
                    agent_pid: Some(24793),
                    agent_started_at: Some(1_000_000),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();

        let chain = vec![
            ProcInfo {
                pid: 72734,
                ppid: 72668,
                started_at_us: 3_000_000,
                comm: "codex".into(),
            },
            ProcInfo {
                pid: 72668,
                ppid: 24793,
                started_at_us: 2_000_000,
                comm: "zsh".into(),
            },
            ProcInfo {
                pid: 24793,
                ppid: 1,
                started_at_us: 1_000_000,
                comm: "claude".into(),
            },
        ];
        let got = resolve_room_or_parent_with_chain(
            &keep,
            &store,
            &outside,
            ancestors_above_pid(&chain, 72734),
            Instant::now() + Duration::from_secs(5),
        );
        assert_eq!(
            got,
            Some((
                room,
                outside
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            ))
        );
    }

    #[test]
    fn parent_room_fallback_returns_none_without_enrolled_ancestor_or_on_pid_reuse_or_left() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let room = room_id("/repo/.git");

        let no_ancestor_chain = vec![
            ProcInfo {
                pid: 72734,
                ppid: 72668,
                started_at_us: 3_000_000,
                comm: "codex".into(),
            },
            ProcInfo {
                pid: 72668,
                ppid: 1,
                started_at_us: 2_000_000,
                comm: "zsh".into(),
            },
        ];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                &no_ancestor_chain,
                Instant::now() + Duration::from_secs(5),
            ),
            None
        );

        store
            .upsert_session(
                &SessionRecord {
                    session: "claude-parent".into(),
                    provider: Provider::Claude,
                    room: room.clone(),
                    worktree: "/repo".into(),
                    agent_pid: Some(24793),
                    agent_started_at: Some(1_000_000),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        let reused_pid_chain = vec![ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 2_000_000,
            comm: "claude".into(),
        }];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                &reused_pid_chain,
                Instant::now() + Duration::from_secs(5),
            ),
            None
        );

        store.mark_session_left("claude-parent", 110.0).unwrap();
        let matching_chain = vec![ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        }];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                &matching_chain,
                Instant::now() + Duration::from_secs(5),
            ),
            None
        );
    }

    #[test]
    fn parent_room_fallback_never_overrides_other_git_repo_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo_a = tmp.path().join("repo-a");
        let repo_b = tmp.path().join("repo-b");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        init_git_repo(&repo_a);
        init_git_repo(&repo_b);
        let (room_a, wt_a) =
            resolve_room_in(&keep, &repo_a, Instant::now() + Duration::from_secs(5))
                .expect("repo_a room");
        let (room_b, wt_b) =
            resolve_room_in(&keep, &repo_b, Instant::now() + Duration::from_secs(5))
                .expect("repo_b room");
        assert_ne!(room_a, room_b);

        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        store
            .upsert_session(
                &SessionRecord {
                    session: "claude-parent".into(),
                    provider: Provider::Claude,
                    room: room_a,
                    worktree: wt_a,
                    agent_pid: Some(24793),
                    agent_started_at: Some(1_000_000),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        let chain = vec![ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        }];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &repo_b,
                &chain,
                Instant::now() + Duration::from_secs(5),
            ),
            Some((room_b, wt_b))
        );
        // Even if git room resolution misses a tight deadline inside repo_b, it never joins room_a.
        let repo_b_sub = repo_b.join("sub");
        std::fs::create_dir_all(&repo_b_sub).unwrap();
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &repo_b_sub,
                &chain,
                Instant::now() - Duration::from_secs(1),
            ),
            None
        );
    }

    #[test]
    fn s4_review_parent_room_declines_ambiguous_shared_host_and_expired_deadline_and_bare_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let outside = tmp.path().join("outside");
        let bare = tmp.path().join("bare.git");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        let mut bare_cmd = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                bare_cmd.env_remove(&k);
            }
        }
        assert!(bare_cmd
            .args(["init", "--bare", "-q"])
            .arg(&bare)
            .status()
            .unwrap()
            .success());

        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let room_parent = room_id("/parent/.git");
        let room_codex = room_id("/codex/.git");
        store
            .upsert_session(
                &SessionRecord {
                    session: "claude-grandparent".into(),
                    provider: Provider::Claude,
                    room: room_parent.clone(),
                    worktree: "/parent".into(),
                    agent_pid: Some(24793),
                    agent_started_at: Some(1_000_000),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        // Single live Codex row on synthetic ancestor PID 90002 (unverified/shared host).
        store
            .upsert_session(
                &SessionRecord {
                    session: "codex-single".into(),
                    provider: Provider::Codex,
                    room: room_codex.clone(),
                    worktree: "/codex".into(),
                    agent_pid: Some(90002),
                    agent_started_at: Some(2_000_000),
                    last_seen: 101.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        // Two live Codex rows on ancestor PID 90001 (shared app-server host).
        for (sid, seen) in [("codex-a", 102.0), ("codex-b", 103.0)] {
            store
                .upsert_session(
                    &SessionRecord {
                        session: sid.into(),
                        provider: Provider::Codex,
                        room: room_codex.clone(),
                        worktree: "/codex".into(),
                        agent_pid: Some(90001),
                        agent_started_at: Some(3_000_000),
                        last_seen: seen,
                        muted_until: None,
                        left_at: None,
                    },
                    true,
                )
                .unwrap();
        }

        // Ambiguous ancestor (2 live rows) must stop and return None without walking to grandparent.
        let ambiguous_chain = vec![
            ProcInfo {
                pid: 90001,
                ppid: 24793,
                started_at_us: 3_000_000,
                comm: "codex".into(),
            },
            ProcInfo {
                pid: 24793,
                ppid: 1,
                started_at_us: 1_000_000,
                comm: "claude".into(),
            },
        ];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                &ambiguous_chain,
                Instant::now() + Duration::from_secs(5),
            ),
            None,
            "ambiguous shared ancestor must block inheritance"
        );

        // Single Codex ancestor whose process argv cannot be verified as non-shared declines inheritance.
        let codex_chain = vec![
            ProcInfo {
                pid: 90002,
                ppid: 24793,
                started_at_us: 2_000_000,
                comm: "codex".into(),
            },
            ProcInfo {
                pid: 24793,
                ppid: 1,
                started_at_us: 1_000_000,
                comm: "claude".into(),
            },
        ];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                &codex_chain,
                Instant::now() + Duration::from_secs(5),
            ),
            None,
            "unverified codex ancestor must decline inheritance"
        );

        // Expired deadline must stop before ancestor DB lookup.
        let claude_chain = vec![ProcInfo {
            pid: 24793,
            ppid: 1,
            started_at_us: 1_000_000,
            comm: "claude".into(),
        }];
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                &claude_chain,
                Instant::now() - Duration::from_secs(1),
            ),
            None,
            "expired deadline must decline parent DB lookup"
        );

        // Bare git repository must not fall back to parent room.
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &bare,
                &claude_chain,
                Instant::now() + Duration::from_secs(5),
            ),
            None,
            "bare git repo must not inherit parent room"
        );
    }

    #[test]
    fn s4_review3_zero_row_shared_codex_host_blocks_enrolled_grandparent() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();

        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let room_a = room_id("/grandparent/.git");
        store
            .upsert_session(
                &SessionRecord {
                    session: "claude-grandparent".into(),
                    provider: Provider::Claude,
                    room: room_a,
                    worktree: "/grandparent".into(),
                    agent_pid: Some(24793),
                    agent_started_at: Some(1_000_000),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();

        // Worker -> unenrolled shared Codex host (pid 90003, zero DB rows) -> enrolled grandparent.
        let chain = vec![
            ProcInfo {
                pid: 90010,
                ppid: 90003,
                started_at_us: 5_000_000,
                comm: "codex".into(),
            },
            ProcInfo {
                pid: 90003,
                ppid: 24793,
                started_at_us: 4_000_000,
                comm: "codex".into(),
            },
            ProcInfo {
                pid: 24793,
                ppid: 1,
                started_at_us: 1_000_000,
                comm: "claude".into(),
            },
        ];
        let ancestors = ancestors_above_pid(&chain, 90010);
        assert_eq!(
            resolve_room_or_parent_with_chain(
                &keep,
                &store,
                &outside,
                ancestors,
                Instant::now() + Duration::from_secs(5),
            ),
            None,
            "zero-row shared codex host must stop walk before enrolled grandparent"
        );
    }

    #[test]
    fn s4_review3_enrolled_room_requires_matching_pid_and_same_worktree() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo_a = tmp.path().join("repo-a");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&repo_a).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let mut init = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                init.env_remove(&k);
            }
        }
        assert!(init
            .args(["init", "-q"])
            .arg(&repo_a)
            .status()
            .unwrap()
            .success());

        let me = proc_info(std::process::id()).unwrap();
        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let (room_a, worktree_a) =
            resolve_room_in(&keep, &repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
        let outside_canon = outside
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();

        // Live PID row bound to repo-a.
        store
            .upsert_session(
                &SessionRecord {
                    session: "codex-repo-a".into(),
                    provider: Provider::Codex,
                    room: room_a.clone(),
                    worktree: worktree_a,
                    agent_pid: Some(me.pid),
                    agent_started_at: Some(me.started_at_us),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        // PID-less row bound to outside.
        store
            .upsert_session(
                &SessionRecord {
                    session: "codex-pidless".into(),
                    provider: Provider::Codex,
                    room: room_a.clone(),
                    worktree: outside_canon.clone(),
                    agent_pid: None,
                    agent_started_at: None,
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        // Live PID row bound to outside (inherited worker).
        store
            .upsert_session(
                &SessionRecord {
                    session: "codex-outside-live".into(),
                    provider: Provider::Codex,
                    room: room_a.clone(),
                    worktree: outside_canon.clone(),
                    agent_pid: Some(me.pid),
                    agent_started_at: Some(me.started_at_us),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();

        // 1. PID-less row must not reuse room even for the same cwd.
        assert_eq!(
            enrolled_room_for_session(
                &store,
                "codex-pidless",
                Provider::Codex,
                Some((me.pid, me.started_at_us)),
                &outside,
            ),
            None,
            "pid-less row must not reuse enrolled room"
        );
        // 2. Caller without PID binding must not reuse room.
        assert_eq!(
            enrolled_room_for_session(&store, "codex-repo-a", Provider::Codex, None, &outside),
            None,
            "pid-less caller must not reuse enrolled room"
        );
        // 3. Matching live PID whose cwd moved to an unnamed folder must not reuse repo-a.
        assert_eq!(
            enrolled_room_for_session(
                &store,
                "codex-repo-a",
                Provider::Codex,
                Some((me.pid, me.started_at_us)),
                &outside,
            ),
            None,
            "cwd change away from enrolled worktree must not reuse enrolled room"
        );
        // 4. Tailer lookup: declines PID-less row and declined cwd change; accepts matching outside worktree.
        assert_eq!(
            verified_tail_room_for_session(&store, "codex-pidless", Provider::Codex, &outside),
            None,
            "tailer must decline PID-less row"
        );
        assert_eq!(
            verified_tail_room_for_session(&store, "codex-repo-a", Provider::Codex, &outside),
            None,
            "tailer must decline cwd change away from enrolled worktree"
        );
        assert_eq!(
            verified_tail_room_for_session(&store, "codex-outside-live", Provider::Codex, &outside),
            Some((room_a, outside_canon)),
            "tailer accepts live PID on matching canonical outside worktree"
        );
    }
}
