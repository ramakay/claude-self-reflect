use super::{
    history, load_deliveries, load_item_by_id, reap_dead_sessions_conn, row_to_item,
    row_to_session, scope, BridgeStore, Connection, ItemView, OptionalExtension, PaneTurn, Result,
    RoomSnapshot, SessionRecord, TurnActivity, HOOK_BUSY, PIDLESS_IDLE_SECS, PUSH_WINDOW_SECS,
};
use crate::bridge::duck_verdict;
use rusqlite::params;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Default)]
pub(crate) struct PaneAttention {
    /// Addressed, actionable unread items, newest first, independent of the history limit.
    pub waiting: Vec<String>,
    pub earlier: HashSet<String>,
    pub next_change: Option<f64>,
}

#[derive(Default)]
pub(crate) struct PaneRoomItems {
    pub attention: PaneAttention,
    pub folded_updates: usize,
    pub context_percent: HashMap<String, (f64, f64)>,
    pub recent: Vec<String>,
    pub arrival: Option<String>,
    pub turns: Vec<PaneTurn>,
    pub activity: HashMap<String, TurnActivity>,
}

/// The off card still shows live enrolled peers. Read only the session table, without
/// running migrations, reaping sessions, or querying items and inboxes.
pub(crate) fn read_room_peers(path: &Path, room: &str, now: f64) -> Result<Vec<SessionRecord>> {
    let conn = crate::bridge::reader::Reader::open(path)?;
    conn.busy_timeout(HOOK_BUSY)?;
    let mut peers = room_peers(&conn, room, now)?;
    peers.retain(|p| {
        p.agent_pid
            .is_none_or(|pid| scope::is_agent_process_alive(pid, p.agent_started_at))
    });
    Ok(peers)
}

pub(crate) fn room_peers(conn: &Connection, room: &str, now: f64) -> Result<Vec<SessionRecord>> {
    let mut stmt = conn.prepare(
        "SELECT session, provider, room, worktree, agent_pid, agent_started_at, last_seen, muted_until, left_at
         FROM bridge_sessions
         WHERE room = ?1
           AND left_at IS NULL
           AND (agent_pid IS NOT NULL OR last_seen >= ?2)
         ORDER BY last_seen DESC, session",
    )?;
    let peers = stmt
        .query_map(params![room, now - PIDLESS_IDLE_SECS], row_to_session)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(peers)
}

impl BridgeStore {
    /// Recent room joins and departures have actual timestamps in the enrollment record.
    pub fn room_lifecycle(&self, room: &str, now: f64) -> Result<Vec<(String, f64, String)>> {
        self.with_conn(|conn| {
            let (joined, reaped): (bool, bool) = conn.query_row("SELECT
                EXISTS(SELECT 1 FROM pragma_table_info('bridge_sessions') WHERE name = 'joined_at'),
                EXISTS(SELECT 1 FROM pragma_table_info('bridge_sessions') WHERE name = 'reaped')", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let sql = if joined { "SELECT provider, at, event FROM (
                SELECT provider, joined_at AS at, 'joined' AS event FROM bridge_sessions WHERE room = ?1
                UNION ALL SELECT provider, left_at AS at, CASE WHEN reaped THEN 'ended' ELSE 'left' END AS event FROM bridge_sessions WHERE room = ?1
            ) WHERE at >= ?2 AND at <= ?3 ORDER BY at DESC LIMIT 50" } else if reaped {
                "SELECT provider, left_at, CASE WHEN reaped THEN 'ended' ELSE 'left' END FROM bridge_sessions WHERE room = ?1 AND left_at >= ?2 AND left_at <= ?3 ORDER BY left_at DESC LIMIT 50"
            } else {
                "SELECT provider, left_at, 'left' FROM bridge_sessions WHERE room = ?1 AND left_at >= ?2 AND left_at <= ?3 ORDER BY left_at DESC LIMIT 50"
            };
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(params![room, now - 86400., now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
    }

    /// Read room state (active peers, unread count for `viewer_session`, newest items).
    pub fn room_snapshot(
        &self,
        room: &str,
        viewer_session: Option<&str>,
        limit: usize,
        now: f64,
    ) -> Result<RoomSnapshot> {
        self.read_room(room, viewer_session, limit, now, false)
            .map(|(room, _)| room)
    }

    /// Count active direct deliveries without changing delivery or session state.
    pub(crate) fn pending_for_recipient(
        &self,
        room: &str,
        recipient: &str,
        now: f64,
    ) -> Result<u64> {
        self.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_inbox b
                 JOIN bridge_items i ON i.id = b.item_id
                 WHERE b.recipient = ?1 AND i.room = ?2 AND b.state = 'pending'
                   AND i.expires_at > ?3",
                params![recipient, room, now],
                |row| row.get(0),
            )?;
            Ok(count.max(0) as u64)
        })
    }

    pub(crate) fn pane_room_snapshot(
        &self,
        room: &str,
        viewer_session: Option<&str>,
        limit: usize,
        now: f64,
    ) -> Result<(RoomSnapshot, PaneRoomItems)> {
        self.read_room(room, viewer_session, limit, now, true)
    }

    fn read_room(
        &self,
        room: &str,
        viewer: Option<&str>,
        limit: usize,
        now: f64,
        for_pane: bool,
    ) -> Result<(RoomSnapshot, PaneRoomItems)> {
        let (snap, card, reaped, persisted) = self.with_conn(|conn| {
            let (dead, persisted) = reap_dead_sessions_conn(conn, Some(room), now)?;
            let read = conn.transaction()?;
            let mut peers = room_peers(&read, room, now)?;
            if !persisted && !dead.is_empty() {
                peers.retain(|p| !dead.contains(&p.session));
            }

            let unread_count = if let Some(viewer) = viewer {
                let all: i64 = read.query_row(
                    "SELECT COUNT(*)
                     FROM bridge_inbox b
                     JOIN bridge_items i ON i.id = b.item_id
                     WHERE b.recipient = ?1
                       AND i.room = ?2
                       AND i.expires_at > ?3
                       AND i.observed_at > ?5
                       AND i.kind != 'context_state'
                       AND (i.kind != 'turn' OR (?4 != 0 AND json_extract(i.data, '$.channel') = 'peer_reply'))
                       AND (?4 = 0 OR i.origin_session NOT IN (?6, ?7))
                       AND b.state != 'acked'",
                    params![
                        viewer,
                        room,
                        now,
                        for_pane,
                        now - PUSH_WINDOW_SECS,
                        duck_verdict::SENDER,
                        duck_verdict::PANE_SENDER
                    ],
                    |r| r.get(0),
                )?;
                usize::try_from(all).unwrap_or(0)
            } else {
                0
            };
            let mut items = room_items(&read, room, viewer, now, limit, for_pane)?;
            let card = if for_pane {
                let mut card = pane_items(&read, room, viewer, now, &peers, &mut items)?;
                (card.turns, card.activity) = super::turns::room_turns(&read, room, viewer, &peers, now)?;
                card
            } else {
                PaneRoomItems::default()
            };
            read.commit()?;
            Ok((
                RoomSnapshot {
                    peers,
                    unread_count,
                    items,
                },
                card,
                dead,
                persisted,
            ))
        })?;
        if persisted {
            self.clear_reaped_markers(&reaped);
        }
        Ok((snap, card))
    }
}

fn room_items(
    conn: &Connection,
    room: &str,
    viewer: Option<&str>,
    now: f64,
    limit: usize,
    for_pane: bool,
) -> Result<Vec<ItemView>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT seq, id, room, origin_session, origin_provider, kind,
                summary, data, to_session, trust, chain, caused_by,
                body_kind, body_bytes, observed_at, expires_at,
                COALESCE(NULLIF(origin_worktree, ''), (SELECT s.worktree FROM bridge_sessions s WHERE s.session = bridge_items.origin_session), '')
         FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND observed_at > ?5
           AND (?4 = 0 OR kind != 'context_state')
           AND (kind != 'turn' OR (?4 != 0 AND json_extract(data, '$.channel') = 'peer_reply'))
         ORDER BY seq DESC
         LIMIT ?3",
    )?;
    let (sql_limit, cutoff) = if for_pane {
        (-1, f64::NEG_INFINITY)
    } else {
        (limit as i64, now - PUSH_WINDOW_SECS)
    };
    let mut ranked = stmt
        .query_map(params![room, now, sql_limit, for_pane, cutoff], row_to_item)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if for_pane {
        history::rank(conn, room, viewer, &mut ranked, now)?;
    }
    let mut items = Vec::new();
    for item in ranked.into_iter().take(limit) {
        let deliveries = load_deliveries(conn, &item.id, now)?;
        items.push(ItemView { item, deliveries });
    }
    Ok(items)
}

fn pane_items(
    conn: &Connection,
    room: &str,
    viewer: Option<&str>,
    now: f64,
    peers: &[SessionRecord],
    items: &mut Vec<ItemView>,
) -> Result<PaneRoomItems> {
    // Subscriber transcripts stay private. The separate hook-observed final
    // reply may participate as an ordinary peer item.
    let mut attention = PaneAttention::default();
    // A dream is asked of the agent alone: it never waits for the person.
    let mut requests = conn.prepare(
        "SELECT i.id, i.origin_session, i.observed_at, b.state != 'acked' FROM bridge_items i
         JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = i.to_session
         WHERE i.room = ?1 AND i.expires_at > ?2 AND i.to_session = ?3 AND i.observed_at > ?4
           AND i.origin_session NOT IN (?3, ?5, ?6)
           AND i.kind IN ('ask','task','decision','blocker')
           AND i.id NOT IN (SELECT caused_by FROM bridge_items
               WHERE room = ?1 AND origin_session = ?3 AND kind = 'answer' AND caused_by IS NOT NULL)
         ORDER BY i.seq DESC",
    )?;
    let (duck, pane) = (duck_verdict::SENDER, duck_verdict::PANE_SENDER);
    let asked = params![room, now, viewer, now - PUSH_WINDOW_SECS, duck, pane];
    for request in requests.query_map(asked, |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })? {
        let (id, sender, at, unread) = request?;
        let deadline = at + 7200.;
        let live = peers.iter().any(|p| p.session == sender);
        if !live && now >= deadline {
            attention.earlier.insert(id);
        } else if unread {
            attention.waiting.push(id);
            if !live {
                attention.next_change =
                    Some(attention.next_change.map_or(deadline, |d| d.min(deadline)));
            }
        }
    }
    let waiting = attention.waiting.first();
    let arrival: Option<String> = conn
        .query_row(
            "SELECT id FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND to_session = ?3 AND observed_at > ?4
           AND origin_session != ?3 AND kind NOT IN ('turn', 'context_state')
         ORDER BY observed_at DESC, seq DESC LIMIT 1",
            params![room, now, viewer, now - PUSH_WINDOW_SECS],
            |r| r.get(0),
        )
        .optional()?;
    let mut recent_stmt = conn.prepare(
        "SELECT id FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND kind != 'context_state' AND observed_at > ?5
           AND (kind != 'turn' OR json_extract(data, '$.channel') = 'peer_reply')
           AND id IS NOT ?3 AND origin_session IS NOT ?4
           AND (to_session IS NULL OR to_session = ?4)
         ORDER BY observed_at DESC, seq DESC",
    )?;
    let recent: Vec<String> = recent_stmt
        .query_map(
            params![room, now, waiting, viewer, now - PUSH_WINDOW_SECS],
            |r| r.get::<_, String>(0),
        )?
        .filter(|id| !id.as_ref().is_ok_and(|id| attention.earlier.contains(id)))
        .take(2)
        .collect::<rusqlite::Result<_>>()?;

    // Keep the Bridge page's window. Add any older card items so both use the same popup indices.
    let mut loaded: HashSet<String> = items.iter().map(|v| v.item.id.clone()).collect();
    for id in attention.waiting.iter().chain(&recent).chain(&arrival) {
        if loaded.insert(id.clone()) {
            if let Some(item) = load_item_by_id(conn, id)? {
                let deliveries = load_deliveries(conn, id, now)?;
                items.push(ItemView { item, deliveries });
            }
        }
    }
    let folded_updates: i64 = conn.query_row(
        "SELECT COUNT(*) FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND kind = 'context_state'",
        params![room, now],
        |r| r.get(0),
    )?;
    let mut context_stmt = conn.prepare(
        "SELECT origin_session, data, observed_at FROM bridge_items
         WHERE room = ?1 AND expires_at > ?2 AND kind = 'context_state'
           AND origin_provider = 'codex' AND observed_at <= ?2
         ORDER BY observed_at DESC, seq DESC",
    )?;
    let mut context_percent = HashMap::new();
    for row in context_stmt.query_map(params![room, now], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
        ))
    })? {
        let (session, data, at) = row?;
        if let Some(percent) = serde_json::from_str::<serde_json::Value>(&data)
            .ok()
            .and_then(|v| v["pct"].as_f64())
        {
            context_percent.entry(session).or_insert((at, percent));
        }
    }
    Ok(PaneRoomItems {
        attention,
        folded_updates: usize::try_from(folded_updates).unwrap_or(0),
        context_percent,
        recent,
        arrival,
        ..PaneRoomItems::default()
    })
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::bridge::{
        item::{Origin, Provider},
        store,
    };

    #[test]
    fn enrollment_records_join_and_leave_without_turning_heartbeats_into_joins() {
        let temp = tempfile::tempdir().unwrap();
        let db = BridgeStore::open(&temp.path().join("bridge.db")).unwrap();
        let room = crate::bridge::item::room_id("/fixture/.git");
        let origin = Origin {
            provider: Provider::Codex,
            session: "fixture".into(),
            worktree: "/fixture".into(),
        };
        store::explicit_join(&db, &room, &origin, None, 100.).unwrap();
        store::explicit_join(&db, &room, &origin, None, 120.).unwrap();
        assert_eq!(
            db.room_lifecycle(&room, 130.).unwrap(),
            [("codex".into(), 100., "joined".into())]
        );
        db.mark_session_left("fixture", 140.).unwrap();
        assert_eq!(
            db.room_lifecycle(&room, 150.).unwrap(),
            [
                ("codex".into(), 140., "left".into()),
                ("codex".into(), 100., "joined".into())
            ]
        );
        store::explicit_join(&db, &room, &origin, None, 160.).unwrap();
        assert_eq!(
            db.room_lifecycle(&room, 170.).unwrap(),
            [("codex".into(), 160., "joined".into())]
        );
        db.with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_sessions SET joined_at=NULL WHERE session='fixture'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        store::explicit_join(&db, &room, &origin, None, 180.).unwrap();
        assert!(db.room_lifecycle(&room, 190.).unwrap().is_empty());
    }
}
