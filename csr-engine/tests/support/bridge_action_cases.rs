#[path = "fake_herdr.rs"]
mod fake_herdr;
use super::*;
use csr_engine::bridge::store::InboxState;
use fake_herdr::FakeHerdr;

#[test]
fn bridge_popup_send_accepts_its_vendor_alias_and_refuses_a_different_session() {
    for provider in [Provider::Codex, Provider::Agy] {
        // Versioned executables pass the foreground check. Follow reports a bare
        // session ID for these executable names.
        let fake = FakeHerdr::new(&format!("{}-cli", provider.as_str()));
        let (room, sid, _) = vendor_fixture(provider);
        let mut a = args("main", &sid, 35, 30);
        a.repo.clone_from(&room.repo);
        a.agent = Some("fake-agent".into());
        let mut pane = Pane::new(room.paths.clone(), &a);
        pane.pixels = false;
        pane.frame(35, 30, NOW);
        pane.key("g");
        pane.frame(35, 30, NOW);
        pane.key("1");
        pane.frame(35, 30, NOW);
        for (id, expected) in [("other", false), ("vendor-fixture", true), ("", true)] {
            let info = json!({"result":{"pane":{"agent_session":{"kind":"id", "value":id}}}});
            fs::write(fake.dir.path().join("session"), info.to_string()).unwrap();
            let before = fake.calls().len();
            pane.key("s");
            let calls = fake.calls();
            let added = &calls[before..];
            assert!(
                added.iter().any(|c| c.starts_with("pane send-text")) == expected,
                "Bridge draft follows the session reported at the keypress"
            );
            assert!(
                added
                    .iter()
                    .filter(|c| c.starts_with("pane process-info"))
                    .count()
                    == 1,
                "send checks the foreground process once"
            );
            assert!(
                added.iter().filter(|c| c.starts_with("pane get")).count() == 1,
                "send checks the pane record once"
            );
        }
    }
}

#[test]
fn popup_send_checks_the_session_at_the_keypress() {
    let fake = FakeHerdr::new("claude");
    let (home, paths) = state_home("08b-nothing");
    append_dream_log(
        &paths,
        json!({"kind":"look", "session":"sess-now", "at":NOW,
        "outcome":"none", "confusing_claude":[{"line":"Check the fixture", "evidence":"Turn 4"}]}),
    );
    let mut args = args("main", "sess-now", 60, 40);
    args.agent = Some("fake-agent".into());
    args.repo = home.path().into();
    let mut pane = Pane::new(paths, &args);
    pane.frame(60, 40, NOW);
    pane.key("o");
    pane.frame(60, 40, NOW);
    for (reported, expected) in [("other-session", false), ("sess-now", true), ("", true)] {
        let record = if reported.is_empty() {
            String::new()
        } else {
            json!({"result":{"pane":{"agent_session":{"kind":"id","value":reported}}}}).to_string()
        };
        fs::write(fake.dir.path().join("session"), record).unwrap();
        let before = fake.calls().len();
        pane.key("s");
        let calls = fake.calls();
        let sent = calls[before..]
            .iter()
            .any(|c| c.starts_with("pane send-text"));
        assert!(
            sent == expected,
            "draft follows the session reported at the keypress"
        );
        if !expected {
            assert!(pane
                .frame(60, 40, NOW)
                .iter()
                .any(|r| r.contains("not at its prompt")));
        }
    }
}

#[test]
fn acknowledged_turn_evicted_before_first_popup_frame_keeps_its_content() {
    let room = Room::new(true);
    room.publish(
        ItemKind::Task,
        "Review the original patch",
        true,
        NOW - 240.,
    );
    room.store
        .finish_turn(
            &room.room,
            &room.peer,
            "active",
            Some("Original reply"),
            NOW - 230.,
        )
        .unwrap();
    for i in 0..51 {
        let key = format!("newer-{i}");
        let at = NOW - 200. + f64::from(i);
        room.store
            .begin_turn(&room.room, &room.peer, &key, Some("Newer work"), at)
            .unwrap();
        room.store
            .finish_turn(&room.room, &room.peer, &key, Some("Finished"), at + 0.5)
            .unwrap();
    }
    let snapshot = || {
        csr_engine::companion::bridge_view::load_snapshot(
            &room.paths.keep,
            &room.repo,
            "sess-now",
            NOW,
        )
    };
    let original = snapshot()
        .turns
        .into_iter()
        .find(|t| t.prompt == "Build the Bridge card")
        .expect("waiting turn survives limit");
    let mut pane = room.pane(40, Theme::Dark);
    pane.pixels = false;
    pane.key("g");
    pane.frame(35, 40, NOW);
    pane.key("1");
    assert!(!snapshot().turns.iter().any(|t| t.id == original.id));
    pane.frame(35, 40, NOW);
    pane.key("c");
    let copied = pane.take_copy().expect("evicted turn remains open");
    assert!(
        copied.contains("Build the Bridge card"),
        "evicted turn keeps its original prompt"
    );
}

#[test]
fn bridge_page_and_popup_draft_to_the_agent_and_dismiss_only_the_target() {
    let herdr = FakeHerdr::new("claude");
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    room.publish(ItemKind::Task, "Run the tests", true, NOW - 12.);
    room.store
        .begin_turn(&room.room, &room.peer, "review", Some("Review"), NOW - 8.)
        .unwrap();
    room.publish(ItemKind::Task, "Review the change", true, NOW - 4.);
    for i in 0..10 {
        let key = format!("old-{i}");
        let at = NOW - 1000. - f64::from(i) * 10.;
        room.store
            .begin_turn(&room.room, &room.peer, &key, Some("An older turn"), at)
            .unwrap();
        room.store
            .finish_turn(&room.room, &room.peer, &key, Some("Done"), at + 5.)
            .unwrap();
    }
    let sent_items = || {
        room.store
            .pull_list(
                &room.peer.session,
                &room.room,
                None,
                Some(&[ItemKind::Task]),
                20,
                NOW,
            )
            .unwrap()
    };
    let items = sent_items();
    let id = |i: usize| &items[i].item.id;
    let states = || {
        sent_items()
            .into_iter()
            .map(|item| item.deliveries[0].state)
            .collect::<Vec<_>>()
    };

    let mut args = args("main", "sess-now", 35, 30);
    args.agent = Some("fake-agent".into());
    args.repo = room.repo.clone();
    let mut pane = Pane::new(room.paths.clone(), &args);
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(35, 30, NOW);
    assert!(words(&pane).contains("2 for Claude"));

    pane.key("g");
    pane.instrument_open.scroll = usize::MAX;
    pane.frame(35, 30, NOW);
    pane.key("s");
    pane.key("x");
    assert_eq!(states(), [InboxState::Pending, InboxState::Pending]);
    pane.instrument_open.scroll = 0;
    pane.frame(35, 30, NOW);
    pane.key("s");
    assert_eq!(states(), [InboxState::Pending, InboxState::Pending]);
    pane.key("x");
    pane.frame(35, 30, NOW);
    assert_eq!(states(), [InboxState::Pending, InboxState::Acked]);
    pane.key("g");
    pane.frame(35, 30, NOW);
    assert!(words(&pane).contains("1 for Claude"));

    pane.key("g");
    pane.frame(35, 30, NOW);
    pane.key("1");
    pane.frame(35, 30, NOW);
    assert_eq!(states(), [InboxState::Acked, InboxState::Acked]);
    assert!(words(&pane).contains("s send to Claude x dismiss"));
    pane.pixels = false;
    let rows = pane.frame(35, 30, NOW);
    let footer = rows.last().expect("popup footer");
    assert!(
        footer.contains("s send to Claude") && footer.contains("x dismiss"),
        "{footer}"
    );
    pane.key("s");
    pane.key("x");
    pane.pixels = true;
    pane.frame(35, 30, NOW);
    assert!(pane
        .instrument_metrics
        .as_ref()
        .unwrap()
        .popup_keys
        .is_empty());
    pane.key("g");
    pane.frame(35, 30, NOW);
    assert!(words(&pane).contains("0 for Claude"));

    let calls = herdr.calls();
    assert!(
        !calls.iter().any(|call| call.starts_with("pane send-keys")),
        "{calls:?}"
    );
    let drafts: Vec<_> = calls
        .into_iter()
        .filter(|call| call.starts_with("pane send-text"))
        .collect();
    assert_eq!(drafts, [
        format!("pane send-text fake-agent Bridge item {} from Codex 0a21f000: Review the change. Answer it with csr_bridge_publish.", id(1)),
        format!("pane send-text fake-agent Bridge item {} from Codex 0a21f000: Run the tests. Answer it with csr_bridge_publish.", id(0)),
    ]);
}
