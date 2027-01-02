//! Making a store, and bringing an older one up to date: one program at a time.
//!
//! At a session's start our hooks and our MCP server open the store at the same moment, and the
//! daemon may be starting too. The migrations look at what exists and then create it, and SQLite
//! does not wait at all for the switch to WAL. So on a new or an older store one of the programs
//! ended with "database is locked" or "table ... already exists".
//!
//! Now a store that has something to be done is set up behind a lock file beside it. The others
//! wait, look again, and find the work done. It is a file lock and not one SQL transaction,
//! because the switch to WAL and `VACUUM` cannot stand in a transaction and some migrations have
//! transactions of their own. The kernel lets the lock go when its program ends, however it ends.
//! The file stays: a file that is removed could be locked twice.
//!
//! A store with nothing to be done takes no lock. We know it by running the migrations with
//! writing switched off (`query_only`): if none of them wants to write, the store is current.
//! That is the run every opening paid for before, so there is no version number to keep right.

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use fs2::FileExt;
use rusqlite::{Connection, ErrorCode};

use super::{migrations, read_cache::read_path_pragmas, DEFAULT_BUSY_TIMEOUT};

/// The lock file in the store's folder.
pub const LOCK_FILE: &str = "store-setup.lock";
/// What the look may wait for a program that holds the whole file. Longer is the lock's matter.
const LOOK: Duration = Duration::from_millis(50);
/// Between two tries.
const PAUSE: Duration = Duration::from_millis(10);
/// The least SQLite may wait for a writer once we have the lock, also when our patience is over.
const LEAST: Duration = Duration::from_millis(250);
/// A wait longer than this is told on stderr, once, by a program that can wait long.
const TOLD: Duration = Duration::from_secs(2);
/// The patience of a program in which nobody waits for an answer within seconds.
pub const LONG: Duration = Duration::from_secs(15 * 60);

static PATIENCE_MS: AtomicU64 = AtomicU64::new(DEFAULT_BUSY_TIMEOUT.as_millis() as u64);
static WORKING: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static LOOKING: Cell<bool> = const { Cell::new(false) };
}

/// How long this process waits for another program's setup of the store. A hook or a panel keeps
/// the five seconds every SQLite wait has; the daemon, the MCP server and commands take [`LONG`].
pub fn set_patience(patience: Duration) {
    PATIENCE_MS.store(patience.as_millis() as u64, Ordering::Relaxed);
}

/// Whether this process is making or upgrading a store at this moment.
pub fn is_working() -> bool {
    WORKING.load(Ordering::SeqCst) > 0
}

/// Open the store at `path`, made or brought up to date if it has to be.
pub(super) fn open(path: &Path) -> Result<Connection> {
    let patience = Duration::from_millis(PATIENCE_MS.load(Ordering::Relaxed));
    open_within(path, patience)
}

pub(super) fn open_within(path: &Path, patience: Duration) -> Result<Connection> {
    let began = Instant::now();
    let conn = crate::private_files::open_db(path)?;
    if !is_current(&conn) {
        let _lock = lock(
            path.parent().unwrap_or(Path::new(".")),
            began + patience,
            patience,
        )?;
        let _working = Working::begin();
        loop {
            let left = (began + patience).saturating_duration_since(Instant::now());
            conn.busy_timeout(left.max(LEAST))?;
            match set_up(&conn) {
                // A program that only reads or writes needs no lock of ours. It can still be in
                // the way of the switch to WAL, for which SQLite does not wait.
                Err(error) if is_busy(&error) && began.elapsed() < patience => {
                    leave_transaction(&conn);
                    std::thread::sleep(PAUSE);
                }
                done => break done?,
            }
        }
    }
    conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
    Ok(conn)
}

/// Whether the store has nothing to be done, with the connection ready for use if so. Any error
/// says no: the setup behind the lock then succeeds, or gives the error that is really there.
fn is_current(conn: &Connection) -> bool {
    let look = || -> Result<bool> {
        conn.busy_timeout(LOOK)?;
        let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        if mode != "wal" {
            return Ok(false);
        }
        connection_pragmas(conn)?;
        // Asked first: the run passes over a VACUUM that is refused.
        let compaction = migrations::fts_migration_state(conn)?;
        if compaction.as_deref() != Some(migrations::CHUNKS_FTS_COMPLETE) {
            return Ok(false);
        }
        conn.execute_batch("PRAGMA query_only=ON")?;
        super::integrity::drop_old_guard(conn)?;
        migrations::run(conn)?;
        Ok(true)
    };
    LOOKING.set(true);
    let current = look();
    LOOKING.set(false);
    leave_transaction(conn);
    let writes = conn.execute_batch("PRAGMA query_only=OFF").is_ok();
    // The optional second embedder looks for itself, and its setup is one transaction already.
    matches!(current, Ok(true))
        && writes
        && crate::index_gen::gemma::configure_storage(conn).is_ok()
}

/// Everything a new or an older store needs. Behind the lock only.
fn set_up(conn: &Connection) -> Result<()> {
    let fresh: bool = conn.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='chunks')",
        [],
        |row| row.get(0),
    )?;
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    connection_pragmas(conn)?;
    super::integrity::drop_old_guard(conn)?;
    migrations::run(conn)?;
    if fresh {
        super::queries::set_meta(conn, crate::tail_heal::KEY, "done")?;
        super::queries::set_meta(conn, crate::tail_heal::FRONTIERS, "done")?;
    }
    crate::index_gen::gemma::configure_storage(conn)
}

/// foreign_keys=ON is explicit, not build-flag-dependent (Codex MEDIUM):
/// makes the declared chunk_provenance FK enforced deterministically.
///
/// recursive_triggers=ON is what keeps `chunks_fts` honest under REPLACE.
/// The index is external-content and maintained by AFTER INSERT/UPDATE/DELETE
/// triggers on `chunks`; SQLite fires the DELETE trigger for the row that
/// REPLACE conflict-resolution removes ONLY when this pragma is on. With it
/// off, an `INSERT OR REPLACE INTO chunks` strands the old document in the
/// index at a rowid nothing owns — the exact defect that grew this index to
/// 10.4M orphan rows, and one that `integrity-check` does not report. The
/// production write path is an upsert and no longer does that; this pragma is
/// the guard against the next writer that reaches for REPLACE.
fn connection_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;",
    )?;
    conn.execute_batch(&read_path_pragmas())?;
    Ok(())
}

/// The result of a statement a migration can do without. Not while we look: there a refused
/// write says that the store is not current, and must not be passed over.
pub(super) fn optional(done: rusqlite::Result<()>) -> Result<()> {
    match done {
        Err(error) if LOOKING.get() && error.sqlite_error_code() == Some(ErrorCode::ReadOnly) => {
            Err(error.into())
        }
        _ => Ok(()),
    }
}

/// A migration that failed inside a transaction of its own left it open.
fn leave_transaction(conn: &Connection) {
    if !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
}

fn is_busy(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause
                .downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code),
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
        )
    })
}

struct Working;

impl Working {
    fn begin() -> Self {
        WORKING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        WORKING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The lock, held until it is dropped. Unlocked by hand: a process that another thread is just
/// starting has a copy of the open file, and closing ours alone would leave it locked.
struct SetupLock(File);

impl Drop for SetupLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

fn lock(dir: &Path, until: Instant, patience: Duration) -> Result<SetupLock> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let path = dir.join(LOCK_FILE);
    let file = options
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let began = Instant::now();
    let mut told = patience < LONG;
    loop {
        match FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(SetupLock(file)),
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                ) => {}
            Err(error) => return Err(error).context("locking the store's setup"),
        }
        if Instant::now() >= until {
            return Err(held());
        }
        if !told && began.elapsed() > TOLD {
            told = true;
            eprintln!("CSR: another program is setting up or upgrading the store; waiting for it");
        }
        std::thread::sleep(PAUSE);
    }
}

/// The same kind of error as SQLite's own, so that every caller that knows a busy store knows it.
fn held() -> anyhow::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        Some(
            "database is locked: another program is setting up or upgrading the store; \
             try again in a few minutes"
                .to_string(),
        ),
    )
    .into()
}

#[cfg(test)]
#[path = "setup_tests.rs"]
mod tests;
