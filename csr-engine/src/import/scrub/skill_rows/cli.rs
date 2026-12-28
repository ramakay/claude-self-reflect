//! `csr-engine backfill skill-rows`: the command over [`lower`].
//!
//! With no flag it counts and writes nothing: it reads through a connection
//! that cannot write. `--apply` lowers and `--restore` puts back. Each must be
//! asked for by name, the two do not go together, and no flag skips a check.
//!
//! Every mode passes the same checks first, in this order:
//!
//! 1. the database is a regular file that is already there. A link in its
//!    place is not followed, and no database is made;
//! 2. no maintenance run holds the lock of its folder, and this run takes it;
//! 3. no other process has the database open, and that could be checked;
//! 4. the file opens as it is and holds every table and column a run names.
//!    The store keeps no layout number, so this is the test of an up-to-date
//!    database. Nothing is migrated.
//!
//! A check that fails ends the command with one line that says which. What
//! the command prints is the report of its run: counts only, and no path.
//!
//! The command makes no database. It can make the lock file of the folder, as
//! every maintenance run does. SQLite can make its own side files next to a
//! database that keeps a write-ahead log, in the count mode too.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OpenFlags};

use super::lower::{self, LowerBounds, Mode};
use crate::maintenance::{self, DbHolder, MaintenanceLock};

/// How long a statement waits for the database. No other process has it open,
/// so this is for a lock that the system itself holds for a moment.
const BUSY: Duration = Duration::from_secs(5);

/// One statement for each table a run reads or writes, with every column of it
/// that a run names. A database where one of them does not compile is not one
/// this version wrote.
const LAYOUT: [&str; 6] = [
    "SELECT event_id, conversation_id, message_key, seq, channel, trust_tier, parent_event_id,
            receipt_kind, receipt_ref
       FROM provenance_events",
    "SELECT chunk_id, event_id, start_char, end_char, content_hash FROM chunk_spans",
    "SELECT id, conversation_id, project_name, content, min_trust, is_sidechain FROM chunks",
    "SELECT chunk_id, author, source_conv_id FROM chunk_provenance",
    "SELECT chunk_id, event_id FROM resolution_ledger",
    "SELECT support_event_id, support_chunk_id FROM artifact_derivations",
];

/// The flags of `csr-engine backfill skill-rows`.
#[derive(clap::Args, Debug, Clone, Copy, Default)]
pub struct SkillRowsArgs {
    /// Lower the proven events and the floors of their chunks. Without this
    /// flag, and without --restore, the command counts and writes nothing
    #[arg(long, conflicts_with = "restore")]
    pub apply: bool,
    /// Put back what earlier runs lowered, from the record they kept
    #[arg(long)]
    pub restore: bool,
}

/// Runs the command and prints its report.
pub fn run(flags: &SkillRowsArgs, db: &Path, projects_root: &Path) -> Result<()> {
    let report = checked(flags, db, projects_root, maintenance::other_holders)?;
    print!("{report}");
    Ok(())
}

/// The command behind its checks: gives the text of the report. `holders`
/// names the other processes that have the database open.
pub(super) fn checked(
    flags: &SkillRowsArgs,
    db: &Path,
    projects_root: &Path,
    holders: impl FnOnce(&Path) -> Result<Vec<DbHolder>>,
) -> Result<String> {
    if flags.apply && flags.restore {
        anyhow::bail!("refusing: --apply and --restore do not go together");
    }
    let Some((db, folder)) = existing(db) else {
        anyhow::bail!("refusing: the database is not a regular file that is already there");
    };
    if maintenance::active(&folder).is_some() {
        anyhow::bail!("refusing: a maintenance run holds the folder of the database");
    }
    let Ok(lock) = MaintenanceLock::acquire(&folder) else {
        anyhow::bail!("refusing: the maintenance lock of the database folder cannot be taken");
    };
    let Ok(others) = holders(&db) else {
        anyhow::bail!("refusing: cannot check that no other process has the database open");
    };
    if !others.is_empty() {
        let count = others.len();
        anyhow::bail!("refusing: {count} other process(es) have the database open; stop them");
    }
    let conn = opened(&db, flags.apply || flags.restore)?;
    let bounds = LowerBounds::default();
    if flags.restore {
        let report = lower::restore(&conn, &bounds, &lock)?;
        return Ok(report.format_text());
    }
    let mode = if flags.apply {
        Mode::Apply(&lock)
    } else {
        Mode::DryRun
    };
    let report = lower::run(&conn, projects_root, &bounds, mode)?;
    Ok(report.format_text())
}

/// The real path of the database and of its folder, when the database is a
/// regular file that is already there. A link in its place is not followed.
fn existing(db: &Path) -> Option<(PathBuf, PathBuf)> {
    let file = std::fs::symlink_metadata(db).ok()?;
    if !file.is_file() {
        return None;
    }
    let db = db.canonicalize().ok()?;
    let folder = db.parent()?.to_path_buf();
    Some((db, folder))
}

/// Opens the database as it is: never made, never migrated, and read-only
/// unless `writes`. Refuses one that does not hold what a run names.
fn opened(db: &Path, writes: bool) -> Result<Connection> {
    let access = if writes {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let flags = access | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(conn) = Connection::open_with_flags(db, flags) else {
        anyhow::bail!("refusing: the database cannot be opened");
    };
    conn.busy_timeout(BUSY)?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")?;
    if LAYOUT.iter().any(|table| conn.prepare(table).is_err()) {
        anyhow::bail!("refusing: the database is not up to date, and no run migrates it");
    }
    Ok(conn)
}
