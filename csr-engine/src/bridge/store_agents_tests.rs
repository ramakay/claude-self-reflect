use super::*;
use crate::bridge::agents::{KEEP_DONE_SECS, STALE_SECS};
use crate::bridge::item::{room_id, Origin, Provider};
use crate::bridge::store::{default_path, explicit_join};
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
