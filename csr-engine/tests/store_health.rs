//! The integrity verdict of a program that keeps its connection open, as the daemon does, while
//! other programs write to the store. A healthy store is healthy; a damaged one is not.
use csr_engine::storage::Storage;
use rusqlite::Connection;
use std::path::{Path, PathBuf};

fn store() -> (tempfile::TempDir, PathBuf, Storage) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csr-engine.db");
    let storage = Storage::open(&db).unwrap();
    (dir, db, storage)
}

/// Rows for each kind of keyword table: one with its text inside it, one with its text elsewhere.
fn write(db: &Path, from: usize, to: usize) {
    let db = Connection::open(db).unwrap();
    db.execute_batch("PRAGMA recursive_triggers=ON; BEGIN")
        .unwrap();
    for n in from..to {
        let text = format!("word{n} the store and its keyword index {}", n % 97);
        db.execute(
            "INSERT INTO reflections (id, content, timestamp)
             VALUES (?1, ?2, '2026-12-25T00:00:00Z')",
            [&format!("r{n}"), &text],
        )
        .unwrap();
        db.execute(
            "INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
             VALUES (?1, 'c', 'p', '2026-12-25T00:00:00Z', ?2, 1)",
            [&format!("c{n}"), &text],
        )
        .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
}

fn healthy(storage: &Storage) -> bool {
    storage.integrity_verdict().unwrap().healthy()
}

/// The daemon's second check: the first one left FTS5's record of the segments in the connection.
#[test]
fn a_second_check_after_another_program_wrote_is_healthy() {
    let (_dir, db, storage) = store();
    write(&db, 0, 200);
    assert!(healthy(&storage));
    write(&db, 200, 700);
    assert!(healthy(&storage), "written by another program");
}

#[test]
fn a_second_check_after_another_program_merged_an_index_is_healthy() {
    for table in ["chunks_fts", "reflections_fts"] {
        for command in ["optimize", "rebuild"] {
            let (_dir, db, storage) = store();
            write(&db, 0, 200);
            write(&db, 200, 400);
            assert!(healthy(&storage));
            let other = Connection::open(&db).unwrap();
            other
                .execute_batch(&format!("INSERT INTO {table}({table}) VALUES('{command}')"))
                .unwrap();
            assert!(healthy(&storage), "{table} {command}");
        }
    }
}

/// `CSR_CHECK_STORE=copy.db cargo test --test store_health -- --ignored --nocapture`: what the
/// SQLite inside this program says of each keyword table of a copy of a real store.
#[test]
#[ignore = "reads a whole keyword index"]
fn each_keyword_table_of_a_copy() {
    let db = std::env::var("CSR_CHECK_STORE").expect("the copy");
    let db = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    for table in [
        "reflections_fts",
        "episodes_fts",
        "codemap_fts",
        "chunks_fts",
    ] {
        let began = std::time::Instant::now();
        let ask = format!("PRAGMA integrity_check({table})");
        let said: Result<String, _> = db.query_row(&ask, [], |row| row.get(0));
        let ok = said.as_deref() == Ok("ok");
        println!("{table}: ok {ok}, {:.0?}", began.elapsed());
    }
}

#[test]
fn a_damaged_index_is_reported_by_an_old_and_by_a_new_connection() {
    for table in ["chunks_fts", "reflections_fts"] {
        let (_dir, db, storage) = store();
        write(&db, 0, 700);
        assert!(healthy(&storage));
        let other = Connection::open(&db).unwrap();
        // The segments' pages; the rows 1 and 10 are the totals and the record of the segments.
        let gone = other
            .execute(&format!("DELETE FROM {table}_data WHERE id > 10"), [])
            .unwrap();
        assert!(gone > 0);
        for storage in [&storage, &Storage::open_read_only(&db).unwrap()] {
            let verdict = storage.integrity_verdict().unwrap();
            assert!(!verdict.sqlite_ok, "{table}: {verdict:?}");
            assert_eq!(verdict.known_health(), Some(false));
        }
    }
}
