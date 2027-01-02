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
use crate::extraction::repo_root::{git_place, git_place_cached};

/// Consent switch file inside `<keep>` (`~/.claude-self-reflect/csr-companion/bridge.json`).
pub const SWITCH: &str = "bridge.json";

/// Maximum ancestor hops walked when correlating a hook or MCP child to its host agent.
const MAX_ANCESTOR_HOPS: usize = 16;

/// Deadline for git room resolution inside hooks/MCP.
const GIT_PLACE_BUDGET: Duration = Duration::from_millis(250);

/// How long a vendor's hook waits for git to name the room of a folder.
pub(super) const HOOK_ROOM_BUDGET: Duration = Duration::from_millis(150);

/// When a room lookup that starts now and may take `budget` stops waiting for git.
pub(super) fn room_deadline(budget: Duration) -> Instant {
    #[cfg(test)]
    let budget = TEST_ROOM_BUDGET.with(|c| c.get()).unwrap_or(budget);
    Instant::now() + budget
}

#[cfg(test)]
thread_local! {
    static TEST_KILL_SWITCH: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static TEST_ROOM_BUDGET: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// Thread-local stand-in for the budget of every room lookup: zero is a git that is late for each
/// folder this process has not asked about before.
#[cfg(test)]
pub(super) struct RoomBudgetForTest(Option<Duration>);

#[cfg(test)]
impl RoomBudgetForTest {
    pub(super) fn set(budget: Duration) -> Self {
        Self(TEST_ROOM_BUDGET.with(|c| c.replace(Some(budget))))
    }
}

#[cfg(test)]
impl Drop for RoomBudgetForTest {
    fn drop(&mut self) {
        TEST_ROOM_BUDGET.with(|c| c.set(self.0));
    }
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

/// A pane fingerprint only needs what the consent file says, once per changed file.
/// Action paths continue to read their own consent directly.
pub(crate) fn pane_consent(keep: &Path, cached: bool) -> Option<Vec<Provider>> {
    if kill_switched() {
        return None;
    }
    let path = keep.join(SWITCH);
    let consent = if cached {
        let kept = crate::companion::memo::parsed(&path, "bridge-pane-consent", paths::read_json);
        if kept.is_null() {
            // Retry transient read failures instead of holding an unreadable switch.
            paths::read_json(&path)
        } else {
            return (kept["on"] == true).then(|| vendors_from(&kept));
        }
    } else {
        paths::read_json(&path)
    };
    (consent["on"] == true).then(|| vendors_from(&consent))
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
    super::edit_spool::forget(keep, if on { vendors } else { &[] });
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
    if std::env::var("CSR_PI_WAKE_ENABLE").as_deref() == Ok("1") && on_path("pi") {
        out.push(Provider::Pi);
    }
    if super::setup_agy::is_agy_installed(home) {
        out.push(Provider::Agy);
    }
    out
}

/// Global host switches also suppress setup's Bridge writes for that host.
pub(crate) fn host_setup_enabled(provider: Provider) -> bool {
    match provider {
        Provider::Codex => std::env::var_os("CSR_NO_CODEX_MCP").is_none_or(|v| v != "1"),
        Provider::Agy => crate::companion::agy::enabled(),
        _ => true,
    }
}

/// Human-readable vendor names matching `installed_vendors` (for consent copy).
pub fn vendor_disclosure(providers: &[Provider]) -> String {
    let mut names = Vec::new();
    for p in providers {
        let label = match p {
            Provider::Claude => "Anthropic (Claude Code)",
            Provider::Codex => "OpenAI (Codex)",
            Provider::Pi => "Pi (configured provider)",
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
    resolve_room_with(keep, cwd, deadline, |room, folder, _| (room, folder))
}

/// [`resolve_room_in`] with a fresh question to git, whatever this process remembers of `cwd`.
pub(super) fn resolve_room_now(
    keep: &Path,
    cwd: &Path,
    deadline: Instant,
) -> Option<(String, String)> {
    match git_place(cwd, deadline) {
        Some(place) => Some((
            room_id(&place.common_dir),
            place.toplevel.to_string_lossy().into_owned(),
        )),
        None => folder_rooms::named_room(keep, cwd),
    }
}

/// Resolve the same room for a human-facing sheet, retaining the canonical repository name
/// (shared across linked worktrees) or the configured named folder.
pub(crate) fn resolve_room_named_in(
    keep: &Path,
    cwd: &Path,
    deadline: Instant,
) -> Option<(String, String, String)> {
    resolve_room_with(keep, cwd, deadline, |room, folder, name_path| {
        let name = name_path
            .unwrap_or(Path::new(&folder))
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&room)
            .to_owned();
        (room, folder, name)
    })
}

fn resolve_room_with<T>(
    keep: &Path,
    cwd: &Path,
    deadline: Instant,
    found: impl FnOnce(String, String, Option<&Path>) -> T,
) -> Option<T> {
    if let Some(place) = git_place_cached(cwd, deadline) {
        let common = Path::new(&place.common_dir);
        let name_path = if common.file_name().is_some_and(|name| name == ".git") {
            common.parent().unwrap_or(common)
        } else {
            common
        };
        return Some(found(
            room_id(&place.common_dir),
            place.toplevel.to_string_lossy().into_owned(),
            Some(name_path),
        ));
    }
    folder_rooms::named_room(keep, cwd).map(|(room, folder)| found(room, folder, None))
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

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RoomBinding {
    pub room: String,
    pub worktree: String,
    pub parent_root: Option<String>,
}

impl RoomBinding {
    pub(crate) fn direct((room, worktree): (String, String)) -> Self {
        Self {
            room,
            worktree,
            parent_root: None,
        }
    }

    pub(crate) fn into_location(self) -> (String, String) {
        (self.room, self.worktree)
    }
}

fn room_still_resolves(keep: &Path, root: &str, room: &str, deadline: Instant) -> bool {
    Instant::now() < deadline
        && Path::new(root).is_dir()
        && resolve_room_in(keep, Path::new(root), deadline).is_some_and(|(id, _)| id == room)
}

fn parent_room_from_chain(
    keep: &Path,
    store: &BridgeStore,
    ancestors: &[ProcInfo],
    deadline: Instant,
) -> Option<(String, String)> {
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
        let root = store
            .inherited_room_root(&first)
            .ok()?
            .unwrap_or(first.worktree);
        return room_still_resolves(keep, &root, &first.room, deadline)
            .then_some((first.room, root));
    }
    None
}

/// Reuse an active inherited enrollment only for the same process and worktree.
pub(crate) fn enrolled_room_for_session(
    keep: &Path,
    store: &BridgeStore,
    sid: &str,
    provider: Provider,
    agent: Option<(u32, i64)>,
    cwd: &Path,
    deadline: Instant,
) -> Option<RoomBinding> {
    let (pid, started) = agent?;
    let row = store.session_by_id(sid).ok().flatten()?;
    if row.provider != provider
        || row.agent_pid != Some(pid)
        || row.agent_started_at != Some(started)
    {
        return None;
    }
    reuse_inherited_room(keep, store, row, cwd, deadline)
}

fn reuse_inherited_room(
    keep: &Path,
    store: &BridgeStore,
    row: SessionRecord,
    cwd: &Path,
    deadline: Instant,
) -> Option<RoomBinding> {
    if row.left_at.is_some() || row.worktree.is_empty() {
        return None;
    }
    let here = cwd.canonicalize().ok()?;
    if here.ancestors().any(is_git_dir) || Path::new(&row.worktree).canonicalize().ok()? != here {
        return None;
    }
    let root = store.inherited_room_root(&row).ok().flatten()?;
    room_still_resolves(keep, &root, &row.room, deadline).then(|| RoomBinding {
        room: row.room,
        worktree: here.to_string_lossy().into_owned(),
        parent_root: Some(root),
    })
}

/// The parent's room a session outside any repository works in, by its own row.
pub(super) fn inherited_room_for_session(
    keep: &Path,
    store: &BridgeStore,
    sid: &str,
    cwd: &Path,
    deadline: Instant,
) -> Option<(String, String)> {
    let row = store.session_by_id(sid).ok().flatten()?;
    reuse_inherited_room(keep, store, row, cwd, deadline).map(RoomBinding::into_location)
}

/// Tailer-side reuse also verifies the recorded process is still alive.
pub(crate) fn verified_tail_room_for_session(
    keep: &Path,
    store: &BridgeStore,
    sid: &str,
    cwd: &Path,
    deadline: Instant,
) -> Option<RoomBinding> {
    let row = store.session_by_id(sid).ok().flatten()?;
    let (pid, started) = (row.agent_pid?, row.agent_started_at?);
    if row.provider != Provider::Codex || !is_agent_process_alive(pid, Some(started)) {
        return None;
    }
    reuse_inherited_room(keep, store, row, cwd, deadline)
}

/// Fall back to an enrolled ancestor process's room when `cwd` is outside any
/// git repository and named folder, keeping the worker's own canonical `cwd`
/// as worktree. Fails closed on expired deadline, broken canonicalize, git
/// checkout/bare repo, ambiguous shared host, or lookup error.
pub(crate) fn parent_room_for_cwd(
    keep: &Path,
    store: &BridgeStore,
    cwd: &Path,
    ancestors: &[ProcInfo],
    deadline: Instant,
) -> Option<RoomBinding> {
    if Instant::now() >= deadline {
        return None;
    }
    let here = cwd.canonicalize().ok()?;
    if here.ancestors().any(is_git_dir) {
        return None;
    }
    let (room, root) = parent_room_from_chain(keep, store, ancestors, deadline)?;
    Some(RoomBinding {
        room,
        worktree: here.to_string_lossy().into_owned(),
        parent_root: Some(root),
    })
}

/// Like [`resolve_room_or_parent`] against an explicit `<keep>` and pre-collected `ancestors`.
pub fn resolve_room_or_parent_with_chain(
    keep: &Path,
    store: &BridgeStore,
    cwd: &Path,
    ancestors: &[ProcInfo],
    deadline: Instant,
) -> Option<(String, String)> {
    resolve_room_in(keep, cwd, deadline).or_else(|| {
        parent_room_for_cwd(keep, store, cwd, ancestors, deadline).map(RoomBinding::into_location)
    })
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
    parent_room_for_cwd(&keep, store, cwd, ancestors, deadline).map(RoomBinding::into_location)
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
    if base == "pi" || base == "pi-coding-agent" {
        return Some(Provider::Pi);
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
    bind_mcp_from_env(store, true)
}

/// Read-only identity lookup for CLI previews: never upserts, touches, or reaps.
pub fn lookup_mcp(store: &BridgeStore) -> BindResult {
    bind_mcp_from_env(store, false)
}

fn bind_mcp_from_env(store: &BridgeStore, allow_writes: bool) -> BindResult {
    let chain = ancestor_chain(current_ppid());
    let claude_dir = crate::claude_sessions::sessions_dir();
    let claude_env = std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cwd = std::env::current_dir().ok();
    let now = super::store::now_secs();
    bind_mcp_core(
        store,
        &chain,
        claude_dir.as_deref(),
        claude_env.as_deref(),
        cwd.as_deref(),
        now,
        allow_writes,
    )
}

/// Read-only injectable identity lookup for tests and previews.
pub fn lookup_mcp_with(
    store: &BridgeStore,
    chain: &[ProcInfo],
    claude_sessions_dir: Option<&Path>,
    claude_env_sid: Option<&str>,
    fallback_cwd: Option<&Path>,
    now: f64,
) -> BindResult {
    bind_mcp_core(
        store,
        chain,
        claude_sessions_dir,
        claude_env_sid,
        fallback_cwd,
        now,
        false,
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
    bind_mcp_core(
        store,
        chain,
        claude_sessions_dir,
        claude_env_sid,
        fallback_cwd,
        now,
        true,
    )
}

fn bind_mcp_core(
    store: &BridgeStore,
    chain: &[ProcInfo],
    claude_sessions_dir: Option<&Path>,
    claude_env_sid: Option<&str>,
    fallback_cwd: Option<&Path>,
    now: f64,
    allow_writes: bool,
) -> BindResult {
    // An unenrolled inner agent cannot use an outer agent's identity. On a
    // shared Codex host, request metadata also selects the thread on that host.
    let pi_env = super::pi_wake::pi_environment();
    let host = chain.iter().find_map(|proc| {
        let provider = provider_of_comm(&proc.comm)
            .or_else(|| (pi_env && super::pi_wake::is_pi_process(proc)).then_some(Provider::Pi))?;
        Some((proc, provider))
    });
    let (candidates, host_provider) = host.map_or((chain, None), |(proc, provider)| {
        (std::slice::from_ref(proc), Some(provider))
    });
    let use_claude_identity = matches!(host_provider, None | Some(Provider::Claude));

    for proc in candidates {
        // 1. Check Claude Code's own PID session file first when this ancestor has one
        //    (tracks `/clear` and `claude -c` immediately on the live PID).
        if let Some(dir) = claude_sessions_dir.filter(|_| use_claude_identity) {
            if let Some(cs) = crate::claude_sessions::session_of(dir, proc.pid) {
                if store.opted_out_before_enrollment(&cs.session_id) {
                    return unbound_after_leave();
                }
                if let Ok(Some(existing)) = store.session_by_id(&cs.session_id) {
                    if existing.left_at.is_some() {
                        return BindResult::Unbound {
                            reason: format!(
                                "Session {} left the bridge. Run `csr-engine companion bridge join` to rejoin.",
                                cs.session_id
                            ),
                        };
                    }
                    if allow_writes {
                        let _ = store.touch_session(
                            &cs.session_id,
                            Some(proc.pid),
                            Some(proc.started_at_us),
                            now,
                        );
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
                    if !allow_writes || matches!(store.upsert_session(&rec, false), Ok(true)) {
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
                // A new conversation in the same Pi TUI must not inherit the old seat.
                if row.provider == Provider::Pi
                    && (host_provider != Some(Provider::Pi)
                        || !pi_env
                        || std::env::var("CSR_PI_WAKE_SESSION").as_deref()
                            != Ok(row.session.as_str()))
                {
                    continue;
                }
                if row.left_at.is_some() || host_provider.is_some_and(|p| p != row.provider) {
                    continue;
                }
                match row.agent_started_at {
                    Some(started) if started == proc.started_at_us => {
                        if allow_writes {
                            let _ = store.touch_session(
                                &row.session,
                                Some(proc.pid),
                                Some(proc.started_at_us),
                                now,
                            );
                        }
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
                        if allow_writes {
                            let _ = store.reap_dead_sessions(Some(&row.room), now);
                        }
                    }
                }
            }
        }
    }

    // 3. A verified Codex ancestor and current request thread can enroll on
    // first use. Never use the server's startup environment or cwd for this.
    if let Some((proc, Provider::Codex)) = host {
        if let Some(thread) = super::codex::host::request_thread() {
            return bind_codex_first_call(
                store,
                proc,
                &thread,
                now,
                || {
                    let codex_home = crate::hooks::install_codex::codex_home(&dirs::home_dir()?);
                    super::codex::host::thread_cwd(&codex_home, &thread)
                },
                allow_writes,
            );
        }
    }

    // 4. Claude's env may be stale after /clear and may be inherited by other agents.
    if use_claude_identity {
        if let Some(sid) = claude_env_sid.map(str::trim).filter(|s| !s.is_empty()) {
            if store.opted_out_before_enrollment(sid) {
                return unbound_after_leave();
            }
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
                if !allow_writes || matches!(store.upsert_session(&rec, false), Ok(true)) {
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

fn unbound_after_leave() -> BindResult {
    BindResult::Unbound {
        reason: "This session left the bridge. Run `csr-engine companion bridge join` to rejoin."
            .into(),
    }
}

fn bind_codex_first_call(
    store: &BridgeStore,
    proc: &ProcInfo,
    thread: &str,
    now: f64,
    thread_cwd: impl FnOnce() -> Option<PathBuf>,
    allow_writes: bool,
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
    if store.opted_out_before_enrollment(thread) {
        return unbound_after_leave();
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
    if allow_writes && !matches!(store.claim_mcp_session(&rec), Ok(true)) {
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
pub(super) mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn pane_consent_observes_a_changed_switch_at_the_next_probe() {
        let home = tempfile::tempdir().unwrap();
        let _switch = KillSwitchForTest::set(false);
        let path = home.path().join(SWITCH);
        assert_eq!(pane_consent(home.path(), true), None);
        std::fs::write(&path, r#"{"on":true,"vendors":["claude"]}"#).unwrap();
        assert_eq!(
            pane_consent(home.path(), true),
            Some(vec![Provider::Claude])
        );
        std::fs::write(&path, r#"{"on":true,"vendors":["codex"]}"#).unwrap();
        assert_eq!(pane_consent(home.path(), true), Some(vec![Provider::Codex]));
        std::fs::write(&path, r#"{"on":false,"vendors":["codex"]}"#).unwrap();
        assert_eq!(pane_consent(home.path(), true), None);
    }

    pub(in crate::bridge) fn init_git_repo(dir: &Path) {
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
    fn named_room_identity_uses_the_common_git_name_in_linked_worktrees() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("project-name");
        let wt = tmp.path().join("worker-checkout");
        std::fs::create_dir(&repo).unwrap();
        init_git_repo(&repo);
        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            for (key, _) in std::env::vars_os() {
                if key.to_string_lossy().starts_with("GIT_") {
                    cmd.env_remove(&key);
                }
            }
            assert!(cmd
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap()
                .success());
        };
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ]);
        git(&[
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "-q",
            "--detach",
            wt.to_str().unwrap(),
        ]);
        let deadline = Instant::now() + Duration::from_secs(5);
        let main = resolve_room_named_in(tmp.path(), &repo, deadline).unwrap();
        let linked = resolve_room_named_in(tmp.path(), &wt, deadline).unwrap();
        assert_eq!(main.0, linked.0);
        assert_eq!(main.2, "project-name");
        assert_eq!(linked.2, main.2);
        assert_eq!(Path::new(&linked.1), wt.canonicalize().unwrap());
        assert_eq!(
            resolve_room_in(tmp.path(), &wt, deadline),
            Some((linked.0, linked.1))
        );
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
                bind_codex_first_call(&store, &proc, thread, 10., || Some(cwd.clone()), true)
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
            bind_codex_first_call(&store, proc, thread, 20., || cwd, true)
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
    fn codex_first_call_reopens_only_the_fresh_reaped_root_on_the_same_host() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
        let store = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let proc = proc_info(std::process::id()).unwrap();
        let repo = tmp.path().join("repo");
        let other_repo = tmp.path().join("other");
        for path in [&repo, &other_repo] {
            std::fs::create_dir(path).unwrap();
            init_git_repo(path);
        }
        let thread = "reopened-root";
        let call = |cwd: &Path, now| {
            bind_codex_first_call(&store, &proc, thread, now, || Some(cwd.to_owned()), true)
        };
        let row = || store.session_by_id(thread).unwrap().unwrap();
        assert!(matches!(call(&repo, 10.), BindResult::Bound(_)));
        let original = row();
        // SessionEnd reaps the thread while the process hosting it stays live.
        super::super::codex::host::end_session(&store, &keep, thread, 20.).unwrap();
        assert!(!super::super::store::has_enrolled_marker(&keep, thread));
        assert!(matches!(call(&repo, 20.), BindResult::Unbound { .. }));
        assert!(matches!(call(&other_repo, 21.), BindResult::Unbound { .. }));
        assert_eq!(row().left_at, Some(20.));

        let set_binding = |worktree: &str, parent: Option<&str>, last_seen: f64| {
            store
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE bridge_sessions SET worktree = ?2, parent_root = ?3, last_seen = ?4
                         WHERE session = ?1",
                        rusqlite::params![thread, worktree, parent, last_seen],
                    )?;
                    Ok(())
                })
                .unwrap();
        };
        set_binding("/prior/worktree", None, 10.);
        assert!(matches!(call(&repo, 21.), BindResult::Unbound { .. }));
        set_binding(&original.worktree, Some("parent"), 10.);
        assert!(matches!(call(&repo, 21.), BindResult::Unbound { .. }));
        set_binding(&original.worktree, None, 23.);
        assert!(matches!(call(&repo, 22.), BindResult::Unbound { .. }));

        assert!(matches!(call(&repo, 24.), BindResult::Bound(_)));
        let revived = row();
        assert_eq!(revived.left_at, None);
        assert_eq!(revived.last_seen, 24.);
        assert_eq!(revived.agent_pid, original.agent_pid);
        assert_eq!(revived.agent_started_at, original.agent_started_at);
        assert_eq!(revived.room, original.room);
        assert_eq!(revived.worktree, original.worktree);
        assert!(super::super::store::has_enrolled_marker(&keep, thread));

        store.mark_session_left(thread, 25.).unwrap();
        assert!(matches!(call(&repo, 26.), BindResult::Unbound { .. }));
        assert_eq!(row().left_at, Some(25.));
        assert!(!super::super::store::has_enrolled_marker(&keep, thread));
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
    fn r2_f4_lookup_mcp_binds_unenrolled_claude_pid_read_only_without_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_git_repo(&repo);
        let claude_dir = tmp.path().join("claude-sessions");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::write(
            claude_dir.join("12345.json"),
            serde_json::json!({
                "pid": 12345,
                "sessionId": "unenrolled-claude-1",
                "cwd": repo.to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();

        let db_path = tmp.path().join("bridge.db");
        let room = room_id(&repo.join(".git").to_string_lossy());
        {
            let rw = BridgeStore::open(&db_path).unwrap();
            rw.upsert_session(
                &SessionRecord {
                    session: "enrolled-claude-1".into(),
                    provider: Provider::Claude,
                    room,
                    worktree: repo.to_string_lossy().into_owned(),
                    agent_pid: Some(22345),
                    agent_started_at: Some(900),
                    last_seen: 100.0,
                    muted_until: None,
                    left_at: None,
                },
                true,
            )
            .unwrap();
        }

        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        let chain_unenrolled = vec![ProcInfo {
            pid: 12345,
            ppid: 1,
            started_at_us: 500,
            comm: "claude".into(),
        }];
        let res = lookup_mcp_with(
            &ro,
            &chain_unenrolled,
            Some(&claude_dir),
            None,
            Some(&repo),
            200.0,
        );
        match res {
            BindResult::Bound(b) => assert_eq!(b.origin.session, "unenrolled-claude-1"),
            other => panic!("expected Bound for unenrolled claude pid, got {other:?}"),
        }
        drop(ro);

        let rw = BridgeStore::open(&db_path).unwrap();
        let res_rw = lookup_mcp_with(
            &rw,
            &chain_unenrolled,
            Some(&claude_dir),
            None,
            Some(&repo),
            200.0,
        );
        assert!(matches!(res_rw, BindResult::Bound(_)));
        assert!(
            rw.session_by_id("unenrolled-claude-1").unwrap().is_none(),
            "lookup_mcp_with must not upsert unenrolled session"
        );

        let chain_enrolled = vec![ProcInfo {
            pid: 22345,
            ppid: 1,
            started_at_us: 900,
            comm: "claude".into(),
        }];
        let res_enrolled = lookup_mcp_with(
            &rw,
            &chain_enrolled,
            Some(&claude_dir),
            None,
            Some(&repo),
            200.0,
        );
        assert!(matches!(res_enrolled, BindResult::Bound(_)));
        let after = rw.session_by_id("enrolled-claude-1").unwrap().unwrap();
        assert_eq!(
            after.last_seen, 100.0,
            "lookup_mcp_with must not write heartbeat last_seen"
        );
    }
}

#[cfg(test)]
#[path = "scope_parent_tests.rs"]
mod parent_tests;
