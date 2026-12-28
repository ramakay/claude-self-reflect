use std::path::Path;

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OpenFlags, TransactionBehavior};

use super::{row_to_item, turns, BridgeStore};
use crate::bridge::item::{BridgeItem, ItemKind};
use crate::bridge::PUSH_WINDOW_SECS;

const LEGACY_TTL_SECS: f64 = 86_400.;
const KIND_RETENTION: [(ItemKind, Option<f64>); 9] = [
    (ItemKind::Decision, None),
    (ItemKind::Task, None),
    (ItemKind::Ask, None),
    (ItemKind::Answer, None),
    (ItemKind::Blocker, None),
    (ItemKind::WaitingOn, None),
    (ItemKind::Turn, None),
    (ItemKind::FileChanged, Some(7. * 86_400.)),
    (ItemKind::ContextState, Some(86_400.)),
];
const RETENTION_MIGRATION: &str = "kind-retention-v1";
const ARCHIVE_IMPORT: &str = "stopgap-archive-v1";

pub(super) fn expires_at(
    kind: ItemKind,
    observed_at: f64,
    ttl: Option<f64>,
) -> Result<Option<f64>> {
    let policy = KIND_RETENTION.iter().find(|(k, _)| *k == kind).unwrap().1;
    ensure!(ttl.is_none_or(f64::is_finite), "ttl_secs must be finite");
    let ttl = match (policy, ttl) {
        (Some(max), Some(requested)) => Some(requested.clamp(1., max)),
        (None, Some(requested)) => Some(requested.max(1.)),
        (max, None) => max,
    };
    Ok(ttl.map(|ttl| observed_at + ttl))
}

fn marked(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bridge_maintenance WHERE name = ?1)",
        [name],
        |row| row.get(0),
    )?)
}

fn mark(conn: &Connection, name: &str) -> Result<()> {
    conn.execute("INSERT INTO bridge_maintenance(name) VALUES (?1)", [name])?;
    Ok(())
}

pub(super) fn migrate(conn: &mut Connection) -> Result<()> {
    if marked(conn, RETENTION_MIGRATION)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !marked(&tx, RETENTION_MIGRATION)? {
        // The old schema did not distinguish an explicit 24-hour TTL from the
        // default. Upgrade both and retain shorter publisher-chosen expiries.
        for (kind, ttl) in KIND_RETENTION {
            tx.execute(
                "UPDATE bridge_items SET expires_at = observed_at + ?2
                 WHERE kind = ?1 AND expires_at = observed_at + ?3",
                params![kind.as_str(), ttl.unwrap_or(f64::INFINITY), LEGACY_TTL_SECS],
            )?;
        }
        mark(&tx, RETENTION_MIGRATION)?;
    }
    tx.commit()?;
    Ok(())
}

// Keep the existing NOT NULL SQLite column and its range indexes. SQL stores
// unbounded expiry as +infinity, while bridge items expose it as JSON null.
pub(super) fn insert_item(
    conn: &Connection,
    item: &BridgeItem,
    causal_depth: usize,
) -> Result<usize> {
    Ok(conn.execute(
        "INSERT INTO bridge_items (
            id, room, origin_session, origin_provider, kind, summary, data,
            to_session, trust, chain, caused_by, body_kind, body_bytes,
            observed_at, expires_at, origin_worktree, causal_depth
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
        ON CONFLICT(id) DO NOTHING",
        params![
            item.id,
            item.room,
            item.origin.session,
            item.origin.provider.as_str(),
            item.kind.as_str(),
            item.summary,
            serde_json::to_string(&item.data)?,
            item.to,
            item.trust.as_str(),
            serde_json::to_string(&item.chain)?,
            item.caused_by,
            item.body.as_ref().map(|b| b.kind.as_str()),
            item.body.as_ref().map(|b| b.bytes as i64),
            item.observed_at,
            item.expires_at.unwrap_or(f64::INFINITY),
            item.origin.worktree,
            causal_depth as i64,
        ],
    )?)
}

fn prune(conn: &Connection, now: f64) -> Result<()> {
    turns::prune(conn, now)?;
    conn.execute(
        "DELETE FROM bridge_turn_guards WHERE updated_at <= ?1",
        [now - PUSH_WINDOW_SECS],
    )?;
    conn.execute(
        "DELETE FROM bridge_inbox WHERE item_id IN (SELECT id FROM bridge_items WHERE expires_at <= ?1)",
        [now],
    )?;
    conn.execute(
        "DELETE FROM bridge_bodies WHERE item_id IN (SELECT id FROM bridge_items WHERE expires_at <= ?1)",
        [now],
    )?;
    conn.execute("DELETE FROM bridge_items WHERE expires_at <= ?1", [now])?;
    Ok(())
}

impl BridgeStore {
    pub(in crate::bridge) fn maintain_retention(&self, archive: &Path, now: f64) -> Result<usize> {
        let imported = self.import_archive(archive, now);
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            prune(&tx, now)?;
            tx.commit()?;
            Ok(())
        })?;
        imported
    }

    fn import_archive(&self, archive: &Path, now: f64) -> Result<usize> {
        self.with_conn(|conn| {
            if marked(conn, ARCHIVE_IMPORT)? || !archive.try_exists()? {
                return Ok(0);
            }
            let source = Connection::open_with_flags(archive, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let mut stmt = source.prepare(
                "SELECT i.seq, i.id, i.room, i.origin_session, i.origin_provider, i.kind,
                        i.summary, i.data, i.to_session, i.trust, i.chain, i.caused_by,
                        i.body_kind, i.body_bytes, i.observed_at, i.expires_at,
                        COALESCE(NULLIF(i.origin_worktree, ''), s.worktree, ''),
                        b.text, b.created_at
                 FROM bridge_items i
                 LEFT JOIN bridge_sessions s ON s.session = i.origin_session
                 LEFT JOIN bridge_bodies b ON b.item_id = i.id
                 ORDER BY i.seq",
            )?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if marked(&tx, ARCHIVE_IMPORT)? {
                return Ok(0);
            }
            let mut rows = stmt.query([])?;
            let mut imported = 0;
            while let Some(row) = rows.next()? {
                let mut item = row_to_item(row)?;
                if item.expires_at == Some(item.observed_at + LEGACY_TTL_SECS) {
                    item.expires_at = expires_at(item.kind, item.observed_at, None)?;
                }
                if item.expires_at.is_some_and(|at| at <= now) {
                    continue;
                }
                let body = row.get::<_, Option<String>>(17)?;
                if body.is_none() {
                    item.body = None;
                }
                // Source rows already passed the bridge sanitizer. Import only
                // item and body data, without enrolling peers or making inbox rows.
                imported += insert_item(&tx, &item, 0)?;
                if let (Some(meta), Some(body)) = (item.body, body) {
                    tx.execute(
                        "INSERT INTO bridge_bodies(item_id, text, bytes, created_at)
                         VALUES (?1, ?2, ?3, ?4) ON CONFLICT(item_id) DO NOTHING",
                        params![item.id, body, meta.bytes as i64, row.get::<_, f64>(18)?],
                    )?;
                    tx.execute(
                        "UPDATE bridge_items SET body_kind = ?2, body_bytes = ?3
                         WHERE id = ?1 AND body_kind IS NULL",
                        params![item.id, meta.kind.as_str(), meta.bytes as i64],
                    )?;
                }
            }
            mark(&tx, ARCHIVE_IMPORT)?;
            tx.commit()?;
            Ok(imported)
        })
    }
}
