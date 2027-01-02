use std::collections::HashMap;

use rusqlite::params;
use serde_json::json;

use super::{
    load_deliveries, load_item_by_id, sanitize_body, sanitize_summary, BridgeItem, BridgeStore,
    Connection, ItemKind, ItemView, OptionalExtension, Origin, Provider, PublishRequest, Result,
    SessionRecord, Trust, PUSH_WINDOW_SECS,
};
use crate::bridge::item::{turn_summary_from_prompt, BodyKind};

pub(super) const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS bridge_turns (
    id INTEGER PRIMARY KEY,
    room TEXT NOT NULL,
    session TEXT NOT NULL,
    key TEXT NOT NULL,
    provider TEXT NOT NULL,
    prompt TEXT,
    started_at REAL,
    ended_at REAL,
    running_tool TEXT,
    updated_at REAL NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    UNIQUE(room, session, key)
);
CREATE INDEX IF NOT EXISTS idx_bridge_turns_room ON bridge_turns(room, updated_at DESC);
CREATE TABLE IF NOT EXISTS bridge_turn_items (
    item_id TEXT PRIMARY KEY REFERENCES bridge_items(id) ON DELETE CASCADE,
    turn_id INTEGER NOT NULL REFERENCES bridge_turns(id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_bridge_turn_items_turn ON bridge_turn_items(turn_id);
";

#[derive(Clone, Default)]
pub(crate) struct TurnActivity {
    pub working_since: Option<f64>,
    pub has_open_turn: bool,
    pub event_id: Option<String>,
    pub observed_at: Option<f64>,
}

pub(crate) struct PaneTurn {
    pub id: i64,
    pub session: String,
    pub provider: Provider,
    pub prompt: Option<String>,
    pub started_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub running_tool: Option<String>,
    pub updated_at: f64,
    pub items: Vec<ItemView>,
}

impl BridgeStore {
    /// Capture a one-line prompt and the actual beginning of its turn.
    pub fn begin_turn(
        &self,
        room: &str,
        origin: &Origin,
        key: &str,
        prompt: Option<&str>,
        now: f64,
    ) -> Result<()> {
        let prompt = prompt
            .and_then(|s| sanitize_body(s, false).ok())
            .map(|(s, _)| turn_summary_from_prompt(&s, ""))
            .and_then(|s| sanitize_summary(&s).ok().map(|(s, _)| s));
        self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // Replays may fill a known turn's missing prompt but never reopen it.
            // A newer genuine start supersedes a turn whose end hook was missed.
            tx.execute(
                "UPDATE bridge_turns
                 SET ended_at = ?4, updated_at = MAX(updated_at, ?4),
                     running_tool = NULL, revision = revision + 1
                 WHERE room = ?1 AND session = ?2 AND key != ?3
                   AND started_at < ?4 AND ended_at IS NULL",
                params![room, origin.session, key, now],
            )?;
            tx.execute(
                "INSERT INTO bridge_turns
                   (room, session, key, provider, prompt, started_at, ended_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                   (SELECT MIN(started_at) FROM bridge_turns
                    WHERE room = ?1 AND session = ?2 AND started_at > ?6), ?6)
                 ON CONFLICT(room, session, key) DO UPDATE SET
                   prompt = COALESCE(bridge_turns.prompt, excluded.prompt),
                   started_at = COALESCE(bridge_turns.started_at, excluded.started_at),
                   revision = revision + 1
                 WHERE (bridge_turns.prompt IS NULL AND excluded.prompt IS NOT NULL)
                    OR bridge_turns.started_at IS NULL",
                params![
                    room,
                    origin.session,
                    key,
                    origin.provider.as_str(),
                    prompt,
                    now
                ],
            )?;
            prune(&tx, now)?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn open_turn_key(&self, room: &str, session: &str) -> Result<Option<String>> {
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT key FROM bridge_turns
                 WHERE room = ?1 AND session = ?2 AND ended_at IS NULL AND started_at IS NOT NULL
                 ORDER BY started_at DESC, id DESC LIMIT 1",
                params![room, session],
                |r| r.get(0),
            )
            .optional()
            .map_err(Into::into)
        })
    }

    /// Share the sanitized reply itself with room peers. Subscriber transcripts
    /// remain separate and never use the peer reply channel.
    pub fn record_turn_reply(
        &self,
        room: &str,
        origin: &Origin,
        key: &str,
        reply: &str,
        now: f64,
    ) -> Result<bool> {
        self.record_turn_reply_at(room, origin, key, reply, now, now)
    }

    pub(in crate::bridge) fn record_turn_reply_at(
        &self,
        room: &str,
        origin: &Origin,
        key: &str,
        reply: &str,
        observed_at: f64,
        now: f64,
    ) -> Result<bool> {
        let (body, _) = sanitize_body(reply, false)?;
        if body.trim().is_empty() {
            return Ok(false);
        }
        let summary = first_sentence(&body);
        self.publish_with_turn(
            PublishRequest {
                room: room.to_owned(),
                origin: origin.clone(),
                kind: ItemKind::Turn,
                summary,
                data: json!({"channel": "peer_reply"}),
                to: None,
                body: Some((BodyKind::Transcript, body)),
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: format!("peer-reply:{key}"),
                caused_by: None,
                observed_at,
                ttl_secs: None,
            },
            self.path.parent(),
            Some(key),
            true,
            now,
            false,
        )
        .map(|out| out.created)
    }

    pub fn finish_turn(
        &self,
        room: &str,
        origin: &Origin,
        key: &str,
        reply: Option<&str>,
        now: f64,
    ) -> Result<()> {
        let resolved_key = self.with_conn(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let key_existed: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_turns WHERE room = ?1 AND session = ?2 AND key = ?3)",
                params![room, origin.session, key],
                |r| r.get(0),
            )?;
            let matched_open: Option<(i64, String)> = if origin.provider == Provider::Agy && !key_existed {
                // Reserve this fallback once, even if a replay sees a different open turn.
                // A stop-only row has no prompt or start and expires with the turn ledger.
                if tx.execute(
                    "INSERT OR IGNORE INTO bridge_turns (room, session, key, provider, ended_at, updated_at)
                     VALUES (?1, ?2, 'agy-stop:' || ?3, 'agy', ?4, ?4)",
                    params![room, origin.session, key, now],
                )? == 0 {
                    return Ok(None);
                }
                tx.query_row(
                    "SELECT id, key FROM bridge_turns
                     WHERE room = ?1 AND session = ?2 AND provider = 'agy'
                       AND ended_at IS NULL AND (started_at IS NULL OR started_at <= ?3)
                     ORDER BY COALESCE(started_at, updated_at) DESC, id DESC
                     LIMIT 1",
                    params![room, origin.session, now],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
            } else {
                None
            };
            let resolved_key = if let Some((open_id, open_key)) = matched_open {
                tx.execute(
                    "UPDATE bridge_turns
                     SET ended_at = ?2, running_tool = NULL,
                         updated_at = MAX(updated_at, ?2), revision = revision + 1
                     WHERE id = ?1",
                    params![open_id, now],
                )?;
                open_key
            } else {
                tx.execute(
                    "INSERT INTO bridge_turns (room, session, key, provider, ended_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?5)
                     ON CONFLICT(room, session, key) DO UPDATE SET
                       ended_at = excluded.ended_at, running_tool = NULL,
                       updated_at = MAX(bridge_turns.updated_at, excluded.updated_at),
                       revision = revision + 1
                     WHERE (bridge_turns.ended_at IS NULL OR excluded.ended_at < bridge_turns.ended_at)
                       AND (bridge_turns.started_at IS NULL OR excluded.ended_at >= bridge_turns.started_at)",
                    params![room, origin.session, key, origin.provider.as_str(), now],
                )?;
                key.to_owned()
            };
            prune(&tx, now)?;
            tx.commit()?;
            Ok(Some(resolved_key))
        })?;
        if let (Some(reply), Some(resolved_key)) = (reply, resolved_key) {
            self.record_turn_reply(room, origin, &resolved_key, reply, now)?;
        }
        Ok(())
    }

    pub fn record_turn_tool(
        &self,
        room: &str,
        origin: &Origin,
        key: &str,
        tool: Option<&str>,
        now: f64,
    ) -> Result<()> {
        let tool = tool.and_then(|s| sanitize_summary(s).ok().map(|(s, _)| s));
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_turns
                 SET running_tool = ?4, updated_at = MAX(updated_at, ?5), revision = revision + 1
                 WHERE room = ?1 AND session = ?2 AND key = ?3 AND ended_at IS NULL
                   AND running_tool IS NOT ?4",
                params![room, origin.session, key, tool, now],
            )?;
            Ok(())
        })
    }
}

fn first_sentence(body: &str) -> String {
    let line = turn_summary_from_prompt(body, "Reply");
    let cut = line
        .char_indices()
        .find(|(i, c)| {
            matches!(*c, '.' | '?' | '!') && line[*i + 1..].starts_with(char::is_whitespace)
        })
        .map_or(line.len(), |(i, _)| i + 1);
    line[..cut].to_owned()
}

/// Items the lead monitor posts on the room's behalf carry `Trust::Observed` and a monitor
/// marker. They must not link into a session's open turn or refresh its activity timestamp.
fn is_monitor_item(item: &BridgeItem) -> bool {
    item.trust == Trust::Observed
        && (item.data["monitor"] == true
            || item.data["auto_handoff"] == true
            || item.data["lead_election_notice"] == true
            || item.data["local_weekly_gate"] == true)
}

pub(super) fn link_item(
    conn: &Connection,
    item: &BridgeItem,
    explicit_key: Option<&str>,
    peer_reply: bool,
) -> Result<()> {
    if item.kind == ItemKind::ContextState
        || (item.kind.is_stream_only() && !peer_reply)
        || is_monitor_item(item)
    {
        return Ok(());
    }
    let key = explicit_key.or(item.data["turn_id"].as_str());
    if let Some(key) = key.filter(|_| peer_reply) {
        conn.execute(
            "INSERT OR IGNORE INTO bridge_turns (room, session, key, provider, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                item.room,
                item.origin.session,
                key,
                item.origin.provider.as_str(),
                item.observed_at
            ],
        )?;
    }
    let turn_id: Option<i64> = conn
        .query_row(
            "SELECT id FROM bridge_turns
         WHERE room = ?1 AND session = ?2
           AND ((?3 IS NOT NULL AND key = ?3)
                OR (?3 IS NULL AND started_at <= ?4 AND (ended_at IS NULL OR ended_at >= ?4)))
         ORDER BY started_at DESC, id DESC LIMIT 1",
            params![item.room, item.origin.session, key, item.observed_at],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = turn_id {
        conn.execute(
            "INSERT INTO bridge_turn_items (item_id, turn_id) VALUES (?1, ?2)",
            params![item.id, id],
        )?;
        conn.execute(
            "UPDATE bridge_turns SET updated_at = MAX(updated_at, ?2), revision = revision + 1
             WHERE id = ?1",
            params![id, item.observed_at],
        )?;
    }
    Ok(())
}

pub(super) fn prune(conn: &Connection, now: f64) -> Result<()> {
    conn.execute(
        "DELETE FROM bridge_turns WHERE updated_at <= ?1",
        params![now - PUSH_WINDOW_SECS],
    )?;
    Ok(())
}

pub(super) fn room_turn_fingerprint(conn: &Connection, room: &str) -> Result<(i64, i64)> {
    conn.query_row(
        "SELECT COALESCE(MAX(id), 0), COALESCE(SUM(revision), 0)
         FROM bridge_turns WHERE room = ?1",
        [room],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .map_err(Into::into)
}

pub(super) fn room_turns(
    conn: &Connection,
    room: &str,
    viewer: Option<&str>,
    peers: &[SessionRecord],
    now: f64,
) -> Result<(Vec<PaneTurn>, HashMap<String, TurnActivity>)> {
    let mut activity = HashMap::<String, TurnActivity>::new();
    {
        let mut recent = conn.prepare(
            "SELECT id, session, started_at, ended_at, revision, updated_at
             FROM bridge_turns
             WHERE room = ?1 AND (updated_at > ?2 OR (started_at IS NOT NULL AND ended_at IS NULL))
             ORDER BY updated_at DESC, id DESC",
        )?;
        for row in recent.query_map(params![room, now - PUSH_WINDOW_SECS], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<f64>>(2)?,
                r.get::<_, Option<f64>>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, f64>(5)?,
            ))
        })? {
            let (id, session, start, end, revision, updated_at) = row?;
            let peer = peers.iter().find(|p| p.session == session);
            if viewer == Some(session.as_str()) || peer.is_some() {
                let has_open_turn = start.is_some() && end.is_none();
                let open_since = start.filter(|_| {
                    end.is_none()
                        && crate::bridge::standing::open_turn_active(
                            updated_at,
                            now,
                            peer.and_then(|p| p.agent_pid),
                            peer.and_then(|p| p.agent_started_at),
                        )
                });
                let activity = activity.entry(session).or_insert_with(|| TurnActivity {
                    working_since: None,
                    has_open_turn: false,
                    event_id: Some(format!("turn:{id}:{revision}")),
                    observed_at: None,
                });
                activity.has_open_turn |= has_open_turn;
                if open_since > activity.working_since {
                    activity.working_since = open_since;
                }
            }
        }
        let mut latest_items = conn.prepare(
            "SELECT origin_session,
                    MAX(seq) FILTER (WHERE kind != 'context_state'
                      AND (kind != 'turn' OR json_extract(data, '$.channel') = 'peer_reply')
                      AND NOT (trust = 'observed' AND (
                        COALESCE(json_extract(data, '$.monitor'), 0) = 1
                        OR COALESCE(json_extract(data, '$.auto_handoff'), 0) = 1
                        OR COALESCE(json_extract(data, '$.lead_election_notice'), 0) = 1
                        OR COALESCE(json_extract(data, '$.local_weekly_gate'), 0) = 1
                      ))),
                    MAX(observed_at) FILTER (WHERE observed_at <= ?2
                      AND NOT (trust = 'observed' AND (
                        COALESCE(json_extract(data, '$.monitor'), 0) = 1
                        OR COALESCE(json_extract(data, '$.auto_handoff'), 0) = 1
                        OR COALESCE(json_extract(data, '$.lead_election_notice'), 0) = 1
                        OR COALESCE(json_extract(data, '$.local_weekly_gate'), 0) = 1
                      )))
             FROM bridge_items WHERE room = ?1 AND expires_at > ?2
               AND (to_session IS NULL OR to_session = ?3 OR origin_session = ?3)
             GROUP BY origin_session",
        )?;
        for row in latest_items.query_map(params![room, now, viewer], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<f64>>(2)?,
            ))
        })? {
            let (session, sequence, observed_at) = row?;
            if viewer == Some(session.as_str()) || peers.iter().any(|p| p.session == session) {
                let activity = activity.entry(session).or_default();
                activity.observed_at = observed_at;
                if let Some(sequence) = sequence {
                    activity
                        .event_id
                        .get_or_insert_with(String::new)
                        .push_str(&format!(";item:{sequence}"));
                }
            }
        }
    }

    let mut stmt = conn.prepare(ROOM_TURN_ORDER)?;
    let turns = stmt.query_map(params![room, now - PUSH_WINDOW_SECS, viewer, now], |row| {
        let provider: String = row.get(2)?;
        Ok(PaneTurn {
            id: row.get(0)?,
            session: row.get(1)?,
            provider: Provider::parse(&provider).ok_or(rusqlite::Error::InvalidQuery)?,
            prompt: row.get(3)?,
            started_at: row.get(4)?,
            ended_at: row.get(5)?,
            running_tool: row.get(6)?,
            updated_at: row.get(7)?,
            items: Vec::new(),
        })
    })?;
    let mut items = conn.prepare(
        "SELECT i.id FROM bridge_turn_items l JOIN bridge_items i ON i.id = l.item_id
         WHERE l.turn_id = ?1 AND i.expires_at > ?2
           AND (i.to_session IS NULL OR i.to_session = ?3 OR i.origin_session = ?3)
         ORDER BY i.seq DESC",
    )?;
    let mut output = Vec::new();
    for row in turns {
        let mut turn = row?;
        for id in items.query_map(params![turn.id, now, viewer], |r| r.get::<_, String>(0))? {
            let id = id?;
            if let Some(item) = load_item_by_id(conn, &id)? {
                let deliveries = load_deliveries(conn, &id, now)?;
                turn.items.push(ItemView { item, deliveries });
            }
        }
        output.push(turn);
    }
    Ok((output, activity))
}

const ROOM_TURN_ORDER: &str =
    "SELECT id, session, provider, prompt, started_at, ended_at, running_tool, updated_at
         FROM bridge_turns t WHERE t.room = ?1
           AND (t.updated_at > ?2 OR (t.started_at IS NOT NULL AND t.ended_at IS NULL))
         ORDER BY t.id IN (
             SELECT l.turn_id FROM bridge_turn_items l
             JOIN bridge_items i ON i.id = l.item_id
             JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = ?3
             WHERE i.to_session = ?3 AND b.state != 'acked'
               AND i.kind IN ('ask', 'task', 'decision', 'blocker') AND i.expires_at > ?4
         ) DESC, (t.ended_at IS NULL) DESC, t.updated_at DESC, t.id DESC
         LIMIT 50";

#[cfg(test)]
#[path = "store_turn_order_tests.rs"]
mod order_tests;
