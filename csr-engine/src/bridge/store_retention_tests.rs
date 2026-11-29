use super::*;

#[test]
fn deliberation_survives_prune_and_artifacts_follow_their_kind_windows() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/retention");
    let now = 1_800_000_000.;
    let emit = |kind, key, age| {
        let mut req = make_req(&room, Provider::Codex, "author", kind, key, key, now - age);
        req.body = Some((BodyKind::Transcript, format!("Body for {key}")));
        store.publish(req, None).unwrap().item.id
    };
    let old_file = emit(ItemKind::FileChanged, "old file", 8. * 86_400.);
    let recent_file = emit(ItemKind::FileChanged, "recent file", 2. * 86_400.);
    let decision = emit(ItemKind::Decision, "lasting decision", 25. * 3_600.);
    let context = emit(ItemKind::ContextState, "stale context", 25. * 3_600.);
    emit(ItemKind::Decision, "trigger prune", 0.);
    store
        .maintain_retention(&keep.join("absent.db"), now)
        .unwrap();

    store
        .with_conn(|conn| {
            for (id, kept) in [
                (old_file, false),
                (recent_file, true),
                (decision, true),
                (context, false),
            ] {
                assert_eq!(load_item_by_id(conn, &id)?.is_some(), kept, "{id}");
                let has_body: bool = conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM bridge_bodies WHERE item_id = ?1)",
                    [&id],
                    |row| row.get(0),
                )?;
                assert_eq!(has_body, kept, "{id}");
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn pane_ranks_old_used_decisions_above_same_age_unused_decisions() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/retention");
    let now = 1_800_000_000.;
    let old = now - 60. * 86_400.;
    enroll(&store, Provider::Claude, "reader", &room, now);
    let emit = |author, kind, key, at, parent| {
        let mut req = make_req(&room, Provider::Codex, author, kind, key, key, at);
        req.caused_by = parent;
        store.publish(req, None).unwrap().item.id
    };
    let used = emit("author", ItemKind::Decision, "used decision", old, None);
    let unused = emit("author", ItemKind::Decision, "unused decision", old, None);
    emit(
        "peer",
        ItemKind::Answer,
        "peer followup",
        now - 100.,
        Some(used.clone()),
    );
    let fresh = emit("author", ItemKind::Decision, "fresh decision", now, None);
    let (pane, card) = store.pane_room_snapshot(&room, None, 10, now).unwrap();
    assert!(card.recent.contains(&fresh));
    assert!(!card.recent.contains(&used));
    assert!(!card.recent.contains(&unused));
    let decisions: Vec<_> = pane
        .items
        .into_iter()
        .filter(|v| v.item.kind == ItemKind::Decision)
        .map(|v| v.item.id)
        .collect();
    assert_eq!(decisions, vec![fresh.clone(), used.clone(), unused.clone()]);

    let mut options = PullOptions {
        kinds: Some(&[ItemKind::Decision]),
        limit: 10,
        ..Default::default()
    };
    let read = |options: &PullOptions<'_>| {
        store
            .pull_filtered("reader", &room, options, now)
            .unwrap()
            .into_iter()
            .map(|v| v.item.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(read(&options), vec![fresh.clone()]);
    options.since = Some(old);
    assert_eq!(read(&options), vec![fresh, used.clone(), unused.clone()]);
    options.before = Some(now);
    assert_eq!(read(&options), vec![used.clone(), unused]);
    options.thread = Some(&used);
    options.kinds = None;
    let threaded = read(&options);
    assert_eq!(threaded.len(), 2);
    assert_eq!(threaded[1], used);
}

#[test]
fn durable_pending_items_age_out_of_all_hook_delivery_paths() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/retention");
    let at = 1_800_000_000.;
    let now = at + PUSH_WINDOW_SECS + 1.;
    enroll(&store, Provider::Claude, "reader", &room, at);
    let mut req = make_req(
        &room,
        Provider::Codex,
        "author",
        ItemKind::Ask,
        "old ask",
        "ask",
        at,
    );
    req.to = Some("reader".into());
    req.data = json!({"urgent": true});
    let sent = store.publish(req, Some(&keep)).unwrap();
    assert_eq!(sent.recipients, 1);
    assert!(store.prepare_push("reader", at).unwrap().is_some());
    assert!(store
        .prepare_mid_turn_push("reader", "turn", at)
        .unwrap()
        .is_some());
    assert!(store
        .prepare_stop_urgent("reader", "turn", false, at)
        .unwrap()
        .is_some());

    enroll(&store, Provider::Claude, "reader", &room, now);
    assert!(store.prepare_push("reader", now).unwrap().is_none());
    assert!(store
        .prepare_mid_turn_push("reader", "turn", now)
        .unwrap()
        .is_none());
    assert!(store
        .prepare_stop_urgent("reader", "turn", false, now)
        .unwrap()
        .is_none());
    assert!(!store.has_pending_addressed("reader", now).unwrap());
    assert!(store
        .pull_item("reader", &room, &sent.item.id, 0, now)
        .unwrap()
        .is_some());
    let mut backdated = make_req(
        &room,
        Provider::Codex,
        "author",
        ItemKind::Ask,
        "backfill",
        "backfill",
        at,
    );
    backdated.to = Some("reader".into());
    let historical = store.publish_at(backdated, Some(&keep), None, now).unwrap();
    assert!(historical.created);
    assert_eq!(historical.recipients, 0);
}

#[test]
fn archive_import_preserves_timestamps_explicit_ttls_and_bodies_without_fanout() {
    let (_dir, keep, store) = test_store();
    let archive = keep.join("archive.db");
    let snapshot = BridgeStore::open(&keep.join("legacy-source.db")).unwrap();
    let room = room_id("/retention");
    let now = 1_800_000_000.;
    let old = now - 2. * 86_400.;
    enroll(&snapshot, Provider::Codex, "archive-author", &room, old);
    enroll(&store, Provider::Claude, "reader", &room, now);
    assert_eq!(store.maintain_retention(&archive, now).unwrap(), 0);
    let request = |key, kind, at| {
        let mut req = make_req(&room, Provider::Codex, "archive-author", kind, key, key, at);
        req.body = Some((BodyKind::Transcript, format!("Archived body for {key}")));
        req
    };
    let decision_req = request("decision", ItemKind::Decision, old);
    let sent = snapshot.publish(decision_req.clone(), None).unwrap().item;
    let file = snapshot
        .publish(request("file", ItemKind::FileChanged, old), None)
        .unwrap()
        .item;
    let mut short = request("short", ItemKind::Decision, now - 10.);
    short.ttl_secs = Some(15.);
    let short = snapshot.publish(short, None).unwrap().item;
    let expired = snapshot
        .publish(request("expired", ItemKind::ContextState, old), None)
        .unwrap()
        .item;
    snapshot
        .with_conn(|conn| {
            conn.execute(
                "UPDATE bridge_items SET expires_at = observed_at + 86400 WHERE id IN (?1, ?2)",
                params![sent.id, file.id],
            )?;
            let conn = Connection::open(&archive)?;
            conn.execute(
                "ATTACH DATABASE ?1 AS snapshot",
                [snapshot.path().to_str().unwrap()],
            )?;
            conn.execute_batch(
                "CREATE TABLE bridge_items AS SELECT * FROM snapshot.bridge_items;
             CREATE TABLE bridge_bodies AS SELECT * FROM snapshot.bridge_bodies;
             CREATE TABLE bridge_sessions AS SELECT * FROM snapshot.bridge_sessions;",
            )?;
            Ok(())
        })
        .unwrap();

    let mut duplicate = decision_req;
    duplicate.body = None;
    store.publish(duplicate, None).unwrap();
    assert_eq!(store.maintain_retention(&archive, now).unwrap(), 2);
    assert_eq!(store.maintain_retention(&archive, now).unwrap(), 0);
    let (decision, body) = store
        .pull_item("reader", &room, &sent.id, 0, now)
        .unwrap()
        .unwrap();
    assert_eq!(decision.observed_at, old);
    assert_eq!(body.unwrap().text, "Archived body for decision");
    store
        .with_conn(|conn| {
            let file = load_item_by_id(conn, &file.id)?.unwrap();
            assert_eq!(file.expires_at, Some(old + 7. * 86_400.));
            let short = load_item_by_id(conn, &short.id)?.unwrap();
            assert_eq!(short.expires_at, Some(now + 5.));
            assert!(load_item_by_id(conn, &expired.id)?.is_none());
            let archive_inbox: i64 = conn.query_row(
                "SELECT COUNT(*) FROM bridge_inbox WHERE item_id IN (?1, ?2)",
                params![file.id, short.id],
                |r| r.get(0),
            )?;
            assert_eq!(archive_inbox, 0);
            Ok(())
        })
        .unwrap();
    assert!(store.session_by_id("archive-author").unwrap().is_none());
    assert!(store.prepare_push("reader", now).unwrap().is_none());
}
