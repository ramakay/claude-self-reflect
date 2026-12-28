use super::*;

const NOW: f64 = 1_800_000_000.;
const SENDER: &str = "sender";
const RECIPIENT: &str = "recipient";

fn addressed(room: &str, kind: ItemKind, key: &str, at: f64) -> PublishRequest {
    let mut request = make_req(room, Provider::Claude, SENDER, kind, key, key, at);
    request.to = Some(RECIPIENT.into());
    request
}

fn recipient(provider: Provider) -> Origin {
    Origin {
        provider,
        session: RECIPIENT.into(),
        worktree: "/repo".into(),
    }
}

fn live_process() -> (u32, i64) {
    let process = scope::proc_info(std::process::id()).expect("test process");
    (process.pid, process.started_at_us)
}

fn reap(store: &BridgeStore, room: &str, at: f64) {
    // Simulate a PID that was reused with a new start time.
    store
        .with_conn(|conn| {
            Ok(conn.execute(
                "UPDATE bridge_sessions SET agent_started_at = agent_started_at - 1
                 WHERE session = ?1",
                [RECIPIENT],
            )?)
        })
        .unwrap();
    assert_eq!(store.reap_dead_sessions(Some(room), at).unwrap(), 1);
    assert_eq!(
        store.session_by_id(RECIPIENT).unwrap().unwrap().left_at,
        Some(at)
    );
}

fn inbox(store: &BridgeStore) -> Vec<(String, String)> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT item_id, state FROM bridge_inbox WHERE recipient = ?1 ORDER BY item_id",
            )?;
            let rows = stmt
                .query_map([RECIPIENT], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
        .unwrap()
}

#[test]
fn reaped_participants_receive_offline_notes_once_across_store_reopens() {
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let (_dir, keep, store) = test_store();
        let room = room_id("/repo/.git");
        let origin = recipient(provider);
        let agent = Some(live_process());
        enroll(&store, Provider::Claude, SENDER, &room, NOW);
        explicit_join(&store, &room, &origin, agent, NOW).unwrap();

        let mut question = make_req(
            &room,
            provider,
            RECIPIENT,
            ItemKind::Ask,
            "Question from participant",
            "participant-question",
            NOW + 1.,
        );
        question.to = Some(SENDER.into());
        let parent = store.publish(question, None).unwrap().item.id;
        reap(&store, &room, NOW + 2.);

        let mut decision = addressed(&room, ItemKind::Decision, "Decision", NOW + 3.);
        decision.ttl_secs = Some(2. * PUSH_WINDOW_SECS);
        let mut answer = addressed(&room, ItemKind::Answer, "Answer", NOW + 4.);
        answer.caused_by = Some(parent.clone());
        let ask = addressed(&room, ItemKind::Ask, "Follow-up question", NOW + 5.);
        let ids: Vec<_> = [decision, answer, ask]
            .into_iter()
            .map(|request| {
                let published = store.publish(request, Some(&keep)).unwrap();
                assert!(published.created);
                assert_eq!(published.recipients, 0, "{provider:?}");
                published.item.id
            })
            .collect();
        assert!(inbox(&store).is_empty());
        assert!(!has_addressed_signal(&keep, RECIPIENT));
        drop(store);

        let resumed_at = NOW + PUSH_WINDOW_SECS + 30.;
        let store = BridgeStore::open(&default_path(&keep)).unwrap();
        if provider == Provider::Agy {
            explicit_join(&store, &room, &origin, agent, resumed_at).unwrap();
        } else {
            assert!(ensure_enrolled(&store, &room, &origin, agent, resumed_at).unwrap());
        }
        explicit_join(&store, &room, &origin, agent, resumed_at + 1.).unwrap();
        assert_eq!(inbox(&store).len(), ids.len(), "{provider:?}");
        assert!(has_addressed_signal(&keep, RECIPIENT));
        assert!(store
            .has_pending_addressed(RECIPIENT, resumed_at + 1.)
            .unwrap());

        let (decision_text, decision_id) = store
            .prepare_mid_turn_push(RECIPIENT, "resumed-turn", resumed_at + 1.)
            .unwrap()
            .expect("old decision available for mid-turn push");
        assert!(decision_text.contains("Decision"));
        assert_eq!(decision_id, ids[0]);
        assert_eq!(
            store
                .mark_mid_turn_pushed(
                    RECIPIENT,
                    "resumed-turn",
                    &decision_id,
                    Some(&keep),
                    resumed_at + 2.,
                )
                .unwrap(),
            1
        );
        let (text, remaining) = store
            .prepare_push(RECIPIENT, resumed_at + 3.)
            .unwrap()
            .expect("old answer and ask available for prompt push");
        assert!(text.contains("Answer"));
        assert!(text.contains("Follow-up question"));
        assert_eq!(remaining, ids[1..]);
        assert_eq!(
            store
                .mark_pushed(RECIPIENT, &remaining, resumed_at + 3.)
                .unwrap(),
            2
        );
        drop(store);

        let store = BridgeStore::open(&default_path(&keep)).unwrap();
        assert!(ensure_enrolled(&store, &room, &origin, agent, resumed_at + 4.).unwrap());
        assert!(store
            .prepare_push(RECIPIENT, resumed_at + 4.)
            .unwrap()
            .is_none());
        assert!(!store
            .has_pending_addressed(RECIPIENT, resumed_at + 4.)
            .unwrap());
        assert_eq!(store.ack(RECIPIENT, &ids, resumed_at + 5.).unwrap(), 3);

        reap(&store, &room, resumed_at + 6.);
        explicit_join(&store, &room, &origin, agent, resumed_at + 7.).unwrap();
        assert!(store
            .prepare_push(RECIPIENT, resumed_at + 7.)
            .unwrap()
            .is_none());
        assert_eq!(inbox(&store).len(), ids.len());
        assert!(inbox(&store).iter().all(|(_, state)| state == "acked"));
    }
}

#[test]
fn offline_replay_skips_expiration_mute_other_rooms_broadcast_and_self_echo() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    let other_room = room_id("/other/.git");
    let origin = recipient(Provider::Agy);
    let agent = Some(live_process());
    enroll(&store, Provider::Claude, SENDER, &room, NOW);
    enroll(&store, Provider::Claude, "outside", &other_room, NOW);
    explicit_join(&store, &room, &origin, agent, NOW).unwrap();

    let prior = store
        .publish(addressed(&room, ItemKind::Ask, "Prior", NOW + 1.), None)
        .unwrap();
    assert_eq!(prior.recipients, 1);
    let prior_id = prior.item.id;
    assert_eq!(
        store
            .ack(RECIPIENT, std::slice::from_ref(&prior_id), NOW + 2.)
            .unwrap(),
        1
    );
    reap(&store, &room, NOW + 3.);

    let mut expired = addressed(&room, ItemKind::Decision, "Expired", NOW + 4.);
    expired.ttl_secs = Some(1.);
    let mut cross_room = addressed(&other_room, ItemKind::Ask, "Other room", NOW + 5.);
    cross_room.origin.session = "outside".into();
    cross_room.origin.worktree = "/other".into();
    let mut broadcast = addressed(&room, ItemKind::Blocker, "Broadcast", NOW + 6.);
    broadcast.to = None;
    let mut echo = addressed(&room, ItemKind::Decision, "Self echo", NOW + 7.);
    echo.origin = origin.clone();
    for request in [expired, cross_room, broadcast, echo] {
        assert_eq!(store.publish(request, None).unwrap().recipients, 0);
    }
    store
        .mute_session(RECIPIENT, Some(NOW + 100.), NOW + 8.)
        .unwrap();
    let muted = addressed(&room, ItemKind::Ask, "While muted", NOW + 9.);
    assert_eq!(store.publish(muted, None).unwrap().recipients, 0);
    store.unmute_session(RECIPIENT).unwrap();

    assert!(ensure_enrolled(&store, &room, &origin, agent, NOW + 10.).unwrap());
    assert!(store.prepare_push(RECIPIENT, NOW + 10.).unwrap().is_none());
    assert_eq!(inbox(&store), vec![(prior_id, "acked".into())]);
}

#[test]
fn explicit_leave_cancels_offline_replay_even_if_participant_joins_again() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    let origin = recipient(Provider::Claude);
    let agent = Some(live_process());
    enroll(&store, Provider::Claude, SENDER, &room, NOW);
    explicit_join(&store, &room, &origin, agent, NOW).unwrap();
    reap(&store, &room, NOW + 1.);
    let before = addressed(&room, ItemKind::Ask, "Before leave", NOW + 2.);
    assert_eq!(store.publish(before, None).unwrap().recipients, 0);
    store.mark_session_left(RECIPIENT, NOW + 3.).unwrap();
    let after = addressed(&room, ItemKind::Answer, "After leave", NOW + 4.);
    assert_eq!(store.publish(after, None).unwrap().recipients, 0);
    assert!(!ensure_enrolled(&store, &room, &origin, agent, NOW + 5.).unwrap());
    explicit_join(&store, &room, &origin, agent, NOW + 6.).unwrap();
    assert!(store.prepare_push(RECIPIENT, NOW + 6.).unwrap().is_none());
    assert!(inbox(&store).is_empty());
}

#[test]
fn default_pull_returns_old_offline_note_once_without_opening_history() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    let origin = recipient(Provider::Codex);
    let agent = Some(live_process());
    enroll(&store, Provider::Claude, SENDER, &room, NOW);
    explicit_join(&store, &room, &origin, agent, NOW).unwrap();
    let live = addressed(&room, ItemKind::Ask, "Ordinary old ask", NOW + 1.);
    assert_eq!(store.publish(live, None).unwrap().recipients, 1);
    reap(&store, &room, NOW + 2.);

    let mut old_broadcast = addressed(&room, ItemKind::Decision, "Old room note", NOW + 3.);
    old_broadcast.to = None;
    assert_eq!(store.publish(old_broadcast, None).unwrap().recipients, 0);
    let offline = addressed(&room, ItemKind::Decision, "Offline note", NOW + 4.);
    let note = store.publish(offline, None).unwrap();
    assert_eq!(note.recipients, 0);

    let resumed_at = NOW + PUSH_WINDOW_SECS + 30.;
    assert!(ensure_enrolled(&store, &room, &origin, agent, resumed_at).unwrap());
    let items = store
        .pull_list(RECIPIENT, &room, None, None, 20, resumed_at)
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].item.id, note.item.id);
    assert_eq!(items[0].deliveries.len(), 1);
    assert_eq!(items[0].deliveries[0].state, InboxState::Pulled);

    explicit_join(&store, &room, &origin, agent, resumed_at + 1.).unwrap();
    assert!(store
        .pull_list(RECIPIENT, &room, None, None, 20, resumed_at + 1.)
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .ack(RECIPIENT, &[note.item.id], resumed_at + 2.)
            .unwrap(),
        1
    );
}

#[test]
fn stale_pidless_participant_receives_notes_on_refresh() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/repo/.git");
    let origin = recipient(Provider::Agy);
    enroll(&store, Provider::Claude, SENDER, &room, NOW);
    explicit_join(&store, &room, &origin, None, NOW).unwrap();

    let last_eligible_at = NOW + PIDLESS_IDLE_SECS;
    let live = addressed(&room, ItemKind::Ask, "While still active", last_eligible_at);
    assert_eq!(store.publish(live, None).unwrap().recipients, 1);
    let offline = addressed(
        &room,
        ItemKind::Decision,
        "While stale",
        last_eligible_at + 1.,
    );
    let note = store.publish(offline, None).unwrap();
    assert_eq!(note.recipients, 0);
    let row = store.session_by_id(RECIPIENT).unwrap().unwrap();
    assert!(row.agent_pid.is_none());
    assert!(row.left_at.is_none());
    assert_eq!(inbox(&store).len(), 1);

    let resumed_at = last_eligible_at + 2.;
    assert!(ensure_enrolled(&store, &room, &origin, None, resumed_at).unwrap());
    assert!(has_addressed_signal(&keep, RECIPIENT));
    let (_, ids) = store.prepare_push(RECIPIENT, resumed_at).unwrap().unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[1], note.item.id);
}
