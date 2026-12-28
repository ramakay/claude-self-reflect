//! Incremental counterpart of the repair pass. All writes, draining and
//! propagation are in the caller's write transaction. The journal is durable:
//! chunk, author and evidence may arrive in three different transactions, even
//! from different processes. Losing a process must never lose the first two.
use anyhow::Result;
use rusqlite::{params, Connection};

use super::super::{artifact_provenance, queries};

// A foreground importer only ever reads this marker. Setup and the background
// daemon build at most one index per lock acquisition, resuming from the
// schema itself. The marker and journal become visible in the same commit.
pub(super) const INDEXES: &[(&str,&str)] = &[
    ("relink_spans","chunk_spans(event_id,chunk_id)"),
    ("relink_floor","provenance_events(conversation_id,trust_tier)"),
    ("relink_open","provenance_events(conversation_id,trust_tier) WHERE parent_event_id IS NULL AND channel<>'user_confirmation'"),
    ("relink_message","provenance_events(conversation_id,message_key)"),
    ("idx_import_stamp","import_state(file_path,file_mtime)"),
    ("idx_nodes_session","code_nodes(last_session_id)"),
    ("idx_dreams_session","dream_deliveries(session_id,delivered_at)"),
    ("idx_corrections_session","correction_deliveries(target_session_id,delivered_at)"),
    ("idx_confirmed_event","resolution_ledger(event_id) WHERE source='user_confirmed' AND event_id IS NOT NULL"),
];

fn enabled(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT EXISTS(SELECT 1 FROM meta WHERE key='relink_delta_v1')")?
        .query_row([], |r| r.get(0))?)
}

pub(crate) fn install_step(db: &Connection) -> Result<bool> {
    let tx = super::begin_immediate(db)?;
    let more = build_one(&tx)?;
    tx.commit()?;
    Ok(more)
}

fn build_one(db: &Connection) -> Result<bool> {
    let mut exists = db.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='index' AND name=?1)",
    )?;
    for &(name, expr) in INDEXES {
        if !exists.query_row([name], |r| r.get::<_, bool>(0))? {
            db.execute_batch(&format!("CREATE INDEX IF NOT EXISTS {name} ON {expr}"))?;
            return Ok(true);
        }
    }
    if !enabled(db)? {
        initialize(db)?;
        db.execute(
            "DELETE FROM meta WHERE key IN ('relink_first_seen','relink_last_step')",
            [],
        )?;
    }
    Ok(false)
}

impl super::super::Storage {
    /// Record the first observation before waiting for the heavy-work permit.
    /// None means the installer can exit. A restart must not reset the clock.
    pub(crate) fn import_index_deadline(&self, now: i64) -> Result<Option<i64>> {
        self.with_connection(|db| {
            if enabled(db)? {
                return Ok(None);
            }
            let first = match queries::get_meta(db, "relink_first_seen")? {
                Some(value) => value,
                None => {
                    db.execute(
                        "INSERT OR IGNORE INTO meta(key,value) SELECT 'relink_first_seen',?1
                         WHERE NOT EXISTS(SELECT 1 FROM meta WHERE key='relink_delta_v1')",
                        [now.to_string()],
                    )?;
                    let Some(value) = queries::get_meta(db, "relink_first_seen")? else {
                        return Ok(None);
                    };
                    value
                }
            };
            Ok(Some(first.parse::<i64>()?.saturating_add(6 * 3600)))
        })
    }

    /// One service turn. Never queue behind an importer, including one
    /// between SQLite batches on a different connection or process.
    pub(crate) fn service_step(&self, now: i64, idle: bool) -> Result<bool> {
        let Some(deadline) = self.import_index_deadline(now)? else {
            return Ok(true);
        };
        if !idle && now < deadline {
            return Ok(false);
        }
        let Ok(db) = self.conn.inner.try_lock() else {
            return Ok(false);
        };
        // Test for active operation guards only during admission. Downgrade
        // once SQLite owns the writer slot so readers can run during the DDL.
        let gate = if let Some(dir) = &self.conn.data_dir {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(dir.join(crate::maintenance::LOCK_FILE))?;
            match fs2::FileExt::try_lock_exclusive(&file) {
                Ok(()) => Some(file),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e.into()),
            }
        } else {
            None
        };
        let timeout: u32 = db.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        db.busy_timeout(std::time::Duration::ZERO)?;
        let attempt = super::begin_immediate(&db);
        db.busy_timeout(std::time::Duration::from_millis(timeout.into()))?;
        let tx = match attempt {
            Ok(tx) => tx,
            Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
                return Ok(false)
            }
            Err(e) => return Err(e.into()),
        };
        if let Some(file) = &gate {
            fs2::FileExt::try_lock_shared(file)?;
        }
        if enabled(&tx)? {
            return Ok(true);
        }
        if let Some(last) = queries::get_meta(&tx, "relink_last_step")? {
            if now.saturating_sub(last.parse()?) < 60 {
                return Ok(false);
            }
        }
        let more = build_one(&tx)?;
        if more {
            queries::set_meta(&tx, "relink_last_step", &now.to_string())?;
        }
        tx.commit()?;
        Ok(!more)
    }

    pub(crate) fn import_index_step(&self) -> Result<bool> {
        self.with_connection(install_step)
    }

    /// Explicit setup/foreground tail repair only. Never called by a hook or pane.
    pub fn prepare_import_indexes(&self) -> Result<()> {
        while self.import_index_step()? {
            std::thread::sleep(std::time::Duration::from_millis(125));
        }
        Ok(())
    }
}

fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE relink_dirty(conv TEXT,kind INTEGER,id TEXT,
             PRIMARY KEY(conv,kind,id));
         CREATE TABLE relink_path(parent TEXT,child TEXT,kind INTEGER,n INTEGER,
             PRIMARY KEY(parent,child,kind)) WITHOUT ROWID;
         CREATE INDEX relink_children ON relink_path(child,kind,parent);
         CREATE TABLE relink_ready(conv TEXT PRIMARY KEY) WITHOUT ROWID;
         CREATE TABLE relink_receipt(conv TEXT PRIMARY KEY,first_ref TEXT) WITHOUT ROWID;
         -- Never journal work for an unprimed conversation. Its first
         -- pass reads the original tables. A legacy writer cannot drain
         -- this queue, so evict readiness before dropping its oldest work.
         CREATE TRIGGER relink_cap AFTER INSERT ON relink_dirty WHEN NEW.rowid>4096 BEGIN
             DELETE FROM relink_ready WHERE conv IN (SELECT conv FROM relink_dirty WHERE rowid<=NEW.rowid-4096);
             DELETE FROM relink_dirty WHERE conv IN (SELECT conv FROM relink_dirty WHERE rowid<=NEW.rowid-4096);
         END;
         CREATE TRIGGER relink_cleanup AFTER DELETE ON chunks
         WHEN NOT EXISTS(SELECT 1 FROM chunks WHERE conversation_id=OLD.conversation_id) BEGIN
             DELETE FROM relink_dirty WHERE conv=OLD.conversation_id;
             DELETE FROM relink_ready WHERE conv=OLD.conversation_id
               OR conv IN (SELECT parent FROM relink_path WHERE child=OLD.conversation_id)
               OR conv IN (SELECT child FROM relink_path WHERE parent=OLD.conversation_id);
             DELETE FROM relink_receipt WHERE conv=OLD.conversation_id;
             DELETE FROM relink_path WHERE parent=OLD.conversation_id OR child=OLD.conversation_id;
         END;
         CREATE TRIGGER relink_new_snapshot AFTER INSERT ON provenance_events
         WHEN NEW.receipt_kind='artifact_input' BEGIN
             INSERT INTO relink_dirty SELECT conversation_id,1,id FROM chunks JOIN relink_ready ON conv=conversation_id
                WHERE id=json_extract(NEW.receipt_ref,'$.id') AND json_extract(NEW.receipt_ref,'$.kind')='chunk'
                ON CONFLICT DO NOTHING;
         END;
         CREATE TRIGGER relink_new_event AFTER INSERT ON provenance_events
         WHEN (NEW.receipt_kind<>'artifact_input' OR NEW.parent_event_id IS NOT NULL)
           AND EXISTS(SELECT 1 FROM relink_ready WHERE conv=NEW.conversation_id) BEGIN
             INSERT INTO relink_dirty VALUES(NEW.conversation_id,0,NEW.event_id) ON CONFLICT DO NOTHING;
             UPDATE relink_receipt SET first_ref=NEW.receipt_ref
                WHERE conv=NEW.conversation_id AND NEW.receipt_kind='jsonl'
                AND NEW.receipt_ref IS NOT NULL AND (first_ref IS NULL OR first_ref>NEW.receipt_ref);
         END;
         CREATE TRIGGER relink_old_receipt AFTER DELETE ON provenance_events BEGIN
             DELETE FROM relink_receipt WHERE conv=OLD.conversation_id AND first_ref=OLD.receipt_ref;
         END;
         CREATE TRIGGER relink_changed_event AFTER UPDATE ON provenance_events
         WHEN OLD.trust_tier IS NOT NEW.trust_tier OR OLD.parent_event_id IS NOT NEW.parent_event_id
           OR OLD.receipt_ref IS NOT NEW.receipt_ref OR OLD.receipt_kind IS NOT NEW.receipt_kind
           OR OLD.message_key IS NOT NEW.message_key OR OLD.channel IS NOT NEW.channel BEGIN
             INSERT INTO relink_dirty SELECT NEW.conversation_id,0,NEW.event_id
                WHERE (NEW.receipt_kind<>'artifact_input' OR NEW.parent_event_id IS NOT NULL)
                  AND EXISTS(SELECT 1 FROM relink_ready WHERE conv=NEW.conversation_id)
                ON CONFLICT DO NOTHING;
             DELETE FROM relink_receipt WHERE conv=NEW.conversation_id AND
                (OLD.receipt_ref IS NOT NEW.receipt_ref OR OLD.receipt_kind IS NOT NEW.receipt_kind);
             INSERT INTO relink_dirty SELECT conversation_id,0,event_id
                FROM provenance_events JOIN relink_ready ON conv=conversation_id WHERE parent_event_id=NEW.event_id AND OLD.trust_tier>NEW.trust_tier
                ON CONFLICT DO NOTHING;
             INSERT INTO relink_dirty SELECT c.conversation_id,1,c.id FROM chunk_spans s
                JOIN chunks c ON c.id=s.chunk_id JOIN relink_ready ON conv=c.conversation_id WHERE s.event_id=NEW.event_id AND OLD.trust_tier>NEW.trust_tier
                ON CONFLICT DO NOTHING;
         END;
         CREATE TRIGGER relink_new_chunk AFTER INSERT ON chunks WHEN EXISTS(SELECT 1 FROM relink_ready WHERE conv=NEW.conversation_id) BEGIN
             INSERT INTO relink_dirty VALUES(NEW.conversation_id,1,NEW.id) ON CONFLICT DO NOTHING;
         END;
         CREATE TRIGGER relink_changed_chunk AFTER UPDATE OF content,min_trust,conversation_id ON chunks WHEN EXISTS(SELECT 1 FROM relink_ready WHERE conv=NEW.conversation_id) BEGIN
             INSERT INTO relink_dirty VALUES(NEW.conversation_id,1,NEW.id) ON CONFLICT DO NOTHING;
         END;
         CREATE TRIGGER relink_span_added AFTER INSERT ON chunk_spans BEGIN
             INSERT INTO relink_dirty SELECT conversation_id,1,id FROM chunks JOIN relink_ready ON conv=conversation_id WHERE id=NEW.chunk_id ON CONFLICT DO NOTHING;
         END;
         CREATE TRIGGER relink_span_removed AFTER DELETE ON chunk_spans BEGIN
             INSERT INTO relink_dirty SELECT conversation_id,1,id FROM chunks JOIN relink_ready ON conv=conversation_id WHERE id=OLD.chunk_id ON CONFLICT DO NOTHING;
         END;
         CREATE TRIGGER relink_span_changed AFTER UPDATE OF chunk_id,event_id ON chunk_spans BEGIN
             INSERT INTO relink_dirty SELECT conversation_id,1,id FROM chunks JOIN relink_ready ON conv=conversation_id
                WHERE id IN (OLD.chunk_id,NEW.chunk_id) ON CONFLICT DO NOTHING;
         END;",
    )?;
    for (table, cols, kind, parent, child, condition) in [
        (
            "provenance_events",
            "parent_event_id,conversation_id",
            0,
            "(SELECT conversation_id FROM provenance_events WHERE event_id=ROW.parent_event_id)",
            "ROW.conversation_id",
            "ROW.parent_event_id IS NOT NULL",
        ),
        (
            "chunk_provenance",
            "source_conv_id,chunk_id",
            1,
            "ROW.source_conv_id",
            "(SELECT conversation_id FROM chunks WHERE id=ROW.chunk_id AND is_sidechain=1)",
            "1",
        ),
        (
            "chunks",
            "is_sidechain,conversation_id",
            1,
            "(SELECT source_conv_id FROM chunk_provenance WHERE chunk_id=ROW.id)",
            "ROW.conversation_id",
            "ROW.is_sidechain=1",
        ),
    ] {
        for (op, timing, row) in [
            ("add", "AFTER INSERT".to_string(), "NEW"),
            ("drop", "BEFORE DELETE".to_string(), "OLD"),
            ("before", format!("BEFORE UPDATE OF {cols}"), "OLD"),
            ("after", format!("AFTER UPDATE OF {cols}"), "NEW"),
        ] {
            let body = if row == "NEW" {
                format!(
                    "INSERT INTO relink_path VALUES({parent},{child},{kind},1)
                        ON CONFLICT(parent,child,kind) DO UPDATE SET n=n+1;"
                )
            } else {
                let matching = format!("parent={parent} AND child={child} AND kind={kind}");
                format!(
                    "UPDATE relink_path SET n=n-1 WHERE {matching};
                         DELETE FROM relink_path WHERE {matching} AND n=0;"
                )
            };
            db.execute_batch(
                &format!(
                    "CREATE TRIGGER relink_{table}_{op} {timing} ON {table}
                 WHEN {condition} AND {parent}<>{child} BEGIN {body} END;"
                )
                .replace("ROW.", &format!("{row}.")),
            )?;
        }
    }
    db.execute(
        "INSERT INTO meta(key,value) VALUES('relink_delta_v1','1')",
        [],
    )?;
    Ok(())
}

/// Keep the old decision about *when* to bind a spawn. Separate minima
/// let SQLite seek to the session floor and only inspect the matching key.
pub(crate) fn needs_relink(
    db: &Connection,
    evidence: &crate::provenance::ChunkEvidence,
) -> Result<bool> {
    use rusqlite::OptionalExtension;
    let mut floors = db.prepare_cached(if enabled(db)? {
        "SELECT (SELECT min(trust_tier) FROM provenance_events WHERE conversation_id=?1),
                (SELECT min(trust_tier) FROM provenance_events WHERE conversation_id=?1 AND message_key=?2)"
    } else {
        "SELECT min(trust_tier),min(CASE WHEN message_key=?2 THEN trust_tier END) FROM provenance_events WHERE conversation_id=?1"
    })?;
    for event in &evidence.events {
        if event.parent_event_id.is_some() {
            return Ok(true);
        }
        let (session, message): (Option<i64>, Option<i64>) = floors
            .query_row(params![event.conversation_id, event.message_key], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let trust = event.trust_tier.as_i64();
        if session.is_none_or(|t| t > trust) || message.is_some_and(|t| t > trust) {
            return Ok(true);
        }
    }
    Ok(db
        .prepare_cached("SELECT is_sidechain FROM chunks WHERE id=?1")?
        .query_row([&evidence.chunk_id], |r| r.get::<_, bool>(0))
        .optional()?
        .unwrap_or(false))
}

const MEMBERS: &str = "WITH RECURSIVE family(id) AS (
    SELECT value FROM json_each(?1) UNION
    SELECT child FROM family f JOIN relink_path p ON p.parent=f.id
) SELECT json_group_array(id) FROM family";

pub(crate) fn advance(db: &Connection, seeds: &[String]) -> Result<usize> {
    advance_or_repair(db, seeds, false)
}

/// Finish auxiliary imports in the transaction that acknowledges the work.
/// A retry can have no changed vectors but still owe a drain for a prior batch.
pub(crate) fn drain_import(db: &Connection, id: &str) -> Result<()> {
    if enabled(db)?
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM chunks WHERE conversation_id=?1)",
            [id],
            |row| row.get::<_, bool>(0),
        )?
    {
        advance(db, &[id.to_owned()])?;
    }
    Ok(())
}

pub(crate) fn advance_or_repair(db: &Connection, seeds: &[String], repair: bool) -> Result<usize> {
    if !enabled(db)? {
        return super::relink_conversations(db, seeds);
    }
    // A first evidence write can already have completed this import's
    // pass. Only an isolated session can skip the final walk. Even a clean
    // sidechain may have gained a spawn receipt on disk.
    if let [id] = seeds {
        if !repair
            && db
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM relink_ready WHERE conv=?1)
                AND NOT EXISTS(SELECT 1 FROM relink_dirty WHERE conv=?1)
                AND NOT EXISTS(SELECT 1 FROM relink_path WHERE parent=?1)
                AND NOT EXISTS(SELECT 1 FROM relink_path WHERE child=?1)",
                )?
                .query_row([id], |r| r.get::<_, bool>(0))?
        {
            return Ok(0);
        }
    }
    let mut family: String = db
        .prepare_cached(MEMBERS)?
        .query_row([serde_json::to_string(seeds)?], |r| r.get(0))?;
    let fresh: String = db
        .prepare_cached(
            "SELECT json_group_array(f.value) FROM json_each(?1) f
         WHERE NOT EXISTS(SELECT 1 FROM relink_ready WHERE conv=f.value)",
        )?
        .query_row([&family], |r| r.get(0))?;
    let mut new_members = "[]".to_string();
    if fresh != "[]" || repair {
        // Bootstrap only the reached sessions. Repair visits every outgoing
        // edge, so recording all incoming edges of its members covers those
        // paths, including a child's fallback to a parent outside the family.
        // Expand only unprimed branches. A new agent below an already
        // primed root cannot cause a rescan of that root's history.
        let missing: Vec<String> = serde_json::from_str(&fresh)?;
        let discovered = super::full_family(db, if repair { seeds } else { &missing })?;
        new_members = if repair {
            discovered
        } else {
            db.query_row(
                "SELECT json_group_array(value) FROM json_each(?1)
              WHERE NOT EXISTS(SELECT 1 FROM relink_ready WHERE conv=value)",
                [discovered],
                |r| r.get(0),
            )?
        };
        let added: Vec<String> = serde_json::from_str(&new_members)?;
        let mut all = seeds.to_vec();
        all.extend(added);
        let incoming = &new_members;
        db.execute(
            "DELETE FROM relink_receipt WHERE conv IN (SELECT value FROM json_each(?1))",
            [incoming],
        )?;
        db.execute(
            "DELETE FROM relink_path WHERE child IN (SELECT value FROM json_each(?1))",
            [incoming],
        )?;
        db.execute(
            "INSERT INTO relink_path
             SELECT p.conversation_id,c.conversation_id,0,count(*) FROM provenance_events c
               JOIN provenance_events p ON p.event_id=c.parent_event_id
               WHERE c.conversation_id IN (SELECT value FROM json_each(?1))
                 AND p.conversation_id<>c.conversation_id GROUP BY p.conversation_id,c.conversation_id
             UNION ALL
             SELECT p.source_conv_id,c.conversation_id,1,count(*) FROM chunks c
               JOIN chunk_provenance p ON p.chunk_id=c.id
               WHERE c.conversation_id IN (SELECT value FROM json_each(?1)) AND c.is_sidechain=1
                 AND p.source_conv_id<>c.conversation_id GROUP BY p.source_conv_id,c.conversation_id",
            [incoming],
        )?;
        db.execute(
            "INSERT OR IGNORE INTO relink_ready SELECT value FROM json_each(?1)",
            [incoming],
        )?;
        family = db
            .prepare_cached(MEMBERS)?
            .query_row([serde_json::to_string(&all)?], |r| r.get(0))?;
    }
    // Include the whole new branch in every wave, in the same order
    // as the existing fixed point. Never lower old chunks speculatively.
    let count = if repair || family == new_members {
        let n = super::repair_family(db, family.clone())?;
        cache_receipts(db, &family)?;
        n
    } else {
        db.execute_batch("SAVEPOINT delta_pass")?;
        let n = propagate(db, &family, &new_members)?;
        // Lowering can itself enqueue a fan-out larger than the cap.
        // Retry from the exact original state rather than lose any wave.
        let lost:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM json_each(?1) WHERE NOT EXISTS(SELECT 1 FROM relink_ready WHERE conv=value))",[&family],|r|r.get(0))?;
        if lost {
            db.execute_batch("ROLLBACK TO delta_pass; RELEASE delta_pass")?;
            super::repair_family(db, family.clone())?
        } else {
            db.execute_batch("RELEASE delta_pass")?;
            n
        }
    };
    db.prepare_cached("DELETE FROM relink_dirty WHERE conv IN (SELECT value FROM json_each(?1))")?
        .execute([&family])?;
    Ok(count)
}

fn cache_receipts(db: &Connection, family: &str) -> Result<()> {
    db.prepare_cached(
        "INSERT OR IGNORE INTO relink_receipt
         SELECT child,(SELECT min(receipt_ref) FROM provenance_events
             WHERE conversation_id=child AND receipt_kind='jsonl')
         FROM relink_path WHERE child IN (SELECT value FROM json_each(?1)) AND kind=1
           AND NOT EXISTS(SELECT 1 FROM relink_receipt WHERE conv=child)
           AND EXISTS(SELECT 1 FROM provenance_events WHERE conversation_id=child
                      AND parent_event_id IS NULL AND channel<>'user_confirmation')",
    )?
    .execute([family])?;
    Ok(())
}

fn propagate(db: &Connection, family: &str, fresh: &str) -> Result<usize> {
    // Bind before lowering exact links, in the same order as repair. A
    // previously missing JSONL may now exist even without a database write.
    cache_receipts(db, family)?;
    let mut bindings = db.prepare_cached(
        "SELECT child,parent,(SELECT first_ref FROM relink_receipt WHERE conv=child)
         FROM relink_path WHERE child IN (SELECT value FROM json_each(?1)) AND kind=1
           AND EXISTS(SELECT 1 FROM provenance_events WHERE conversation_id=child
                      AND parent_event_id IS NULL AND channel<>'user_confirmation')
         ORDER BY child,parent",
    )?;
    let pairs = bindings
        .query_map([family], |r| {
            let receipt: Option<String> = r.get(2)?;
            let key = receipt
                .as_deref()
                .and_then(|s| s.rsplit_once("#byte="))
                .and_then(|(path, _)| crate::import::sidechain_parent_message_key(path.as_ref()));
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, key))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut total = 0;
    loop {
        let mut changed = 0;
        for (child, parent, key) in &pairs {
            let context = queries::parent_provenance_context(db, parent, key.as_deref())?;
            changed += db.prepare_cached(
                "UPDATE provenance_events SET trust_tier=min(trust_tier,?2),parent_event_id=?3
                 WHERE conversation_id=?1 AND parent_event_id IS NULL AND channel<>'user_confirmation'
                   AND trust_tier > CASE WHEN ?3 IS NULL THEN ?2 ELSE -1 END"
            )?.execute(params![child,context.floor.as_i64(),context.event_id])?;
        }
        // A new edge needs its own parent checked. A changed event needs
        // every direct child checked. UPDATE triggers enqueue the next wave.
        changed += db
            .prepare_cached(
                "WITH dirty(id) AS (SELECT id FROM relink_dirty
                 WHERE conv IN (SELECT value FROM json_each(?1)) AND kind=0)
             UPDATE provenance_events AS e SET trust_tier=coalesce(
                 (SELECT trust_tier FROM provenance_events WHERE event_id=e.parent_event_id),0)
             WHERE event_id IN (SELECT event_id FROM provenance_events WHERE conversation_id IN (SELECT value FROM json_each(?2)) UNION SELECT id FROM dirty UNION
                 SELECT c.event_id FROM dirty d JOIN provenance_events c ON c.parent_event_id=d.id)
               AND parent_event_id IS NOT NULL AND channel<>'user_confirmation'
               AND trust_tier>coalesce(
                 (SELECT trust_tier FROM provenance_events WHERE event_id=e.parent_event_id),0)",
            )?
            .execute([family,fresh])?;
        total += changed;
        if changed == 0 {
            break;
        }
    }
    // A replaced body invalidates an artifact snapshot even at equal trust.
    // A shared event can lower a chunk other than the one just imported.
    let mut statement = db.prepare_cached(
        "SELECT id FROM chunks WHERE conversation_id IN (SELECT value FROM json_each(?2)) UNION SELECT d.id FROM relink_dirty d JOIN chunks c ON c.id=d.id AND c.conversation_id=d.conv
          WHERE d.conv IN (SELECT value FROM json_each(?1)) AND d.kind=1
         UNION SELECT s.chunk_id FROM relink_dirty d JOIN chunk_spans s ON s.event_id=d.id
           JOIN chunks c ON c.id=s.chunk_id WHERE d.conv IN (SELECT value FROM json_each(?1))
           AND d.kind=0 AND c.conversation_id IN (SELECT value FROM json_each(?1))",
    )?;
    let ids = statement
        .query_map([family, fresh], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !ids.is_empty() {
        total += db.prepare_cached(
            "UPDATE chunks SET min_trust=coalesce((SELECT min(coalesce(e.trust_tier,0))
             FROM chunk_spans s LEFT JOIN provenance_events e USING(event_id) WHERE s.chunk_id=chunks.id),0)
             WHERE id IN (SELECT value FROM json_each(?1)) AND min_trust>0
               AND min_trust>coalesce((SELECT min(coalesce(e.trust_tier,0))
             FROM chunk_spans s LEFT JOIN provenance_events e USING(event_id) WHERE s.chunk_id=chunks.id),0)"
        )?.execute([serde_json::to_string(&ids)?])?;
        let inputs = ids
            .iter()
            .map(|id| ("chunk", id.as_str()))
            .collect::<Vec<_>>();
        total += artifact_provenance::lower_from(db, &inputs, &[])?;
    }
    Ok(total)
}
