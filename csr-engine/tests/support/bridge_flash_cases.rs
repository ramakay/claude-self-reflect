use super::*;

#[test]
fn the_first_peer_expands_the_strip_and_flashes_without_posting() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(false);
    let mut pane = room.pane(30, Theme::Dark);
    pane.frame(35, 30, NOW);
    assert!(words(&pane).contains("no other agents in this repo"));
    assert!(pane.arrival_overlays().is_empty());

    let mut at = NOW + 1.;
    store::explicit_join(&room.store, &room.room, &room.peer, None, at).unwrap();
    pane.frame(35, 30, at);
    let home = words(&pane);
    assert!(!home.contains("no other agents in this repo") && home.contains("Codex"));
    let expanded = pane.placed.clone();
    assert_eq!(pane.arrival_overlays().len(), 1);
    let builds = pane.data_builds;
    for _ in 1..4 {
        at += 0.1;
        assert!(pane.arrival_frame(at).is_some());
        assert_eq!(pane.arrival_overlays().len(), 1);
        assert_eq!(pane.placed, expanded);
    }
    assert!(pane.arrival_frame(at + 0.1).is_some());
    assert!(pane.arrival_overlays().is_empty());
    assert_eq!(pane.data_builds, builds);
    set_cell_override(None);
}

#[test]
fn five_events_in_one_second_share_a_flash_then_coalesce_at_the_next_deadline() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    let mut pane = room.pane(30, Theme::Dark);
    pane.frame(35, 30, NOW);
    let start = NOW + 1.;
    room.publish(ItemKind::Decision, "First event", false, start);
    pane.frame(35, 30, start);
    assert_eq!(pane.arrival_overlays().len(), 1);
    let first = pane.arrival_overlays().to_vec();

    let own = Origin {
        provider: Provider::Claude,
        session: "sess-now".into(),
        worktree: room.peer.worktree.clone(),
    };
    room.store
        .begin_turn(
            &room.room,
            &own,
            "burst",
            Some("Own activity"),
            start + 0.01,
        )
        .unwrap();
    pane.frame(35, 30, start + 0.01);
    for event in 2..=4 {
        let at = start + 0.01 * f64::from(event);
        room.publish(
            ItemKind::Decision,
            &format!("Burst event {event}"),
            false,
            at,
        );
        pane.frame(35, 30, at);
        assert_eq!(pane.arrival_overlays(), first.as_slice());
    }

    let builds = pane.data_builds;
    let mut at = start;
    let mut previous = first;
    for _ in 1..4 {
        at += 0.1;
        assert!(pane.arrival_frame(at).is_some());
        assert_eq!(pane.arrival_overlays().len(), 1);
        assert_ne!(pane.arrival_overlays(), previous.as_slice());
        previous = pane.arrival_overlays().to_vec();
    }
    assert!(pane.arrival_frame(at + 0.1).is_some());
    assert!(pane.arrival_overlays().is_empty());
    assert!(pane.arrival_frame(start + 0.99).is_none());
    assert!(pane.arrival_wait(start + 0.99).unwrap() > Duration::ZERO);

    let mut at = start + 1.;
    assert_eq!(pane.arrival_wait(at), Some(Duration::ZERO));
    for _ in 0..4 {
        assert!(pane.arrival_frame(at).is_some());
        assert_eq!(
            pane.arrival_overlays().len(),
            2,
            "both lanes share the next flash"
        );
        at += 0.1;
    }
    assert!(pane.arrival_frame(at).is_some());
    assert!(pane.arrival_overlays().is_empty());
    assert!(pane.arrival_wait(start + 2.).is_none());
    assert_eq!(pane.data_builds, builds);
    set_cell_override(None);
}
