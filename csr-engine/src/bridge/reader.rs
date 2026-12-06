use std::ops::{Deref, DerefMut};
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};

use super::integrity::{lock_shared, BridgeFileLock};

/// Short-lived, schema-independent reader for the pane and older bridge schemas.
/// Field order keeps the recovery lock until SQLite has closed the database.
pub(crate) struct Reader {
    conn: Connection,
    _guard: BridgeFileLock,
}

impl Reader {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let parent = path
            .parent()
            .context("bridge database has no parent")?
            .canonicalize()?;
        let path = parent.join(path.file_name().context("bridge database has no name")?);
        anyhow::ensure!(
            path.symlink_metadata()?.is_file(),
            "expected a regular bridge database"
        );
        let guard = lock_shared(&path)?;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        Ok(Self {
            conn,
            _guard: guard,
        })
    }
}

impl Deref for Reader {
    type Target = Connection;
    fn deref(&self) -> &Self::Target {
        &self.conn
    }
}

impl DerefMut for Reader {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.conn
    }
}
