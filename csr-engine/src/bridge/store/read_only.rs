use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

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
        let conn = open_conn_read_only(path, busy)?;
        verify_read_only_schema(&conn, path)?;
        Ok(Self {
            path: path.to_path_buf(),
            conn: Mutex::new(conn),
        })
    }
}

fn open_conn_read_only(path: &Path, busy: Duration) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(path, flags)
        .with_context(|| format!("opening {} read-only", path.display()))?;
    conn.busy_timeout(busy)?;
    match probe_readable(&conn) {
        Ok(()) => Ok(conn),
        Err(err) if is_readonly_wal_open_error(&err) => {
            if !wal_is_absent_or_empty(path) {
                return Err(err).with_context(|| {
                    format!(
                        "opening {} read-only: uncheckpointed WAL requires a writable directory",
                        path.display()
                    )
                });
            }
            drop(conn);
            let uri = sqlite_immutable_uri(path)?;
            let ro_conn = Connection::open_with_flags(&uri, flags)
                .with_context(|| format!("opening {} read-only (immutable)", path.display()))?;
            ro_conn.busy_timeout(busy)?;
            probe_readable(&ro_conn)
                .with_context(|| format!("probing {} read-only (immutable)", path.display()))?;
            Ok(ro_conn)
        }
        Err(err) => Err(err).with_context(|| format!("probing {} read-only", path.display())),
    }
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
                 CREATE TABLE bridge_presence (session TEXT PRIMARY KEY);
                 CREATE TABLE bridge_lead_terms (room TEXT);",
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
}
