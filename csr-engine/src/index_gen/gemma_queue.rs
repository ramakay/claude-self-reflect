use anyhow::Result;
use rusqlite::Connection;

/// The disk schema keeps stale vectors out of lookup even when an older
/// client edits a chunk. Only an enabled connection adds work to the queue.
/// Other writers leave a durable marker for an enabled worker to consume.
pub(super) fn configure(conn: &Connection, enabled: bool) -> Result<()> {
    if !enabled {
        conn.execute_batch(
            "DROP TRIGGER IF EXISTS temp.gemma_queue_update;
             DROP TRIGGER IF EXISTS temp.gemma_queue_insert;",
        )?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE name='gemma_chunks')",
            [],
            |r| r.get(0),
        )?;
        if !exists {
            return Ok(());
        }
    }
    if !schema_ready(conn)? {
        migrate(conn)?;
    }
    if enabled {
        conn.execute_batch(
            "CREATE TEMP TRIGGER IF NOT EXISTS gemma_queue_update
             AFTER UPDATE OF content,timestamp ON main.chunks
             WHEN old.content != new.content OR old.timestamp != new.timestamp BEGIN
               INSERT INTO gemma_delta VALUES(new.id,new.timestamp)
                 ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp;
               DELETE FROM gemma_dirty WHERE id=new.id;
             END;
             CREATE TEMP TRIGGER IF NOT EXISTS gemma_queue_insert AFTER INSERT ON main.chunks BEGIN
               INSERT INTO gemma_delta VALUES(new.id,new.timestamp)
                 ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp;
               DELETE FROM gemma_dirty WHERE id=new.id;
             END;",
        )?;
    }
    Ok(())
}

pub(super) fn schema_ready(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM main.sqlite_schema WHERE type='trigger'
               AND name='gemma_changed' AND sql LIKE '%gemma_dirty%'
         )",
        [],
        |r| r.get(0),
    )?)
}

pub(super) fn migrate(conn: &Connection) -> Result<()> {
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    // Another opener may have migrated and completed reconciliation while we waited.
    if schema_ready(&tx)? {
        tx.commit()?;
        return Ok(());
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS gemma_chunks(
             id TEXT PRIMARY KEY, shard INTEGER NOT NULL, vector BLOB,
             version INTEGER NOT NULL DEFAULT 0
         );
         CREATE INDEX IF NOT EXISTS gemma_by_shard ON gemma_chunks(shard);
         CREATE TABLE IF NOT EXISTS gemma_shards(shard INTEGER PRIMARY KEY, m256 TEXT NOT NULL, m768 TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS gemma_retired(shard INTEGER PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS gemma_sequence(singleton INTEGER PRIMARY KEY, last_shard INTEGER NOT NULL);
         INSERT OR IGNORE INTO gemma_sequence SELECT 1, coalesce(max(shard),0) FROM gemma_shards;
         CREATE TABLE IF NOT EXISTS gemma_cursor(singleton INTEGER PRIMARY KEY, stamp TEXT, id TEXT);
         DELETE FROM gemma_cursor;
         CREATE TABLE IF NOT EXISTS gemma_delta(id TEXT PRIMARY KEY, stamp TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS gemma_delta_recent ON gemma_delta(stamp,id);
         CREATE TABLE IF NOT EXISTS gemma_dirty(id TEXT PRIMARY KEY, stamp TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS gemma_dirty_recent ON gemma_dirty(stamp,id);
         DROP TRIGGER IF EXISTS gemma_changed;
         DROP TRIGGER IF EXISTS gemma_added;
         DROP TRIGGER IF EXISTS gemma_removed;
         CREATE TRIGGER gemma_changed AFTER UPDATE OF content,timestamp ON chunks
         WHEN old.content != new.content OR old.timestamp != new.timestamp BEGIN
           DELETE FROM gemma_chunks WHERE id=new.id;
           INSERT INTO gemma_dirty SELECT new.id,new.timestamp
             WHERE NOT EXISTS(SELECT 1 FROM gemma_delta WHERE id=new.id AND stamp=new.timestamp)
             ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp;
         END;
         CREATE TRIGGER gemma_added AFTER INSERT ON chunks BEGIN
           DELETE FROM gemma_chunks WHERE id=new.id;
           INSERT INTO gemma_dirty SELECT new.id,new.timestamp
             WHERE NOT EXISTS(SELECT 1 FROM gemma_delta WHERE id=new.id AND stamp=new.timestamp)
             ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp;
         END;
         CREATE TRIGGER gemma_removed AFTER DELETE ON chunks BEGIN
           DELETE FROM gemma_chunks WHERE id=old.id;
           DELETE FROM gemma_delta WHERE id=old.id;
           DELETE FROM gemma_dirty WHERE id=old.id;
         END;",
    )?;
    let versioned: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('gemma_chunks') WHERE name='version')",
        [],
        |r| r.get(0),
    )?;
    if !versioned {
        tx.execute(
            "ALTER TABLE gemma_chunks ADD COLUMN version INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    tx.commit()?;
    Ok(())
}
