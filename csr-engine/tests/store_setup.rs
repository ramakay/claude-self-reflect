//! Several programs that open a new or an older store at the same moment all get it: one sets it
//! up, the others wait and find the work done. The real program in a scratch home where a process
//! matters, threads with a connection each where only the store does.
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Barrier},
};

use csr_engine::storage::Storage;
use rusqlite::Connection;

/// The empty store of the published 10.1.5.
const OLDER: &str = include_str!("fixtures/store-10.1.5.sql");

struct Home(tempfile::TempDir);

impl Home {
    fn new() -> Self {
        let home = Self(tempfile::tempdir().unwrap());
        fs::create_dir_all(home.0.path().join("work")).unwrap();
        fs::create_dir_all(home.db().parent().unwrap()).unwrap();
        home
    }
    fn older() -> Self {
        let home = Self::new();
        let db = Connection::open(home.db()).unwrap();
        db.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))
            .unwrap();
        db.execute_batch(OLDER).unwrap();
        home
    }
    /// The same, with the keyword index as versions before 9.4 had it: the text a second time
    /// inside it. The upgrade makes a new index, fills it and compacts the file.
    fn much_older() -> Self {
        let home = Self::older();
        let db = Connection::open(home.db()).unwrap();
        db.execute_batch(
            "BEGIN; DROP TRIGGER chunks_fts_ai; DROP TRIGGER chunks_fts_ad;
             DROP TRIGGER chunks_fts_au; DROP TABLE chunks_fts;
             CREATE VIRTUAL TABLE chunks_fts USING fts5(content, tokenize='porter unicode61');
             DELETE FROM meta WHERE key = 'chunks_fts_external_content_v1';
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2000)
             INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
             SELECT 'c' || i, 'c', 'p', '2026-12-25T00:00:00Z', 'the store and word' || i, 1 FROM n;
             INSERT INTO chunks_fts(rowid, content) SELECT rowid, content FROM chunks; COMMIT",
        )
        .unwrap();
        home
    }
    fn db(&self) -> PathBuf {
        self.0.path().join(".claude-self-reflect/csr-engine.db")
    }
}

fn names(db: &Path) -> BTreeSet<String> {
    let db = Connection::open(db).unwrap();
    let mut find = db
        .prepare("SELECT type || ' ' || name FROM sqlite_schema")
        .unwrap();
    let names = find.query_map([], |row| row.get(0)).unwrap();
    names.collect::<rusqlite::Result<_>>().unwrap()
}

/// The names in a store that one program made undisturbed.
fn whole(home: &Home) -> BTreeSet<String> {
    drop(Storage::open(&home.db()).unwrap());
    names(&home.db())
}

/// Open the store of `home` in `n` threads at one moment; the errors they got.
fn together(home: &Home, n: usize) -> Vec<String> {
    let start = Arc::new(Barrier::new(n));
    let threads: Vec<_> = (0..n)
        .map(|_| {
            let (start, db) = (start.clone(), home.db());
            std::thread::spawn(move || {
                start.wait();
                Storage::open(&db).err().map(|error| format!("{error:#}"))
            })
        })
        .collect();
    let done = threads.into_iter().map(|thread| thread.join().unwrap());
    done.flatten().collect()
}

fn rounds(usual: usize) -> usize {
    let asked = std::env::var("CSR_SETUP_ROUNDS").ok();
    asked.and_then(|n| n.parse().ok()).unwrap_or(usual)
}

#[test]
fn a_store_with_a_long_upgrade_opened_by_many_at_once_is_upgraded_once() {
    let expected = whole(&Home::much_older());
    let mut failed = Vec::new();
    for round in 0..rounds(12) {
        let home = Home::much_older();
        let errors = together(&home, 8);
        failed.extend(errors.into_iter().map(|e| format!("round {round}: {e}")));
        assert_eq!(names(&home.db()), expected, "round {round}: {failed:#?}");
        let db = Connection::open(home.db()).unwrap();
        let found = "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'store'";
        let found: i64 = db.query_row(found, [], |row| row.get(0)).unwrap();
        assert_eq!(found, 2000, "round {round}: {failed:#?}");
    }
    assert!(failed.is_empty(), "{failed:#?}");
}
