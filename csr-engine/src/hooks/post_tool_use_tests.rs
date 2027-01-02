use super::*;

fn write_input(file: &Path, cwd: Option<&str>) -> crate::hooks::HookInput {
    crate::hooks::HookInput {
        transcript_path: Some("/tmp/nonexistent-test-transcript.jsonl".to_string()),
        session_id: Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee".into()),
        cwd: cwd.map(str::to_string),
        tool_name: Some("Write".into()),
        tool_input: Some(serde_json::json!({
            "file_path": file.to_string_lossy().to_string(),
            "content": "fn scratch_fn() { helper(); }\nfn helper() {}\n",
        })),
        ..Default::default()
    }
}

fn count_nodes(storage: &crate::storage::Storage) -> i64 {
    storage
        .with_connection(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM code_nodes WHERE kind = 'function'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap()
}

fn pre_migration_db(dir: &Path) -> std::path::PathBuf {
    let db = dir.join("csr-engine.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);",
    )
    .unwrap();
    db
}

/// P1: the first hook on an old database, with a writer holding the lock
/// past the budget, never opens or migrates it: the edit goes to the spool
/// without a database and the call returns inside the budget.
#[test]
fn a_busy_pre_migration_database_is_spooled_around_without_opening_it() {
    let dir = tempfile::TempDir::new().unwrap();
    let dir_path = dir.path().canonicalize().unwrap();
    let db = pre_migration_db(&dir_path);
    let file = dir_path.join("old.rs");
    std::fs::write(&file, "fn caller() { callee(); }\nfn callee() {}\n").unwrap();
    let input = write_input(&file, Some("/Users/x/projects/my-repo"));

    let holder = rusqlite::Connection::open(&db).unwrap();
    holder.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = Instant::now();
    assert!(spool_if_database_busy(
        &db,
        &input,
        Duration::from_millis(200)
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
    let spool = dir_path.join("keep/graph-spool");
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 1);
    holder.execute_batch("ROLLBACK").unwrap();
    drop(holder);

    // Nothing was migrated by the hook; once the database is opened the
    // drain ingests and extracts the edit.
    let storage = crate::storage::Storage::open(&db).unwrap();
    let report = storage
        .with_connection(|c| crate::extraction::graph_drain::drain(c, &|_: &str| true))
        .unwrap();
    assert_eq!(report.extracted, 1, "{:?}", report.errors);
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 0);
    assert_eq!(count_nodes(&storage), 2);
}
