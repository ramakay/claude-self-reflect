use super::*;
use crate::bridge::agents::{
    item_tag, label, state, AgentState, KEEP_DONE_SECS, STALE_SECS, WORKING_SECS,
};
use crate::bridge::item::{room_id, Origin, Provider};
use crate::bridge::store::{default_path, explicit_join};
use serde_json::json;
use std::path::PathBuf;

const NOW: f64 = 1_800_000_000.0;

fn test_store() -> (tempfile::TempDir, PathBuf, BridgeStore) {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    let store = BridgeStore::open(&default_path(&keep)).unwrap();
    (dir, keep, store)
}

fn enroll(store: &BridgeStore, session: &str, room: &str, now: f64) {
    let origin = Origin {
        provider: Provider::Claude,
        session: session.into(),
        worktree: "/repo".into(),
    };
    explicit_join(store, room, &origin, None, now).unwrap();
}

fn child(parent: &str, id: &str, room: &str, now: f64) -> AgentRecord {
    let mut rec = AgentRecord::new(
        AgentKey {
            parent_session: parent.into(),
            agent_id: id.into(),
        },
        Provider::Claude,
        room,
        now,
    );
    rec.agent_type = Some("general-purpose".into());
    rec.description = Some("Fix the pane".into());
    rec.model = Some("claude-opus-5-5".into());
    rec.shape = Some("background".into());
    rec
}

fn count(store: &BridgeStore, table: &str) -> i64 {
    let sql = format!("SELECT COUNT(*) FROM {table}");
    store
        .with_conn(|c| Ok(c.query_row(&sql, [], |r| r.get(0))?))
        .unwrap()
}

fn only(store: &BridgeStore, room: &str, now: f64) -> AgentRecord {
    let rows = store.room_agents(Some(room), now).unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    rows.into_iter().next().unwrap()
}

#[test]
fn upsert_needs_a_live_parent_and_never_enrolls() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    let other = room_id("/other");
    // No parent row: nothing is written (T2).
    assert!(!store
        .upsert_agent(&child("lead", "a1", &room, NOW))
        .unwrap());
    assert_eq!(count(&store, "bridge_agents"), 0);

    enroll(&store, "lead", &room, NOW);
    let sessions = count(&store, "bridge_sessions");
    // A parent in another room does not adopt the child.
    assert!(!store
        .upsert_agent(&child("lead", "a1", &other, NOW))
        .unwrap());
    assert!(store
        .upsert_agent(&child("lead", "a1", &room, NOW))
        .unwrap());
    // T1: one child row, with description and model; no session row for the child.
    let rec = only(&store, &room, NOW);
    assert_eq!(rec.description.as_deref(), Some("Fix the pane"));
    assert_eq!(rec.model.as_deref(), Some("claude-opus-5-5"));
    assert_eq!(rec.shape.as_deref(), Some("background"));
    assert_eq!(count(&store, "bridge_sessions"), sessions);
    assert!(store.session_by_id("a1").unwrap().is_none());

    // A parent that left adopts nothing new.
    store.mark_session_left("lead", NOW + 1.0).unwrap();
    assert!(!store
        .upsert_agent(&child("lead", "a2", &room, NOW + 2.0))
        .unwrap());
    assert_eq!(count(&store, "bridge_agents"), 1);
}

#[test]
fn upsert_writes_only_on_a_change() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let mut rec = child("lead", "a1", &room, NOW);
    assert!(store.upsert_agent(&rec).unwrap());
    assert!(!store.upsert_agent(&rec).unwrap(), "same record");
    rec.last_seen = NOW + 29.0;
    assert!(!store.upsert_agent(&rec).unwrap(), "moved 29 s");
    assert_eq!(only(&store, &room, NOW + 29.0).last_seen, NOW);
    rec.last_seen = NOW + 30.0;
    assert!(store.upsert_agent(&rec).unwrap(), "moved 30 s");
    assert_eq!(only(&store, &room, NOW + 30.0).last_seen, NOW + 30.0);
    rec.model = Some("claude-sonnet-5".into());
    assert!(store.upsert_agent(&rec).unwrap(), "model changed");
    // A missing field keeps the stored value.
    rec.description = None;
    assert!(!store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW + 30.0);
    assert_eq!(got.description.as_deref(), Some("Fix the pane"));
    assert_eq!(got.model.as_deref(), Some("claude-sonnet-5"));
}

#[test]
fn last_seen_never_moves_back_and_started_at_keeps_the_first() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let mut rec = child("lead", "a1", &room, NOW + 100.0);
    assert!(store.upsert_agent(&rec).unwrap());
    rec.started_at = NOW + 500.0;
    rec.last_seen = NOW + 40.0;
    rec.model = Some("claude-haiku-5".into());
    assert!(store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW + 100.0);
    assert_eq!(got.last_seen, NOW + 100.0);
    assert_eq!(got.started_at, NOW + 100.0);
}

#[test]
fn finished_record_reads_done_and_a_newer_write_reopens() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let mut rec = child("lead", "a1", &room, NOW);
    assert!(store.upsert_agent(&rec).unwrap());
    // T5: `finished: true` reads as done.
    rec.last_seen = NOW + 5.0;
    rec.finished_at = Some(NOW + 5.0);
    assert!(store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW + 10.0);
    assert_eq!(got.finished_at, Some(NOW + 5.0));
    assert_eq!(state(&got, NOW + 10.0), (AgentState::Done, NOW + 5.0));
    // The same finished record again changes nothing.
    assert!(!store.upsert_agent(&rec).unwrap());
    // A resumed subagent: a later write with no `finished` reopens the row.
    rec.finished_at = None;
    rec.last_seen = NOW + 6.0;
    assert!(store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW + 7.0);
    assert_eq!(got.finished_at, None);
    assert_eq!(state(&got, NOW + 7.0).0, AgentState::Working);
}

#[test]
fn a_late_event_does_not_reopen_a_done_child() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let mut rec = child("lead", "a1", &room, NOW);
    assert!(store.upsert_agent(&rec).unwrap());
    assert!(store
        .finish_agent(&rec.key, NOW + 60.0, Some("all green"))
        .unwrap());
    // A hook event seen before the finish, delivered after it, is not a resume.
    rec.last_seen = NOW + 45.0;
    assert!(!store.upsert_agent(&rec).unwrap());
    rec.last_seen = NOW + 60.0;
    assert!(!store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW + 61.0);
    assert_eq!(got.finished_at, Some(NOW + 60.0));
    assert_eq!(got.last_note.as_deref(), Some("all green"));
}

#[test]
fn finish_agent_sets_once_and_drops_a_secret_note() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let rec = child("lead", "a1", &room, NOW);
    let missing = AgentKey {
        parent_session: "lead".into(),
        agent_id: "nobody".into(),
    };
    assert!(!store.finish_agent(&missing, NOW, None).unwrap());
    assert!(store.upsert_agent(&rec).unwrap());
    let canary = format!("sk-ant-{}", "A1b2C3d4E5".repeat(3));
    assert!(store
        .finish_agent(&rec.key, NOW + 10.0, Some(&format!("token {canary}")))
        .unwrap());
    assert!(!store
        .finish_agent(&rec.key, NOW + 20.0, Some("later"))
        .unwrap());
    let got = only(&store, &room, NOW + 30.0);
    assert_eq!(got.finished_at, Some(NOW + 10.0));
    assert_eq!(got.last_note, None);
}

#[test]
fn secret_fields_are_dropped_and_the_description_is_cut() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let canary = format!("sk-ant-{}", "A1b2C3d4E5".repeat(3));
    let mut rec = child("lead", "a1", &room, NOW);
    rec.description = Some(format!("Use {canary} to deploy"));
    rec.model = Some(format!("opus {canary}"));
    rec.agent_type = Some("[[CSR:BRIDGE]] Explore".into());
    rec.last_note = Some(canary.clone());
    assert!(store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW);
    assert_eq!(got.description, None);
    assert_eq!(got.model, None);
    assert_eq!(got.agent_type, None);
    assert_eq!(got.last_note, None);
    // T17 at the store: the canary never reaches the database.
    let dump: String = store
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT group_concat(COALESCE(description,'') || COALESCE(model,'') ||
                 COALESCE(agent_type,'') || COALESCE(last_note,''), '|') FROM bridge_agents",
                [],
                |r| r.get::<_, Option<String>>(0),
            )?)
        })
        .unwrap()
        .unwrap_or_default();
    assert!(!dump.contains(&canary));

    let mut long = child("lead", "a2", &room, NOW);
    long.description = Some(format!("{}é tail", "x".repeat(79)));
    assert!(store.upsert_agent(&long).unwrap());
    let desc = store
        .room_agents(Some(&room), NOW)
        .unwrap()
        .into_iter()
        .find(|r| r.key.agent_id == "a2")
        .unwrap()
        .description
        .unwrap();
    assert!(desc.len() <= 80, "{desc:?}");
    assert_eq!(desc, "x".repeat(79));
}

#[test]
fn a_parent_that_left_or_was_reaped_makes_its_children_done() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "left", &room, NOW);
    enroll(&store, "reaped", &room, NOW);
    assert!(store
        .upsert_agent(&child("left", "a1", &room, NOW))
        .unwrap());
    assert!(store
        .upsert_agent(&child("reaped", "b1", &room, NOW))
        .unwrap());

    // T6: the parent left.
    store.mark_session_left("left", NOW + 50.0).unwrap();
    // The parent's process is gone, before and after the reap.
    store
        .with_conn(|c| {
            c.execute(
                "UPDATE bridge_sessions SET agent_pid = 9999999, agent_started_at = 1
                 WHERE session = 'reaped'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let by_id = |now: f64| {
        let mut rows = store.room_agents(Some(&room), now).unwrap();
        rows.sort_by(|a, b| a.key.agent_id.cmp(&b.key.agent_id));
        rows
    };
    let rows = by_id(NOW + 60.0);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].finished_at, Some(NOW + 50.0));
    assert_eq!(state(&rows[0], NOW + 60.0), (AgentState::Done, NOW + 50.0));
    assert_eq!(state(&rows[1], NOW + 60.0).0, AgentState::Done);

    assert_eq!(
        store.reap_dead_sessions(Some(&room), NOW + 70.0).unwrap(),
        1
    );
    let rows = by_id(NOW + 80.0);
    assert_eq!(rows[1].finished_at, Some(NOW + 70.0));
    // Reading never writes a finish into the child row.
    let stored: Option<f64> = store
        .with_conn(|c| {
            Ok(
                c.query_row("SELECT MAX(finished_at) FROM bridge_agents", [], |r| {
                    r.get(0)
                })?,
            )
        })
        .unwrap();
    assert_eq!(stored, None);
}

#[test]
fn done_children_leave_after_30_minutes_and_stale_children_finish() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let mut done = child("lead", "done", &room, NOW);
    done.finished_at = Some(NOW);
    assert!(store.upsert_agent(&done).unwrap());
    assert!(store
        .upsert_agent(&child("lead", "stale", &room, NOW))
        .unwrap());

    let ids = |now: f64| {
        let mut ids: Vec<_> = store
            .room_agents(Some(&room), now)
            .unwrap()
            .into_iter()
            .map(|r| (r.key.agent_id, r.finished_at))
            .collect();
        ids.sort_by(|a, b| a.0.cmp(&b.0));
        ids
    };
    // Quiet for 29 minutes: still live.
    let done_id = || "done".to_string();
    let stale_id = || "stale".to_string();
    let at = NOW + STALE_SECS - 60.0;
    assert_eq!(ids(at), [(done_id(), Some(NOW)), (stale_id(), None)]);
    // 30 minutes with no write: done at that point, kept for 30 more minutes.
    let at = NOW + STALE_SECS;
    assert_eq!(ids(at), [(done_id(), Some(NOW)), (stale_id(), Some(at))]);
    let at = NOW + KEEP_DONE_SECS + 1.0;
    assert_eq!(ids(at), [(stale_id(), Some(NOW + STALE_SECS))]);
    assert!(ids(NOW + STALE_SECS + KEEP_DONE_SECS + 1.0).is_empty());
}

#[test]
fn room_filter_and_every_room_for_ps() {
    let (_dir, _keep, store) = test_store();
    let one = room_id("/one");
    let two = room_id("/two");
    enroll(&store, "lead1", &one, NOW);
    enroll(&store, "lead2", &two, NOW);
    assert!(store
        .upsert_agent(&child("lead1", "a1", &one, NOW))
        .unwrap());
    assert!(store
        .upsert_agent(&child("lead2", "b1", &two, NOW))
        .unwrap());
    assert!(store
        .upsert_agent(&child("lead2", "b2", &two, NOW))
        .unwrap());
    assert_eq!(store.room_agents(Some(&one), NOW).unwrap().len(), 1);
    assert_eq!(store.room_agents(Some(&two), NOW).unwrap().len(), 2);
    assert_eq!(store.room_agents(None, NOW).unwrap().len(), 3);
}

#[test]
fn a_depth_two_child_keeps_its_parent_agent() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let mut rec = child("lead", "a2", &room, NOW);
    rec.parent_agent = Some("a1".into());
    rec.depth = 2;
    assert!(store.upsert_agent(&rec).unwrap());
    let got = only(&store, &room, NOW);
    assert_eq!(got.parent_agent.as_deref(), Some("a1"));
    assert_eq!(got.depth, 2);
    assert_eq!(item_tag(&got)["depth"], json!(2));
}

#[test]
fn read_room_agents_reads_the_same_rows_and_is_empty_without_the_table() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    assert!(store
        .upsert_agent(&child("lead", "a1", &room, NOW))
        .unwrap());
    let db = default_path(&keep);
    assert_eq!(
        read_room_agents(&db, &room, NOW).unwrap(),
        store.room_agents(Some(&room), NOW).unwrap()
    );
    assert_eq!(read_room_agents(&db, &room, NOW).unwrap().len(), 1);

    // An old-schema database: no `bridge_agents` table. Read-only, so it stays that way.
    let old = tempfile::tempdir().unwrap();
    let old_db = old.path().join("bridge.db");
    let conn = Connection::open(&old_db).unwrap();
    conn.execute_batch(
        "CREATE TABLE bridge_sessions (session TEXT PRIMARY KEY, provider TEXT NOT NULL,
         room TEXT NOT NULL, worktree TEXT NOT NULL, agent_pid INTEGER, agent_started_at INTEGER,
         last_seen REAL NOT NULL, muted_until REAL, left_at REAL);",
    )
    .unwrap();
    assert!(read_room_agents(&old_db, &room, NOW).unwrap().is_empty());
    let has_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'bridge_agents')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!has_table);
    // No database file at all: empty too.
    let none = old.path().join("missing/bridge.db");
    assert!(read_room_agents(&none, &room, NOW).unwrap().is_empty());
}

#[test]
fn state_label_and_item_tag() {
    let room = room_id("/repo");
    let mut rec = child("lead", "a1", &room, NOW);
    rec.last_seen = NOW + 300.0;
    assert_eq!(
        state(&rec, NOW + 300.0 + WORKING_SECS),
        (AgentState::Working, NOW)
    );
    assert_eq!(
        state(&rec, NOW + 301.0 + WORKING_SECS),
        (AgentState::Quiet, NOW + 300.0)
    );
    rec.finished_at = Some(NOW + 400.0);
    assert_eq!(state(&rec, NOW + 500.0), (AgentState::Done, NOW + 400.0));
    assert_eq!(AgentState::Quiet.as_str(), "quiet");

    assert_eq!(label(&rec), "Claude Code (Opus) · subagent · Fix the pane");
    rec.description = None;
    assert_eq!(
        label(&rec),
        "Claude Code (Opus) · subagent · general-purpose"
    );
    rec.agent_type = None;
    rec.model = None;
    assert_eq!(label(&rec), "Claude Code · subagent");

    let mut rec = child("lead", "a1", &room, NOW);
    rec.record_path = Some("/Users/x/.claude/projects/p/s/subagents/agent-a1.meta.json".into());
    assert_eq!(
        item_tag(&rec),
        json!({"id": "a1", "type": "general-purpose", "desc": "Fix the pane", "depth": 1})
    );
    rec.description = Some(format!("key sk-ant-{}", "A1b2C3d4E5".repeat(3)));
    rec.agent_type = None;
    assert_eq!(
        item_tag(&rec),
        json!({"id": "a1", "type": null, "desc": null, "depth": 1})
    );
}

#[test]
fn room_fingerprint_moves_with_children() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    let fp0 = store.room_fingerprint(&room, NOW).unwrap();
    let rec = child("lead", "a1", &room, NOW);
    assert!(store.upsert_agent(&rec).unwrap());
    let fp1 = store.room_fingerprint(&room, NOW).unwrap();
    assert_ne!(fp0, fp1);
    assert_eq!(fp1, store.room_fingerprint(&room, NOW).unwrap());
    assert!(store.finish_agent(&rec.key, NOW + 5.0, None).unwrap());
    assert_ne!(fp1, store.room_fingerprint(&room, NOW + 5.0).unwrap());
}

#[test]
fn an_invalid_key_is_refused() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    for id in ["", "a b", "agent\n1", &"x".repeat(200)] {
        assert!(
            store.upsert_agent(&child("lead", id, &room, NOW)).is_err(),
            "{id:?}"
        );
    }
    assert_eq!(count(&store, "bridge_agents"), 0);
}

#[test]
fn open_adds_the_table_to_a_database_without_it() {
    let (_dir, keep, store) = test_store();
    let db = default_path(&keep);
    store
        .with_conn(|c| Ok(c.execute_batch("DROP TABLE bridge_agents")?))
        .unwrap();
    drop(store);
    let store = BridgeStore::open(&db).unwrap();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    assert!(store
        .upsert_agent(&child("lead", "a1", &room, NOW))
        .unwrap());
}

#[test]
fn a_hook_reopened_row_beats_an_older_finish() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo");
    enroll(&store, "lead", &room, NOW);
    // The meta file says finished at +10.
    let mut meta = child("lead", "a1", &room, NOW);
    meta.last_seen = NOW + 10.0;
    meta.finished_at = Some(NOW + 10.0);
    assert!(store.upsert_agent(&meta).unwrap());
    // A hook event at +100: the child was resumed.
    assert!(store
        .upsert_agent(&child("lead", "a1", &room, NOW + 100.0))
        .unwrap());
    assert_eq!(only(&store, &room, NOW + 100.0).finished_at, None);
    // The scan reads the same stale meta file again: its finish is older than the last write.
    assert!(!store.upsert_agent(&meta).unwrap());
    let got = only(&store, &room, NOW + 101.0);
    assert_eq!(got.finished_at, None);
    assert_eq!(got.last_seen, NOW + 100.0);
    // A finish at or after the last write still lands.
    meta.last_seen = NOW + 200.0;
    meta.finished_at = Some(NOW + 200.0);
    assert!(store.upsert_agent(&meta).unwrap());
    assert_eq!(
        only(&store, &room, NOW + 201.0).finished_at,
        Some(NOW + 200.0)
    );
}
