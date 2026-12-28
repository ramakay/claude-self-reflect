use super::*;
use crate::index_gen::gemma_queue::{migrate, schema_ready};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[test]
fn r8_concurrent_upgrade_preserves_completed_scan() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("review.db");
    let mut first = Connection::open(&db)?;
    first.execute_batch(
        "CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT,timestamp TEXT);
         CREATE INDEX idx_chunks_timestamp ON chunks(timestamp);
         WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n<512)
         INSERT INTO chunks SELECT printf('%08d',n),'embedded','2026-12-01' FROM rows;
         CREATE TRIGGER gemma_changed AFTER UPDATE ON chunks BEGIN SELECT 1; END;",
    )?;
    let second = Connection::open(&db)?;
    assert!(!schema_ready(&second)?);

    init(&first)?;
    first.execute(
        "INSERT INTO gemma_chunks(id,shard) SELECT id,1 FROM chunks",
        [],
    )?;
    assert!(pending(&first)?.0.is_empty());

    // Resume the second opener immediately after its stale readiness check.
    migrate(&second)?;
    let complete: bool = second.query_row(
        "SELECT EXISTS(SELECT 1 FROM gemma_cursor
         WHERE singleton=1 AND stamp IS NULL AND id IS NULL)",
        [],
        |row| row.get(0),
    )?;
    assert!(complete, "second opener cleared the completed cursor");

    let steps = Arc::new(AtomicUsize::new(0));
    let count = steps.clone();
    first.progress_handler(
        1,
        Some(move || {
            count.fetch_add(1, Ordering::Relaxed);
            false
        }),
    )?;
    let (rows, advance) = pending(&first)?;
    assert!(rows.is_empty());
    assert!(!advance);
    let instructions = steps.load(Ordering::Relaxed);
    assert!(
        instructions < 200,
        "idle poll took {instructions} VM instructions"
    );
    Ok(())
}

#[test]
fn r7_completed_scan_survives_restart_without_corpus_walks() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("review.db");
    let conn = Connection::open(&db)?;
    conn.execute_batch(
        "CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT,timestamp TEXT);
         CREATE INDEX idx_chunks_timestamp ON chunks(timestamp);
         WITH RECURSIVE rows(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM rows WHERE n<8192)
         INSERT INTO chunks SELECT printf('%08d',n),'embedded','2026-12-01' FROM rows;",
    )?;
    init(&conn)?;
    conn.execute(
        "INSERT INTO gemma_chunks(id,shard) SELECT id,1 FROM chunks",
        [],
    )?;
    assert!(pending(&conn)?.0.is_empty());
    drop(conn);

    let mut worker = Connection::open(&db)?;
    init(&worker)?;
    let steps = Arc::new(AtomicUsize::new(0));
    let count = steps.clone();
    worker.progress_handler(
        1,
        Some(move || {
            count.fetch_add(1, Ordering::Relaxed);
            false
        }),
    )?;
    for _ in 0..2 {
        assert!(pending(&worker)?.0.is_empty());
        let instructions = steps.swap(0, Ordering::Relaxed);
        println!("Idle Gemma poll on 8192 embedded chunks: {instructions} SQLite VM instructions");
        assert!(
            instructions < 200,
            "idle poll took {instructions} VM instructions"
        );
    }
    Ok(())
}

#[test]
fn r7_off_edit_behind_cursor_is_embedded_once_by_running_worker() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("review.db");
    let mut worker = Connection::open(&db)?;
    worker.execute_batch(
        "CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT,timestamp TEXT);
         INSERT INTO chunks VALUES('old','old text','2026-12-01'),('new','new text','2026-12-02');",
    )?;
    init(&worker)?;
    let (rows, advance) = pending(&worker)?;
    assert_eq!(rows.len(), 2);
    store(&mut worker, &rows, vec![vec![1.0; 768]; 2], advance)?;
    let cursor: String = worker.query_row("SELECT id FROM gemma_cursor", [], |r| r.get(0))?;
    assert_eq!(cursor, "old");

    let off = Connection::open(&db)?;
    super::super::gemma_queue::configure(&off, false)?;
    off.execute(
        "UPDATE chunks SET content='recovery verified' WHERE id='new'",
        [],
    )?;
    let queued: i64 = off.query_row("SELECT count(*) FROM gemma_delta", [], |r| r.get(0))?;
    assert_eq!(queued, 0);
    let stale: bool = off.query_row(
        "SELECT EXISTS(SELECT 1 FROM gemma_chunks WHERE id='new')",
        [],
        |r| r.get(0),
    )?;
    assert!(!stale);
    drop(off);

    let enabled = Connection::open(&db)?;
    init(&enabled)?;
    let (rows, advance) = pending(&worker)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "new");
    assert_eq!(rows[0].text, "recovery verified");
    assert!(!advance);
    store(&mut worker, &rows, vec![vec![0.5; 768]], advance)?;
    for _ in 0..2 {
        assert!(pending(&worker)?.0.is_empty());
    }
    let count: i64 = worker.query_row("SELECT count(*) FROM gemma_chunks", [], |r| r.get(0))?;
    assert_eq!(count, 2);
    Ok(())
}

#[test]
fn r6_off_and_downgraded_writers_do_not_enqueue_and_reenable_catches_up() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("review.db");
    let conn = Connection::open(&db)?;
    conn.execute_batch(
        "CREATE TABLE chunks(id TEXT PRIMARY KEY,content TEXT,timestamp TEXT);
         INSERT INTO chunks VALUES('off','old text','2026-12-01'),('legacy','old text','2026-12-02');",
    )?;
    drop(conn);
    let mut worker = Connection::open(&db)?;
    init(&worker)?;
    let (rows, advance) = pending(&worker)?;
    assert_eq!(rows.len(), 2);
    store(
        &mut worker,
        &rows,
        vec![vec![1.0; 768]; rows.len()],
        advance,
    )?;
    assert!(pending(&worker)?.0.is_empty());
    // Simulate a database opened by the prior release before the user opts out.
    worker.execute_batch(
        "DROP TRIGGER gemma_changed;
         CREATE TRIGGER gemma_changed AFTER UPDATE OF content,timestamp ON chunks BEGIN
           DELETE FROM gemma_chunks WHERE id=new.id;
           INSERT INTO gemma_delta VALUES(new.id,new.timestamp)
             ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp;
         END;",
    )?;
    drop(worker);

    let off = Connection::open(&db)?;
    super::super::gemma_queue::configure(&off, false)?;
    off.execute("UPDATE chunks SET content='off edit' WHERE id='off'", [])?;
    let legacy = Connection::open(&db)?;
    legacy.execute(
        "UPDATE chunks SET content='legacy edit' WHERE id='legacy'",
        [],
    )?;
    for table in ["gemma_delta", "gemma_chunks"] {
        let count: i64 =
            off.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        assert_eq!(count, 0, "{table}");
    }
    drop(off);
    drop(legacy);

    let mut worker = Connection::open(&db)?;
    init(&worker)?;
    let (rows, advance) = pending(&worker)?;
    assert_eq!(
        rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>(),
        ["legacy edit", "off edit"]
    );
    store(
        &mut worker,
        &rows,
        vec![vec![0.5; 768]; rows.len()],
        advance,
    )?;
    assert!(pending(&worker)?.0.is_empty());
    init(&worker)?;
    assert!(pending(&worker)?.0.is_empty());
    Ok(())
}
