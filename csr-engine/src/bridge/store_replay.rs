//! Durable offline delivery for exact addressed bridge items.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::{BridgeItem, BridgeStore, ItemKind, PIDLESS_IDLE_SECS};

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS bridge_offline_deliveries (
        item_id TEXT PRIMARY KEY REFERENCES bridge_items(id) ON DELETE CASCADE,
        recipient TEXT NOT NULL,
        provider TEXT
    );
    CREATE INDEX IF NOT EXISTS idx_bridge_offline_recipient
        ON bridge_offline_deliveries(recipient);
    CREATE INDEX IF NOT EXISTS idx_bridge_items_target_room_time
        ON bridge_items(to_session, room, observed_at);
";

pub(super) fn is_actionable(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Ask
            | ItemKind::Answer
            | ItemKind::Decision
            | ItemKind::Task
            | ItemKind::Blocker
            | ItemKind::WaitingOn
    )
}

/// Persist the send-time decision without creating a live inbox row or wake.
/// A null provider records that an exact addressed item was ineligible.
pub(super) fn record(
    conn: &Connection,
    item: &BridgeItem,
    recipients: &[String],
    fresh: bool,
    now: f64,
) -> Result<()> {
    let Some(recipient) = item
        .to
        .as_ref()
        .filter(|recipient| is_actionable(item.kind) && !recipients.contains(recipient))
    else {
        return Ok(());
    };
    conn.execute(
        "INSERT INTO bridge_offline_deliveries (item_id, recipient, provider)
         VALUES (?1, ?2, (
             SELECT s.provider FROM bridge_sessions s
             WHERE ?3 AND s.session = ?2 AND s.room = ?4 AND s.session != ?5
               AND ((s.reaped = 1 AND s.left_at IS NOT NULL) OR
                    (s.left_at IS NULL AND s.agent_pid IS NULL AND s.last_seen < ?6))
               AND (s.muted_until IS NULL OR s.muted_until <= ?7)
               AND NOT EXISTS (SELECT 1 FROM bridge_session_opt_outs WHERE session = s.session)
         ))",
        params![
            item.id,
            recipient,
            fresh,
            item.room,
            item.origin.session,
            now - PIDLESS_IDLE_SECS,
            now,
        ],
    )?;
    Ok(())
}

pub(in crate::bridge) struct BeforeReturn {
    pub(super) provider: String,
    pub(super) room: String,
    absent_since: Option<f64>,
    muted_until: Option<f64>,
    opted_out: bool,
}

pub(in crate::bridge) fn before_return(
    conn: &Connection,
    session: &str,
    now: f64,
) -> Result<Option<BeforeReturn>> {
    Ok(conn
        .query_row(
            "SELECT s.provider, s.room, CASE
             WHEN s.reaped = 1 THEN s.left_at
             WHEN s.left_at IS NULL AND s.agent_pid IS NULL AND s.last_seen < ?2
                 THEN s.last_seen + ?3
         END, s.muted_until,
         EXISTS(SELECT 1 FROM bridge_session_opt_outs WHERE session = s.session)
         FROM bridge_sessions s WHERE s.session = ?1",
            params![session, now - PIDLESS_IDLE_SECS, PIDLESS_IDLE_SECS],
            |r| {
                Ok(BeforeReturn {
                    provider: r.get(0)?,
                    room: r.get(1)?,
                    absent_since: r.get(2)?,
                    muted_until: r.get(3)?,
                    opted_out: r.get(4)?,
                })
            },
        )
        .optional()?)
}

/// Convert offline deliveries into ordinary pending inbox entries only after
/// enrollment has accepted the returning identity in its original room.
pub(in crate::bridge) fn restore(
    conn: &Connection,
    prior: Option<&BeforeReturn>,
    session: &str,
    provider: &str,
    room: &str,
    now: f64,
) -> Result<bool> {
    let Some(prior) = prior else {
        return Ok(false);
    };
    if prior.provider != provider || prior.room != room {
        discard(conn, session, now)?;
        return Ok(false);
    }
    let Some(absent_since) = prior.absent_since.filter(|_| !prior.opted_out) else {
        return Ok(false);
    };
    // Previous versions did not record a send-time decision. Recover only
    // items sent during this known absence, without overriding any receipt.
    conn.execute(
        "INSERT INTO bridge_offline_deliveries (item_id, recipient, provider)
         SELECT i.id, ?1, CASE WHEN ?6 IS NULL OR i.observed_at >= ?6 THEN ?5 END
         FROM bridge_items i
         WHERE i.to_session = ?1 AND i.room = ?2 AND i.origin_session != ?1
           AND i.observed_at >= ?3 AND i.observed_at <= ?4 AND i.expires_at > ?4
           AND i.kind IN ('ask', 'answer', 'decision', 'task', 'blocker', 'waiting_on')
           AND NOT EXISTS (
               SELECT 1 FROM bridge_inbox b WHERE b.recipient = ?1 AND b.item_id = i.id
           )
         ON CONFLICT(item_id) DO NOTHING",
        params![
            session,
            room,
            absent_since,
            now,
            provider,
            prior.muted_until
        ],
    )?;
    conn.execute(
        "INSERT INTO bridge_inbox (recipient, item_id, state)
         SELECT d.recipient, d.item_id, 'pending'
         FROM bridge_offline_deliveries d JOIN bridge_items i ON i.id = d.item_id
         WHERE d.recipient = ?1 AND d.provider = ?2 AND i.room = ?3
           AND i.expires_at > ?4 AND (?5 IS NULL OR ?5 <= ?4)
         ON CONFLICT(recipient, item_id) DO NOTHING",
        params![session, provider, room, now, prior.muted_until],
    )?;
    super::has_pending_addressed_conn(conn, session, now)
}

pub(super) fn discard(conn: &Connection, session: &str, now: f64) -> Result<()> {
    conn.execute(
        "UPDATE bridge_inbox SET state = 'acked', acked_at = COALESCE(acked_at, ?2)
         WHERE recipient = ?1 AND state != 'acked' AND item_id IN (
             SELECT item_id FROM bridge_offline_deliveries WHERE recipient = ?1
         )",
        params![session, now],
    )?;
    conn.execute(
        "UPDATE bridge_offline_deliveries SET provider = NULL
         WHERE recipient = ?1 AND provider IS NOT NULL",
        [session],
    )?;
    Ok(())
}

fn available(conn: &Connection) -> Result<bool> {
    if !conn.is_readonly("main")? {
        return Ok(true);
    }
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'bridge_offline_deliveries')",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn is_replay(conn: &Connection, session: &str, item_id: &str) -> Result<bool> {
    if !available(conn)? {
        return Ok(false);
    }
    Ok(conn.query_row(
        "SELECT EXISTS(
             SELECT 1 FROM bridge_offline_deliveries
             WHERE item_id = ?1 AND recipient = ?2 AND provider IS NOT NULL
         )",
        params![item_id, session],
        |row| row.get(0),
    )?)
}

impl BridgeStore {
    /// Settle only replay entries actually selected for an MCP response.
    /// A false value means the entry is no longer pending for this caller.
    pub(crate) fn settle_replay_page(
        &self,
        session: &str,
        room: &str,
        item_ids: &[&str],
        now: f64,
    ) -> Result<HashMap<String, bool>> {
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut settled = HashMap::new();
            for id in item_ids {
                let marked = tx.query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM bridge_offline_deliveries WHERE item_id = ?1 AND recipient = ?2
                     )",
                    params![id, session],
                    |r| r.get::<_, bool>(0),
                )?;
                if !marked {
                    continue;
                }
                let changed = tx.execute(
                    "UPDATE bridge_inbox SET state = 'pulled'
                     WHERE item_id = ?1 AND recipient = ?2 AND state = 'pending' AND EXISTS (
                         SELECT 1 FROM bridge_offline_deliveries d
                         JOIN bridge_items i ON i.id = d.item_id
                         JOIN bridge_sessions s ON s.session = d.recipient AND s.provider = d.provider
                         WHERE d.item_id = ?1 AND d.recipient = ?2
                           AND i.room = ?3 AND s.room = ?3 AND i.expires_at > ?4
                           AND s.left_at IS NULL AND (s.muted_until IS NULL OR s.muted_until <= ?4)
                     )",
                    params![id, session, room, now],
                )?;
                settled.insert((*id).to_owned(), changed != 0);
            }
            tx.commit()?;
            Ok(settled)
        })
    }
}

/// Existing active notes keep the push window. An eligible replay queued by
/// the returning enrollment keeps its own TTL instead.
pub(super) fn age_filter(conn: &Connection, cutoff: &str) -> Result<String> {
    let ordinary = format!("i.observed_at > {cutoff}");
    if !available(conn)? {
        return Ok(ordinary);
    }
    Ok(format!(
        "({ordinary} OR EXISTS (
            SELECT 1 FROM bridge_offline_deliveries d
            JOIN bridge_sessions s ON s.session = d.recipient AND s.provider = d.provider
            WHERE d.item_id = i.id AND d.recipient = b.recipient AND s.room = i.room
        ))"
    ))
}

/// The default inbox pull consumes replay entries. Explicit history and
/// by-ID reads continue to use their ordinary visibility rules.
pub(super) fn pull_filter(conn: &Connection, history: bool) -> Result<&'static str> {
    if history || !available(conn)? {
        return Ok("observed_at >= ?5");
    }
    Ok("(
        (observed_at >= ?5 AND NOT EXISTS (
            SELECT 1 FROM bridge_offline_deliveries d
            WHERE d.item_id = bridge_items.id AND d.recipient = ?4
        )) OR EXISTS (
            SELECT 1 FROM bridge_offline_deliveries d
            JOIN bridge_sessions s ON s.session = d.recipient AND s.provider = d.provider
            JOIN bridge_inbox b ON b.recipient = d.recipient AND b.item_id = d.item_id
            WHERE d.item_id = bridge_items.id AND d.recipient = ?4 AND b.state = 'pending'
        )
    )")
}
