use anyhow::{bail, Error, Result};
use rusqlite::Connection;
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const FAILURE_LIMIT: usize = 3;
static BRIDGE_FAILURES: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();

pub fn is_busy_error(err: &Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|error| {
                matches!(
                    error,
                    rusqlite::Error::SqliteFailure(failure, _)
                        if matches!(
                            failure.code,
                            rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                        )
                )
            })
    })
}

pub fn is_bridge_io_error(err: &Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .is_some_and(|error| {
                matches!(
                    error,
                    rusqlite::Error::SqliteFailure(failure, _)
                        if matches!(
                            failure.code,
                            rusqlite::ErrorCode::SystemIoFailure
                                | rusqlite::ErrorCode::DatabaseCorrupt
                                | rusqlite::ErrorCode::NotADatabase
                        )
                )
            })
    })
}

pub fn record_bridge_failure(path: &Path) -> bool {
    let mut failures = BRIDGE_FAILURES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let count = failures.entry(path.to_path_buf()).or_default();
    *count += 1;
    let blocked = *count >= FAILURE_LIMIT;
    drop(failures);
    if blocked {
        let marker = blocker_path(path);
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(marker)
            .and_then(|mut file| {
                file.write_all(
                    b"Bridge writes blocked after repeated SQLite I/O or integrity errors.\n",
                )?;
                file.sync_all()
            });
    }
    blocked
}

pub fn bridge_is_blocked(path: &Path) -> bool {
    BRIDGE_FAILURES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(path)
        .is_some_and(|count| *count >= FAILURE_LIMIT)
}

pub fn blocker_path(path: &Path) -> PathBuf {
    path.with_extension("blocked")
}

pub fn canonical_database_path(path: &Path) -> anyhow::Result<PathBuf> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("bridge database has no parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("bridge database has no file name"))?;
    Ok(parent.canonicalize()?.join(name))
}

pub fn clear_bridge_failures(path: &Path) -> std::io::Result<()> {
    let identity = canonical_database_path(path).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error.to_string())
    })?;
    if let Some(failures) = BRIDGE_FAILURES.get() {
        failures
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&identity);
    }
    match std::fs::remove_file(blocker_path(&identity)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub fn record_open_error(path: &Path, result: &anyhow::Result<super::BridgeStore>) {
    if !result.as_ref().is_err_and(is_bridge_io_error) {
        return;
    }
    let identity = canonical_database_path(path).unwrap_or_else(|_| path.to_path_buf());
    if record_bridge_failure(&identity) {
        tracing::error!(path = %identity.display(), "bridge writes blocked after repeated SQLite I/O or integrity errors");
    }
}

impl super::BridgeStore {
    pub(in crate::bridge) fn with_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T>,
    ) -> Result<T> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let blocked = blocker_path(&self.path).try_exists()?;
        let recovery_pending = self
            .path
            .with_file_name("bridge-integrity-pending")
            .try_exists()?;
        if bridge_is_blocked(&self.path) || blocked || recovery_pending {
            if let Some(owned) = guard.as_ref() {
                let _ = owned.conn.set_db_config(
                    rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                    true,
                );
            }
            guard.take();
            bail!("bridge access blocked by repeated errors or pending integrity recovery");
        }
        if guard.is_none() {
            let reopened = if self.read_only {
                Self::open_read_only_with_busy(&self.path, self.busy)
            } else {
                Self::open_with_busy(&self.path, self.busy)
            };
            *guard = reopened?
                .conn
                .into_inner()
                .unwrap_or_else(|e| e.into_inner());
        }
        let result = f(&mut guard.as_mut().expect("bridge connection opened").conn);
        if result.as_ref().is_err_and(is_bridge_io_error) {
            let conn = &guard.as_ref().expect("bridge connection opened").conn;
            let _ = conn.set_db_config(
                rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE,
                true,
            );
            guard.take();
            tracing::error!(path = %self.path.display(), "bridge connection retired after SQLite I/O or integrity error");
            if record_bridge_failure(&self.path) {
                tracing::error!(path = %self.path.display(), "bridge writes blocked after repeated SQLite I/O or integrity errors");
            }
        }
        result
    }
}

#[cfg(test)]
#[test]
fn repeated_failures_block_only_the_database_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let failed = dir.path().join("failed.db");
    let healthy = dir.path().join("healthy.db");

    assert!(!record_bridge_failure(&failed));
    assert!(!record_bridge_failure(&failed));
    assert!(record_bridge_failure(&failed));
    assert!(bridge_is_blocked(&failed));
    assert!(blocker_path(&failed).is_file());
    assert!(!bridge_is_blocked(&healthy));
}
