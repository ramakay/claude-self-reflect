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
