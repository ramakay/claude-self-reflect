use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};

use super::{BridgeStore, DEFAULT_BUSY};

const REQUIRED_TABLES: &[&str] = &[
    "bridge_sessions",
    "bridge_items",
    "bridge_inbox",
    "bridge_turn_guards",
    "bridge_turns",
    "bridge_presence",
    "bridge_lead_terms",
];

impl BridgeStore {
    /// Open an existing `bridge.db` strictly read-only with the normal 500 ms busy wait.
    ///
    /// Performs no directory creation, no chmod, no WAL pragma, no DDL, and no migrations.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        Self::open_read_only_with_busy(path, DEFAULT_BUSY)
    }

    /// Open an existing `bridge.db` strictly read-only with an explicit busy timeout.
    pub fn open_read_only_with_busy(path: &Path, busy: Duration) -> Result<Self> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(path, flags)
            .with_context(|| format!("opening {} read-only", path.display()))?;
        conn.busy_timeout(busy)?;
        verify_read_only_schema(&conn, path)?;
        Ok(Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
        })
    }
}

fn verify_read_only_schema(conn: &Connection, path: &Path) -> Result<()> {
    for table in REQUIRED_TABLES {
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?1)",
                [table],
                |r| r.get(0),
            )
            .with_context(|| format!("checking schema of {}", path.display()))?;
        if !exists {
            bail!(
                "bridge database {} uses an older schema (missing table {table})",
                path.display()
            );
        }
    }
    let has_origin_worktree: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_items') WHERE name = 'origin_worktree')",
            [],
            |r| r.get(0),
        )
        .with_context(|| format!("checking bridge_items columns in {}", path.display()))?;
    if !has_origin_worktree {
        bail!(
            "bridge database {} uses an older schema (missing column bridge_items.origin_worktree)",
            path.display()
        );
    }
    Ok(())
}
