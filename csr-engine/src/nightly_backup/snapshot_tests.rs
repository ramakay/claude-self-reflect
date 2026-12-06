use super::*;
use rusqlite::Connection;
use std::fs;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

pub(in crate::nightly_backup) struct Fixture {
    pub(in crate::nightly_backup) dir: tempfile::TempDir,
    pub(in crate::nightly_backup) db: PathBuf,
    bridge: PathBuf,
    corpus: Connection,
    peer: Connection,
}

impl Fixture {
    pub(in crate::nightly_backup) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        let bridge = dir.path().join("csr-companion/bridge.db");
        fs::create_dir(bridge.parent().unwrap()).unwrap();
        let corpus = Connection::open(&db).unwrap();
        let peer = Connection::open(&bridge).unwrap();
        for conn in [&corpus, &peer] {
            conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
                .unwrap();
        }
        for (i, table) in MEMORY_TABLES.iter().enumerate() {
            corpus
                .execute_batch(&format!(
                    "CREATE TABLE \"{table}\" (value INTEGER); INSERT INTO \"{table}\" VALUES ({i});"
                ))
                .unwrap();
        }
        corpus
            .execute_batch("CREATE VIRTUAL TABLE search_fixture USING fts5(body); INSERT INTO search_fixture VALUES ('needle');")
            .unwrap();
        peer.execute_batch("CREATE TABLE bridge_items (value TEXT); INSERT INTO bridge_items VALUES ('retained decision');")
            .unwrap();
        Self {
            dir,
            db,
            bridge,
            corpus,
            peer,
        }
    }

    fn run(&self) -> Result<bool> {
        run(&self.db, self.dir.path(), &AtomicBool::new(false))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn outputs(&self) -> [PathBuf; 3] {
        [
            self.path("db-backups/csr-engine.nightly.db"),
            self.path("db-backups/bridge.nightly.db"),
            self.path("export/csr-memory.db"),
        ]
    }
}

#[test]
fn nightly_includes_last_hourly_snapshot_and_current_live_data() {
    let f = Fixture::new();
    crate::bridge::integrity::backup_if_due(f.bridge.parent().unwrap(), true).unwrap();
    f.peer
        .execute("UPDATE bridge_items SET value='new decision'", [])
        .unwrap();
    assert!(f.run().unwrap());
    for (name, expected) in [
        ("db-backups/bridge.hourly.db", "retained decision"),
        (BRIDGE_COPY, "new decision"),
    ] {
        let copy = Connection::open(f.path(name)).unwrap();
        let value: String = copy
            .query_row("SELECT value FROM bridge_items", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, expected);
    }
}

#[test]
fn wal_snapshots_restore_all_authored_rows_and_bridge_history() {
    let f = Fixture::new();
    assert!(f.path("csr-engine.db-wal").is_file());
    assert!(f.path("csr-companion/bridge.db-wal").is_file());
    assert!(f.run().unwrap());
    let restore = tempfile::tempdir().unwrap();
    let restored: Vec<_> = f
        .outputs()
        .iter()
        .map(|file| {
            let target = restore.path().join(file.file_name().unwrap());
            fs::copy(file, &target).unwrap();
            let db = Connection::open(target).unwrap();
            let check: String = db
                .query_row("PRAGMA quick_check", [], |r| r.get(0))
                .unwrap();
            assert_eq!(check, "ok");
            let mode: String = db
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(mode, "delete");
            println!(
                "{} quick_check={check}, journal_mode={mode}",
                file.file_name().unwrap().to_string_lossy()
            );
            db
        })
        .collect();
    assert_eq!(MEMORY_TABLES.len(), 33);
    for (i, table) in MEMORY_TABLES.iter().enumerate() {
        for db in [&restored[0], &restored[2]] {
            let value: i64 = db
                .query_row(&format!("SELECT value FROM \"{table}\""), [], |r| r.get(0))
                .unwrap();
            assert_eq!(i as i64, value);
        }
    }
    let export_tables: i64 = restored[2]
        .query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type='table'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(export_tables, 33);
    let needle: String = restored[0]
        .query_row(
            "SELECT body FROM search_fixture WHERE search_fixture MATCH 'needle'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(needle, "needle");
    let item: String = restored[1]
        .query_row("SELECT value FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(item, "retained decision");
    println!("Restored {export_tables} authored tables, FTS content, and one bridge decision");
}

#[test]
fn missing_or_corrupt_sources_and_failed_export_preserve_every_previous_copy() {
    let _bridge_on = crate::bridge::scope::KillSwitchForTest::set(false);
    let f = Fixture::new();
    f.run().unwrap();
    let outputs = f.outputs();
    let previous = outputs.each_ref().map(|path| fs::read(path).unwrap());
    f.corpus
        .execute_batch("UPDATE reflections SET value=9900")
        .unwrap();
    let damaged = f.path("damaged.db");
    fs::copy(&outputs[0], &damaged).unwrap();
    let db = Connection::open(&damaged).unwrap();
    let root: i64 = db
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name = 'reflections'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let page_size: i64 = db
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    drop(db);
    // SQLite B-tree page types are nonzero. Damage a table page in the source
    // without touching the file header or the last good snapshot.
    fs::OpenOptions::new()
        .write(true)
        .open(&damaged)
        .unwrap()
        .write_all_at(&[0], u64::try_from((root - 1) * page_size).unwrap())
        .unwrap();
    let rejected = run(&damaged, f.dir.path(), &AtomicBool::new(false)).unwrap_err();
    assert!(format!("{rejected:#}").contains("quick_check failed"));
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );

    let bad = f.path("bad.db");
    fs::write(&bad, "not a SQLite database").unwrap();
    assert!(run(&bad, f.dir.path(), &AtomicBool::new(false)).is_err());
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );
    let absent = f.path("absent.db");
    assert!(run(&absent, f.dir.path(), &AtomicBool::new(false)).is_err());
    assert!(!absent.exists());
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );

    f.corpus.execute_batch("DROP TABLE reflections").unwrap();
    assert!(f.run().is_err());
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );

    f.corpus
        .execute_batch("CREATE TABLE reflections (value INTEGER)")
        .unwrap();
    drop(f.peer);
    fs::write(&f.bridge, "not a SQLite database").unwrap();
    assert!(run(&f.db, f.dir.path(), &AtomicBool::new(false)).is_err());
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );

    let keep = f.bridge.parent().unwrap();
    crate::bridge::scope::set_enabled(keep, true, "test", &[]).unwrap();
    fs::remove_file(&f.bridge).unwrap();
    let stop = AtomicBool::new(false);
    assert!(run(&f.db, f.dir.path(), &stop).is_err());
    assert!(!f.bridge.exists());
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );

    fs::File::create(&f.bridge).unwrap();
    let rejected = run(&f.db, f.dir.path(), &stop).unwrap_err();
    assert!(format!("{rejected:#}").contains("bridge_items table missing"));
    assert_eq!(
        previous,
        outputs.each_ref().map(|path| fs::read(path).unwrap())
    );
    println!("All three prior files survived missing or corrupt sources, an empty bridge database, and a failed export");
}

#[test]
fn bridge_is_optional_before_it_has_been_enabled() {
    let f = Fixture::new();
    let outputs = f.outputs();
    drop(f.peer);
    fs::remove_file(&f.bridge).unwrap();
    assert!(!run(&f.db, f.dir.path(), &AtomicBool::new(false)).unwrap());
    assert!(outputs[0].is_file());
    assert!(!outputs[1].exists());
    assert!(outputs[2].is_file());
}
