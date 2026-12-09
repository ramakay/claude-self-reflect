use super::{room_turns, BridgeStore, Connection, PUSH_WINDOW_SECS, ROOM_TURN_ORDER};
use rusqlite::params;

// Keep the original correlated query as an independent oracle for the production call.
const ORIGINAL_ORDER: &str =
    "SELECT id, session, provider, prompt, started_at, ended_at, running_tool, updated_at
         FROM bridge_turns t WHERE t.room = ?1
           AND (t.updated_at > ?2 OR (t.started_at IS NOT NULL AND t.ended_at IS NULL))
         ORDER BY EXISTS (
             SELECT 1 FROM bridge_turn_items l
             JOIN bridge_items i ON i.id = l.item_id
             JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = ?3
             WHERE l.turn_id = t.id AND i.to_session = ?3 AND b.state != 'acked'
               AND i.kind IN ('ask', 'task', 'decision', 'blocker') AND i.expires_at > ?4
         ) DESC, (t.ended_at IS NULL) DESC, t.updated_at DESC, t.id DESC
         LIMIT 50";

#[test]
fn room_turn_order_plan_has_no_correlated_subquery() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("bridge.db");
    let _store = BridgeStore::open(&path)?;
    let conn = Connection::open(path)?;
    let now = 1_000_000.;
    let plan = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {ROOM_TURN_ORDER}"))?
        .query_map(
            params!["room", now - PUSH_WINDOW_SECS, "viewer", now],
            |row| row.get::<_, String>(3),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(
        plan.iter().all(|step| !step.contains("CORRELATED")),
        "room turn ordering uses a correlated subquery"
    );
    Ok(())
}

#[test]
fn room_turn_order_matches_correlated_query() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let path = home.path().join("bridge.db");
    let _store = BridgeStore::open(&path)?;
    let conn = Connection::open(path)?;
    let now = 1_000_000.;
    let cutoff = now - PUSH_WINDOW_SECS;
    // Most rows tie, including across LIMIT 50. Older IDs can win on update time,
    // open state, or directed unread work independently.
    for id in 1..=70 {
        conn.execute(
            "INSERT INTO bridge_turns(id,room,session,key,provider,ended_at,updated_at)
             VALUES (?1,'room','author',?1,'claude',?2,?2)",
            params![id, now - 5.],
        )?;
    }
    conn.execute("UPDATE bridge_turns SET updated_at=?1 WHERE id=10", [now])?;
    conn.execute("UPDATE bridge_turns SET ended_at=NULL WHERE id=11", [])?;
    conn.execute(
        "UPDATE bridge_turns SET started_at=?1, ended_at=NULL, updated_at=?1 WHERE id=12",
        [cutoff],
    )?;
    conn.execute("UPDATE bridge_turns SET room='other' WHERE id=70", [])?;
    conn.execute(
        "UPDATE bridge_turns SET updated_at=?1 WHERE id IN (68,69)",
        [cutoff],
    )?;
    conn.execute("UPDATE bridge_turns SET ended_at=NULL WHERE id=69", [])?;

    // Each near miss differs from a qualifying delivery in exactly one condition.
    // Two recipients and repeated qualifying items on turn 1 exercise membership.
    let viewer = Some("viewer");
    let other = Some("other");
    for (index, (turn, to, recipient, state, kind, expiry)) in [
        (1, viewer, "viewer", "pending", "ask", now + 1.),
        (1, viewer, "viewer", "pushed", "ask", now + 1.),
        (1, other, "other", "pending", "ask", now + 1.),
        (2, viewer, "viewer", "pushed", "task", now + 1.),
        (3, viewer, "viewer", "pending", "decision", now + 1.),
        (4, viewer, "viewer", "pending", "blocker", now + 1.),
        (5, viewer, "other", "pending", "ask", now + 1.),
        (6, viewer, "viewer", "acked", "ask", now + 1.),
        (7, viewer, "viewer", "pending", "turn", now + 1.),
        (8, viewer, "viewer", "pending", "ask", now),
        (9, None, "viewer", "pending", "ask", now + 1.),
        (13, viewer, "viewer", "pending", "ask", now - 1.),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("item-{index}");
        conn.execute(
            "INSERT INTO bridge_items(id,room,origin_session,origin_provider,kind,summary,
                 data,to_session,trust,chain,observed_at,expires_at)
             VALUES (?1,'room','author','claude',?2,'fixture','{}',?3,'observed','[]',?4,?5)",
            params![id, kind, to, now - 10., expiry],
        )?;
        conn.execute(
            "INSERT INTO bridge_turn_items(item_id,turn_id) VALUES (?1,?2)",
            params![id, turn],
        )?;
        conn.execute(
            "INSERT INTO bridge_inbox(item_id,recipient,state) VALUES (?1,?2,?3)",
            params![id, recipient, state],
        )?;
    }
    // SQLite allows NULL in this TEXT PRIMARY KEY. Neither inner join can match it.
    conn.execute("INSERT INTO bridge_turn_items VALUES (NULL,9)", [])?;

    for (room, who) in [
        ("room", viewer),
        ("room", other),
        ("room", Some("nobody")),
        ("room", None),
        ("empty", viewer),
    ] {
        let expected = conn
            .prepare(ORIGINAL_ORDER)?
            .query_map(params![room, cutoff, who, now], |row| row.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let (turns, _) = room_turns(&conn, room, who, &[], now)?;
        let actual: Vec<_> = turns.iter().map(|turn| turn.id).collect();
        assert!(actual == expected, "room turn ordering");
        if room == "room" && who == viewer {
            assert_eq!(actual.len(), 50);
            assert!(
                actual[..8] == [4, 3, 2, 1, 11, 12, 10, 67],
                "room turn ordering"
            );
        }
    }
    Ok(())
}
