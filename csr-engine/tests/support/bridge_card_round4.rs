use super::*;
use csr_engine::companion::bridge_view::{load_snapshot, BridgeTurnStatus};

fn participant(room: &Room, sid: &str) -> Origin {
    Origin {
        session: sid.into(),
        ..room.peer.clone()
    }
}

fn live_room() -> Room {
    let room = Room::new(true);
    let other = participant(&room, "second-codex");
    store::explicit_join(&room.store, &room.room, &other, None, NOW - 60.).unwrap();
    let ended = participant(&room, "ended-codex");
    store::explicit_join(&room.store, &room.room, &ended, None, NOW - 8000.).unwrap();
    room.publish_from(
        &ended,
        ItemKind::Task,
        "Old review request",
        true,
        NOW - 7200.,
    );
    room.store
        .mark_session_left(&ended.session, NOW - 7000.)
        .unwrap();
    room.publish(ItemKind::Blocker, "Choose a test fixture", true, NOW - 5.);
    room.publish(ItemKind::ContextState, "Window update", false, NOW - 4.);
    let own = Origin {
        provider: Provider::Claude,
        session: "sess-now".into(),
        worktree: room.peer.worktree.clone(),
    };
    room.publish_from(
        &own,
        ItemKind::FileChanged,
        "Edited my own file",
        false,
        NOW - 2.,
    );
    room
}

#[test]
fn stale_unanswered_and_own_activity_stay_in_turn_history() {
    let room = live_room();
    let fresh = participant(&room, "brief-visit");
    store::explicit_join(&room.store, &room.room, &fresh, None, NOW - 8000.).unwrap();
    room.publish_from(
        &fresh,
        ItemKind::Decision,
        "Still recent",
        true,
        NOW - 7199.,
    );
    room.store
        .mark_session_left(&fresh.session, NOW - 7100.)
        .unwrap();
    room.publish(ItemKind::Ask, "Old but still live", true, NOW - 7300.);
    let snap = |at| load_snapshot(&room.paths.keep, &room.repo, "sess-now", at);
    let before = snap(NOW);
    assert_eq!(before.card.waiting_rows.len(), 3);
    assert_eq!(before.card.waiting_deadline, Some(NOW + 1.));
    let after = snap(NOW + 1.);
    assert_eq!(after.card.waiting_rows.len(), 2);
    for phrase in ["Old review request", "Still recent"] {
        let turn = after
            .turns
            .iter()
            .find(|t| t.steps.iter().any(|line| line.contains(phrase)))
            .unwrap();
        assert!(!turn.open && turn.status == BridgeTurnStatus::NotAnswered);
    }
    assert!(after.turns.iter().any(|turn| turn.origin_label == "You"
        && turn.steps.iter().any(|line| line.contains("my own file"))));
    for i in after.card.waiting_rows.iter().chain(&after.card.recent) {
        assert_ne!(after.rows[*i].origin_session, "sess-now");
    }
}
