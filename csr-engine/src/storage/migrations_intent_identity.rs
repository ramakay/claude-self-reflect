use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

const OLD: &str = "intent_events_v1_old";

const EVENT: &str = "session_id, project, turn, kind, quote, transcript_path, byte_start, \
                     byte_end, prior_claim, symbol, file, classifier_hash, ts, created_at";

const CREATE: &str = "
    CREATE TABLE intent_events (
        id              INTEGER PRIMARY KEY AUTOINCREMENT,
        session_id      TEXT NOT NULL,
        project         TEXT NOT NULL,
        turn            INTEGER NOT NULL,
        kind            TEXT NOT NULL CHECK (kind IN ('correction','redirect','abandoned')),
        quote           TEXT NOT NULL,
        transcript_path TEXT NOT NULL,
        byte_start      INTEGER NOT NULL,
        byte_end        INTEGER NOT NULL,
        prior_claim     TEXT NOT NULL DEFAULT '',
        symbol          TEXT,
        file            TEXT,
        classifier_hash TEXT NOT NULL,
        ts              TEXT NOT NULL,
        created_at      TEXT NOT NULL DEFAULT (datetime('now')),
        UNIQUE(session_id, transcript_path, turn, kind, byte_start)
    );
    CREATE INDEX idx_intent_events_project_ts ON intent_events(project, ts);
    CREATE INDEX idx_intent_events_project_symbol ON intent_events(project, symbol);
    CREATE TRIGGER intent_events_no_update
        BEFORE UPDATE ON intent_events
        BEGIN SELECT RAISE(ABORT, 'intent_events is append-only'); END;
    CREATE TRIGGER intent_events_no_delete
        BEFORE DELETE ON intent_events
        BEGIN SELECT RAISE(ABORT, 'intent_events is append-only'); END;";

/// `intent_events_v2`: make the transcript part of an event's identity.  A
/// parent session may have many child transcripts whose turns and byte
/// offsets overlap, so the v1 key lost all but the first child event.
///
/// In one transaction. Up to 10.1.5 each step was committed by itself, and a
/// new store takes these steps too. A program that ended after the renaming
/// left a store that no program could open again; one that ended a step later
/// left the events behind in the renamed table. Both are repaired here.
pub(super) fn migrate(conn: &Connection) -> Result<()> {
    let Some(sql) = table(conn, "intent_events")? else {
        return Ok(());
    };
    let current = |sql: &str| {
        let compact: String = sql.chars().filter(|ch| !ch.is_whitespace()).collect();
        compact.contains("UNIQUE(session_id,transcript_path,turn,kind,byte_start)")
    };
    if current(&sql) && table(conn, OLD)?.is_none() {
        return Ok(());
    }

    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let left_behind = table(&tx, OLD)?.is_some();
    if !current(&table(&tx, "intent_events")?.unwrap_or_default()) {
        // On whichever of the two tables they are.
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS intent_events_no_update;
             DROP TRIGGER IF EXISTS intent_events_no_delete;
             DROP INDEX IF EXISTS idx_intent_events_project_ts;
             DROP INDEX IF EXISTS idx_intent_events_project_symbol;",
        )?;
        if left_behind {
            // The table that the next opening made in its place, before it failed.
            tx.execute_batch(&format!(
                "INSERT OR IGNORE INTO {OLD} ({EVENT}) SELECT {EVENT} FROM intent_events;
                 DROP TABLE intent_events;"
            ))?;
        } else {
            tx.execute_batch(&format!("ALTER TABLE intent_events RENAME TO {OLD};"))?;
        }
        tx.execute_batch(CREATE)?;
        tx.execute_batch(&format!(
            "INSERT INTO intent_events (id, {EVENT}) SELECT id, {EVENT} FROM {OLD};"
        ))?;
    } else if left_behind {
        // Without their numbers: new events may have taken them since.
        tx.execute_batch(&format!(
            "INSERT OR IGNORE INTO intent_events ({EVENT}) SELECT {EVENT} FROM {OLD} ORDER BY id;"
        ))?;
    }
    if table(&tx, OLD)?.is_some() {
        tx.execute_batch(&format!("DROP TABLE {OLD};"))?;
    }
    tx.commit()?;
    Ok(())
}

fn table(conn: &Connection, name: &str) -> Result<Option<String>> {
    let find = "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?1";
    Ok(conn.query_row(find, [name], |row| row.get(0)).optional()?)
}
