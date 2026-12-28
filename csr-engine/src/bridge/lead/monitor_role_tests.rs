use super::*;
use serde_json::json;

fn origin(session: &str) -> Origin {
    Origin {
        provider: Provider::Claude,
        session: session.into(),
        worktree: "/test/repo".into(),
    }
}

fn request(room: &str, origin: &Origin, kind: ItemKind, key: &str, at: f64) -> PublishRequest {
    PublishRequest {
        room: room.into(),
        origin: origin.clone(),
        to: None,
        kind,
        summary: key.into(),
        data: json!({}),
        trust: Trust::AgentReported,
        body: None,
        event_key: key.into(),
        caused_by: None,
        observed_at: at,
        ttl_secs: None,
        enforce_body_cap: true,
    }
}

fn state(room: &str, origin: &Origin, since: f64, term: u64) -> RoomLead {
    let mut state = new_record(origin.clone(), since);
    state.room = room.into();
    state.term = term;
    state
}

#[test]
fn ack_of_private_ask_still_waits_and_private_target_overrides_role() {
    let tmp = tempfile::tempdir().unwrap();
    let db = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();
    let room = "r_000000000001";
    let lead = origin("lead");
    let asker = origin("asker");
    let state = state(room, &lead, 1., 1);
    store::explicit_join(&db, room, &lead, None, 1.).unwrap();
    store::explicit_join(&db, room, &asker, None, 1.).unwrap();
    let mut ask = request(room, &asker, ItemKind::Ask, "Private decision", 2.);
    ask.to = Some(lead.session.clone());
    ask.data = json!({"to_role": "lead"});
    let ask = db.publish(ask, None).unwrap().item;
    assert_eq!(
        db.ack(&lead.session, std::slice::from_ref(&ask.id), 3.)
            .unwrap(),
        1
    );
    assert!(open_role_asks(&db, &state, 3.).unwrap().is_empty());
    assert_eq!(
        has_waiting_work(&db, room, &state, &[], &[], 3.).unwrap(),
        1
    );
    let mut answer = request(room, &lead, ItemKind::Answer, "Private answer", 4.);
    answer.to = Some(asker.session.clone());
    answer.caused_by = Some(ask.id);
    db.publish(answer, None).unwrap();
    assert_eq!(
        has_waiting_work(&db, room, &state, &[], &[], 4.).unwrap(),
        0
    );
}

#[test]
fn role_ask_crosses_terms_once_and_stale_reply_cannot_close_it() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let room = "r_000000000001";
    let first = origin("first");
    let second = origin("second");
    let asker = origin("asker");
    for who in [&first, &second, &asker] {
        store::explicit_join(&db, room, who, None, 1.).unwrap();
    }
    let initial = state(room, &first, 1., 1);
    let successor = state(room, &second, 10., 2);
    db.log_lead_term(&super::super::super::store_lead::LeadTermRow {
        room: room.into(),
        term: 1,
        session: first.session.clone(),
        provider: first.provider,
        model: None,
        effort: None,
        mode: store::Mode::Interactive,
        seat_lane: None,
        how: "manual".into(),
        reason: "test".into(),
        scores: None,
        at: 1.,
        gap_secs: None,
        handoff_tokens: None,
        handoff_cache_read_tokens: None,
        runs_finished: 0,
        accept_secs: Vec::new(),
    })
    .unwrap();
    let mut ask = request(room, &asker, ItemKind::Ask, "Original room question", 2.);
    ask.data = json!({"to_role": "lead"});
    let ask = db.publish(ask.clone(), None).unwrap().item;
    assert_eq!(
        db.ack(&first.session, std::slice::from_ref(&ask.id), 3.)
            .unwrap(),
        1
    );
    let pending = open_role_asks(&db, &initial, 3.).unwrap();
    assert_eq!(pending.len(), 1);
    notify_role_asks(keep, &db, &initial, &pending, 3.).unwrap();
    assert!(open_role_asks(&db, &initial, 4.).unwrap()[0].notified);
    let mut stale = request(room, &first, ItemKind::Answer, "Late answer", 11.);
    stale.data = json!({"in_reply_to": ask.id});
    db.publish(stale, None).unwrap();
    let pending = open_role_asks(&db, &successor, 12.).unwrap();
    assert_eq!(pending.len(), 1);
    assert!(!pending[0].notified);
    notify_role_asks(keep, &db, &successor, &pending, 12.).unwrap();
    notify_role_asks(keep, &db, &successor, &pending, 13.).unwrap();
    let notices = db
        .pull_list(&second.session, room, None, Some(&[ItemKind::Ask]), 20, 13.)
        .unwrap();
    let reminders: Vec<_> = notices
        .iter()
        .filter(|entry| entry.item.to.as_deref() == Some(second.session.as_str()))
        .collect();
    assert_eq!(reminders.len(), 1);
    assert_eq!(reminders[0].item.data["lead_role_ask_id"], ask.id);
    assert!(!reminders[0].item.summary.contains(&ask.summary));
    let mut answer = request(room, &second, ItemKind::Decision, "Decision", 14.);
    answer.to = Some(asker.session.clone());
    answer.data = json!({"in_reply_to": ask.id});
    db.publish(answer, None).unwrap();
    assert!(open_role_asks(&db, &successor, 14.).unwrap().is_empty());

    let mut earlier = request(room, &asker, ItemKind::Ask, "Earlier role ask", 5.);
    earlier.data = json!({"to_role": "lead"});
    let earlier = db.publish(earlier, None).unwrap().item;
    let mut answer = request(room, &first, ItemKind::Answer, "In-term answer", 6.);
    answer.caused_by = Some(earlier.id);
    db.publish(answer, None).unwrap();
    assert!(open_role_asks(&db, &successor, 15.).unwrap().is_empty());
}

#[test]
fn expired_role_ask_stops_waiting() {
    let tmp = tempfile::tempdir().unwrap();
    let db = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();
    let room = "r_000000000001";
    let state = state(room, &origin("lead"), 1., 1);
    let mut ask = request(room, &origin("asker"), ItemKind::Ask, "Expiring", 2.);
    ask.data = json!({"to_role": "lead"});
    ask.ttl_secs = Some(4.);
    db.publish(ask, None).unwrap();
    assert_eq!(open_role_asks(&db, &state, 5.).unwrap().len(), 1);
    assert!(open_role_asks(&db, &state, 6.).unwrap().is_empty());
}

#[test]
fn role_reminder_waits_for_an_enrolled_unmuted_lead() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
    let room = "r_000000000001";
    let lead = origin("lead");
    let state = state(room, &lead, 1., 1);
    let mut ask = request(room, &origin("asker"), ItemKind::Ask, "Needs a lead", 2.);
    ask.data = json!({"to_role": "lead"});
    db.publish(ask, None).unwrap();
    let pending = open_role_asks(&db, &state, 3.).unwrap();
    notify_role_asks(keep, &db, &state, &pending, 3.).unwrap();
    assert!(!open_role_asks(&db, &state, 3.).unwrap()[0].notified);

    store::explicit_join(&db, room, &lead, None, 4.).unwrap();
    db.mute_session(&lead.session, Some(10.), 4.).unwrap();
    notify_role_asks(keep, &db, &state, &pending, 5.).unwrap();
    assert!(!open_role_asks(&db, &state, 5.).unwrap()[0].notified);

    db.unmute_session(&lead.session).unwrap();
    notify_role_asks(keep, &db, &state, &pending, 6.).unwrap();
    assert!(open_role_asks(&db, &state, 6.).unwrap()[0].notified);
    assert_eq!(db.select_for_push(&lead.session, 6.).unwrap().len(), 1);
}

#[test]
fn gone_lead_with_no_candidates_posts_one_actionable_blocker() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    scope::tests::init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let (room, worktree) = scope::resolve_room(
        &repo,
        std::time::Instant::now() + std::time::Duration::from_secs(2),
    )
    .unwrap();
    let lead = Origin {
        worktree: worktree.clone(),
        ..origin("lead")
    };
    let asker = Origin {
        worktree,
        ..origin("asker")
    };
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let mut state = state(&room, &lead, now, 1);
    state.ended = true;
    save(&keep, &room, &state).unwrap();
    let mut ask = request(&room, &asker, ItemKind::Ask, "Needs a lead", now);
    ask.data = json!({"to_role": "lead"});
    db.publish(ask, None).unwrap();
    for at in [now + 60., now + 121.] {
        refresh(&keep, &tmp.path().join("projects"), &room, at).unwrap();
    }
    let blockers = db
        .with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT summary FROM bridge_items WHERE room = ?1 AND kind = 'blocker'")?;
            let rows = stmt
                .query_map([&room], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(blockers.len(), 1);
    assert!(blockers[0].contains("csr-engine companion bridge lead take"));
    assert_eq!(record(&keep, &room).unwrap().unwrap().term, 1);
}
