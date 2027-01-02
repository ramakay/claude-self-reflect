//! The code map for a session that works inside a macOS-protected folder.
//!
//! The daemon never stats, watches, polls, scans or drains anything under
//! Desktop, Documents, Downloads, iCloud Drive or `/Volumes/<name>`: macOS pops a
//! privacy prompt for the signed binary that does. A user who starts Claude Code
//! in `~/Documents/proj` has still opened that folder themselves, so the SESSION
//! maps it, through two short-lived children the hooks start:
//!
//! - **SessionStart** in a protected cwd spawns `csr-engine --db-path <db> codemap
//!   scan --repo <cwd> --session`: one scan of the repo and its worktrees.
//! - **PostToolUse** in a protected cwd enqueues the edited file (the daemon leaves
//!   protected queue rows alone) and spawns `csr-engine --db-path <db> codemap
//!   drain --repo <cwd>` unless one is already in flight. The drain waits out a
//!   debounce, rescans the queued paths of that repo (or the whole repo when HEAD
//!   or the index moved), repeats while new rows arrive, then exits.
//!
//! Both children are DETACHED: null stdio, their own process group, never waited
//! on, so the hook returns at once. The `--session` opt-in is a thread-local scope
//! (`identity::session_scope`) that opens only the protected folder the session's
//! cwd is in, and only in those two processes.
//!
//! "One drain in flight" is a lock file, `<data_dir>/codemap/session-<hash>.lock`,
//! created with `create_new` by the hook and holding `pid=<child> start=<secs>`.
//! The child removes it on exit. A lock is stale after ten minutes, or when its
//! pid is gone, and is then replaced. One spawn per hook call at most, no retries.
//!
//! Lag, stated plainly: an edit made OUTSIDE Claude in a protected repo is not
//! seen until the next session event (a SessionStart or a Claude edit in that
//! cwd), because nothing watches the folder.
//!
//! An ordinary git repo is mapped by the daemon's loop. A fresh install has no
//! daemon (setup never starts one), so with NO live daemon the session maps an
//! ordinary repo the same way, through the same two children
//! (`on_session_start_ordinary`, `on_post_tool_use_ordinary`). A live daemon
//! keeps ownership: the hooks do nothing there. The scan child (and a drain's first
//! full pass, for a repo the first edit meets before any SessionStart scan)
//! registers such a repo with source `signal`, as the daemon would.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use rusqlite::Connection;

use super::identity::{self, is_tcc_path, normalize_lexical};
use crate::extraction::repo_scan::has_code_extension;

/// A session lock older than this is stale whatever its pid says.
pub const LOCK_STALE_SECS: i64 = 600;

/// How long a `drain` waits for further edits before it rescans (`--debounce`).
pub const DEFAULT_DEBOUNCE: Duration = Duration::from_secs(5);

/// How long a `drain` works on one lock stamp. It bounds the stamp, not the drain:
/// past this a pass that did work goes through the same exit sequence as an idle one
/// (`release_and_recheck`), so rows queued meanwhile are never stranded; a drain
/// that retakes the lock starts a fresh stamp and carries on. The limit sits below
/// `LOCK_STALE_SECS`, so a lock held by a live drain never goes stale.
pub const DRAIN_MAX: Duration = Duration::from_secs(9 * 60);

/// Starts the detached children. A trait so tests assert the argv instead of
/// spawning a process.
pub trait Spawner {
    /// Start `current_exe <argv>` detached; returns the child's pid.
    fn spawn(&self, argv: &[OsString]) -> std::io::Result<u32>;
}

/// The real spawner: null stdio, its own process group, never waited on.
pub struct DetachedSpawner;

impl Spawner for DetachedSpawner {
    // The hook exits right after; init reaps the child. Waiting would hold the
    // hook until the scan ends.
    #[allow(clippy::zombie_processes)]
    fn spawn(&self, argv: &[OsString]) -> std::io::Result<u32> {
        let mut cmd = Command::new(std::env::current_exe()?);
        cmd.args(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        Ok(cmd.spawn()?.id())
    }
}

fn base_argv(db_path: &Path, sub: &str) -> Vec<OsString> {
    vec![
        "--db-path".into(),
        db_path.as_os_str().to_os_string(),
        "codemap".into(),
        sub.into(),
        "--repo".into(),
    ]
}

/// `--db-path <db> codemap scan --repo <cwd> --session`.
pub fn scan_argv(db_path: &Path, cwd: &Path) -> Vec<OsString> {
    let mut argv = base_argv(db_path, "scan");
    argv.push(cwd.as_os_str().to_os_string());
    argv.push("--session".into());
    argv
}

/// `--db-path <db> codemap drain --repo <cwd>`.
pub fn drain_argv(db_path: &Path, cwd: &Path) -> Vec<OsString> {
    let mut argv = base_argv(db_path, "drain");
    argv.push(cwd.as_os_str().to_os_string());
    argv
}

// ---- the lock file ---------------------------------------------------------------

/// `<data_dir>/codemap/session-<16 hex of blake3(cwd)>.lock`. The cwd is hashed as
/// the hook was given it (lexically normalised): the hook may not stat a protected
/// folder to resolve it, and the child is started with the same string.
pub fn lock_path(db_path: &Path, cwd: &Path) -> PathBuf {
    let data_dir = match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let norm = normalize_lexical(cwd);
    let hash = blake3::hash(norm.to_string_lossy().as_bytes()).to_hex();
    data_dir
        .join("codemap")
        .join(format!("session-{}.lock", &hash.as_str()[..16]))
}

/// A taken session lock. Dropping it does NOT remove the file: the child owns the
/// file from then on and removes it when it exits (`LockHold`).
#[derive(Debug)]
pub struct SessionLock {
    path: PathBuf,
}

impl SessionLock {
    /// Record the child's pid (`pid=0` until it is known). Never recreates a file
    /// the child has already removed.
    pub(crate) fn set_pid(&self, pid: u32, now: i64) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&self.path)
        {
            let _ = writeln!(f, "pid={pid} start={now}");
        }
    }

    /// Remove the file: the spawn failed, so no child owns it.
    fn release(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn read_lock(path: &Path) -> Option<(u32, i64)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut pid = None;
    let mut start = None;
    for part in text.split_whitespace() {
        if let Some(v) = part.strip_prefix("pid=") {
            pid = v.parse().ok();
        } else if let Some(v) = part.strip_prefix("start=") {
            start = v.parse().ok();
        }
    }
    Some((pid?, start?))
}

/// Is `pid` a live process? (`kill(pid, 0)`: EPERM still means it exists.)
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: signal 0 only checks that the process exists.
        let r = unsafe { libc::kill(pid as libc::pid_t, 0) };
        r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Take the session lock at `path`, or `None` when a drain is in flight. A
/// lock is in flight when it is younger than `LOCK_STALE_SECS` and its pid is
/// alive (or not recorded yet). A stale one is removed and taken over.
pub fn try_take(
    path: &Path,
    now: i64,
    alive: &dyn Fn(u32) -> bool,
) -> std::io::Result<Option<SessionLock>> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    for _ in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "pid=0 start={now}");
                return Ok(Some(SessionLock {
                    path: path.to_path_buf(),
                }));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let in_flight = match read_lock(path) {
                    Some((pid, start)) => {
                        now.saturating_sub(start) <= LOCK_STALE_SECS && (pid == 0 || alive(pid))
                    }
                    // Created a moment ago and not written yet, or unreadable:
                    // judge it by its age on disk.
                    None => std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_none_or(|age| age.as_secs() as i64 <= LOCK_STALE_SECS),
                };
                if in_flight {
                    return Ok(None);
                }
                let _ = std::fs::remove_file(path);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(None)
}

/// Held by the `drain` child: removes the lock file when it exits, but only if the
/// file is still this process's (or not yet attributed).
pub struct LockHold {
    path: PathBuf,
    /// False once `release_and_recheck` has handed the lock over: the file is then
    /// not this child's to touch (a hook may already have made a new one).
    armed: bool,
}

impl LockHold {
    pub fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    /// Remove the lock file, only if it is still this process's or not yet
    /// attributed to a child.
    fn remove_if_own(&self) {
        match read_lock(&self.path) {
            Some((pid, _)) if pid != 0 && pid != std::process::id() => {}
            _ => {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

impl Drop for LockHold {
    fn drop(&mut self) {
        if self.armed {
            self.remove_if_own();
        }
    }
}

/// What a drain does after a pass found nothing to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Handoff {
    /// Rows arrived and this child holds the lock again: run another pass.
    Continue,
    /// Nothing is left, or another drain owns what is: exit.
    Exit,
}

/// The exit sequence of a drain whose last pass found nothing: release the lock
/// file, THEN read the queue again (`rows_left`). If rows are there, take the same
/// lock (`try_take`), record this pid and carry on; if it is taken, another drain
/// owns the rows and this one exits.
///
/// Why no edit is stranded. A hook does two things in this order: enqueue the
/// row, then `try_take` the lock (live lock: `InFlight`, no spawn). Call our
/// release R and our queue read Q, with R before Q.
///
/// - A hook whose `try_take` came before R found our lock and spawned nothing.
///   Its enqueue came before its `try_take`, so before R, so before Q: Q sees
///   the row.
/// - A hook whose `try_take` came after R finds no live lock, takes it and
///   spawns its own drain, whatever Q saw. If Q also saw its row, our `try_take`
///   finds that lock and we exit; the row has an owner either way.
///
/// So every row is seen by Q or owned by a freshly spawned drain; the old exit
/// (read empty, then remove the file) had a gap between the read and the
/// removal in which a hook could enqueue, see the live lock, and leave.
pub fn release_and_recheck(
    hold: &mut LockHold,
    now: i64,
    alive: &dyn Fn(u32) -> bool,
    rows_left: &mut dyn FnMut() -> bool,
) -> Handoff {
    hold.remove_if_own();
    if !rows_left() {
        hold.armed = false;
        return Handoff::Exit;
    }
    match try_take(&hold.path, now, alive) {
        Ok(Some(lock)) => {
            lock.set_pid(std::process::id(), now);
            Handoff::Continue
        }
        // Another drain took it (or the lock cannot be made): not ours any more.
        _ => {
            hold.armed = false;
            Handoff::Exit
        }
    }
}

/// Test-only seams, run by `cli::drain` while it still holds its lock, so a test
/// can queue an edit in the window the exit sequence has to cover. Thread-local.
/// `after_idle` runs right after a pass found nothing; `before_handoff` runs just
/// before the shared `release_and_recheck`, whether the pass was idle or at the
/// time limit.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::cell::RefCell;

    type Hook = Box<dyn FnMut()>;

    thread_local! {
        static AFTER_IDLE: RefCell<Option<Hook>> = const { RefCell::new(None) };
        static BEFORE_HANDOFF: RefCell<Option<Hook>> = const { RefCell::new(None) };
    }

    pub(crate) fn after_idle() {
        // Taken out first so the hook may itself call back into this module.
        let hook = AFTER_IDLE.with(|h| h.borrow_mut().take());
        if let Some(mut f) = hook {
            f();
        }
    }

    pub(crate) fn before_handoff() {
        let hook = BEFORE_HANDOFF.with(|h| h.borrow_mut().take());
        if let Some(mut f) = hook {
            f();
        }
    }
}

// ---- the hook side -----------------------------------------------------------------

/// SessionStart in `cwd`: when it is in a protected folder, spawn the detached
/// session scan. Returns the child's pid. Nothing happens when the code map is
/// off, `cwd` is relative or ordinary. No filesystem call under a protected folder.
pub fn on_session_start(
    cwd: &Path,
    db_path: &Path,
    home: Option<&Path>,
    disabled: bool,
    spawner: &dyn Spawner,
) -> Option<u32> {
    if disabled || !cwd.is_absolute() {
        return None;
    }
    let cwd = normalize_lexical(cwd);
    identity::protected_class(&cwd, home)?;
    match spawner.spawn(&scan_argv(db_path, &cwd)) {
        Ok(pid) => Some(pid),
        Err(e) => {
            eprintln!("CSR: code map session scan not started (non-fatal): {e}");
            None
        }
    }
}

/// What a PostToolUse in a protected cwd came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Drained {
    /// The cwd is not in a protected folder: the daemon's own path handles it.
    NotProtected,
    /// Nothing to queue: no edit, not a code file, or not in a protected folder.
    NotQueued,
    /// Queued; a drain is already in flight and will take the row.
    InFlight,
    /// Queued; a drain was spawned (child pid).
    Spawned(u32),
    /// The queue write or the spawn failed (never fatal).
    Failed,
}

/// The real path of `edited` when it lies in the same protected folder as the
/// session's `cwd`, else `None`. The hook runs under the session's own macOS
/// grant, so a scope for `cwd` lets `resolve_safe` look inside that one folder
/// (and no other; a chain through any other protected folder is still refused).
/// The parent is resolved and the file name joined on, so a file that was just
/// deleted still resolves. The scope is dropped before this returns.
fn resolve_in_session_root(
    cwd: &Path,
    edited: &Path,
    home: Option<&Path>,
    class: &identity::TccRoot,
) -> Option<PathBuf> {
    let _scope = identity::session_scope(cwd, home);
    let real = identity::resolve_safe(edited.parent()?, home)
        .ok()?
        .join(edited.file_name()?);
    (identity::protected_class(&real, home)?.key == class.key).then_some(real)
}

/// PostToolUse in `cwd` after an edit of `edited`: enqueue the file, and spawn a
/// detached `codemap drain` unless one is in flight. One spawn per call at most,
/// no retries.
#[allow(clippy::too_many_arguments)]
pub fn on_post_tool_use(
    conn: &Connection,
    cwd: &Path,
    edited: Option<&Path>,
    db_path: &Path,
    home: Option<&Path>,
    disabled: bool,
    now: i64,
    alive: &dyn Fn(u32) -> bool,
    spawner: &dyn Spawner,
) -> Drained {
    if disabled || !cwd.is_absolute() {
        return Drained::NotProtected;
    }
    let cwd = normalize_lexical(cwd);
    let Some(class) = identity::protected_class(&cwd, home) else {
        return Drained::NotProtected;
    };
    let Some(edited) = edited.filter(|p| p.is_absolute() && has_code_extension(p)) else {
        return Drained::NotQueued;
    };
    // A path that is lexically protected is queued as it is. One that is not may
    // still be an alias of the session's folder (`/work/project` linked to
    // `~/Documents/project`): the drain matches rows against RESOLVED view roots,
    // so the alias is resolved here and the resolved path queued.
    let resolved;
    let edited = if is_tcc_path(edited, home) {
        edited
    } else {
        match resolve_in_session_root(&cwd, edited, home, &class) {
            Some(real) => {
                resolved = real;
                resolved.as_path()
            }
            None => return Drained::NotQueued,
        }
    };
    if let Err(e) = super::with_hook_busy_timeout(conn, || super::enqueue(conn, edited)) {
        eprintln!("CSR: code map session enqueue skipped (non-fatal): {e}");
        return Drained::Failed;
    }
    let lock = match try_take(&lock_path(db_path, &cwd), now, alive) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Drained::InFlight,
        Err(e) => {
            eprintln!("CSR: code map session lock failed (non-fatal): {e}");
            return Drained::Failed;
        }
    };
    match spawner.spawn(&drain_argv(db_path, &cwd)) {
        Ok(pid) => {
            lock.set_pid(pid, now);
            Drained::Spawned(pid)
        }
        Err(e) => {
            eprintln!("CSR: code map session drain not started (non-fatal): {e}");
            lock.release();
            Drained::Failed
        }
    }
}

// ---- ordinary repos, no daemon -------------------------------------------------------

/// `cwd`, normalised, when the session itself should map it: absolute, NOT in a
/// protected folder (the functions above own those), inside a git repo, the code
/// map on, and no live daemon (`daemon_live`) to do it. The repo check walks up
/// from `cwd`, which is safe: `identify_with` refuses a protected path before any
/// filesystem call.
///
/// The daemon's drops apply too (`discover::resolve_signal`): the home folder
/// itself, a cwd or repo under a temp root (`is_temp`; `CSR_CODEMAP_ALLOW_TEMP=1`
/// lifts it), a repo whose worktree root is the home folder, a protected folder's
/// ancestor (`identity::contains_tcc_root`), and a repo none of whose views survive
/// that exclusion: a scan would walk all of `$HOME`. The last of these is NOT
/// checked here (`identity::only_excluded_views` lists every worktree: a `read_dir`
/// and a `read_to_string` per `.git/worktrees/*/gitdir`, which can block on a FIFO
/// and grows with the worktree count, inside a synchronous hook). It is redundant:
/// the cwd's own worktree is one of the views, and once `contains_tcc_root` passes
/// for its root that view survives the exclusion, so the listing cannot come up
/// empty for that reason alone. The detached child (`register_session_repo`) keeps
/// the check.
fn ordinary_repo_cwd(
    cwd: &Path,
    home: Option<&Path>,
    disabled: bool,
    daemon_live: bool,
    is_temp: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if disabled || daemon_live || !cwd.is_absolute() {
        return None;
    }
    let cwd = normalize_lexical(cwd);
    if identity::protected_class(&cwd, home).is_some() {
        return None;
    }
    if home.is_some_and(|h| cwd == normalize_lexical(h)) || is_temp(&cwd) {
        return None;
    }
    let id = identity::identify_with(&cwd, home).ok()?;
    if is_temp(&id.common_dir)
        || is_temp(&id.worktree_root)
        || identity::contains_tcc_root(&id.worktree_root, home)
    {
        return None;
    }
    Some(cwd)
}

/// SessionStart in an ordinary git repo while no daemon runs: spawn the detached
/// session scan, exactly as for a protected folder. Returns the child's pid.
/// Nothing when the map is off, a daemon is live, `cwd` is relative, protected
/// (`on_session_start`'s case) or not in a git repo.
pub fn on_session_start_ordinary(
    cwd: &Path,
    db_path: &Path,
    home: Option<&Path>,
    disabled: bool,
    daemon_live: bool,
    is_temp: &dyn Fn(&Path) -> bool,
    spawner: &dyn Spawner,
) -> Option<u32> {
    let cwd = ordinary_repo_cwd(cwd, home, disabled, daemon_live, is_temp)?;
    match spawner.spawn(&scan_argv(db_path, &cwd)) {
        Ok(pid) => Some(pid),
        Err(e) => {
            eprintln!("CSR: code map session scan not started (non-fatal): {e}");
            None
        }
    }
}

/// PostToolUse after an edit in an ordinary git repo while no daemon runs. Does
/// the two things of the lock protocol in order (`release_and_recheck`): it
/// ENQUEUES the edited file itself, then tries the session lock and spawns a
/// detached `codemap drain` unless one is in flight. The drain, not a scan,
/// serves a repo the map does not know yet too: its first full pass registers the
/// repo. A repo that `codemap remove` tombstoned is left alone. One spawn per call
/// at most, no retries. (The generic PostToolUse enqueue runs later and pushes the
/// same path again; that is harmless, the newer stamp just earns one more pass.)
#[allow(clippy::too_many_arguments)]
pub fn on_post_tool_use_ordinary(
    conn: &Connection,
    cwd: &Path,
    edited: Option<&Path>,
    db_path: &Path,
    home: Option<&Path>,
    disabled: bool,
    daemon_live: bool,
    is_temp: &dyn Fn(&Path) -> bool,
    now: i64,
    alive: &dyn Fn(u32) -> bool,
    spawner: &dyn Spawner,
) -> Drained {
    // The cheap gate first: most PostToolUse calls are not code edits.
    let Some(edited) = edited.filter(|p| p.is_absolute() && has_code_extension(p)) else {
        return Drained::NotQueued;
    };
    let Some(cwd) = ordinary_repo_cwd(cwd, home, disabled, daemon_live, is_temp) else {
        return Drained::NotProtected;
    };
    let Ok(id) = identity::identify_with(&cwd, home) else {
        return Drained::NotQueued;
    };
    let common = id.common_dir.to_string_lossy().to_string();
    // A `codemap remove` tombstone: no row, no child.
    if super::store::list_repos(conn)
        .map(|repos| repos.iter().any(|r| r.common_dir == common && !r.enabled))
        .unwrap_or(false)
    {
        return Drained::NotQueued;
    }
    if !super::should_enqueue(edited, home) {
        return Drained::NotQueued;
    }
    // Enqueue first, lock second: a drain that is about to exit rechecks the
    // queue after releasing the lock and so sees this row.
    if let Err(e) = super::with_hook_busy_timeout(conn, || super::enqueue(conn, edited)) {
        eprintln!("CSR: code map session enqueue skipped (non-fatal): {e}");
        return Drained::Failed;
    }
    let lock = match try_take(&lock_path(db_path, &cwd), now, alive) {
        Ok(Some(lock)) => lock,
        Ok(None) => return Drained::InFlight,
        Err(e) => {
            eprintln!("CSR: code map session lock failed (non-fatal): {e}");
            return Drained::Failed;
        }
    };
    match spawner.spawn(&drain_argv(db_path, &cwd)) {
        Ok(pid) => {
            lock.set_pid(pid, now);
            Drained::Spawned(pid)
        }
        Err(e) => {
            eprintln!("CSR: code map session drain not started (non-fatal): {e}");
            lock.release();
            Drained::Failed
        }
    }
}

// ---- the child side ----------------------------------------------------------------

/// Queue rows (`path`, stamp) that lie under one of the repo's view roots: the
/// rows THIS repo's drain owns.
pub fn rows_under(conn: &Connection, roots: &[PathBuf]) -> anyhow::Result<Vec<(String, i64)>> {
    Ok(super::store::queue_read(conn)?
        .into_iter()
        .filter(|(p, _)| roots.iter().any(|r| Path::new(p).starts_with(r)))
        .collect())
}

/// The queued rows THIS repo's drain owns, each with the path to rescan it by.
///
/// A row `(path, stamp)` is owned when
///
/// 1. `path` lies under one of `roots` (the repo's view roots), or else its parent
///    resolves (`identity::resolve_safe`, never a stat inside a protected folder;
///    a protected or failing resolve means "not owned") to a directory that does
///    and the file name joined on lies under one: an edit made through a symlinked
///    spelling (`/work/current -> /work/project`) still belongs to the repo; AND
/// 2. the longest stored view of ANY repo that contains that path belongs to
///    `common_dir`, or no stored view contains it. A repo nested inside this one
///    keeps its rows: they are not this drain's to rescan, and this drain holds no
///    lock on that repo.
///
/// The parent resolve is memoised per directory for the call. The third element
/// is the path that matched (the resolved spelling when the raw one did not lie
/// under a root): hand it, not the queued string, to the rescan.
pub(super) fn owned_rows(
    conn: &Connection,
    common_dir: &str,
    roots: &[PathBuf],
    home: Option<&Path>,
) -> anyhow::Result<Vec<(String, i64, PathBuf)>> {
    let views = super::store::stored_views(conn, None)?;
    let mut resolved: std::collections::HashMap<PathBuf, Option<PathBuf>> =
        std::collections::HashMap::new();
    let under_roots = |p: &Path| roots.iter().any(|r| p.starts_with(r));
    let mut out = Vec::new();
    for (queued, stamp) in super::store::queue_read(conn)? {
        let raw = PathBuf::from(&queued);
        let matched = if under_roots(&raw) {
            Some(raw)
        } else {
            let real = raw
                .parent()
                .zip(raw.file_name())
                .and_then(|(parent, name)| {
                    resolved
                        .entry(parent.to_path_buf())
                        .or_insert_with(|| identity::resolve_safe(parent, home).ok())
                        .as_ref()
                        .map(|p| p.join(name))
                });
            real.filter(|p| under_roots(p))
        };
        let Some(matched) = matched else {
            continue;
        };
        let foreign = super::scan::longest_view_for(&views, &matched)
            .is_some_and(|v| v.common_dir != common_dir);
        if !foreign {
            out.push((queued, stamp, matched));
        }
    }
    Ok(out)
}

/// The queued `(path, stamp)` rows this repo's drain owns (see `owned_rows`).
pub fn rows_owned(
    conn: &Connection,
    common_dir: &str,
    roots: &[PathBuf],
    home: Option<&Path>,
) -> anyhow::Result<Vec<(String, i64)>> {
    Ok(owned_rows(conn, common_dir, roots, home)?
        .into_iter()
        .map(|(p, s, _)| (p, s))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codemap::store;
    use crate::codemap::testutil::db;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Recorder {
        calls: RefCell<Vec<Vec<OsString>>>,
        next_pid: RefCell<u32>,
        fail: bool,
    }

    impl Recorder {
        fn new() -> Self {
            Self {
                next_pid: RefCell::new(4242),
                ..Default::default()
            }
        }
        fn args(&self) -> Vec<Vec<String>> {
            self.calls
                .borrow()
                .iter()
                .map(|c| c.iter().map(|a| a.to_string_lossy().to_string()).collect())
                .collect()
        }
    }

    impl Spawner for Recorder {
        fn spawn(&self, argv: &[OsString]) -> std::io::Result<u32> {
            if self.fail {
                return Err(std::io::Error::other("no exe"));
            }
            self.calls.borrow_mut().push(argv.to_vec());
            let pid = *self.next_pid.borrow();
            *self.next_pid.borrow_mut() += 1;
            Ok(pid)
        }
    }

    /// A fake home with fake Desktop/Documents/Downloads, and a data dir.
    struct Fake {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        db: PathBuf,
    }

    fn fake() -> Fake {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let home = base.join("home");
        for d in ["Desktop", "Documents", "Downloads"] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        std::fs::create_dir_all(base.join("data")).unwrap();
        Fake {
            db: base.join("data/csr-engine.db"),
            home,
            _tmp: tmp,
        }
    }

    fn edit(
        f: &Fake,
        conn: &Connection,
        rec: &Recorder,
        now: i64,
        alive: &dyn Fn(u32) -> bool,
    ) -> Drained {
        let cwd = f.home.join("Documents/probe");
        on_post_tool_use(
            conn,
            &cwd,
            Some(&cwd.join("src/a.rs")),
            &f.db,
            Some(&f.home),
            false,
            now,
            alive,
            rec,
        )
    }

    #[test]
    fn post_tool_use_spawns_one_drain_while_the_lock_is_held_by_a_live_pid_and_again_after_it_goes_stale(
    ) {
        let f = fake();
        let conn = db();
        let rec = Recorder::new();
        let alive = |_: u32| true;

        assert_eq!(edit(&f, &conn, &rec, 1_000, &alive), Drained::Spawned(4242));
        let cwd = f.home.join("Documents/probe");
        let want = vec![
            "--db-path".to_string(),
            f.db.to_string_lossy().to_string(),
            "codemap".into(),
            "drain".into(),
            "--repo".into(),
            cwd.to_string_lossy().to_string(),
        ];
        assert_eq!(rec.args(), vec![want.clone()]);
        // The lock names the child.
        let lock = lock_path(&f.db, &cwd);
        assert_eq!(read_lock(&lock), Some((4242, 1_000)));

        // More edits while that pid lives: rows queue, nothing spawns.
        for t in [1_001, 1_100, 1_599] {
            assert_eq!(edit(&f, &conn, &rec, t, &alive), Drained::InFlight);
        }
        assert_eq!(rec.args().len(), 1, "still one spawn");
        assert_eq!(
            store::queue_read(&conn).unwrap().len(),
            1,
            "the same file is one row"
        );

        // The pid is gone: the lock is replaced and a drain spawns again.
        let dead = |_: u32| false;
        assert_eq!(edit(&f, &conn, &rec, 1_200, &dead), Drained::Spawned(4243));
        assert_eq!(rec.args().len(), 2);
        assert_eq!(read_lock(&lock), Some((4243, 1_200)));

        // Ten minutes later a live-looking pid no longer counts either.
        assert_eq!(
            edit(&f, &conn, &rec, 1_200 + LOCK_STALE_SECS + 1, &alive),
            Drained::Spawned(4244)
        );
        assert_eq!(rec.args()[2], want);
    }
}
