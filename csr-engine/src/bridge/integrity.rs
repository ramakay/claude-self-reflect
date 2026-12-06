//! Integrity checks and recoverable online backups for the live bridge store.

use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};

use super::item::{ItemKind, Origin, Provider, Trust};
use super::store::{BridgeStore, PublishRequest, DB_FILE};

#[cfg(target_os = "macos")]
mod fileport;
mod legacy;
mod restore_source;

const BACKUP_COUNT: usize = 24;
const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
const LOCK_WAIT: Duration = Duration::from_secs(5);

/// Process lock held for the full lifetime of a bridge connection.
pub(crate) enum BridgeFileLock {
    Descriptor {
        _lock: super::HeldFlock,
    },
    #[cfg(target_os = "macos")]
    FilePort {
        _port: fileport::FilePort,
    },
}

pub(crate) struct PurgeGuard {
    _inodes: legacy::LegacyReservation,
    _gate: BridgeFileLock,
}

/// Keep an explicit data purge from unlinking a live SQLite family.
pub(crate) fn guard_purge(keep: &Path) -> Result<Option<PurgeGuard>> {
    match fs::symlink_metadata(keep) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let database = keep.join(DB_FILE);
    let gate = lock_exclusive(&database)?;
    Ok(Some(PurgeGuard {
        _inodes: legacy::reserve_family(&database)?,
        _gate: gate,
    }))
}

pub(crate) fn lock_shared(database: &Path) -> Result<BridgeFileLock> {
    let directory = database.parent().context("bridge database has no parent")?;
    let file = File::open(directory)
        .with_context(|| format!("opening bridge integrity gate {}", directory.display()))?;
    if let Err(error) = FileExt::try_lock_shared(&file) {
        if error.kind() == std::io::ErrorKind::WouldBlock {
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None,
            ))
            .context("bridge integrity recovery is in progress");
        }
        return Err(error).context("locking bridge database readers");
    }
    // A Darwin fileport retains the locked open file description without
    // charging a descriptor slot to every live SQLite connection.
    #[cfg(target_os = "macos")]
    if let Some(port) = fileport::FilePort::new(&file) {
        return Ok(BridgeFileLock::FilePort { _port: port });
    }
    Ok(BridgeFileLock::Descriptor {
        _lock: super::HeldFlock(file),
    })
}

pub(crate) fn lock_exclusive(database: &Path) -> Result<BridgeFileLock> {
    let directory = database.parent().context("bridge database has no parent")?;
    let file = File::open(directory)
        .with_context(|| format!("opening bridge integrity gate {}", directory.display()))?;
    let started = std::time::Instant::now();
    loop {
        let result = FileExt::try_lock_exclusive(&file);
        match result {
            Ok(()) => {
                return Ok(BridgeFileLock::Descriptor {
                    _lock: super::HeldFlock(file),
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                ensure!(
                    started.elapsed() < LOCK_WAIT,
                    "bridge integrity gate is busy"
                );
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn backup_dir(keep: &Path) -> PathBuf {
    keep.join("backups")
}

fn backup_prefix() -> &'static str {
    "bridge-"
}

fn backup_name_key(name: &str) -> Option<(u128, u32)> {
    let stamp = name.strip_prefix(backup_prefix())?.strip_suffix(".db")?;
    let (timestamp, collision) = stamp.split_once('-').unwrap_or((stamp, "0"));
    if timestamp.len() != 20 || !timestamp.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let timestamp = timestamp.parse().ok()?;
    let collision = collision.parse().ok()?;
    Some((timestamp, collision))
}

fn backup_files(keep: &Path) -> Result<Vec<PathBuf>> {
    let dir = backup_dir(keep);
    let mut files = Vec::new();
    match fs::read_dir(&dir) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if backup_name_key(&name).is_some() {
                    let kind = entry.file_type()?;
                    if kind.is_file() && !kind.is_symlink() {
                        files.push(entry.path());
                    }
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(files),
        Err(error) => return Err(error.into()),
    }
    files.sort_by_key(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(backup_name_key)
            .unwrap_or_default()
    });
    Ok(files)
}

/// Verify the SQLite header and all database pages using SQLite itself.
pub(crate) fn verify_database(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("examining bridge database {}", path.display()))?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink(),
        "bridge database is not a regular file"
    );
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening bridge database {}", path.display()))?;
    let header = match super::store::read_database_header(&conn) {
        Ok(header) => header,
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
            bail!("bridge SQLite header is truncated")
        }
        Err(error) => return Err(error).context("reading bridge header through SQLite VFS"),
    };
    ensure!(
        header == *b"SQLite format 3\0",
        "bridge SQLite header is invalid"
    );
    let mut statement = conn.prepare("PRAGMA quick_check")?;
    let mut rows = statement.query([])?;
    let first = rows
        .next()?
        .context("bridge quick_check returned no result")?
        .get::<_, String>(0)?;
    ensure!(
        first == "ok" && rows.next()?.is_none(),
        "bridge quick_check failed: {first}"
    );
    let is_bridge: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'bridge_items')",
        [],
        |row| row.get(0),
    )?;
    ensure!(is_bridge, "bridge_items table is missing");
    Ok(())
}

fn is_permanent_corruption(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.to_string().contains("bridge quick_check failed")
            || cause.to_string().contains("bridge_items table is missing")
            || cause
                .to_string()
                .contains("bridge SQLite header is invalid")
            || cause
                .to_string()
                .contains("bridge SQLite header is truncated")
            || cause
                .downcast_ref::<rusqlite::Error>()
                .is_some_and(|sqlite_error| {
                    matches!(
                        sqlite_error,
                        rusqlite::Error::SqliteFailure(failure, _)
                            if matches!(
                                failure.code,
                                rusqlite::ErrorCode::DatabaseCorrupt
                                    | rusqlite::ErrorCode::NotADatabase
                            )
                    )
                })
    })
}

fn create_backup(database: &Path, keep: &Path) -> Result<PathBuf> {
    let dir = backup_dir(keep);
    crate::companion::private::ensure_dir(&dir, keep)?;
    let rotation_lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(dir.join(".rotation.lock"))?;
    rotation_lock.set_permissions(fs::Permissions::from_mode(0o600))?;
    rotation_lock.lock_exclusive()?;
    let epoch = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let mut final_path = dir.join(format!("{}{:020}.db", backup_prefix(), epoch));
    let mut collision = 0u32;
    while final_path.try_exists()? {
        collision += 1;
        final_path = dir.join(format!("{}{:020}-{collision}.db", backup_prefix(), epoch));
    }
    let staging = tempfile::Builder::new()
        .prefix(".bridge-backup-")
        .suffix(".db")
        .tempfile_in(&dir)?;
    staging
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    let source = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("opening {} for backup", database.display()))?;
    {
        let mut destination = Connection::open(staging.path())?;
        copy_online(&source, &mut destination, "backup")?;
        let mode: String =
            destination.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
        ensure!(mode == "delete", "bridge backup journal mode is {mode}");
    }
    staging.as_file().sync_all()?;
    drop(source);
    verify_database(staging.path())?;
    staging.persist(&final_path)?;
    File::open(&dir)?.sync_all()?;
    rotate_backups(keep)?;
    Ok(final_path)
}

fn copy_online(source: &Connection, destination: &mut Connection, operation: &str) -> Result<()> {
    let backup = Backup::new(source, destination)?;
    let mut last_remaining = i32::MAX;
    let mut last_progress = std::time::Instant::now();
    loop {
        match backup.step(256)? {
            StepResult::Done => return Ok(()),
            StepResult::Busy | StepResult::Locked => thread::sleep(Duration::from_millis(50)),
            StepResult::More => {}
            other => bail!("unexpected bridge {operation} status: {other:?}"),
        }
        let remaining = backup.progress().remaining;
        if remaining < last_remaining {
            last_remaining = remaining;
            last_progress = std::time::Instant::now();
        }
        ensure!(
            last_progress.elapsed() < Duration::from_secs(60),
            "bridge {operation} stalled"
        );
    }
}

fn rotate_backups(keep: &Path) -> Result<()> {
    let files = backup_files(keep)?;
    let excess = files.len().saturating_sub(BACKUP_COUNT);
    for path in files.into_iter().take(excess) {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Create a backup when an hour has passed since the last retained snapshot.
pub(crate) fn backup_if_due(keep: &Path, force: bool) -> Result<Option<PathBuf>> {
    let database = keep.join(DB_FILE);
    if !database.try_exists()? {
        ensure!(
            !force || !previous_database(keep)?,
            "forced bridge backup refused while recovery is incomplete"
        );
        return Ok(None);
    }
    let _gate = lock_shared(&database)?;
    ensure!(
        !keep.join("bridge-integrity-pending").try_exists()? && latest_quarantine(keep)?.is_none(),
        "bridge backup refused while recovery is incomplete"
    );
    let backups = backup_files(keep)?;
    let latest = backups.last();
    let due = latest
        .and_then(|path| path.metadata().ok())
        .and_then(|metadata| metadata.modified().ok())
        .is_none_or(|modified| modified.elapsed().unwrap_or_default() >= CHECK_INTERVAL);
    if !force && !due {
        return Ok(None);
    }
    verify_database(&database)?;
    create_backup(&database, keep).map(Some)
}

/// Return the newest backup that passes SQLite's full quick check.
pub(crate) fn newest_verified_backup(keep: &Path) -> Result<Option<PathBuf>> {
    for path in backup_files(keep)?.into_iter().rev() {
        match verify_database(&path) {
            Ok(()) => return Ok(Some(path)),
            Err(error) if is_permanent_corruption(&error) => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("checking backup {}", path.display()))
            }
        }
    }
    Ok(None)
}

fn move_family(database: &Path) -> Result<PathBuf> {
    let parent = database.parent().context("bridge database has no parent")?;
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let mut quarantine = parent.join(format!("bridge-corrupt-{stamp}"));
    let mut collision = 0u32;
    while quarantine.try_exists()? {
        collision += 1;
        quarantine = parent.join(format!("bridge-corrupt-{stamp}-{collision}"));
    }
    fs::create_dir(&quarantine)?;
    fs::set_permissions(&quarantine, fs::Permissions::from_mode(0o700))?;
    fs::write(quarantine.join("recovery-pending"), b"pending\n")?;
    File::open(quarantine.join("recovery-pending"))?.sync_all()?;
    File::open(&quarantine)?.sync_all()?;
    File::open(parent)?.sync_all()?;
    move_remaining_family(database, &quarantine)?;
    Ok(quarantine)
}

fn move_remaining_family(database: &Path, quarantine: &Path) -> Result<()> {
    let parent = database.parent().context("bridge database has no parent")?;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut source = database.as_os_str().to_os_string();
        source.push(suffix);
        let source = PathBuf::from(source);
        match fs::symlink_metadata(&source) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        let mut target = quarantine.join(format!("bridge.db{suffix}"));
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        let mut collision = 0u32;
        while target.try_exists()? {
            collision += 1;
            target = quarantine.join(format!("bridge.db{suffix}.preserved-{stamp}-{collision}"));
        }
        fs::rename(source, target)?;
        File::open(quarantine)?.sync_all()?;
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

fn write_recovery_marker(path: &Path, keep: &Path) -> Result<()> {
    let incident = fs::read_to_string(path)
        .ok()
        .and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok())
        .and_then(|value| value["incident"].as_str().map(str::to_owned))
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|stamp| stamp.as_millis().to_string())
                .unwrap_or_else(|_| "unknown".into())
        });
    let value = serde_json::json!({
        "kind": "bridge_integrity_recovery",
        "state": "pending",
        "incident": incident,
    });
    let serialized = serde_json::to_string(&value)?;
    crate::companion::private::write_atomic(path, &format!("{serialized}\n"), keep)?;
    Ok(())
}

/// Check the database on daemon startup, preserving the damaged family before restore.
pub(crate) fn repair_on_start(keep: &Path) -> Result<Option<PathBuf>> {
    let database = keep.join(DB_FILE);
    let blocker = keep.join("bridge-integrity-blocker.json");
    let recovery_marker = keep.join("bridge-integrity-pending");
    let mut pending_recovery =
        latest_quarantine(keep)?.is_some() || recovery_marker.try_exists()?;
    if !database.try_exists()? {
        if !previous_database(keep)? {
            return Ok(None);
        }
        crate::companion::private::ensure_dir(keep, keep)?;
        write_recovery_marker(&recovery_marker, keep)?;
        pending_recovery = true;
    }
    if pending_recovery {
        write_recovery_marker(&blocker, keep)?;
    }
    if database.try_exists()? && !pending_recovery {
        let verification = {
            let _gate = lock_shared(&database)?;
            verify_database(&database)
        };
        match verification {
            Ok(()) => {
                if blocker.try_exists()? {
                    deliver_recovery_notice(keep, &blocker)?;
                }
                return Ok(None);
            }
            Err(error) if is_permanent_corruption(&error) => {
                write_recovery_marker(&blocker, keep)?;
                write_recovery_marker(&recovery_marker, keep)?;
            }
            Err(error) => return Err(error).context("checking bridge database at startup"),
        }
    }
    let _gate = lock_exclusive(&database)?;
    let existing_quarantine = latest_quarantine(keep)?;
    pending_recovery = existing_quarantine.is_some() || recovery_marker.try_exists()?;
    if database.try_exists()? {
        match verify_database(&database) {
            Ok(()) if pending_recovery => {
                let restored = existing_quarantine.is_some();
                if let Some(quarantine) = existing_quarantine {
                    let quarantine_marker = quarantine.join("recovery-pending");
                    if quarantine_marker.try_exists()? {
                        fs::remove_file(quarantine_marker)?;
                        File::open(&quarantine)?.sync_all()?;
                    }
                }
                if recovery_marker.try_exists()? {
                    fs::remove_file(&recovery_marker)?;
                }
                super::store::clear_bridge_failures(&database)?;
                drop(_gate);
                if restored {
                    deliver_recovery_notice(keep, &blocker)?;
                } else if blocker.try_exists()? {
                    fs::remove_file(blocker)?;
                }
                return Ok(None);
            }
            Ok(()) => return Ok(None),
            Err(error) if is_permanent_corruption(&error) => {}
            Err(error) => return Err(error).context("checking bridge database before recovery"),
        }
    }
    write_recovery_marker(&blocker, keep)?;
    write_recovery_marker(&recovery_marker, keep)?;
    let _legacy_reservation = legacy::reserve_family(&database)?;
    let quarantine = if let Some(quarantine) = existing_quarantine {
        move_remaining_family(&database, &quarantine)?;
        quarantine
    } else {
        move_family(&database)?
    };
    let backup = restore_source::newest(keep)?.with_context(|| {
        format!(
            "bridge is corrupt, no good backup exists, and the database family is preserved in {}",
            quarantine.display()
        )
    })?;
    let restore = (|| -> Result<()> {
        let staging = tempfile::NamedTempFile::new_in(keep)?;
        staging
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        let source = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        {
            let mut destination = Connection::open(staging.path())?;
            copy_online(&source, &mut destination, "restore")?;
        }
        drop(source);
        staging.as_file().sync_all()?;
        verify_database(staging.path())?;
        staging.persist(&database)?;
        File::open(keep)?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = restore {
        bail!(
            "bridge restore failed; original preserved in {}: {error:#}",
            quarantine.display()
        );
    }
    super::store::clear_bridge_failures(&database)?;
    let pending_marker = quarantine.join("recovery-pending");
    if pending_marker.try_exists()? {
        fs::remove_file(&pending_marker)?;
        File::open(&quarantine)?.sync_all()?;
    }
    if recovery_marker.try_exists()? {
        fs::remove_file(&recovery_marker)?;
        File::open(keep)?.sync_all()?;
    }
    drop(_gate);
    deliver_recovery_notice(keep, &blocker)?;
    Ok(Some(quarantine))
}

/// A missing main file beside old WAL state or snapshots is a recovery case.
/// Only a genuinely new bridge can create an empty database.
pub(crate) fn previous_database(keep: &Path) -> Result<bool> {
    for name in [
        "bridge.db-wal",
        "bridge.db-shm",
        "bridge.db-journal",
        "bridge-integrity-pending",
    ] {
        if keep.join(name).try_exists()? {
            return Ok(true);
        }
    }
    Ok(latest_quarantine(keep)?.is_some()
        || !backup_files(keep)?.is_empty()
        || restore_source::newest(keep)?.is_some())
}

fn latest_quarantine(keep: &Path) -> Result<Option<PathBuf>> {
    let mut folders = Vec::new();
    match fs::read_dir(keep) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                let marker = entry.path().join("recovery-pending");
                if entry.file_type()?.is_dir()
                    && entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("bridge-corrupt-")
                    && fs::symlink_metadata(marker).is_ok_and(|meta| meta.is_file())
                {
                    folders.push(entry.path());
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    folders.sort();
    Ok(folders.pop())
}

fn deliver_recovery_notice(keep: &Path, blocker: &Path) -> Result<()> {
    match post_recovery_blockers(keep) {
        Ok(true) => fs::remove_file(blocker)?,
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "bridge recovery blocker remains pending"),
    }
    Ok(())
}

pub(crate) fn retry_recovery_notice(keep: &Path) -> Result<()> {
    let blocker = keep.join("bridge-integrity-blocker.json");
    if blocker.try_exists()? && !keep.join("bridge-integrity-pending").try_exists()? {
        deliver_recovery_notice(keep, &blocker)?;
    }
    Ok(())
}

fn post_recovery_blockers(keep: &Path) -> Result<bool> {
    let database = keep.join(DB_FILE);
    let gate = lock_shared(&database)?;
    let connection = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let has_sessions: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'bridge_sessions')",
        [],
        |row| row.get(0),
    )?;
    if !has_sessions {
        return Ok(false);
    }
    let rooms = {
        let has_worktree: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('bridge_items') WHERE name='origin_worktree')",
            [], |r| r.get(0),
        )?;
        let query = if has_worktree {
            "SELECT room, max(worktree) FROM (
                 SELECT room, worktree FROM bridge_sessions
                 UNION ALL SELECT room, origin_worktree FROM bridge_items
             ) WHERE room != '' AND worktree != '' GROUP BY room"
        } else {
            "SELECT room, max(worktree) FROM bridge_sessions WHERE room != '' GROUP BY room"
        };
        let mut statement = connection.prepare(query)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    if rooms.is_empty() {
        return Ok(false);
    }
    drop(connection);
    drop(gate);
    let store = BridgeStore::open(&database)?;
    let incident = fs::read_to_string(keep.join("bridge-integrity-blocker.json"))
        .ok()
        .and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok())
        .and_then(|value| value["incident"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into());
    for (room, worktree) in rooms {
        store.publish(
            PublishRequest {
                room,
                origin: Origin {
                    provider: Provider::Codex,
                    session: "csr-daemon".into(),
                    worktree,
                },
                kind: ItemKind::Blocker,
                summary: "Bridge database was restored from a verified backup after an integrity check failed.".into(),
                data: serde_json::json!({"source":"csr-daemon","kind":"bridge_integrity_recovery"}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: format!("bridge-integrity-recovery:{incident}"),
                caused_by: None,
                observed_at: super::store::now_secs(),
                ttl_secs: None,
            },
            Some(keep),
        )?;
    }
    Ok(true)
}

#[cfg(test)]
#[path = "integrity_tests.rs"]
mod tests;
