use super::BridgeStore;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

pub(in crate::bridge) struct RolloutCursor {
    pub inode: u64,
    pub offset: u64,
    /// NULL denotes a cursor written before cwd tracking (or by a helper tailer).
    /// An empty string denotes a tracked cursor with no cwd yet.
    pub cwd: Option<String>,
}

pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
    const HAS_CWD: &str =
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_offsets') WHERE name='cwd')";
    if !conn.query_row(HAS_CWD, [], |row| row.get::<_, bool>(0))? {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !tx.query_row(HAS_CWD, [], |row| row.get::<_, bool>(0))? {
            tx.execute_batch("ALTER TABLE bridge_offsets ADD COLUMN cwd TEXT")?;
        }
        tx.commit()?;
    }
    Ok(())
}

impl BridgeStore {
    /// Never overwrite a cursor moved by another reader. A real rotation or
    /// truncation can legitimately lower the offset if the observation is current.
    pub(in crate::bridge) fn advance_rollout(
        &self,
        path: &str,
        original: Option<(u64, u64)>,
        inode: u64,
        offset: u64,
        cwd: Option<&str>,
    ) -> Result<()> {
        self.with_conn(|conn| {
            let changed = match original {
                None => conn.execute(
                    "INSERT INTO bridge_offsets (path, inode, offset, cwd) VALUES (?1,?2,?3,?4)
                     ON CONFLICT(path) DO NOTHING",
                    params![path, inode as i64, offset as i64, cwd],
                )?,
                Some((old_inode, old_offset)) => conn.execute(
                    "UPDATE bridge_offsets SET inode=?2, offset=?3, cwd=?4
                     WHERE path=?1 AND inode=?5 AND offset=?6",
                    params![
                        path,
                        inode as i64,
                        offset as i64,
                        cwd,
                        old_inode as i64,
                        old_offset as i64
                    ],
                )?,
            };
            if changed == 0 {
                tracing::debug!("Another bridge reader moved the rollout cursor. Retry next poll.");
            }
            Ok(())
        })
    }

    /// Read saved `(inode, offset)` for a tailed file.
    pub fn get_offset(&self, path: &str) -> Result<Option<(u64, u64)>> {
        Ok(self.rollout_cursor(path)?.map(|c| (c.inode, c.offset)))
    }

    pub(in crate::bridge) fn rollout_cursor(&self, path: &str) -> Result<Option<RolloutCursor>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT inode, offset, cwd FROM bridge_offsets WHERE path = ?1",
                params![path],
                |row| {
                    Ok(RolloutCursor {
                        inode: row.get::<_, i64>(0)? as u64,
                        offset: row.get::<_, i64>(1)? as u64,
                        cwd: row.get(2)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Persist a cursor that does not track cwd, such as for a helper rollout.
    pub fn set_offset(&self, path: &str, inode: u64, offset: u64) -> Result<()> {
        self.set_rollout_cursor(path, inode, offset, None)
    }

    pub(in crate::bridge) fn set_rollout_cursor(
        &self,
        path: &str,
        inode: u64,
        offset: u64,
        cwd: Option<&str>,
    ) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_offsets (path, inode, offset, cwd)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(path) DO UPDATE SET
                    inode = excluded.inode, offset = excluded.offset, cwd = excluded.cwd",
                params![path, inode as i64, offset as i64, cwd],
            )?;
            Ok(())
        })
    }
}
