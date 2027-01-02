//! Key-value rows the relay's engine keeps between events and across restarts.
//!
//! One SQLite file under the user's `csr-companion` folder, WAL, shared by every `serve`
//! process. A row is `(sid, key)`; machine-wide rows use `sid = ""`. Values are JSON.
//! The file is opened on first use, so a `serve` that is never asked for state never makes it.

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde_json::Value;
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// How long a write waits for another process's write before it gives up.
const BUSY: Duration = Duration::from_secs(5);
const HANDLE_BUSY: Duration = Duration::from_millis(10);
const HANDLE_KEY: &str = "claudeRegistryHandle";

/// The `sid` of a row that belongs to the machine, not to one session.
pub const MACHINE: &str = "";

pub struct Store {
    path: PathBuf,
    conn: Mutex<Option<Connection>>,
}

/// `<HOME>/.claude-self-reflect/csr-companion/companion.db`.
pub fn default_path() -> PathBuf {
    super::private::default_root().join("companion.db")
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.)
        .unwrap_or(0.)
}

/// Switch the file to WAL. SQLite does not run the busy handler for the switch of a fresh file,
/// so two processes opening one new store at once can see `database is locked` here: try again
/// for the same duration as the connection's busy timeout.
fn wal(conn: &Connection, busy: Duration) -> Result<()> {
    let began = Instant::now();
    loop {
        match conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get::<_, String>(0)) {
            Ok(_) => return Ok(()),
            Err(rusqlite::Error::SqliteFailure(failure, _))
                if failure.code == rusqlite::ErrorCode::DatabaseBusy && began.elapsed() < busy =>
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn open(path: &Path, busy: Duration) -> Result<Connection> {
    let folder = path.parent().context("the store path has no folder")?;
    super::private::prepare_private_file(path, folder)
        .with_context(|| format!("preparing {}", path.display()))?;
    let file = path
        .file_name()
        .context("the store path has no file name")?;
    let path = folder.canonicalize()?.join(file);
    let conn = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .with_context(|| format!("opening {}", path.display()))?;
    // SQLite gives the WAL and shared-memory file the database's mode.
    super::private::secure_database_file(&path)?;
    conn.busy_timeout(busy)?;
    wal(&conn, busy)?;
    conn.execute_batch(
        "PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS kv (
             sid TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, at REAL NOT NULL,
             PRIMARY KEY (sid, key)
         );",
    )?;
    for suffix in ["", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        let _ =
            std::fs::set_permissions(PathBuf::from(name), std::fs::Permissions::from_mode(0o600));
    }
    Ok(conn)
}

/// One indexed read. Reserve the capture's lock-wait budget for the write.
pub(crate) fn read_session_handle(keep: &Path, sid: &str) -> Result<Option<(i64, i64, String)>> {
    read_existing(keep, sid, HANDLE_KEY)
}

/// Read an existing row without opening a writer or creating the database.
pub(crate) fn read_existing<T: serde::de::DeserializeOwned>(
    keep: &Path,
    sid: &str,
    key: &str,
) -> Result<Option<T>> {
    if !keep.join("companion.db").try_exists()? {
        return Ok(None);
    }
    let path = keep.canonicalize()?.join("companion.db");
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(Duration::ZERO)?;
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM kv WHERE sid = ?1 AND key = ?2",
            params![sid, key],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.map(|v| serde_json::from_str(&v)).transpose()?)
}

/// Rank orders user over derived. Only Claude Code supplies the revision within a rank.
pub(crate) fn write_session_handle(
    keep: &Path,
    sid: &str,
    rank: i64,
    revision: i64,
    name: &str,
) -> Result<bool> {
    // One deadline covers both opening a fresh database and the upsert. Each SQLite
    // operation returns BUSY immediately so nested timeouts cannot add up.
    let deadline = Instant::now() + HANDLE_BUSY;
    let path = keep.join("companion.db");
    let mut conn = None;
    let value = serde_json::to_string(&(rank, revision, name))?;
    loop {
        let attempt = (|| -> Result<usize> {
            let conn = match &conn {
                Some(c) => c,
                None => conn.insert(open(&path, Duration::ZERO)?),
            };
            Ok(conn.execute(
                "INSERT INTO kv (sid, key, value, at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (sid, key) DO UPDATE SET value = excluded.value, at = excluded.at
         WHERE (json_extract(kv.value, '$[0]'), json_extract(kv.value, '$[1]')) <= (?5, ?4)",
                params![sid, HANDLE_KEY, value, revision, rank],
            )?)
        })();
        match attempt {
            Ok(changed) => return Ok(changed != 0),
            Err(error)
                if error
                    .downcast_ref::<rusqlite::Error>()
                    .and_then(|e| e.sqlite_error_code())
                    == Some(rusqlite::ErrorCode::DatabaseBusy) =>
            {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(error);
                }
                std::thread::sleep(left.min(Duration::from_millis(1)));
                if Instant::now() >= deadline {
                    return Err(error);
                }
            }
            Err(error) => return Err(error),
        }
    }
}

impl Store {
    /// A store at `path`. Nothing is made or opened until the first call.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            conn: Mutex::new(None),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn with<T>(&self, work: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T> {
        let mut slot = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            *slot = Some(open(&self.path, BUSY)?);
        }
        let conn = slot.as_ref().expect("opened just above");
        work(conn).with_context(|| format!("reading or writing {}", self.path.display()))
    }

    pub fn get(&self, sid: &str, key: &str) -> Result<Option<Value>> {
        let text: Option<String> = self.with(|conn| {
            conn.query_row(
                "SELECT value FROM kv WHERE sid = ?1 AND key = ?2",
                params![sid, key],
                |row| row.get(0),
            )
            .optional()
        })?;
        text.map(|text| serde_json::from_str(&text).context("a stored value is not JSON"))
            .transpose()
    }

    pub fn set(&self, sid: &str, key: &str, value: &Value) -> Result<()> {
        let text = serde_json::to_string(value)?;
        self.with(|conn| {
            conn.execute(
                "INSERT INTO kv (sid, key, value, at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (sid, key) DO UPDATE SET value = excluded.value, at = excluded.at",
                params![sid, key, text, now_ms()],
            )
            .map(drop)
        })
    }

    /// Claim a previously unanswered setting without replacing a concurrent answer.
    pub(crate) fn insert_if_missing(&self, sid: &str, key: &str, value: &Value) -> Result<bool> {
        let text = serde_json::to_string(value)?;
        self.with(|conn| {
            conn.execute(
                "INSERT INTO kv (sid, key, value, at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (sid, key) DO NOTHING",
                params![sid, key, text, now_ms()],
            )
            .map(|changed| changed == 1)
        })
    }

    pub fn delete(&self, sid: &str, key: &str) -> Result<()> {
        self.with(|conn| {
            conn.execute(
                "DELETE FROM kv WHERE sid = ?1 AND key = ?2",
                params![sid, key],
            )
            .map(drop)
        })
    }

    /// Two relays for one session can reach the same automatic refresh decision.
    /// Only the relay that reserves its observed list of starts gets to run it.
    pub(super) fn reserve_story_start(
        &self,
        sid: &str,
        previous: &Value,
        next: &Value,
    ) -> Result<bool> {
        self.with(|conn| {
            conn.execute(
                "INSERT INTO kv (sid,key,value,at) VALUES (?1,'storyStarts',?2,?3)
                 ON CONFLICT(sid,key) DO UPDATE SET value=excluded.value, at=excluded.at
                 WHERE kv.value=?4",
                params![sid, next.to_string(), now_ms(), previous.to_string()],
            )
            .map(|changed| changed == 1)
        })
    }

    /// The keys of a session that start with `prefix`, in order.
    pub fn keys(&self, sid: &str, prefix: &str) -> Result<Vec<String>> {
        self.with(|conn| {
            let mut ask = conn.prepare(
                "SELECT key FROM kv WHERE sid = ?1 AND substr(key, 1, length(?2)) = ?2
                 ORDER BY key",
            )?;
            let rows = ask.query_map(params![sid, prefix], |row| row.get(0))?;
            rows.collect()
        })
    }

    /// Every sid that has a row, in order; the machine's own rows show as `MACHINE`.
    pub fn sids(&self) -> Result<Vec<String>> {
        self.with(|conn| {
            let mut ask = conn.prepare("SELECT DISTINCT sid FROM kv ORDER BY sid")?;
            let rows = ask.query_map([], |row| row.get(0))?;
            rows.collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn path() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("csr-companion/companion.db");
        (dir, path)
    }

    #[test]
    fn nothing_is_made_until_the_first_call() {
        let (_dir, path) = path();
        let store = Store::at(&path);
        assert!(!path.exists());
        assert_eq!(store.get("s", "k").unwrap(), None);
        assert!(path.exists());
    }

    #[test]
    fn a_value_survives_a_close_and_a_second_open() {
        let (_dir, path) = path();
        let first = Store::at(&path);
        first
            .set("s1", "pace", &json!({ "steps": 3, "words": ["a"] }))
            .unwrap();
        first.set(MACHINE, "statusline", &json!("wrapped")).unwrap();
        drop(first);
        let second = Store::at(&path);
        assert_eq!(
            second.get("s1", "pace").unwrap(),
            Some(json!({ "steps": 3, "words": ["a"] }))
        );
        assert_eq!(
            second.get(MACHINE, "statusline").unwrap(),
            Some(json!("wrapped"))
        );
        assert_eq!(second.get("s2", "pace").unwrap(), None);
    }

    #[test]
    fn late_handle_writes_compare_registry_rank_and_revision_inside_sqlite() {
        let (home, _) = path();
        let keep = home.path().join("keep");
        let save = |rank, rev, name| write_session_handle(&keep, "s", rank, rev, name).unwrap();
        assert!(save(2, 1, "Bravo"));
        assert!(save(2, 3, "Bravo"));
        assert!(!save(1, 400, "Late derived capture"));
        assert!(!save(2, 2, "Late rename"));
        assert_eq!(
            read_session_handle(&keep, "s").unwrap(),
            Some((2, 3, "Bravo".into()))
        );
    }

    #[test]
    fn later_observation_wins_at_equal_rank_and_revision() {
        let (home, _) = path();
        let keep = home.path().join("keep");
        for name in ["Alpha", "Bravo", "Alpha"] {
            assert!(write_session_handle(&keep, "s", 2, 7, name).unwrap());
            assert_eq!(
                read_session_handle(&keep, "s").unwrap(),
                Some((2, 7, name.into()))
            );
        }
    }

    #[test]
    fn set_replaces_and_delete_removes_and_keys_follow_a_prefix() {
        let (_dir, path) = path();
        let store = Store::at(&path);
        store.set("s", "setup:dreams", &json!(1)).unwrap();
        store.set("s", "setup:dreams", &json!(2)).unwrap();
        store.set("s", "setup:compact", &json!(3)).unwrap();
        store.set("s", "pace", &json!(4)).unwrap();
        store.set("t", "setup:other", &json!(5)).unwrap();
        assert_eq!(store.get("s", "setup:dreams").unwrap(), Some(json!(2)));
        assert_eq!(
            store.keys("s", "setup:").unwrap(),
            ["setup:compact", "setup:dreams"]
        );
        assert_eq!(store.keys("s", "").unwrap().len(), 3);
        // A prefix with SQL wildcards matches nothing it should not.
        assert!(store.keys("s", "%").unwrap().is_empty());
        store.delete("s", "setup:dreams").unwrap();
        store.delete("s", "never-set").unwrap();
        assert_eq!(store.get("s", "setup:dreams").unwrap(), None);
        assert_eq!(store.keys("t", "").unwrap(), ["setup:other"]);
    }

    #[test]
    fn sids_lists_each_sid_with_a_row_once_and_forgets_one_with_none_left() {
        let (_dir, path) = path();
        let store = Store::at(&path);
        assert!(store.sids().unwrap().is_empty());
        store.set("b", "pace", &json!(1)).unwrap();
        store.set("b", "chapter", &json!(2)).unwrap();
        store.set("a", "pace", &json!(3)).unwrap();
        store.set(MACHINE, "seenDreams", &json!([])).unwrap();
        assert_eq!(store.sids().unwrap(), [MACHINE, "a", "b"]);
        store.delete("a", "pace").unwrap();
        assert_eq!(store.sids().unwrap(), [MACHINE, "b"]);
    }

    #[test]
    fn the_folder_is_0700_and_every_file_0600() {
        let (_dir, path) = path();
        let store = Store::at(&path);
        store.set("s", "k", &json!(1)).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);
        let mut wal = path.as_os_str().to_os_string();
        wal.push("-wal");
        assert_eq!(mode(Path::new(&wal)), 0o600);
        let journal: String = Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal, "wal");
    }

    #[test]
    fn two_stores_on_one_file_share_it_while_both_write() {
        let (_dir, path) = path();
        let handles: Vec<_> = (0..4)
            .map(|n| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let store = Store::at(path);
                    for i in 0..50 {
                        store.set("s", &format!("w{n}-{i}"), &json!(i)).unwrap();
                        store.get("s", &format!("w{}-{i}", (n + 1) % 4)).unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        assert_eq!(Store::at(&path).keys("s", "w").unwrap().len(), 200);
    }

    #[test]
    fn a_stored_value_that_is_not_json_is_an_error() {
        let (_dir, path) = path();
        let store = Store::at(&path);
        store.set("s", "k", &json!(1)).unwrap();
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE kv SET value = '{nope'", [])
            .unwrap();
        assert!(store.get("s", "k").is_err());
    }
}
