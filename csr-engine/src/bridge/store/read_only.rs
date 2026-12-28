#[cfg(not(unix))]
use std::io::Read;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use rusqlite::{ffi, Connection, OpenFlags, OptionalExtension};

use super::{BridgeStore, DEFAULT_BUSY, HOOK_BUSY};

pub(super) struct OwnedConn {
    pub(super) conn: Connection,
    _snapshot: Option<tempfile::NamedTempFile>,
    _gate: Option<super::super::integrity::BridgeFileLock>,
}

impl OwnedConn {
    pub(super) fn live(
        conn: Connection,
        gate: Option<super::super::integrity::BridgeFileLock>,
    ) -> Self {
        // The panel reads a whole room for each picture. SQLite's scratch sorts
        // stay in memory: on disk they wrote 21 MB a picture in a busy room. A
        // refusal costs only that, so it is no reason not to open.
        let _ = conn.execute_batch("PRAGMA temp_store=MEMORY");
        Self {
            conn,
            _snapshot: None,
            _gate: gate,
        }
    }
}

const REQUIRED_TABLES: &[&str] = &[
    "bridge_sessions",
    "bridge_items",
    "bridge_inbox",
    "bridge_turn_guards",
    "bridge_turns",
    "bridge_presence",
];

impl BridgeStore {
    /// Open an existing `bridge.db` strictly read-only with the normal 500 ms busy wait.
    ///
    /// Performs no directory creation, no chmod, no WAL pragma, no DDL, and no migrations.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        Self::open_read_only_with_busy(path, DEFAULT_BUSY)
    }

    /// Open an existing `bridge.db` strictly read-only with the 10 ms hook busy wait.
    pub fn open_read_only_for_hook(path: &Path) -> Result<Self> {
        Self::open_read_only_with_busy(path, HOOK_BUSY)
    }

    /// Open an existing `bridge.db` strictly read-only with an explicit busy timeout.
    pub fn open_read_only_with_busy(path: &Path, busy: Duration) -> Result<Self> {
        let result = (|| {
            let resolved = resolve_no_symlink(path)?;
            let gate = super::super::integrity::lock_shared(&resolved)?;
            let owned = open_conn_read_only(&resolved, busy, gate)?;
            verify_read_only_schema(&owned.conn, &resolved)?;
            Ok(Self {
                path: resolved,
                busy,
                read_only: true,
                conn: Mutex::new(Some(owned)),
            })
        })();
        super::connection_health::record_open_error(path, &result);
        result
    }

    pub(crate) fn is_read_only(&self) -> bool {
        self.with_conn(|c| Ok(c.is_readonly("main").unwrap_or(false)))
            .unwrap_or(false)
    }
}

fn open_conn_read_only(
    path: &Path,
    busy: Duration,
    gate: super::super::integrity::BridgeFileLock,
) -> Result<OwnedConn> {
    let resolved = resolve_no_symlink(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&resolved, flags)
        .with_context(|| format!("opening {} read-only", path.display()))?;
    conn.busy_timeout(busy)?;
    match probe_readable(&conn) {
        Ok(()) => Ok(OwnedConn::live(conn, Some(gate))),
        Err(err) if is_readonly_wal_open_error(&err) => {
            if !wal_is_absent_or_empty(&resolved) {
                return Err(err).with_context(|| {
                    format!(
                        "opening {} read-only: uncheckpointed WAL requires a writable directory",
                        path.display()
                    )
                });
            }
            open_private_temp_snapshot(&resolved, conn, flags, busy, err, gate)
        }
        Err(err) => Err(err).with_context(|| format!("probing {} read-only", path.display())),
    }
}

fn resolve_no_symlink(path: &Path) -> Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("bridge.db path has no parent folder")?;
    let name = path
        .file_name()
        .context("bridge.db path has no file name")?;
    // Canonicalize the parent so macOS's /var alias does not trip SQLITE_OPEN_NOFOLLOW.
    let canonical_parent = parent
        .canonicalize()
        .with_context(|| format!("opening {} read-only", path.display()))?;
    let resolved = canonical_parent.join(name);
    let meta = std::fs::symlink_metadata(&resolved)
        .with_context(|| format!("opening {} read-only", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        bail!(
            "refusing non-regular or symlinked bridge database {}",
            path.display()
        );
    }
    Ok(resolved)
}

const COPY_CHUNK_BYTES: usize = 8192;
const SNAPSHOT_MAX_TRIES: usize = 3;
const SQLITE_CHANGE_COUNTER_OFFSET: u64 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
struct SourceStamp {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    #[cfg(unix)]
    mtime_secs: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
    change_counter: Option<[u8; 4]>,
}

fn sqlite_file_pointer(conn: &Connection) -> std::io::Result<std::ptr::NonNull<ffi::sqlite3_file>> {
    // SQLite writes the file pointer into this slot. It starts zeroed, so a
    // failed call leaves an empty pointer that `NonNull::new` refuses.
    let mut slot = std::mem::MaybeUninit::<*mut ffi::sqlite3_file>::zeroed();
    // SAFETY: the connection is live and the output is a pointer-sized slot for
    // SQLITE_FCNTL_FILE_POINTER, whose lifetime is bounded by this connection.
    let result = unsafe {
        ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_FILE_POINTER,
            slot.as_mut_ptr().cast(),
        )
    };
    // SAFETY: the slot holds either the zeroed value or the pointer SQLite wrote.
    let file = unsafe { slot.assume_init() };
    match std::ptr::NonNull::new(file) {
        Some(file) if result == ffi::SQLITE_OK => Ok(file),
        _ => Err(std::io::Error::other(format!(
            "SQLite file control failed: {result}"
        ))),
    }
}

fn sqlite_file_read(conn: &Connection, buffer: &mut [u8], offset: u64) -> std::io::Result<()> {
    let file = sqlite_file_pointer(conn)?.as_ptr();
    // SAFETY: SQLite owns this file object until `conn` closes. xRead receives
    // a valid writable buffer and an offset within the known database length.
    let result = unsafe {
        let methods = (*file).pMethods;
        if methods.is_null() {
            return Err(std::io::Error::other("SQLite VFS file has no I/O methods"));
        }
        let read = (*methods)
            .xRead
            .ok_or_else(|| std::io::Error::other("SQLite VFS has no xRead method"))?;
        read(
            file,
            buffer.as_mut_ptr().cast(),
            buffer.len() as std::ffi::c_int,
            offset as ffi::sqlite3_int64,
        )
    };
    if result == ffi::SQLITE_OK {
        Ok(())
    } else if result == ffi::SQLITE_IOERR_SHORT_READ {
        Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "SQLite VFS returned a short database read",
        ))
    } else {
        Err(std::io::Error::other(format!(
            "SQLite VFS xRead failed: {result}"
        )))
    }
}

pub(crate) fn read_database_header(conn: &Connection) -> std::io::Result<[u8; 16]> {
    let mut header = [0u8; 16];
    sqlite_file_read(conn, &mut header, 0)?;
    Ok(header)
}

fn sqlite_file_has_moved(conn: &Connection) -> std::io::Result<bool> {
    let mut moved: std::ffi::c_int = 0;
    // SAFETY: the connection is live and HAS_MOVED expects an int output slot.
    let result = unsafe {
        ffi::sqlite3_file_control(
            conn.handle(),
            c"main".as_ptr(),
            ffi::SQLITE_FCNTL_HAS_MOVED,
            (&mut moved as *mut std::ffi::c_int).cast(),
        )
    };
    if result == ffi::SQLITE_OK {
        Ok(moved != 0)
    } else {
        Err(std::io::Error::other(format!(
            "SQLite moved-file check failed: {result}"
        )))
    }
}

fn read_change_counter(conn: &Connection, len: u64) -> std::io::Result<Option<[u8; 4]>> {
    if len < SQLITE_CHANGE_COUNTER_OFFSET + 4 {
        return Ok(None);
    }
    let mut buf = [0u8; 4];
    sqlite_file_read(conn, &mut buf, SQLITE_CHANGE_COUNTER_OFFSET)?;
    Ok(Some(buf))
}

fn read_snapshot_change_counter(
    file: &std::fs::File,
    len: u64,
) -> std::io::Result<Option<[u8; 4]>> {
    if len < SQLITE_CHANGE_COUNTER_OFFSET + 4 {
        return Ok(None);
    }
    let mut buf = [0u8; 4];
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(&mut buf, SQLITE_CHANGE_COUNTER_OFFSET)?;
    }
    #[cfg(not(unix))]
    {
        use std::io::Seek;
        let mut handle = file;
        let saved = handle.stream_position()?;
        handle.seek(std::io::SeekFrom::Start(SQLITE_CHANGE_COUNTER_OFFSET))?;
        let result = handle.read_exact(&mut buf);
        let _ = handle.seek(std::io::SeekFrom::Start(saved));
        result?;
    }
    Ok(Some(buf))
}

fn capture_source_stamp(path: &Path, conn: &Connection) -> std::io::Result<SourceStamp> {
    if sqlite_file_has_moved(conn)? {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bridge.db replaced during snapshot",
        ));
    }
    let path_meta = std::fs::symlink_metadata(path)?;
    if path_meta.file_type().is_symlink() || !path_meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bridge.db is not a regular file",
        ));
    }
    let len = path_meta.len();
    #[cfg(unix)]
    let (dev, ino, mtime_secs, mtime_nsec) = {
        use std::os::unix::fs::MetadataExt;
        (
            path_meta.dev(),
            path_meta.ino(),
            path_meta.mtime(),
            path_meta.mtime_nsec(),
        )
    };
    let change_counter = read_change_counter(conn, len)?;
    Ok(SourceStamp {
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
        len,
        #[cfg(unix)]
        mtime_secs,
        #[cfg(unix)]
        mtime_nsec,
        #[cfg(not(unix))]
        modified: path_meta.modified().ok(),
        change_counter,
    })
}

fn try_open_live_ro(
    path: &Path,
    flags: OpenFlags,
    busy: Duration,
    _gate: &super::super::integrity::BridgeFileLock,
) -> std::result::Result<OwnedConn, rusqlite::Error> {
    let retry_conn = Connection::open_with_flags(path, flags)?;
    retry_conn.busy_timeout(busy)?;
    probe_readable(&retry_conn)?;
    Ok(OwnedConn::live(retry_conn, None))
}

#[cfg(test)]
type SnapshotCopyHook = std::cell::RefCell<Option<Box<dyn FnMut(usize)>>>;

#[cfg(test)]
thread_local! {
    static SNAPSHOT_COPY_HOOK: SnapshotCopyHook = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
struct SnapshotHookGuard;

#[cfg(test)]
impl SnapshotHookGuard {
    fn install<F: FnMut(usize) + 'static>(hook: F) -> Self {
        SNAPSHOT_COPY_HOOK.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(hook));
        });
        Self
    }
}

#[cfg(test)]
impl Drop for SnapshotHookGuard {
    fn drop(&mut self) {
        SNAPSHOT_COPY_HOOK.with(|slot| {
            *slot.borrow_mut() = None;
        });
    }
}

fn fire_snapshot_hook(chunk_index: usize) {
    #[cfg(test)]
    SNAPSHOT_COPY_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(chunk_index);
        }
    });
    #[cfg(not(test))]
    let _ = chunk_index;
}

fn copy_chunked(
    src: &Connection,
    dst: &mut std::fs::File,
    source_len: u64,
) -> std::io::Result<u64> {
    let mut buf = [0u8; COPY_CHUNK_BYTES];
    let mut total = 0u64;
    let mut chunk_index = 0usize;
    while total < source_len {
        let n = usize::try_from((source_len - total).min(buf.len() as u64)).unwrap_or(buf.len());
        sqlite_file_read(src, &mut buf[..n], total)?;
        dst.write_all(&buf[..n])?;
        total += n as u64;
        fire_snapshot_hook(chunk_index);
        chunk_index += 1;
    }
    Ok(total)
}

fn open_private_temp_snapshot(
    path: &Path,
    source: Connection,
    flags: OpenFlags,
    busy: Duration,
    initial_err: rusqlite::Error,
    gate: super::super::integrity::BridgeFileLock,
) -> Result<OwnedConn> {
    for _attempt in 0..SNAPSHOT_MAX_TRIES {
        if !wal_is_absent_or_empty(path) {
            if sidecar_path(path, "-shm").exists() {
                match try_open_live_ro(path, flags, busy, &gate) {
                    Ok(mut conn) => {
                        conn._gate = Some(gate);
                        return Ok(conn);
                    }
                    Err(err)
                        if is_readonly_wal_open_error(&err) && wal_is_absent_or_empty(path) => {}
                    Err(err) => {
                        return Err(err).with_context(|| {
                            format!("retrying {} read-only after WAL appeared", path.display())
                        });
                    }
                }
            } else {
                return Err(initial_err).with_context(|| {
                    format!(
                        "opening {} read-only: uncheckpointed WAL requires a writable directory",
                        path.display()
                    )
                });
            }
        }

        let mut tmp = tempfile::Builder::new()
            .prefix("csr-bridge-ro-")
            .suffix(".db")
            .tempfile()
            .context("creating private temp snapshot")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o600))?;
        }
        let before = capture_source_stamp(path, &source)
            .with_context(|| format!("reading source stamp for {}", path.display()))?;
        let copied = match copy_chunked(&source, tmp.as_file_mut(), before.len) {
            Ok(copied) => copied,
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => {
                drop(tmp);
                continue;
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("copying {} to private temp snapshot", path.display())
                });
            }
        };
        tmp.as_file_mut().flush()?;

        if !wal_is_absent_or_empty(path) {
            drop(tmp);
            if sidecar_path(path, "-shm").exists() {
                if let Ok(mut conn) = try_open_live_ro(path, flags, busy, &gate) {
                    conn._gate = Some(gate);
                    return Ok(conn);
                }
            }
            continue;
        }

        let consistent = capture_source_stamp(path, &source)
            .ok()
            .zip(read_snapshot_change_counter(tmp.as_file(), copied).ok())
            .is_some_and(|(after, tmp_counter)| {
                copied == before.len && after == before && tmp_counter == before.change_counter
            });
        if !consistent {
            drop(tmp);
            continue;
        }

        let uri = sqlite_immutable_uri(tmp.path())?;
        let ro_conn = Connection::open_with_flags(&uri, flags).with_context(|| {
            format!(
                "opening private snapshot {} read-only (immutable)",
                tmp.path().display()
            )
        })?;
        ro_conn.busy_timeout(busy)?;
        probe_readable(&ro_conn)
            .with_context(|| format!("probing private snapshot {}", tmp.path().display()))?;
        let mut owned = OwnedConn::live(ro_conn, Some(gate));
        owned._snapshot = Some(tmp);
        return Ok(owned);
    }

    Err(initial_err).with_context(|| {
        format!(
            "opening {} read-only: database changed during private snapshot after {SNAPSHOT_MAX_TRIES} attempts",
            path.display()
        )
    })
}

fn probe_readable(conn: &Connection) -> rusqlite::Result<()> {
    conn.query_row("SELECT 1 FROM sqlite_schema LIMIT 1", [], |_| Ok(()))
        .optional()
        .map(|_| ())
}

fn is_readonly_wal_open_error(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(f, _)
            if matches!(
                f.code,
                rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen
            )
    )
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn wal_is_absent_or_empty(path: &Path) -> bool {
    if sidecar_path(path, "-shm").exists() {
        return false;
    }
    match std::fs::metadata(sidecar_path(path, "-wal")) {
        Ok(m) => m.len() == 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn sqlite_immutable_uri(path: &Path) -> Result<String> {
    let canonical = path
        .canonicalize()
        .with_context(|| format!("canonicalizing {}", path.display()))?;
    let raw = canonical
        .to_str()
        .with_context(|| format!("non-UTF-8 path {}", canonical.display()))?;
    let mut encoded = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            _ => encoded.push(ch),
        }
    }
    Ok(format!("file:{encoded}?mode=ro&immutable=1"))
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

pub(super) fn count_pending(
    conn: &Connection,
    now: f64,
    dead: &[String],
    persisted: bool,
) -> Result<i64> {
    if persisted || dead.is_empty() {
        return Ok(conn.query_row(
            "SELECT COUNT(*) FROM bridge_inbox b
             JOIN bridge_items i ON i.id = b.item_id
             JOIN bridge_sessions s ON s.session = b.recipient AND s.room = i.room
             WHERE s.left_at IS NULL AND i.expires_at > ?1 AND i.observed_at > ?2
               AND b.state IN ('pending', 'pushed')",
            rusqlite::params![now, now - super::PUSH_WINDOW_SECS],
            |r| r.get(0),
        )?);
    }
    let dead_set: std::collections::HashSet<&str> = dead.iter().map(String::as_str).collect();
    let mut stmt = conn.prepare(
        "SELECT b.recipient, b.state, i.origin_session, i.kind
         FROM bridge_inbox b
         JOIN bridge_items i ON i.id = b.item_id
         JOIN bridge_sessions s ON s.session = b.recipient AND s.room = i.room
         WHERE s.left_at IS NULL AND i.expires_at > ?1 AND i.observed_at > ?2
           AND b.state IN ('pending', 'pushed')",
    )?;
    let rows = stmt.query_map(rusqlite::params![now, now - super::PUSH_WINDOW_SECS], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })?;
    let mut count = 0i64;
    for row in rows {
        let (recipient, state, origin_session, kind) = row?;
        if dead_set.contains(recipient.as_str())
            || (state == "pending"
                && kind == "context_state"
                && dead_set.contains(origin_session.as_str()))
        {
            continue;
        }
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;
    use crate::bridge::item::{room_id, ItemKind, Origin, Provider, Trust};
    use crate::bridge::store::{default_path, explicit_join, now_secs, PublishRequest};

    #[cfg(unix)]
    struct RestorePerms(Vec<(PathBuf, u32)>);

    #[cfg(unix)]
    impl Drop for RestorePerms {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            for (path, mode) in &self.0 {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode));
            }
        }
    }

    #[cfg(unix)]
    fn is_root() -> bool {
        unsafe { libc::geteuid() == 0 }
    }

    #[cfg(unix)]
    fn chmod_readonly_bundle(keep: &Path, db_path: &Path) -> RestorePerms {
        use std::os::unix::fs::PermissionsExt;
        let mut restore = vec![(keep.to_path_buf(), 0o700)];
        let mut targets = vec![db_path.to_path_buf()];
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = db_path.as_os_str().to_os_string();
            sidecar.push(suffix);
            let sidecar_path = PathBuf::from(sidecar);
            if sidecar_path.exists() {
                targets.push(sidecar_path);
            }
        }
        for file in &targets {
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o400)).unwrap();
            restore.push((file.clone(), 0o600));
        }
        std::fs::set_permissions(keep, std::fs::Permissions::from_mode(0o500)).unwrap();
        RestorePerms(restore)
    }

    fn populate_sample_db(db_path: &Path, room: &str, now: f64) -> BridgeStore {
        let store = BridgeStore::open(db_path).unwrap();
        explicit_join(
            &store,
            room,
            &Origin {
                provider: Provider::Claude,
                session: "active-session".into(),
                worktree: "/repo".into(),
            },
            None,
            now,
        )
        .unwrap();
        explicit_join(
            &store,
            room,
            &Origin {
                provider: Provider::Codex,
                session: "dead-session".into(),
                worktree: "/repo".into(),
            },
            Some((999_999, 1)),
            now,
        )
        .unwrap();
        store
            .publish(
                PublishRequest {
                    room: room.to_string(),
                    origin: Origin {
                        provider: Provider::Claude,
                        session: "active-session".into(),
                        worktree: "/repo".into(),
                    },
                    kind: ItemKind::Decision,
                    summary: "Read-only test decision".into(),
                    data: json!({}),
                    to: None,
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: "evt-ro-1".into(),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
        store
    }

    #[test]
    fn scratch_sorts_of_every_connection_stay_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let path = default_path(&dir.path().join("keep"));
        let writer = populate_sample_db(&path, &room_id("/repo"), now_secs());
        let kind = |store: &BridgeStore| {
            store
                .with_conn(|c| Ok(c.query_row("PRAGMA temp_store", [], |r| r.get::<_, i64>(0))?))
                .unwrap()
        };
        assert_eq!(kind(&writer), 2, "the writing connection");
        let reader = BridgeStore::open_read_only(&path).unwrap();
        assert_eq!(kind(&reader), 2, "the reading connection");
        let hook = BridgeStore::open_read_only_for_hook(&path).unwrap();
        assert_eq!(kind(&hook), 2, "the hook's connection");
    }

    #[cfg(unix)]
    #[test]
    fn open_read_only_populated_db_chmod_0500_0400_runs_status_and_team_queries() {
        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();

        let writer = populate_sample_db(&db_path, &room, now);
        drop(writer);

        let _restore = chmod_readonly_bundle(&keep, &db_path);

        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        let (sessions, items, _pending) = ro.summary_stats(now).unwrap();
        assert_eq!(sessions, 1);
        assert_eq!(items, 1);
        assert_eq!(ro.total_stop_blocks(None).unwrap(), 0);
        let snap = ro.room_snapshot(&room, None, 0, now).unwrap();
        assert_eq!(snap.peers.len(), 1);
        assert_eq!(snap.peers[0].session, "active-session");

        let members = crate::bridge::team::roster(
            &keep,
            &ro,
            &room,
            crate::bridge::team::Viewer::default(),
            now,
        )
        .unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].session, "active-session");
    }

    #[cfg(unix)]
    #[test]
    fn open_read_only_wal_with_unwritable_shm() {
        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();

        let writer = populate_sample_db(&db_path, &room, now);
        let mut shm = db_path.as_os_str().to_os_string();
        shm.push("-shm");
        assert!(
            PathBuf::from(shm).exists(),
            "expected -shm sidecar while writer is open"
        );

        let restore = chmod_readonly_bundle(&keep, &db_path);
        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        let (sessions, items, _pending) = ro.summary_stats(now).unwrap();
        assert_eq!(sessions, 1);
        assert_eq!(items, 1);
        let snap = ro.room_snapshot(&room, None, 0, now).unwrap();
        assert_eq!(snap.peers.len(), 1);

        drop(ro);
        drop(restore);
        drop(writer);
    }

    #[test]
    fn open_read_only_missing_file_errors_without_creating() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing/bridge.db");
        let err = BridgeStore::open_read_only(&missing)
            .err()
            .expect("missing file should fail");
        assert!(
            !missing.exists(),
            "open_read_only must not create missing db: {err:#}"
        );
    }

    #[test]
    fn open_read_only_older_schema_returns_clear_error() {
        let dir = tempfile::tempdir().unwrap();

        let missing_tables = dir.path().join("old-tables.db");
        {
            let conn = Connection::open(&missing_tables).unwrap();
            conn.execute_batch("CREATE TABLE bridge_sessions (session TEXT PRIMARY KEY);")
                .unwrap();
        }
        let err = BridgeStore::open_read_only(&missing_tables)
            .err()
            .expect("missing tables should fail");
        let msg = format!("{err:#}");
        assert!(msg.contains("older schema"), "unexpected error: {msg}");
        assert!(msg.contains("bridge_items"), "unexpected error: {msg}");

        let missing_col = dir.path().join("old-cols.db");
        {
            let conn = Connection::open(&missing_col).unwrap();
            conn.execute_batch(
                "CREATE TABLE bridge_sessions (session TEXT PRIMARY KEY);
                 CREATE TABLE bridge_items (id TEXT PRIMARY KEY);
                 CREATE TABLE bridge_inbox (item_id TEXT);
                 CREATE TABLE bridge_turn_guards (session TEXT PRIMARY KEY);
                 CREATE TABLE bridge_turns (session TEXT);
                 CREATE TABLE bridge_presence (session TEXT PRIMARY KEY);",
            )
            .unwrap();
        }
        let err = BridgeStore::open_read_only(&missing_col)
            .err()
            .expect("missing origin_worktree column should fail");
        let msg = format!("{err:#}");
        assert!(msg.contains("older schema"), "unexpected error: {msg}");
        assert!(msg.contains("origin_worktree"), "unexpected error: {msg}");
    }

    #[cfg(unix)]
    #[test]
    fn open_read_only_clean_closed_uses_private_temp_snapshot_not_live_file() {
        use std::os::unix::fs::PermissionsExt;

        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();

        let writer = populate_sample_db(&db_path, &room, now);
        drop(writer);

        let restore = chmod_readonly_bundle(&keep, &db_path);
        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        let opened = ro
            .with_conn(|c| Ok(c.path().map(PathBuf::from)))
            .unwrap()
            .expect("opened db path");
        assert_ne!(
            opened,
            db_path.canonicalize().unwrap(),
            "must never open live bridge.db immutable"
        );
        assert!(opened.exists(), "temp snapshot should exist while open");
        assert_eq!(
            std::fs::metadata(&opened).unwrap().permissions().mode() & 0o777,
            0o600
        );

        drop(restore);
        let concurrent_writer = BridgeStore::open(&db_path).unwrap();
        concurrent_writer
            .publish(
                PublishRequest {
                    room: room.to_string(),
                    origin: Origin {
                        provider: Provider::Claude,
                        session: "active-session".into(),
                        worktree: "/repo".into(),
                    },
                    kind: ItemKind::Decision,
                    summary: "Concurrent second decision".into(),
                    data: json!({}),
                    to: None,
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: "evt-ro-2".into(),
                    caused_by: None,
                    observed_at: now + 1.0,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
        assert_eq!(ro.summary_stats(now).unwrap().1, 1);

        drop(ro);
        assert!(
            !opened.exists(),
            "temp snapshot should be deleted when store drops"
        );
    }

    const V1013_SCHEMA_SQL: &str = "
        CREATE TABLE IF NOT EXISTS bridge_sessions (
            session TEXT PRIMARY KEY,
            provider TEXT NOT NULL,
            room TEXT NOT NULL,
            worktree TEXT NOT NULL,
            agent_pid INTEGER,
            agent_started_at INTEGER,
            last_seen REAL NOT NULL,
            muted_until REAL,
            left_at REAL,
            reaped INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS bridge_session_models (session TEXT PRIMARY KEY, model TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS bridge_maintenance (name TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS bridge_items (
            seq INTEGER PRIMARY KEY AUTOINCREMENT,
            id TEXT NOT NULL UNIQUE,
            room TEXT NOT NULL,
            origin_session TEXT NOT NULL,
            origin_provider TEXT NOT NULL,
            kind TEXT NOT NULL,
            summary TEXT NOT NULL,
            data TEXT NOT NULL,
            to_session TEXT,
            trust TEXT NOT NULL,
            chain TEXT NOT NULL,
            caused_by TEXT,
            body_kind TEXT,
            body_bytes INTEGER,
            observed_at REAL NOT NULL,
            expires_at REAL NOT NULL,
            origin_worktree TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS bridge_bodies (
            item_id TEXT PRIMARY KEY,
            text TEXT NOT NULL,
            bytes INTEGER NOT NULL,
            created_at REAL NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bridge_inbox (
            recipient TEXT NOT NULL,
            item_id TEXT NOT NULL,
            state TEXT NOT NULL,
            pushed_at REAL,
            acked_at REAL,
            PRIMARY KEY (recipient, item_id)
        );
        CREATE TABLE IF NOT EXISTS bridge_offsets (
            path TEXT PRIMARY KEY,
            inode INTEGER NOT NULL,
            offset INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS bridge_session_files (
            session TEXT NOT NULL,
            path TEXT NOT NULL,
            edited_at REAL NOT NULL,
            PRIMARY KEY (session, path)
        );
        CREATE TABLE IF NOT EXISTS bridge_subscriptions (
            subscriber_session TEXT NOT NULL,
            source_session TEXT NOT NULL,
            kinds TEXT NOT NULL,
            since_seq INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (subscriber_session, source_session)
        );
        CREATE TABLE IF NOT EXISTS bridge_turn_guards (
            session TEXT NOT NULL,
            turn_key TEXT NOT NULL,
            mid_turn_count INTEGER NOT NULL DEFAULT 0,
            stop_blocks INTEGER NOT NULL DEFAULT 0,
            updated_at REAL NOT NULL,
            PRIMARY KEY (session, turn_key)
        );
        CREATE INDEX IF NOT EXISTS idx_bridge_sessions_room ON bridge_sessions(room);
        CREATE INDEX IF NOT EXISTS idx_bridge_sessions_pid ON bridge_sessions(agent_pid);
        CREATE INDEX IF NOT EXISTS idx_bridge_items_room_seq ON bridge_items(room, seq DESC);
        CREATE INDEX IF NOT EXISTS idx_bridge_items_room_time ON bridge_items(room, observed_at);
        CREATE INDEX IF NOT EXISTS idx_bridge_items_parent ON bridge_items(room, caused_by);
        CREATE INDEX IF NOT EXISTS idx_bridge_items_expires ON bridge_items(expires_at);
        CREATE INDEX IF NOT EXISTS idx_bridge_inbox_recipient_state ON bridge_inbox(recipient, state);
        CREATE INDEX IF NOT EXISTS idx_bridge_inbox_item ON bridge_inbox(item_id);
        CREATE INDEX IF NOT EXISTS idx_bridge_subscriptions_source ON bridge_subscriptions(source_session);

        CREATE TABLE IF NOT EXISTS bridge_turns (
            id INTEGER PRIMARY KEY,
            room TEXT NOT NULL,
            session TEXT NOT NULL,
            key TEXT NOT NULL,
            provider TEXT NOT NULL,
            prompt TEXT,
            started_at REAL,
            ended_at REAL,
            running_tool TEXT,
            updated_at REAL NOT NULL,
            revision INTEGER NOT NULL DEFAULT 1,
            UNIQUE(room, session, key)
        );
        CREATE INDEX IF NOT EXISTS idx_bridge_turns_room ON bridge_turns(room, updated_at DESC);
        CREATE TABLE IF NOT EXISTS bridge_turn_items (
            item_id TEXT PRIMARY KEY REFERENCES bridge_items(id) ON DELETE CASCADE,
            turn_id INTEGER NOT NULL REFERENCES bridge_turns(id) ON DELETE CASCADE
        );
        CREATE INDEX IF NOT EXISTS idx_bridge_turn_items_turn ON bridge_turn_items(turn_id);

        CREATE TABLE IF NOT EXISTS bridge_turn_tool_calls (
            id INTEGER PRIMARY KEY,
            turn_id INTEGER NOT NULL REFERENCES bridge_turns(id) ON DELETE CASCADE,
            call_id TEXT NOT NULL,
            name TEXT NOT NULL,
            started_at REAL NOT NULL,
            finished INTEGER NOT NULL DEFAULT 0,
            UNIQUE(turn_id, call_id)
        );

        CREATE TABLE IF NOT EXISTS bridge_agents (
            parent_session TEXT NOT NULL,
            agent_id TEXT NOT NULL,
            provider TEXT NOT NULL,
            room TEXT NOT NULL,
            parent_agent TEXT,
            depth INTEGER NOT NULL DEFAULT 1,
            agent_type TEXT,
            description TEXT,
            model TEXT,
            shape TEXT,
            record_path TEXT,
            started_at REAL NOT NULL,
            last_seen REAL NOT NULL,
            finished_at REAL,
            last_note TEXT,
            PRIMARY KEY (parent_session, agent_id)
        );
        CREATE INDEX IF NOT EXISTS idx_bridge_agents_room ON bridge_agents(room, last_seen);

        CREATE TABLE IF NOT EXISTS bridge_presence (
            session TEXT PRIMARY KEY,
            mode TEXT NOT NULL,
            briefed_at REAL,
            human_at REAL
        );

        CREATE TABLE IF NOT EXISTS bridge_runs (
            run TEXT PRIMARY KEY,
            room TEXT NOT NULL,
            first_ask TEXT
        );
        CREATE TABLE IF NOT EXISTS bridge_run_items (
            item TEXT PRIMARY KEY,
            run TEXT NOT NULL,
            seq INTEGER NOT NULL,
            kind TEXT NOT NULL,
            sender TEXT NOT NULL,
            recipient TEXT,
            at REAL NOT NULL,
            summary TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS run_items_order ON bridge_run_items(run, seq);
        CREATE TABLE IF NOT EXISTS bridge_run_questions (
            run TEXT NOT NULL,
            number INTEGER NOT NULL,
            item TEXT NOT NULL UNIQUE,
            answered_at REAL,
            PRIMARY KEY (run, number)
        );
        CREATE TABLE IF NOT EXISTS bridge_participants (
            run TEXT NOT NULL,
            provider TEXT NOT NULL,
            session TEXT NOT NULL,
            role TEXT NOT NULL,
            first_seen REAL NOT NULL,
            last_seen REAL NOT NULL,
            PRIMARY KEY (run, session, role)
        );
        CREATE INDEX IF NOT EXISTS run_sessions ON bridge_participants(session, run);
        CREATE TABLE IF NOT EXISTS bridge_run_migrations (version INTEGER PRIMARY KEY);
    ";

    #[test]
    fn open_read_only_v1013_schema_runs_status_team_brief_and_lead_elect() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        crate::bridge::scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();
        std::fs::create_dir_all(keep.join("usage")).unwrap();
        std::fs::write(
            keep.join("usage").join("s1.json"),
            json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
        )
        .unwrap();

        {
            let proc = crate::bridge::scope::proc_info(std::process::id()).unwrap();
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(V1013_SCHEMA_SQL).unwrap();
            conn.execute(
                "INSERT INTO bridge_sessions
                    (session, provider, room, worktree, agent_pid, agent_started_at, last_seen)
                 VALUES (?1, 'claude', ?2, '/repo', ?3, ?4, ?5),
                        (?6, 'codex', ?2, '/repo', NULL, NULL, ?5)",
                rusqlite::params![
                    "s1",
                    room,
                    i64::from(proc.pid),
                    proc.started_at_us,
                    now,
                    "s2"
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bridge_session_models (session, model) VALUES ('s1', 'claude-opus-5-5')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bridge_presence (session, mode, briefed_at, human_at)
                 VALUES ('s1', 'interactive', NULL, ?1)",
                [now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bridge_turns (room, session, key, provider, prompt, started_at, updated_at)
                 VALUES (?1, 's1', 'turn-1', 'claude', 'Investigate v10.1.3', ?2, ?2)",
                rusqlite::params![room, now],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bridge_items (id, room, origin_session, origin_provider, kind, summary, data, trust, chain, observed_at, expires_at)
                 VALUES ('b1_v1013task', ?1, 's2', 'codex', 'task', 'Test v10.1.3 task', '{\"task\":\"v10.1.3 task\",\"status\":\"open\"}', 'agent_reported', '[]', ?2, ?3)",
                rusqlite::params![room, now, now + 3600.0],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO bridge_agents (parent_session, agent_id, provider, room, depth, started_at, last_seen)
                 VALUES ('s1', 'agent-v1013', 'claude', ?1, 1, ?2, ?2)",
                rusqlite::params![room, now],
            )
            .unwrap();
        }

        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        let (bridge_tables, has_lead_terms): (i64, bool) = ro
            .with_conn(|c| {
                let count: i64 = c.query_row(
                    "SELECT COUNT(*) FROM sqlite_schema WHERE type = 'table' AND name LIKE 'bridge_%'",
                    [],
                    |r| r.get(0),
                )?;
                let has_terms: bool = c.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'bridge_lead_terms')",
                    [],
                    |r| r.get(0),
                )?;
                Ok((count, has_terms))
            })
            .unwrap();
        assert_eq!(
            bridge_tables, 20,
            "v10.1.3 schema must include all 20 bridge tables"
        );
        assert!(
            !has_lead_terms,
            "v10.1.3 schema must not have bridge_lead_terms"
        );
        assert_eq!(ro.room_agents(None, now).unwrap().len(), 1);

        let (sessions, items, pending) = ro.summary_stats(now).unwrap();
        assert_eq!((sessions, items, pending), (2, 1, 0));
        assert_eq!(ro.total_stop_blocks(None).unwrap(), 0);
        let snap = ro.room_snapshot(&room, None, 0, now).unwrap();
        assert_eq!(snap.peers.len(), 2);

        let members = crate::bridge::team::roster(
            &keep,
            &ro,
            &room,
            crate::bridge::team::Viewer::default(),
            now,
        )
        .unwrap();
        assert_eq!(members.len(), 2);

        let origin = Origin {
            provider: Provider::Claude,
            session: "s1".into(),
            worktree: "/repo".into(),
        };
        if std::env::var_os("CSR_BRIDGE_RUN").is_none()
            && std::env::var_os("CSR_NO_BRIDGE").is_none()
        {
            let brief = crate::bridge::brief::view(
                &keep,
                &ro,
                &room,
                &origin,
                crate::bridge::store::Mode::Interactive,
                now,
            )
            .unwrap()
            .expect("v10.1.3 room with peer and task should yield a brief");
            assert_eq!(brief.tasks.len(), 1);
        }

        let policy = crate::bridge::lead::policy::Policy::default();
        let stats = crate::bridge::store_lead::room_stats(
            &ro,
            &room,
            policy.election.min_term_secs as f64,
            None,
        )
        .unwrap();
        assert_eq!(stats.terms, 0);
        let next_term = ro.next_lead_term(&room).unwrap();
        assert_eq!(next_term, 1);
        let cands = crate::bridge::lead::candidates::gather(
            &keep,
            &ro,
            &room,
            None,
            &policy,
            &crate::bridge::lead::candidates::GatherOpts {
                now,
                automatic: true,
                include_incumbent: true,
                exclude_sessions: &[],
                exclude_seat_lanes: &[],
            },
        )
        .unwrap();
        let outcome = crate::bridge::lead::election::elect(
            &cands,
            &policy,
            crate::bridge::lead::election::seed(&room, next_term),
        );
        let winner_idx = outcome.winner.unwrap_or_else(|| {
            panic!(
                "eligible live interactive opus session s1 must win election: ranked={:?}",
                outcome.ranked
            )
        });
        assert_eq!(
            cands[winner_idx]
                .origin
                .as_ref()
                .map(|o| o.session.as_str()),
            Some("s1")
        );
    }

    #[cfg(unix)]
    #[test]
    fn open_read_only_refuses_symlink_to_valid_db() {
        let dir = tempfile::tempdir().unwrap();
        let real_dir = dir.path().join("real");
        let link_dir = dir.path().join("link");
        std::fs::create_dir_all(&link_dir).unwrap();

        let real_db = real_dir.join("bridge.db");
        let room = room_id("/repo");
        let writer = populate_sample_db(&real_db, &room, now_secs());
        drop(writer);

        let link_db = link_dir.join("bridge.db");
        std::os::unix::fs::symlink(&real_db, &link_db).unwrap();

        let err = BridgeStore::open_read_only(&link_db)
            .err()
            .expect("symlinked bridge.db must be refused");
        let msg = format!("{err:#}");
        assert!(!msg.is_empty());
    }

    #[test]
    fn summary_stats_read_only_excludes_pending_for_dead_recipients_like_writable() {
        let dir = tempfile::tempdir().unwrap();
        let ro_db = dir.path().join("ro/bridge.db");
        let rw_db = dir.path().join("rw/bridge.db");
        std::fs::create_dir_all(rw_db.parent().unwrap()).unwrap();
        let room = room_id("/repo");
        let now = now_secs();

        {
            let writer = BridgeStore::open(&ro_db).unwrap();
            explicit_join(
                &writer,
                &room,
                &Origin {
                    provider: Provider::Claude,
                    session: "active-session".into(),
                    worktree: "/repo".into(),
                },
                None,
                now,
            )
            .unwrap();
            explicit_join(
                &writer,
                &room,
                &Origin {
                    provider: Provider::Codex,
                    session: "dead-session".into(),
                    worktree: "/repo".into(),
                },
                None,
                now,
            )
            .unwrap();
            writer
                .publish(
                    PublishRequest {
                        room: room.clone(),
                        origin: Origin {
                            provider: Provider::Claude,
                            session: "active-session".into(),
                            worktree: "/repo".into(),
                        },
                        kind: ItemKind::Decision,
                        summary: "Addressed to dead session".into(),
                        data: json!({}),
                        to: Some("dead-session".into()),
                        body: None,
                        enforce_body_cap: true,
                        trust: Trust::AgentReported,
                        event_key: "evt-dead-recipient".into(),
                        caused_by: None,
                        observed_at: now,
                        ttl_secs: None,
                    },
                    None,
                )
                .unwrap();
            writer
                .publish(
                    PublishRequest {
                        room: room.clone(),
                        origin: Origin {
                            provider: Provider::Codex,
                            session: "dead-session".into(),
                            worktree: "/repo".into(),
                        },
                        kind: ItemKind::ContextState,
                        summary: "Amber context from dead session".into(),
                        data: json!({"pct": 85, "sev": "amber"}),
                        to: None,
                        body: None,
                        enforce_body_cap: true,
                        trust: Trust::AgentReported,
                        event_key: "evt-dead-ctx".into(),
                        caused_by: None,
                        observed_at: now,
                        ttl_secs: None,
                    },
                    None,
                )
                .unwrap();
            writer
                .with_conn(|c| {
                    c.execute(
                        "UPDATE bridge_sessions SET agent_pid = 999999, agent_started_at = 1 WHERE session = 'dead-session'",
                        [],
                    )?;
                    Ok(())
                })
                .unwrap();
            explicit_join(
                &writer,
                &room,
                &Origin {
                    provider: Provider::Codex,
                    session: "live-peer".into(),
                    worktree: "/repo".into(),
                },
                None,
                now,
            )
            .unwrap();
            writer
                .publish(
                    PublishRequest {
                        room: room.clone(),
                        origin: Origin {
                            provider: Provider::Codex,
                            session: "live-peer".into(),
                            worktree: "/repo".into(),
                        },
                        kind: ItemKind::Decision,
                        summary: "Addressed to live active session".into(),
                        data: json!({}),
                        to: Some("active-session".into()),
                        body: None,
                        enforce_body_cap: true,
                        trust: Trust::AgentReported,
                        event_key: "evt-live-recipient".into(),
                        caused_by: None,
                        observed_at: now,
                        ttl_secs: None,
                    },
                    None,
                )
                .unwrap();
        }
        std::fs::copy(&ro_db, &rw_db).unwrap();

        let ro = BridgeStore::open_read_only(&ro_db).unwrap();
        let (ro_s, ro_i, ro_p) = ro.summary_stats(now).unwrap();

        let rw = BridgeStore::open(&rw_db).unwrap();
        let (rw_s, rw_i, rw_p) = rw.summary_stats(now).unwrap();

        assert_eq!((ro_s, ro_i, ro_p), (rw_s, rw_i, rw_p));
        assert_eq!(ro_p, 1);
    }

    #[cfg(unix)]
    fn mutate_and_checkpoint_bundle(
        keep: &Path,
        db_path: &Path,
        room: &str,
        event_key: &str,
        now: f64,
    ) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(keep, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(db_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        {
            let writer = BridgeStore::open(db_path).unwrap();
            explicit_join(
                &writer,
                room,
                &Origin {
                    provider: Provider::Claude,
                    session: "s-concurrent".into(),
                    worktree: "/repo".into(),
                },
                None,
                now,
            )
            .unwrap();
            writer
                .publish(
                    PublishRequest {
                        room: room.to_string(),
                        origin: Origin {
                            provider: Provider::Claude,
                            session: "s-concurrent".into(),
                            worktree: "/repo".into(),
                        },
                        kind: ItemKind::Decision,
                        summary: format!("Commit {event_key}"),
                        data: json!({}),
                        to: None,
                        body: None,
                        enforce_body_cap: true,
                        trust: Trust::AgentReported,
                        event_key: event_key.into(),
                        caused_by: None,
                        observed_at: now,
                        ttl_secs: None,
                    },
                    None,
                )
                .unwrap();
            writer
                .with_conn(|c| {
                    c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
                    Ok(())
                })
                .unwrap();
        }
        std::fs::set_permissions(db_path, std::fs::Permissions::from_mode(0o400)).unwrap();
        std::fs::set_permissions(keep, std::fs::Permissions::from_mode(0o500)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn open_read_only_snapshot_retries_on_concurrent_commit_and_checkpoint_never_torn() {
        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();

        // Start with clean-closed (0 sessions, 0 items).
        drop(BridgeStore::open(&db_path).unwrap());
        let _restore = chmod_readonly_bundle(&keep, &db_path);

        let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let calls_hook = calls.clone();
        let keep_hook = keep.clone();
        let db_hook = db_path.clone();
        let room_hook = room.clone();
        let _guard = SnapshotHookGuard::install(move |chunk| {
            if chunk == 0 {
                let n = calls_hook.get();
                calls_hook.set(n + 1);
                if n == 0 {
                    mutate_and_checkpoint_bundle(&keep_hook, &db_hook, &room_hook, "evt-c1", now);
                }
            }
        });

        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        assert_eq!(calls.get(), 2, "must discard torn copy and retry cleanly");
        assert_eq!(ro.summary_stats(now).unwrap(), (1, 1, 0));
    }

    #[cfg(unix)]
    #[test]
    fn open_read_only_snapshot_errors_after_three_concurrent_mutations() {
        if is_root() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();

        drop(BridgeStore::open(&db_path).unwrap());
        let _restore = chmod_readonly_bundle(&keep, &db_path);

        let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let calls_hook = calls.clone();
        let keep_hook = keep.clone();
        let db_hook = db_path.clone();
        let room_hook = room.clone();
        let _guard = SnapshotHookGuard::install(move |chunk| {
            if chunk == 0 {
                let n = calls_hook.get();
                calls_hook.set(n + 1);
                mutate_and_checkpoint_bundle(
                    &keep_hook,
                    &db_hook,
                    &room_hook,
                    &format!("evt-m-{n}"),
                    now + n as f64,
                );
            }
        });

        let err = BridgeStore::open_read_only(&db_path)
            .err()
            .expect("must fail after 3 inconsistent snapshot tries");
        assert_eq!(calls.get(), 3, "must try at most 3 times");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("changed during private snapshot"),
            "unexpected error: {msg}"
        );
    }

    #[test]
    fn lead_hook_read_only_helpers_respect_hook_busy_under_held_lock() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = default_path(&keep);
        let room = room_id("/repo");
        let now = now_secs();

        crate::bridge::scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        drop(populate_sample_db(&db_path, &room, now));

        let origin = Origin {
            provider: Provider::Claude,
            session: "active-session".into(),
            worktree: "/repo".into(),
        };
        let leads_dir = keep.join("bridge-leads");
        std::fs::create_dir_all(&leads_dir).unwrap();
        std::fs::write(
            leads_dir.join(blake3::hash(room.as_bytes()).to_hex().as_str()),
            json!({
                "lead": origin,
                "info": null,
                "launchers": {},
                "since": now,
                "ended": true,
                "closing_note": "",
                "handoff": "",
                "pending": false,
                "room": room,
                "mode": "headless",
                "lease_until": now + 600.0,
                "term": 1
            })
            .to_string(),
        )
        .unwrap();

        let locker = Connection::open(&db_path).unwrap();
        locker
            .execute_batch(
                "PRAGMA locking_mode = EXCLUSIVE;
                 BEGIN EXCLUSIVE;
                 INSERT INTO bridge_maintenance(name) VALUES ('held-lock');",
            )
            .unwrap();

        let limit = Duration::from_millis(150);

        let t1 = std::time::Instant::now();
        let _ = crate::bridge::lead::current(&keep, &room);
        let d1 = t1.elapsed();
        assert!(
            d1 < limit,
            "lead::current blocked too long under held lock: {d1:?}"
        );

        let t2 = std::time::Instant::now();
        let _ = crate::bridge::lead::next_room_term_from_keep(&keep, &room);
        let d2 = t2.elapsed();
        assert!(
            d2 < limit,
            "lead::next_room_term_from_keep blocked too long under held lock: {d2:?}"
        );

        let t3 = std::time::Instant::now();
        let _ = crate::bridge::lead::recover_origin_info(&keep, &origin);
        let d3 = t3.elapsed();
        assert!(
            d3 < limit,
            "lead::recover_origin_info blocked too long under held lock: {d3:?}"
        );

        let _ = locker.execute_batch("ROLLBACK;");
    }
}
