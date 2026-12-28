use super::*;
use crate::storage::integrity::classify_check_rows;

fn failed() -> SqliteCheck {
    classify_check_rows(&["Page 7: never used"])
}

#[test]
fn a_failure_stands_unless_a_new_connection_finds_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let conn = Connection::open(dir.path().join("t.db")).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE VIRTUAL TABLE words USING fts5(text);
         INSERT INTO words VALUES ('alpha beta'), ('gamma');",
    )
    .unwrap();
    assert_eq!(confirm(&conn, failed()), SqliteCheck::Ok);

    conn.execute_batch("DELETE FROM words_data WHERE id > 10")
        .unwrap();
    assert!(matches!(confirm(&conn, failed()), SqliteCheck::Failed(_)));
    assert!(matches!(check(&conn).unwrap(), SqliteCheck::Failed(_)));

    // No second connection, and one that gives no answer: neither clears the failure.
    let memory = Connection::open_in_memory().unwrap();
    assert_eq!(confirm(&memory, failed()), failed());
    let gone = dir.path().join("gone.db");
    let conn = Connection::open(&gone).unwrap();
    std::fs::remove_file(&gone).unwrap();
    assert_eq!(confirm(&conn, failed()), failed());
}

/// The fault in SQLite itself, and that reading one row is enough. When the first assertion fails
/// after an upgrade of SQLite, FTS5 looks for itself now and this file can go.
#[test]
fn reading_the_tables_first_is_enough_without_the_second_connection() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; CREATE VIRTUAL TABLE words USING fts5(text)")
        .unwrap();
    let write = || {
        let other = Connection::open(&db).unwrap();
        for n in 0..50 {
            other
                .execute("INSERT INTO words VALUES (?1)", [format!("alpha {n}")])
                .unwrap();
        }
    };
    write();
    assert_eq!(run_sqlite_check(&conn).unwrap(), SqliteCheck::Ok);
    write();
    let stale = run_sqlite_check(&conn).unwrap();
    assert!(matches!(stale, SqliteCheck::Failed(_)), "{stale:?}");
    write();
    read_keyword_tables(&conn);
    assert_eq!(run_sqlite_check(&conn).unwrap(), SqliteCheck::Ok);
}

#[test]
fn the_log_names_the_kind_and_the_table_and_never_the_row() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE VIRTUAL TABLE episodes_fts USING fts5(text);
         CREATE TABLE notes(id, secret); CREATE INDEX idx_notes ON notes(id);",
    )
    .unwrap();
    let rows = [
        "malformed inverted index for FTS5 table main.episodes_fts",
        "fts5: checksum mismatch for table \"episodes_fts\"",
        "row 12 missing from index idx_notes",
        "row 13 missing from index idx_notes",
        "NULL value in notes.secret",
        "something hunter2 new",
    ];
    assert_eq!(
        named(&conn, &rows),
        "malformed inverted index for fts5 table: episodes_fts (x1); \
         fts5: checksum mismatch: episodes_fts (x1); missing from index: idx_notes (x2); \
         null value in: notes (x1); a kind this build does not know (x1)"
    );
}
