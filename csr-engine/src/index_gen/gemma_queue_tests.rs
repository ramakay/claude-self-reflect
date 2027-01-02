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
