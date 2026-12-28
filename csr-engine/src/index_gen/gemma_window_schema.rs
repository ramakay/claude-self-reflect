use anyhow::Result;
use rusqlite::{Connection, Transaction, TransactionBehavior};

pub(super) fn init(conn: &Connection) -> Result<()> {
    if triggers_current(conn)? {
        return Ok(());
    }
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if !triggers_current(&tx)? {
        let has_state: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='gemma_window_state')",
            [],
            |r| r.get(0),
        )?;
        if !has_state {
            create_tables(&tx)?;
        }
        install_triggers(&tx)?;
    }
    tx.commit()?;
    Ok(())
}

fn triggers_current(conn: &Connection) -> Result<bool> {
    // This trigger is installed in the same transaction as the other two.
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema
           WHERE type='trigger' AND name='gemma_order_delete_v2')",
        [],
        |r| r.get(0),
    )?)
}

fn create_tables(tx: &Transaction<'_>) -> Result<()> {
    // The transaction is all metadata. Legacy vector files stay live and
    // serve as the source for the resumable, per-slot window rebuild.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS gemma_order(
           id TEXT PRIMARY KEY, stamp TEXT NOT NULL, shard INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS gemma_order_staged
           ON gemma_order(stamp DESC,id DESC) WHERE shard=0;
         CREATE INDEX IF NOT EXISTS gemma_order_published
           ON gemma_order(stamp DESC,id DESC) WHERE shard>0;
         INSERT OR IGNORE INTO gemma_order
           SELECT g.id,c.timestamp,g.shard FROM gemma_chunks g JOIN chunks c ON c.id=g.id;
         CREATE TABLE IF NOT EXISTS gemma_window_state(
           singleton INTEGER PRIMARY KEY CHECK(singleton=1),
           revision INTEGER NOT NULL, ready INTEGER NOT NULL, dirty INTEGER NOT NULL,
           cutoff_stamp TEXT, cutoff_id TEXT, last_generation INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO gemma_window_state
           SELECT 1,0,NOT published,published,NULL,NULL,0
           FROM (SELECT EXISTS(SELECT 1 FROM gemma_order WHERE shard>0) AS published);
         CREATE TABLE IF NOT EXISTS gemma_window_slots(
           pending INTEGER NOT NULL, slot INTEGER NOT NULL, generation INTEGER,
           m256 TEXT, m768 TEXT, invalid INTEGER NOT NULL DEFAULT 0,
           PRIMARY KEY(pending,slot)
         );
         CREATE TABLE IF NOT EXISTS gemma_window_members(
           id TEXT NOT NULL, pending INTEGER NOT NULL, slot INTEGER NOT NULL,
           source INTEGER NOT NULL, key INTEGER NOT NULL, PRIMARY KEY(pending,slot,key)
         );
         CREATE UNIQUE INDEX IF NOT EXISTS gemma_window_current_member
           ON gemma_window_members(id) WHERE pending=0;
         CREATE TABLE IF NOT EXISTS gemma_window_garbage(generation INTEGER PRIMARY KEY);",
    )?;
    Ok(())
}

fn install_triggers(tx: &Transaction<'_>) -> Result<()> {
    // A dirty window can have a valid plan in progress. Compare with that
    // plan's cutoff even while dirty. An epoch is already invalid once a
    // selected row changes, and the next plan will take a fresh cutoff.
    tx.execute_batch(
        "DROP TRIGGER IF EXISTS gemma_order_insert;
         DROP TRIGGER IF EXISTS gemma_order_move;
         DROP TRIGGER IF EXISTS gemma_order_delete;
         CREATE TRIGGER gemma_order_insert AFTER INSERT ON gemma_chunks BEGIN
           INSERT INTO gemma_order
             SELECT id,timestamp,new.shard FROM chunks WHERE id=new.id
             ON CONFLICT(id) DO UPDATE SET stamp=excluded.stamp,shard=excluded.shard;
           UPDATE gemma_window_state SET revision=revision+1,ready=0,dirty=1
             WHERE new.shard>0 AND EXISTS(
               SELECT 1 FROM gemma_order WHERE id=new.id
                 AND (cutoff_stamp IS NULL OR (stamp,id)>=(cutoff_stamp,cutoff_id))
             );
         END;
         CREATE TRIGGER gemma_order_move AFTER UPDATE OF shard ON gemma_chunks
         WHEN old.shard!=new.shard BEGIN
           UPDATE gemma_order SET shard=new.shard WHERE id=new.id;
           UPDATE gemma_window_state SET revision=revision+1,ready=0,dirty=1
             WHERE (old.shard>0 OR new.shard>0) AND EXISTS(
               SELECT 1 FROM gemma_order WHERE id=new.id
                 AND (cutoff_stamp IS NULL OR (stamp,id)>=(cutoff_stamp,cutoff_id))
             );
         END;
         CREATE TRIGGER gemma_order_delete_v2 AFTER DELETE ON gemma_chunks BEGIN
           UPDATE gemma_window_state SET revision=revision+1,dirty=1,
             ready=CASE WHEN cutoff_stamp IS NULL THEN ready ELSE 0 END
             WHERE old.shard>0 AND EXISTS(
               SELECT 1 FROM gemma_order WHERE id=old.id
                 AND (cutoff_stamp IS NULL OR (stamp,id)>=(cutoff_stamp,cutoff_id))
             );
           DELETE FROM gemma_order WHERE id=old.id;
         END;",
    )?;
    Ok(())
}
