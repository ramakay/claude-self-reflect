use super::*;
use crate::bridge::item::{format_injection, room_id};
use crate::redact::DisabledForTest;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

fn test_store() -> (tempfile::TempDir, PathBuf, BridgeStore) {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    let db = default_path(&keep);
    let store = BridgeStore::open(&db).unwrap();
    (dir, keep, store)
}

#[test]
fn sqlite_io_error_retires_handle_without_checkpoint_and_reopens_on_next_call() {
    let (_dir, _keep, store) = test_store();
    let wal_path = store.path().with_file_name("bridge.db-wal");
    let before = std::fs::read(&wal_path).expect("WAL from schema writes");
    store
        .with_conn(|conn| {
            conn.execute_batch("CREATE TEMP TABLE connection_marker (value)")
                .map_err(Into::into)
        })
        .unwrap();
    let error = store
        .with_conn(|_| -> Result<()> {
            Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_IOERR),
                None,
            )
            .into())
        })
        .expect_err("injected SQLite I/O failure");

    assert!(is_bridge_io_error(&error));
    assert_eq!(std::fs::read(&wal_path).unwrap(), before);
    let marker_survived = store
        .with_conn(|conn| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name = 'connection_marker')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(Into::into)
        })
        .expect("next operation opens a fresh bridge connection");
    assert!(!marker_survived);
}

fn enroll(store: &BridgeStore, provider: Provider, session: &str, room: &str, now: f64) {
    let origin = Origin {
        provider,
        session: session.into(),
        worktree: "/repo".into(),
    };
    explicit_join(store, room, &origin, None, now).unwrap();
}

#[path = "store_retention_tests.rs"]
mod retention_tests;

#[path = "store_offline_delivery_tests.rs"]
mod offline_delivery_tests;

#[test]
fn pane_context_updates_never_count_as_unread_or_hide_older_tasks() {
    use crate::bridge::store::read_room_peers;

    let (_dir, keep, store) = test_store();
    let room = room_id("/repo");
    let now = 1_800_000_000.;
    enroll(&store, Provider::Claude, "viewer", &room, now);
    enroll(&store, Provider::Codex, "working", &room, now);
    enroll(&store, Provider::Agy, "idle", &room, now - 600.);
    let emit = |kind, i, at| {
        let mut req = make_req(
            &room,
            Provider::Codex,
            "working",
            kind,
            &format!("Bridge item {i}"),
            &format!("event:{i}"),
            at,
        );
        req.to = Some("viewer".into());
        if kind == ItemKind::ContextState {
            req.data = json!({"pct": i + 50, "sev": "amber"});
        }
        store.publish(req, None).unwrap().item.id
    };
    let tasks: Vec<_> = (0..4).map(|i| emit(ItemKind::Task, i, now)).collect();
    for i in 4..21 {
        emit(ItemKind::ContextState, i, now + f64::from(i));
    }
    let (room_rows, card) = store
        .pane_room_snapshot(&room, Some("viewer"), 5, now + 21.)
        .unwrap();
    assert_eq!(room_rows.unread_count, 4);
    assert_eq!(card.attention.waiting.len(), 4);
    assert_eq!(card.folded_updates, 17);
    assert_eq!(card.attention.waiting.first(), tasks.last());
    assert_eq!(card.arrival.as_ref(), tasks.last());
    assert_eq!(card.recent, [tasks[2].clone(), tasks[1].clone()]);
    assert_eq!(card.context_percent["working"], (now + 20., 70.));
    assert!(room_rows.items.iter().any(|view| view.item.id == tasks[3]));
    assert!(room_rows.peers.iter().all(|p| p.session != "idle"));
    let off_peers = read_room_peers(&default_path(&keep), &room, now + 1.).unwrap();
    assert!(off_peers.iter().all(|p| p.session != "idle"));
    assert_eq!(off_peers.len(), 2);

    store
        .ack("viewer", std::slice::from_ref(&tasks[3]), now + 22.)
        .unwrap();
    let (room_rows, card) = store
        .pane_room_snapshot(&room, Some("viewer"), 5, now + 22.)
        .unwrap();
    assert_eq!(room_rows.unread_count, 3);
    assert_eq!(card.attention.waiting.len(), 3);
    assert_eq!(card.attention.waiting.first(), Some(&tasks[2]));
    assert_eq!(card.arrival.as_ref(), tasks.last());
}

#[test]
fn room_turns_sanitize_prompts_track_real_boundaries_and_keep_subscriber_transcripts_private() {
    let (_dir, _, store) = test_store();
    let room = room_id("/repo/.git");
    let now = 1_800_000_000.;
    enroll(&store, Provider::Codex, "worker", &room, now);
    enroll(&store, Provider::Claude, "viewer", &room, now);
    enroll(&store, Provider::Agy, "subscriber", &room, now);
    store.subscribe("subscriber", "worker", "turn", 0).unwrap();
    let worker = Origin {
        provider: Provider::Codex,
        session: "worker".to_owned(),
        worktree: "/repo".to_owned(),
    };
    store
        .begin_turn(
            &room,
            &worker,
            "turn-1",
            Some("Fix the pane <private>hidden\nmore hidden</private>\nLater line"),
            now,
        )
        .unwrap();
    let mut edit = make_req(
        &room,
        Provider::Codex,
        "worker",
        ItemKind::FileChanged,
        "Edited pane.rs",
        "edit",
        now + 1.,
    );
    edit.data = json!({"path": "pane.rs"});
    store.publish_in_turn(edit, None, "turn-1").unwrap();
    let (_, pane) = store
        .pane_room_snapshot(&room, Some("viewer"), 10, now + 2.)
        .unwrap();
    assert_eq!(pane.activity["worker"].working_since, Some(now));
    assert_eq!(pane.turns[0].started_at, Some(now));
    assert!(
        pane.turns[0].prompt.as_deref() == Some("Fix the pane [private redacted]"),
        "unexpected sanitized prompt"
    );
    assert_eq!(pane.turns[0].items.len(), 1);
    let previous_event = pane.activity["worker"].event_id.clone();

    let mut transcript = make_req(
        &room,
        Provider::Codex,
        "worker",
        ItemKind::Turn,
        "Private stream",
        "private",
        now + 2.,
    );
    transcript.body = Some((
        BodyKind::Transcript,
        "Full private subscriber transcript".to_owned(),
    ));
    let mut forged = transcript.clone();
    forged.data = json!({"channel": "peer_reply"});
    assert!(store.publish(forged, None).is_err());
    let stream_id = store.publish(transcript, None).unwrap().item.id;
    store
        .finish_turn(
            &room,
            &worker,
            "turn-1",
            Some("Fixed the pane. Full final reply."),
            now + 3.,
        )
        .unwrap();
    assert!(!store
        .record_turn_reply(&room, &worker, "turn-1", "Fixed the pane.", now + 3.)
        .unwrap());
    assert_eq!(store.open_turn_key(&room, "worker").unwrap(), None);
    assert!(store
        .pull_body("viewer", &room, &stream_id, 0, now + 4.)
        .unwrap()
        .is_none());
    assert!(store
        .read_body_for_pane(&room, &stream_id, now + 4.)
        .unwrap()
        .is_none());
    let (_, pane) = store
        .pane_room_snapshot(&room, Some("viewer"), 10, now + 4.)
        .unwrap();
    assert_eq!(pane.activity["worker"].working_since, None);
    assert_ne!(pane.activity["worker"].event_id, previous_event);
    assert_eq!(pane.turns[0].ended_at, Some(now + 3.));
    let reply = &pane.turns[0].items[0].item;
    assert!(reply.is_peer_reply());
    assert!(
        reply.summary == "Fixed the pane.",
        "unexpected reply summary"
    );
    assert!(pane.turns[0].items.iter().all(|v| v.item.id != stream_id));
    let body = store
        .pull_body("viewer", &room, &reply.id, 0, now + 4.)
        .unwrap()
        .unwrap();
    assert!(
        body.text == "Fixed the pane. Full final reply.",
        "unexpected pulled body"
    );
}

fn make_req(
    room: &str,
    provider: Provider,
    session: &str,
    kind: ItemKind,
    summary: &str,
    event_key: &str,
    now: f64,
) -> PublishRequest {
    PublishRequest {
        room: room.into(),
        origin: Origin {
            provider,
            session: session.into(),
            worktree: "/repo".into(),
        },
        kind,
        summary: summary.into(),
        data: json!({}),
        to: None,
        body: None,
        enforce_body_cap: true,
        trust: Trust::Observed,
        event_key: event_key.into(),
        caused_by: None,
        observed_at: now,
        ttl_secs: None,
    }
}

#[test]
fn private_wal_permissions_retry_idempotence_and_restart_persistence() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s-claude", &room, 100.0);
    enroll(&store, Provider::Agy, "s-agy", &room, 100.0);

    let req = make_req(
        &room,
        Provider::Claude,
        "s-claude",
        ItemKind::Blocker,
        "Build blocked on missing fixture",
        "ev-1",
        101.0,
    );
    let first = store.publish(req.clone(), Some(&keep)).unwrap();
    assert!(first.created);
    assert_eq!(first.recipients, 1);

    // Retry with same event_key produces 0 duplicate items and 0 duplicate inbox rows.
    let retry = store.publish(req, None).unwrap();
    assert!(!retry.created);
    assert_eq!(retry.item.id, first.item.id);
    assert_eq!(retry.item.seq, first.item.seq);

    // Verify 0700 folder and 0600 db/wal files.
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&keep), 0o700);
    assert_eq!(mode(store.path()), 0o600);
    let mut wal = store.path().as_os_str().to_os_string();
    wal.push("-wal");
    assert_eq!(mode(Path::new(&wal)), 0o600);

    // Reopen across restart: item and pending inbox row survive.
    let db_path = store.path().to_path_buf();
    drop(store);
    let reopened = BridgeStore::open(&db_path).unwrap();
    let pending = reopened.select_for_push("s-agy", 102.0).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, first.item.id);
}

#[test]
fn room_isolation_leave_and_mute_prevent_delivery_and_catchup_burst() {
    let (_dir, _keep, store) = test_store();
    let room_a = room_id("/repo-a/.git");
    let room_b = room_id("/repo-b/.git");
    enroll(&store, Provider::Claude, "a1", &room_a, 100.0);
    enroll(&store, Provider::Agy, "a2", &room_a, 100.0);
    enroll(&store, Provider::Codex, "a3-left", &room_a, 100.0);
    enroll(&store, Provider::Codex, "a4-muted", &room_a, 100.0);
    enroll(&store, Provider::Agy, "b1-other", &room_b, 100.0);

    store.mark_session_left("a3-left", 101.0).unwrap();
    store.mute_session("a4-muted", Some(500.0), 101.0).unwrap();

    let out = store
        .publish(
            make_req(
                &room_a,
                Provider::Claude,
                "a1",
                ItemKind::Blocker,
                "Room A blocker",
                "ev-room-a",
                102.0,
            ),
            None,
        )
        .unwrap();
    assert_eq!(out.recipients, 1, "only a2 should receive");
    assert_eq!(store.select_for_push("a2", 103.0).unwrap().len(), 1);
    assert!(store.select_for_push("a3-left", 103.0).unwrap().is_empty());
    assert!(store.select_for_push("a4-muted", 103.0).unwrap().is_empty());
    assert!(store.select_for_push("b1-other", 103.0).unwrap().is_empty());

    // Unmuting a4-muted must NOT cause a catch-up burst of items sent while muted.
    store.unmute_session("a4-muted").unwrap();
    assert!(store.select_for_push("a4-muted", 104.0).unwrap().is_empty());
}

#[test]
fn alternating_follow_up_delivers_but_self_echo_and_fourth_hop_are_rejected() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "A", &room, 100.0);
    enroll(&store, Provider::Agy, "B", &room, 100.0);
    enroll(&store, Provider::Codex, "C", &room, 100.0);
    enroll(&store, Provider::Claude, "D", &room, 100.0);

    let h1 = store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "A",
                ItemKind::Ask,
                "Q1",
                "k1",
                101.0,
            ),
            None,
        )
        .unwrap();
    let mut r2 = make_req(
        &room,
        Provider::Agy,
        "B",
        ItemKind::Answer,
        "A1",
        "k2",
        102.0,
    );
    r2.caused_by = Some(h1.item.id.clone());
    r2.to = Some("A".into());
    let h2 = store.publish(r2, None).unwrap();
    assert_eq!(h2.item.chain, vec!["B", "A"]);

    // A cannot reply to its own item.
    let mut loop_req = make_req(
        &room,
        Provider::Claude,
        "A",
        ItemKind::Decision,
        "Self echo",
        "k-loop",
        103.0,
    );
    loop_req.caused_by = Some(h1.item.id);
    assert!(store
        .publish(loop_req, None)
        .unwrap_err()
        .to_string()
        .contains("echo loop rejected"));

    let mut follow_up = make_req(
        &room,
        Provider::Claude,
        "A",
        ItemKind::Ask,
        "Follow-up",
        "follow-up",
        103.0,
    );
    follow_up.caused_by = Some(h2.item.id.clone());
    follow_up.to = Some("B".into());
    let follow_up = store.publish(follow_up, None).unwrap();
    assert_eq!(follow_up.item.chain, vec!["A", "B"]);
    assert_eq!(follow_up.recipients, 1);
    let mut fourth = make_req(
        &room,
        Provider::Agy,
        "B",
        ItemKind::Answer,
        "Fourth hop",
        "fourth",
        104.0,
    );
    fourth.caused_by = Some(follow_up.item.id);
    fourth.to = Some("A".into());
    assert!(store
        .publish(fourth.clone(), None)
        .unwrap_err()
        .to_string()
        .contains("echo hop limit exceeded"));

    // Hop 3 (C) succeeds (chain = [C, B, A], len 3), then Hop 4 (D) is rejected (> MAX_CHAIN_LEN).
    let mut r3 = make_req(
        &room,
        Provider::Codex,
        "C",
        ItemKind::Decision,
        "Hop3",
        "k3",
        104.0,
    );
    r3.caused_by = Some(h2.item.id.clone());
    let h3 = store.publish(r3, None).unwrap();
    assert_eq!(h3.item.chain.len(), 3);

    let mut r4 = make_req(
        &room,
        Provider::Claude,
        "D",
        ItemKind::Decision,
        "Hop4",
        "k4",
        105.0,
    );
    r4.caused_by = Some(h3.item.id);
    assert!(store.publish(r4, None).is_err());

    // A retained reply still carries the same depth when its parent is pruned.
    store
        .with_conn(|conn| {
            conn.execute("DELETE FROM bridge_items WHERE id = ?1", [&h2.item.id])?;
            Ok(())
        })
        .unwrap();
    assert!(store
        .publish(fourth, None)
        .unwrap_err()
        .to_string()
        .contains("echo hop limit exceeded"));
}

#[test]
fn secret_canaries_never_reach_sqlite_or_wal_bytes_and_scrub_off_writes_zero_rows() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s1", &room, 100.0);
    enroll(&store, Provider::Agy, "s2", &room, 100.0);

    let secret = format!("ghp_{}", "Q9w8E7r6".repeat(5));
    let bearer = format!("tok_live_{}", "112233445566778899");
    let mut req = make_req(
        &room,
        Provider::Claude,
        "s1",
        ItemKind::FileChanged,
        &format!("Edited auth.rs with {secret}"),
        "ev-sec",
        101.0,
    );
    req.body = Some((
        BodyKind::Diff,
        format!("+Authorization: Bearer {bearer}\n+const KEY = \"{secret}\";"),
    ));
    req.data = json!({"path": "src/auth.rs", "token": secret});

    let out = store.publish(req, None).unwrap();
    assert!(out.redacted_secrets >= 3);

    // Scan raw SQLite DB and -wal file bytes: zero secret canary bytes may appear!
    for suffix in ["", "-wal"] {
        let mut p = store.path().as_os_str().to_os_string();
        p.push(suffix);
        if let Ok(bytes) = std::fs::read(PathBuf::from(p)) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains(&secret), "storage exposed a GitHub token");
            assert!(!text.contains(&bearer), "storage exposed a bearer token");
        }
    }

    // With CSR_NO_SECRET_SCRUB=1, publish fails closed and writes 0 rows.
    {
        let _off = DisabledForTest::set(true);
        let res = store.publish(
            make_req(
                &room,
                Provider::Claude,
                "s1",
                ItemKind::Decision,
                "Clean text while scrub is off",
                "ev-off",
                102.0,
            ),
            None,
        );
        assert!(res.is_err());
    }
    let pulled = store.pull_list("s2", &room, None, None, 20, 103.0).unwrap();
    assert_eq!(pulled.len(), 1, "0 rows written while scrub was off");
}

#[test]
fn push_priority_and_body_paging_and_hook_busy_timeout() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s1", &room, 100.0);
    enroll(&store, Provider::Agy, "s2", &room, 100.0);
    store
        .record_touched_file("s2", "src/hot.rs", 100.0)
        .unwrap();

    // Routine decision: pull-only, NOT pushed.
    store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "s1",
                ItemKind::Decision,
                "Routine choice",
                "d1",
                101.0,
            ),
            None,
        )
        .unwrap();
    assert!(store.select_for_push("s2", 102.0).unwrap().is_empty());

    // Colliding file edit + direct ask -> direct ask wins priority 0, colliding edit is priority 2.
    let mut fc = make_req(
        &room,
        Provider::Claude,
        "s1",
        ItemKind::FileChanged,
        "Edited src/hot.rs",
        "f1",
        103.0,
    );
    fc.data = json!({"path": "src/hot.rs"});
    fc.body = Some((BodyKind::Diff, "x".repeat(25_000)));
    let fc_out = store.publish(fc, None).unwrap();

    let mut ask = make_req(
        &room,
        Provider::Claude,
        "s1",
        ItemKind::Ask,
        "Check this?",
        "a1",
        104.0,
    );
    ask.to = Some("s2".into());
    let ask_out = store.publish(ask, None).unwrap();

    let pushed = store.select_for_push("s2", 105.0).unwrap();
    assert_eq!(pushed.len(), 2);
    assert_eq!(pushed[0].id, ask_out.item.id, "addressed item ranks first");
    assert_eq!(pushed[1].id, fc_out.item.id, "colliding file ranks second");

    // Body paging returns 16 KiB slices within 20 KiB MCP cap.
    let p1 = store
        .pull_body("s2", &room, &fc_out.item.id, 0, 106.0)
        .unwrap()
        .unwrap();
    assert_eq!(p1.text.len(), PULL_PAGE_BYTES);
    assert_eq!(p1.next_offset, Some(PULL_PAGE_BYTES));
    let p2 = store
        .pull_body("s2", &room, &fc_out.item.id, p1.next_offset.unwrap(), 106.0)
        .unwrap()
        .unwrap();
    assert_eq!(p2.text.len(), 25_000 - PULL_PAGE_BYTES);
    assert_eq!(p2.next_offset, None);

    // Held write lock causes hook connection (10 ms busy) to fail fast instead of blocking.
    let locker = Connection::open(store.path()).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let hook_store = BridgeStore::open_for_hook(store.path()).unwrap();
    let start = Instant::now();
    let err = hook_store
        .mark_pushed("s2", std::slice::from_ref(&ask_out.item.id), 107.0)
        .unwrap_err();
    assert!(is_busy_error(&err), "expected busy error");
    assert!(
        start.elapsed() < Duration::from_millis(250),
        "hook busy wait took {:?}",
        start.elapsed()
    );
    locker.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn no_subscriber_writes_zero_turn_rows_and_zero_bodies() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "host-claude", &room, 100.0);
    enroll(&store, Provider::Codex, "peer-codex", &room, 100.0);

    assert!(!store
        .has_subscriber("host-claude", ItemKind::Turn, 101.0)
        .unwrap());

    let mut req = make_req(
        &room,
        Provider::Claude,
        "host-claude",
        ItemKind::Turn,
        "Private prompt with no duck subscribed",
        "turn-nosub-1",
        101.0,
    );
    req.body = Some((
        BodyKind::Transcript,
        "Prompt:\nFull private transcript".into(),
    ));
    let out = store.publish(req, None).unwrap();
    assert!(!out.created, "no subscriber must not create a turn row");
    assert_eq!(out.recipients, 0);

    let (sessions, items, pending) = store.summary_stats(102.0).unwrap();
    assert_eq!(sessions, 2);
    assert_eq!(items, 0, "bridge_items must hold 0 turn rows");
    assert_eq!(pending, 0, "bridge_inbox must hold 0 rows");
    let bodies: i64 = store
        .with_conn(|c| Ok(c.query_row("SELECT COUNT(*) FROM bridge_bodies", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(bodies, 0, "bridge_bodies must hold 0 turn bodies");
    assert_eq!(store.room_max_seq(&room).unwrap(), 0);
}

#[test]
fn turn_items_bypass_peer_push_and_pane_and_reach_only_subscribers() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "host-claude", &room, 100.0);
    enroll(&store, Provider::Codex, "peer-codex", &room, 100.0);
    enroll(&store, Provider::Agy, "duck-neon", &room, 100.0);

    // Duck subscribes to host-claude with kinds = all. Ordinary peer does not subscribe.
    store
        .subscribe("duck-neon", "host-claude", "all", 0)
        .unwrap();
    assert!(store
        .has_subscriber("host-claude", ItemKind::Turn, 100.5)
        .unwrap());
    let subs = store.subscriptions_for("duck-neon").unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].source_session, "host-claude");
    assert_eq!(subs[0].kinds, "all");
    assert_eq!(subs[0].since_seq, 0);

    // Publish a turn with a 25 KiB body (tests 64 KiB cap + 16 KiB paging).
    let mut turn_req = make_req(
        &room,
        Provider::Claude,
        "host-claude",
        ItemKind::Turn,
        "Why does the WAL checkpoint stall?",
        "turn-1",
        101.0,
    );
    turn_req.data = json!({"turn_id": "turn-1", "phase": "complete"});
    turn_req.body = Some((BodyKind::Transcript, "t".repeat(25_000)));
    let published = store.publish(turn_req, None).unwrap();
    assert!(published.created);
    assert_eq!(
        published.recipients, 1,
        "only subscribed duck receives turn inbox row"
    );

    // Even an addressed turn item to an unsubscribed peer is dropped (0 rows, 0 pushes).
    let mut addressed_turn = make_req(
        &room,
        Provider::Claude,
        "host-claude",
        ItemKind::Turn,
        "Second host turn",
        "turn-2",
        102.0,
    );
    addressed_turn.to = Some("peer-codex".into());
    let dropped = store.publish(addressed_turn, None).unwrap();
    assert!(!dropped.created);
    assert_eq!(dropped.recipients, 0);

    // Ordinary peer sees zero turns in push, pull_list, or pull_body.
    assert!(store
        .select_for_push("peer-codex", 103.0)
        .unwrap()
        .is_empty());
    assert!(store
        .pull_list("peer-codex", &room, None, None, 20, 103.0)
        .unwrap()
        .is_empty());
    assert!(store
        .pull_list(
            "peer-codex",
            &room,
            None,
            Some(&[ItemKind::Turn]),
            20,
            103.0
        )
        .unwrap()
        .is_empty());
    assert!(store
        .pull_body("peer-codex", &room, &published.item.id, 0, 103.0)
        .unwrap()
        .is_none());

    // Companion pane snapshot excludes turn rows and unread counts by default.
    let snap = store
        .room_snapshot(&room, Some("duck-neon"), 20, 103.0)
        .unwrap();
    assert!(snap.items.is_empty(), "pane snapshot must hide turn rows");
    assert_eq!(snap.unread_count, 0);

    // Duck does NOT get turn items in 512 B peer push either; it pulls its subscription stream.
    assert!(store
        .select_for_push("duck-neon", 103.0)
        .unwrap()
        .is_empty());
    let stream = store
        .pull_subscribed("duck-neon", "host-claude", 20, 103.0)
        .unwrap();
    assert_eq!(stream.len(), 1);
    assert_eq!(stream[0].item.id, published.item.id);
    assert_eq!(stream[0].item.kind, ItemKind::Turn);

    // Duck reads paged 16 KiB body of the turn item.
    let p1 = store
        .pull_body("duck-neon", &room, &published.item.id, 0, 103.0)
        .unwrap()
        .unwrap();
    assert_eq!(p1.text.len(), PULL_PAGE_BYTES);
    assert_eq!(p1.next_offset, Some(PULL_PAGE_BYTES));
    let p2 = store
        .pull_body(
            "duck-neon",
            &room,
            &published.item.id,
            p1.next_offset.unwrap(),
            103.0,
        )
        .unwrap()
        .unwrap();
    assert_eq!(p2.text.len(), 25_000 - PULL_PAGE_BYTES);
    assert_eq!(p2.next_offset, None);

    // Advancing subscription cursor hides already-consumed turns.
    assert!(store
        .advance_subscription("duck-neon", "host-claude", published.item.seq)
        .unwrap());
    assert!(store
        .pull_subscribed("duck-neon", "host-claude", 20, 104.0)
        .unwrap()
        .is_empty());

    // Rebinding source across `/clear` transfers the duck's subscription cleanly.
    enroll(
        &store,
        Provider::Claude,
        "host-claude-cleared",
        &room,
        104.5,
    );
    assert_eq!(
        store
            .rebind_subscription_source("host-claude", "host-claude-cleared")
            .unwrap(),
        1
    );
    assert!(!store
        .has_subscriber("host-claude", ItemKind::Turn, 104.6)
        .unwrap());
    assert!(store
        .has_subscriber("host-claude-cleared", ItemKind::Turn, 104.6)
        .unwrap());
    let after_clear = store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "host-claude-cleared",
                ItemKind::Turn,
                "Post-clear turn",
                "turn-clear-1",
                104.7,
            ),
            None,
        )
        .unwrap();
    assert!(after_clear.created);
    assert_eq!(after_clear.recipients, 1);

    // Unsubscribing stops future turn capture (0 rows written).
    assert!(store
        .unsubscribe("duck-neon", "host-claude-cleared")
        .unwrap());
    let after_unsub = store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "host-claude-cleared",
                ItemKind::Turn,
                "Turn after unsubscribe",
                "turn-3",
                105.0,
            ),
            None,
        )
        .unwrap();
    assert!(!after_unsub.created);
    assert_eq!(after_unsub.recipients, 0);
}

#[test]
fn mid_turn_addressed_delivery_cap_fast_signal_and_stop_urgent_guards() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "host", &room, 100.0);
    enroll(&store, Provider::Agy, "neon", &room, 100.0);

    // Initially no fast signal file exists -> PostToolUse miss path skips SQLite completely.
    assert!(!has_addressed_signal(&keep, "host"));

    // Broadcast item does NOT touch addressed signal and is NOT returned by mid-turn push.
    store
        .publish(
            make_req(
                &room,
                Provider::Agy,
                "neon",
                ItemKind::Blocker,
                "Room-wide blocker",
                "bcast-1",
                101.0,
            ),
            Some(&keep),
        )
        .unwrap();
    assert!(!has_addressed_signal(&keep, "host"));
    assert!(store
        .prepare_mid_turn_push("host", "turn-1", 101.5)
        .unwrap()
        .is_none());

    // Publish 4 addressed items -> touches fast signal; mid-turn delivers at most 3 per turn.
    let mut ids = Vec::new();
    for i in 0..4 {
        let mut req = make_req(
            &room,
            Provider::Agy,
            "neon",
            ItemKind::Ask,
            &format!("Addressed question {i}"),
            &format!("addr-{i}"),
            102.0 + i as f64,
        );
        req.to = Some("host".into());
        if i == 3 {
            req.data = json!({"urgent": true});
        }
        let out = store.publish(req, Some(&keep)).unwrap();
        ids.push(out.item.id);
    }
    assert!(has_addressed_signal(&keep, "host"));

    for expected_id in ids.iter().take(3) {
        let (text, got_id) = store
            .prepare_mid_turn_push("host", "turn-1", 110.0)
            .unwrap()
            .expect("expected mid-turn item");
        assert_eq!(&got_id, expected_id);
        assert!(text.len() <= crate::bridge::PUSH_MAX_BYTES);
        assert_eq!(
            store
                .mark_mid_turn_pushed("host", "turn-1", &got_id, Some(&keep), 110.0)
                .unwrap(),
            1
        );
    }
    // 4th item in the same turn is capped by MID_TURN_MAX_PER_TURN = 3.
    assert!(store
        .prepare_mid_turn_push("host", "turn-1", 110.0)
        .unwrap()
        .is_none());
    // Signal stays set because the 4th item is still pending.
    assert!(has_addressed_signal(&keep, "host"));

    // Tier 2 Stop hook: never blocks when stop_hook_active is true.
    assert!(store
        .prepare_stop_urgent("host", "turn-1", true, 111.0)
        .unwrap()
        .is_none());
    // With stop_hook_active=false, urgent 4th item blocks once and is counted.
    let (urgent_text, urgent_id) = store
        .prepare_stop_urgent("host", "turn-1", false, 111.0)
        .unwrap()
        .expect("urgent item should block once");
    assert_eq!(urgent_id, ids[3]);
    assert!(urgent_text.len() <= crate::bridge::PUSH_MAX_BYTES);
    assert_eq!(
        store
            .mark_stop_blocked("host", "turn-1", &urgent_id, Some(&keep), 111.0)
            .unwrap(),
        1
    );
    assert_eq!(store.total_stop_blocks(Some("host")).unwrap(), 1);
    // Signal clears automatically once 0 pending addressed items remain.
    assert!(!has_addressed_signal(&keep, "host"));

    // A second urgent item in the SAME turn cannot trigger a second Stop block.
    let mut u2 = make_req(
        &room,
        Provider::Agy,
        "neon",
        ItemKind::Blocker,
        "Second urgent in same turn",
        "addr-u2",
        112.0,
    );
    u2.to = Some("host".into());
    u2.data = json!({"urgent": true});
    store.publish(u2, Some(&keep)).unwrap();
    assert!(store
        .prepare_stop_urgent("host", "turn-1", false, 112.5)
        .unwrap()
        .is_none());
    // Next turn CAN deliver it.
    assert!(store
        .prepare_stop_urgent("host", "turn-2", false, 113.0)
        .unwrap()
        .is_some());
}

#[test]
fn second_session_in_same_checkout_cannot_pull_firsts_addressed_item_or_impersonate() {
    use crate::bridge::scope::{bind_mcp_with, proc_info, BindResult, ProcInfo};

    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    let child_b = ChildGuard(
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap(),
    );
    let proc_a = proc_info(std::process::id()).expect("self proc_info");
    let proc_b = proc_info(child_b.0.id()).expect("child proc_info");

    let (_dir, keep, store) = test_store();
    let room = room_id("/repo/.git");
    store
        .upsert_session(
            &SessionRecord {
                session: "sess-a".into(),
                provider: Provider::Codex,
                room: room.clone(),
                worktree: "/repo".into(),
                agent_pid: Some(proc_a.pid),
                agent_started_at: Some(proc_a.started_at_us),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    store
        .upsert_session(
            &SessionRecord {
                session: "sess-b".into(),
                provider: Provider::Codex,
                room: room.clone(),
                worktree: "/repo".into(),
                agent_pid: Some(proc_b.pid),
                agent_started_at: Some(proc_b.started_at_us),
                last_seen: 100.0,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    enroll(&store, Provider::Claude, "sender", &room, 100.0);

    // Send a private addressed item strictly to sess-a.
    let mut req = make_req(
        &room,
        Provider::Claude,
        "sender",
        ItemKind::Ask,
        "Private question for sess-a only",
        "priv-a-1",
        101.0,
    );
    req.to = Some("sess-a".into());
    req.body = Some((BodyKind::Diff, "+secret_only_for_a".into()));
    let published = store.publish(req, Some(&keep)).unwrap();
    assert_eq!(published.recipients, 1);

    // sess-b binds ONLY as sess-b, never as sess-a.
    let chain_b = vec![ProcInfo {
        pid: proc_b.pid,
        ppid: 1,
        started_at_us: proc_b.started_at_us,
        comm: "codex".into(),
    }];
    match bind_mcp_with(&store, &chain_b, None, None, None, 102.0) {
        BindResult::Bound(caller) => assert_eq!(caller.origin.session, "sess-b"),
        _ => panic!("expected sess-b bound"),
    }

    // sess-b cannot see, pull, read body of, mid-turn receive, or ack sess-a's item.
    assert!(store
        .pull_list("sess-b", &room, None, None, 20, 102.0)
        .unwrap()
        .is_empty());
    assert!(store
        .pull_body("sess-b", &room, &published.item.id, 0, 102.0)
        .unwrap()
        .is_none());
    assert!(store.select_for_push("sess-b", 102.0).unwrap().is_empty());
    assert!(store
        .prepare_mid_turn_push("sess-b", "t1", 102.0)
        .unwrap()
        .is_none());
    assert_eq!(
        store
            .ack("sess-b", std::slice::from_ref(&published.item.id), 102.0)
            .unwrap(),
        0
    );

    // sess-a still has its item pending and readable.
    let a_items = store
        .pull_list("sess-a", &room, None, None, 20, 103.0)
        .unwrap();
    assert_eq!(a_items.len(), 1);
    assert_eq!(a_items[0].item.id, published.item.id);
    assert!(store
        .pull_body("sess-a", &room, &published.item.id, 0, 103.0)
        .unwrap()
        .is_some());
}

#[test]
fn pull_retry_before_ack_returns_same_item_and_ack_is_idempotent_with_zero_dup_inbox_rows() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s1", &room, 100.0);
    enroll(&store, Provider::Agy, "s2", &room, 100.0);

    let req = make_req(
        &room,
        Provider::Claude,
        "s1",
        ItemKind::Task,
        "Verify retry path",
        "retry-ev-1",
        101.0,
    );
    let first = store.publish(req.clone(), None).unwrap();
    let dup = store.publish(req, None).unwrap();
    assert!(!dup.created);
    assert_eq!(dup.item.id, first.item.id);

    // Retrying pull before ack returns the exact same item.
    let p1 = store.pull_list("s2", &room, None, None, 20, 102.0).unwrap();
    let p2 = store.pull_list("s2", &room, None, None, 20, 102.5).unwrap();
    assert_eq!(p1.len(), 1);
    assert_eq!(p2.len(), 1);
    assert_eq!(p1[0].item.id, first.item.id);
    assert_eq!(p2[0].item.id, first.item.id);
    assert_eq!(p2[0].deliveries[0].state, InboxState::Pulled);

    // Acking twice is idempotent and leaves exactly 1 inbox row (0 duplicates).
    assert_eq!(
        store
            .ack("s2", std::slice::from_ref(&first.item.id), 103.0)
            .unwrap(),
        1
    );
    assert_eq!(
        store
            .ack("s2", std::slice::from_ref(&first.item.id), 104.0)
            .unwrap(),
        1
    );
    let inbox_rows: i64 = store
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM bridge_inbox WHERE recipient = 's2' AND item_id = ?1",
                params![first.item.id],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(inbox_rows, 1, "zero duplicate inbox rows");
    let after_ack = store.pull_list("s2", &room, None, None, 20, 105.0).unwrap();
    assert_eq!(after_ack[0].deliveries[0].state, InboxState::Acked);
}

#[test]
fn resumed_codex_can_ack_and_reply_to_notes_sent_before_and_during_exit() {
    let (_dir, keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "sender", &room, 100.);
    enroll(&store, Provider::Codex, "receiver", &room, 100.);
    enroll(&store, Provider::Agy, "other", &room, 100.);
    let ask = |key, at| {
        let mut request = make_req(
            &room,
            Provider::Claude,
            "sender",
            ItemKind::Ask,
            "Question",
            key,
            at,
        );
        request.to = Some("receiver".into());
        request
    };
    let early = store.publish(ask("early", 101.), None).unwrap();
    crate::bridge::codex::host::end_session(&store, &keep, "receiver", 102.).unwrap();
    let after_exit = store.publish(ask("after-exit", 103.), None).unwrap();
    assert_eq!(early.recipients, 1);
    assert_eq!(after_exit.recipients, 0);
    assert!(
        !store
            .publish(ask("after-exit", 104.), None)
            .unwrap()
            .created
    );
    assert!(store
        .pull_item("other", &room, &after_exit.item.id, 0, 104.)
        .unwrap()
        .is_none());
    enroll(&store, Provider::Codex, "receiver", &room, 105.);
    let resumed = store
        .pull_list("receiver", &room, None, None, 20, 106.)
        .unwrap();
    assert_eq!(resumed.len(), 2);
    for note in resumed {
        assert_eq!(note.deliveries.len(), 1);
        assert_eq!(note.deliveries[0].state, InboxState::Pulled);
    }
    let ids = [early.item.id, after_exit.item.id];
    assert_eq!(store.ack("receiver", &ids, 107.).unwrap(), 2);
    let mut reply = make_req(
        &room,
        Provider::Codex,
        "receiver",
        ItemKind::Answer,
        "Reply",
        "reply-1",
        108.,
    );
    reply.to = Some("sender".into());
    reply.caused_by = Some(ids[1].clone());
    let answer = store.publish(reply.clone(), None).unwrap();
    let retry = store.publish(reply, None).unwrap();
    assert_eq!(answer.recipients, 1);
    assert_eq!(retry.item.id, answer.item.id);
    assert!(!retry.created);
    let received = store
        .pull_list("sender", &room, Some(after_exit.item.seq), None, 20, 109.)
        .unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].item.caused_by.as_deref(), Some(ids[1].as_str()));
}

#[test]
fn offsets_survive_reopen_and_failed_fanout_leaves_zero_partial_item_rows() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s1", &room, 100.0);
    enroll(&store, Provider::Codex, "s2", &room, 100.0);

    // Offsets persist across store close + reopen.
    store
        .set_offset("/tmp/rollout-2026.jsonl", 987_654, 12_345)
        .unwrap();
    let db_path = store.path().to_path_buf();
    drop(store);
    let reopened = BridgeStore::open(&db_path).unwrap();
    assert_eq!(
        reopened.get_offset("/tmp/rollout-2026.jsonl").unwrap(),
        Some((987_654, 12_345))
    );

    // Simulate a crash/abort right between inserting bridge_items/bridge_bodies
    // and inserting into bridge_inbox: the whole transaction must roll back.
    reopened
        .with_conn(|c| {
            c.execute_batch(
                "CREATE TRIGGER fail_fanout BEFORE INSERT ON bridge_inbox
                 BEGIN
                     SELECT RAISE(ABORT, 'simulated failure before fanout');
                 END;",
            )?;
            Ok(())
        })
        .unwrap();

    let mut req = make_req(
        &room,
        Provider::Claude,
        "s1",
        ItemKind::FileChanged,
        "Should roll back cleanly",
        "atomic-ev-1",
        101.0,
    );
    req.body = Some((BodyKind::Diff, "+line that must not persist".into()));
    let err = reopened.publish(req, None).unwrap_err();
    assert!(
        err.to_string().contains("simulated failure before fanout"),
        "{err}"
    );

    reopened
        .with_conn(|c| {
            c.execute_batch("DROP TRIGGER fail_fanout;")?;
            Ok(())
        })
        .unwrap();
    drop(reopened);

    let after = BridgeStore::open(&db_path).unwrap();
    let (items, bodies, inbox): (i64, i64, i64) = after
        .with_conn(|c| {
            Ok((
                c.query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))?,
                c.query_row("SELECT COUNT(*) FROM bridge_bodies", [], |r| r.get(0))?,
                c.query_row("SELECT COUNT(*) FROM bridge_inbox", [], |r| r.get(0))?,
            ))
        })
        .unwrap();
    assert_eq!((items, bodies, inbox), (0, 0, 0), "no half-committed state");
}

#[test]
fn reimported_bridge_block_is_recognized_and_rejected_across_three_hops() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s1", &room, 100.0);
    enroll(&store, Provider::Agy, "s2", &room, 100.0);

    let out = store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "s1",
                ItemKind::Blocker,
                "Parser fails on empty file",
                "echo-ev-1",
                101.0,
            ),
            None,
        )
        .unwrap();

    // The formatted injection is recognized by the contamination registry.
    let block = format_injection(std::slice::from_ref(&out.item)).unwrap();
    let hits = crate::import::contamination::detect(&block);
    assert_eq!(hits.len(), 1);
    assert_eq!(
        hits[0].reason,
        crate::import::contamination::ContaminationReason::BridgeItem
    );

    // Attempting to republish the injected block as a summary fails closed (echo rejected).
    let flat_block = block.replace('\n', " ");
    let mut echo_summary = make_req(
        &room,
        Provider::Agy,
        "s2",
        ItemKind::Decision,
        &flat_block,
        "echo-bad-1",
        102.0,
    );
    echo_summary.summary = block.lines().next().unwrap().to_string();
    assert!(
        store.publish(echo_summary, None).is_err(),
        "bridge header/emission in summary must be rejected"
    );

    // Quoted [[CSR:BRIDGE]] in ordinary text is NOT over-matched and can be published normally.
    let quoted = "Discussed `[[CSR:BRIDGE]]` sentinel naming in docs";
    assert!(
        crate::import::contamination::detect(quoted).is_empty(),
        "quoted sentinel must not be flagged as contamination"
    );
    let ok = store
        .publish(
            make_req(
                &room,
                Provider::Agy,
                "s2",
                ItemKind::Decision,
                quoted,
                "quoted-ok-1",
                103.0,
            ),
            None,
        )
        .unwrap();
    assert!(ok.created);
}

#[test]
fn all_secret_canary_classes_absent_from_db_wal_and_pull_in_summary_path_body_and_data() {
    let (_dir, _keep, store) = test_store();
    let room = room_id("/repo/.git");
    enroll(&store, Provider::Claude, "s1", &room, 100.0);
    enroll(&store, Provider::Agy, "s2", &room, 100.0);

    let ghp = format!("ghp_{}", "A1b2C3d4".repeat(5));
    let ant = format!("sk-ant-api03-{}", "Z9y8X7w6".repeat(5));
    let oai = format!("sk-proj-{}", "M1n2O3p4".repeat(5));
    let aws = format!("AKIA{}", "9K8L7M6N5P4Q3R2S");
    let phx = format!("phx_{}", "P".repeat(43));
    let xoxb = format!("xoxb-11111111111-22222222222-{}", "R".repeat(24));
    let xai = format!("xai-{}", "X7y8Z9a0".repeat(4));
    let hf = format!("hf_{}", "H1f2G3h4".repeat(4));
    let bearer_tok = format!("b_live_{}", "9876543210abcdef");
    let basic_tok = "dXNlcjpzdXBlcnNlY3JldA==";
    let token_tok = format!("tok_val_{}", "fedcba0987654321");
    let priv_secret = "TOP_PRIVATE_NOTE_CANARY_8844";
    let key_pem = format!(
        "-----BEGIN RSA PRIVATE KEY-----\n{}\n-----END RSA PRIVATE KEY-----",
        "MIIEowIBAAKCAQEA1234567890abcdef".repeat(2)
    );
    let data_secret = "CREDENTIAL_FIELD_CANARY_7733";

    let canaries: Vec<(&str, &str)> = vec![
        ("ghp", &ghp),
        ("sk-ant", &ant),
        ("sk-proj", &oai),
        ("aws", &aws),
        ("phx", &phx),
        ("xoxb", &xoxb),
        ("xai", &xai),
        ("hf", &hf),
        ("bearer", &bearer_tok),
        ("basic", basic_tok),
        ("token", &token_tok),
        ("private_tag", priv_secret),
        ("pem", "MIIEowIBAAKCAQEA1234567890abcdef"),
        ("data_cred", data_secret),
    ];

    let mut published_ids = Vec::new();
    for (idx, (label, secret)) in canaries.iter().enumerate() {
        let mut req = make_req(
            &room,
            Provider::Claude,
            "s1",
            ItemKind::FileChanged,
            &match *label {
                "bearer" => format!("Set Authorization: Bearer {secret} in client"),
                "basic" => format!("Set Authorization: Basic {secret} in client"),
                "token" => format!("Set Authorization: Token {secret} in client"),
                "private_tag" => format!("Note <private>{secret}</private> kept local"),
                "pem" => format!("Key header {ghp} replaced"),
                "data_cred" => format!("Updated client credentials using {xai}"),
                _ => format!("Touched config carrying {secret}"),
            },
            &format!("canary-{idx}"),
            101.0 + idx as f64,
        );
        req.data = json!({
            "path": format!("src/{label}/{ghp}/file.rs"),
            "api_key": data_secret,
            "header": format!("Authorization: Bearer {bearer_tok}"),
            "nested": { "token": secret, "raw": format!("Authorization: Basic {basic_tok}") }
        });
        let body_secret_line = match *label {
            "bearer" => format!("+Authorization: Bearer {secret}\n"),
            "basic" => format!("+Authorization: Basic {secret}\n"),
            "token" => format!("+Authorization: Token {secret}\n"),
            "private_tag" => format!("+<private>{secret}</private>\n"),
            "pem" => format!("+{key_pem}\n"),
            "data_cred" => format!("+API_SECRET={secret}\n"),
            _ => format!("+const V = \"{secret}\";\n"),
        };
        req.body = Some((
            BodyKind::Diff,
            format!(
                "+Authorization: Bearer {bearer_tok}\n\
                 +Authorization: Basic {basic_tok}\n\
                 +Authorization: Token {token_tok}\n\
                 +<private>{priv_secret}</private>\n\
                 +{key_pem}\n\
                 {body_secret_line}"
            ),
        ));
        let out = store.publish(req, None).unwrap();
        published_ids.push(out.item.id);
    }

    // 1. Scan raw SQLite DB and -wal file bytes: 0 canaries anywhere.
    for suffix in ["", "-wal"] {
        let mut p = store.path().as_os_str().to_os_string();
        p.push(suffix);
        if let Ok(bytes) = std::fs::read(PathBuf::from(p)) {
            let raw = String::from_utf8_lossy(&bytes);
            for (_, secret) in &canaries {
                assert!(!raw.contains(secret), "bridge storage exposed a canary");
            }
        }
    }

    // 2. Scan pull_list and pull_body outputs: 0 canaries anywhere.
    let pulled = store.pull_list("s2", &room, None, None, 50, 200.0).unwrap();
    assert_eq!(pulled.len(), canaries.len());
    let pulled_json =
        serde_json::to_string(&pulled.iter().map(|v| &v.item).collect::<Vec<&BridgeItem>>())
            .unwrap();
    for (_, secret) in &canaries {
        assert!(!pulled_json.contains(secret), "pull list exposed a canary");
    }
    for id in &published_ids {
        let page = store.pull_body("s2", &room, id, 0, 200.0).unwrap().unwrap();
        for (_, secret) in &canaries {
            assert!(!page.text.contains(secret), "pulled body exposed a canary");
        }
    }

    // 3. CSR_NO_SECRET_SCRUB=1 rejects every publish and writes 0 extra rows.
    {
        let _off = DisabledForTest::set(true);
        let res = store.publish(
            make_req(
                &room,
                Provider::Claude,
                "s1",
                ItemKind::Decision,
                "Benign summary while scrub is off",
                "scrub-off-1",
                201.0,
            ),
            None,
        );
        assert!(res.is_err());
    }
    let after = store.pull_list("s2", &room, None, None, 50, 202.0).unwrap();
    assert_eq!(after.len(), canaries.len());
}

#[test]
fn miss_path_checks_signal_file_only_without_opening_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    std::fs::create_dir_all(&keep).unwrap();
    // Plant an unreadable corrupt non-SQLite file at bridge.db: if the miss
    // path touched SQLite at all, opening would fail or panic.
    let db_path = default_path(&keep);
    std::fs::write(&db_path, b"NOT A VALID SQLITE DATABASE").unwrap();

    assert!(!has_addressed_signal(&keep, "host-session"));
    let mut opened = false;
    let res: Option<String> = with_addressed_signal(&keep, "host-session", || {
        opened = true;
        panic!("miss path must never open bridge.db when signal file is absent");
    })
    .unwrap();
    assert!(res.is_none());
    assert!(!opened, "SQLite open closure must not run on miss");

    // Once signal file exists, the closure runs.
    touch_addressed_signal(&keep, "host-session");
    assert!(has_addressed_signal(&keep, "host-session"));
    let hit: Option<&str> = with_addressed_signal(&keep, "host-session", || {
        opened = true;
        Ok(Some("dispatched"))
    })
    .unwrap();
    assert!(opened);
    assert_eq!(hit, Some("dispatched"));
    clear_addressed_signal(&keep, "host-session");
    assert!(!has_addressed_signal(&keep, "host-session"));
}

#[test]
fn answer_addressed_to_asker_delivers_despite_asker_in_chain() {
    let (_d, keep, store) = test_store();
    let room = room_id("/tmp/repo-f9");
    let now = 2_000_000.0;
    enroll(&store, Provider::Claude, "asker", &room, now);
    enroll(&store, Provider::Agy, "helper", &room, now);

    // 1. Asker sends an ask to helper (chain = ["asker"]).
    let ask = store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Claude,
                    session: "asker".into(),
                    worktree: "/tmp/repo-f9".into(),
                },
                kind: ItemKind::Ask,
                summary: "Please check finding 9".into(),
                data: json!({}),
                to: Some("helper".into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "f9-ask".into(),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
    assert_eq!(ask.recipients, 1);

    // 2. Helper answers back to asker with caused_by = ask.id (chain = ["helper", "asker"]).
    let ans = store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Agy,
                    session: "helper".into(),
                    worktree: "/tmp/repo-f9".into(),
                },
                kind: ItemKind::Answer,
                summary: "Fixed: answers now reach the asker".into(),
                data: json!({}),
                to: Some("asker".into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "f9-ans".into(),
                caused_by: Some(ask.item.id.clone()),
                observed_at: now + 1.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
    assert_eq!(ans.item.chain, vec!["helper", "asker"]);
    assert_eq!(
        ans.recipients, 1,
        "addressed answer must fan out to asker despite asker in chain"
    );

    // Mid-turn push, next-prompt push, and pull_list must all deliver the answer to asker.
    let (mid_block, mid_id) = store
        .prepare_mid_turn_push("asker", "t1", now + 2.0)
        .unwrap()
        .expect("mid-turn push must see addressed answer");
    assert_eq!(mid_id, ans.item.id);
    assert!(mid_block.contains("Fixed: answers now reach the asker"));

    let (prompt_block, prompt_ids) = store
        .prepare_push("asker", now + 2.0)
        .unwrap()
        .expect("prompt push must see addressed answer");
    assert_eq!(prompt_ids, vec![ans.item.id.clone()]);
    assert!(prompt_block.contains("Fixed: answers now reach the asker"));

    let pulled = store
        .pull_list("asker", &room, None, None, 20, now + 2.0)
        .unwrap();
    assert!(pulled.iter().any(|v| v.item.id == ans.item.id));

    // 3. Unaddressed broadcast inheriting asker in chain must STILL skip asker (0 echoes).
    let bcast = store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Agy,
                    session: "helper".into(),
                    worktree: "/tmp/repo-f9".into(),
                },
                kind: ItemKind::Decision,
                summary: "Broadcast referencing ask must not echo back to asker".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "f9-bcast".into(),
                caused_by: Some(ask.item.id),
                observed_at: now + 3.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
    assert_eq!(
        bcast.recipients, 0,
        "unaddressed broadcast must still skip sessions in its chain"
    );
}

#[test]
fn dead_pid_bound_session_is_reaped_from_peers_publish_and_status() {
    use crate::bridge::scope::{self, proc_info};

    struct ChildGuard(Option<std::process::Child>);
    impl ChildGuard {
        fn spawn() -> (Self, (u32, i64)) {
            let child = std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .expect("spawn sleep");
            let info = proc_info(child.id()).expect("child proc_info");
            (Self(Some(child)), (info.pid, info.started_at_us))
        }
        fn kill_and_wait(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            self.kill_and_wait();
        }
    }

    let (dir, keep, store) = test_store();
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    let room = room_id("/tmp/repo-f10/.git");
    let now = 900_000.0;
    let host_proc = proc_info(std::process::id()).expect("self proc_info");

    explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "host".into(),
            worktree: "/tmp/repo-f10".into(),
        },
        Some((host_proc.pid, host_proc.started_at_us)),
        now,
    )
    .unwrap();

    // 1. Enroll peer bound to a real child PID, seed a pending addressed item,
    //    then kill the child: has_other_active_peer reaps it and marks left_at.
    let (mut child1, agent1) = ChildGuard::spawn();
    explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "dead-peer-1".into(),
            worktree: "/tmp/repo-f10".into(),
        },
        Some(agent1),
        now,
    )
    .unwrap();

    assert!(store
        .has_other_active_peer(&room, "host", now + 1.0)
        .unwrap());
    let mut seed = make_req(
        &room,
        Provider::Claude,
        "host",
        ItemKind::Ask,
        "Pending ask before child exits",
        "f10-seed-1",
        now + 1.0,
    );
    seed.to = Some("dead-peer-1".into());
    let seeded = store.publish(seed, Some(&keep)).unwrap();
    assert_eq!(seeded.recipients, 1);
    assert!(has_addressed_signal(&keep, "dead-peer-1"));
    assert!(has_enrolled_marker(&keep, "dead-peer-1"));
    assert_eq!(store.summary_stats(now + 2.0).unwrap().0, 2);
    assert_eq!(store.summary_stats(now + 2.0).unwrap().2, 1);

    child1.kill_and_wait();

    assert!(
        !store
            .has_other_active_peer(&room, "host", now + 5.0)
            .unwrap(),
        "killed child peer must not count as active"
    );
    let reaped1 = store.session_by_id("dead-peer-1").unwrap().unwrap();
    assert!(reaped1.left_at.is_some(), "dead peer must have left_at set");
    assert!(!has_addressed_signal(&keep, "dead-peer-1"));
    assert!(!has_enrolled_marker(&keep, "dead-peer-1"));

    // New publish gets 0 rows for the dead peer, and status counts it out (0 pending).
    let after = store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "host",
                ItemKind::FileChanged,
                "Edit after dead peer exited",
                "f10-after-1",
                now + 6.0,
            ),
            Some(&keep),
        )
        .unwrap();
    assert_eq!(after.recipients, 0);
    let (sessions, _items, pending) = store.summary_stats(now + 6.0).unwrap();
    assert_eq!(sessions, 1, "status must count only the live host");
    assert_eq!(pending, 0, "dead peer pending inbox rows must be cleared");
    let snap = store.room_snapshot(&room, None, 10, now + 6.0).unwrap();
    assert_eq!(snap.peers.len(), 1);
    assert_eq!(snap.peers[0].session, "host");

    // 2. Direct publish fan-out reaps a dead child on its own (0 inbox rows, left_at set).
    let (mut child2, agent2) = ChildGuard::spawn();
    explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Codex,
            session: "dead-peer-2".into(),
            worktree: "/tmp/repo-f10".into(),
        },
        Some(agent2),
        now + 7.0,
    )
    .unwrap();
    child2.kill_and_wait();

    let pub2 = store
        .publish(
            make_req(
                &room,
                Provider::Claude,
                "host",
                ItemKind::Decision,
                "Direct publish reaps dead child",
                "f10-direct-pub",
                now + 8.0,
            ),
            Some(&keep),
        )
        .unwrap();
    assert_eq!(pub2.recipients, 0);
    assert!(
        store
            .session_by_id("dead-peer-2")
            .unwrap()
            .unwrap()
            .left_at
            .is_some(),
        "publish fan-out must set left_at on dead peer"
    );

    // 3. Status (summary_stats) reaps both a dead child and a reused-PID start-time mismatch.
    let (mut child3, agent3) = ChildGuard::spawn();
    explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "dead-peer-3".into(),
            worktree: "/tmp/repo-f10".into(),
        },
        Some(agent3),
        now + 9.0,
    )
    .unwrap();
    explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "reused-pid-peer".into(),
            worktree: "/tmp/repo-f10".into(),
        },
        Some((host_proc.pid, host_proc.started_at_us - 1)),
        now + 9.0,
    )
    .unwrap();
    child3.kill_and_wait();

    let (sessions3, _, _) = store.summary_stats(now + 10.0).unwrap();
    assert_eq!(
        sessions3, 1,
        "status must exclude dead and mismatched-start-time peers"
    );
    assert!(store
        .session_by_id("dead-peer-3")
        .unwrap()
        .unwrap()
        .left_at
        .is_some());
    assert!(store
        .session_by_id("reused-pid-peer")
        .unwrap()
        .unwrap()
        .left_at
        .is_some());

    // 4. Daemon relay timer (codex::tail_once with no rollouts) also reaps dead peers.
    let (mut child4, agent4) = ChildGuard::spawn();
    explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "dead-peer-4".into(),
            worktree: "/tmp/repo-f10".into(),
        },
        Some(agent4),
        now + 11.0,
    )
    .unwrap();
    child4.kill_and_wait();

    let empty_codex = dir.path().join("empty-codex");
    std::fs::create_dir_all(&empty_codex).unwrap();
    assert_eq!(
        crate::bridge::codex::tail_once(&keep, &empty_codex, now + 12.0).unwrap(),
        0
    );
    assert!(
        store
            .session_by_id("dead-peer-4")
            .unwrap()
            .unwrap()
            .left_at
            .is_some(),
        "relay timer must reap dead PID-bound sessions even with no Codex rollouts"
    );
}

#[test]
fn dead_or_stale_context_state_items_never_relay_and_live_coalesces_to_latest() {
    let (_dir, _, store) = test_store();
    let room = room_id("/repo-ctx");
    let now = 1_800_000_000.;
    enroll(&store, Provider::Claude, "claude-viewer", &room, now);
    enroll(&store, Provider::Codex, "01a223b3-dead", &room, now);
    enroll(&store, Provider::Codex, "codex-live", &room, now);

    for (i, pct) in [87, 89, 92].iter().enumerate() {
        let mut req = make_req(
            &room,
            Provider::Codex,
            "01a223b3-dead",
            ItemKind::ContextState,
            &format!("Codex is at {pct}% of its window"),
            &format!("codex:ctx:amber:{pct}"),
            now + i as f64,
        );
        req.data = json!({ "sev": "amber", "pct": pct });
        store.publish(req, None).unwrap();
    }
    for (i, pct) in [80, 91].iter().enumerate() {
        let mut req = make_req(
            &room,
            Provider::Codex,
            "codex-live",
            ItemKind::ContextState,
            &format!("Codex is at {pct}% of its window"),
            &format!("codex:ctx:live:{pct}"),
            now + i as f64,
        );
        req.data = json!({ "sev": "amber", "pct": pct });
        store.publish(req, None).unwrap();
    }

    // Dead session leaves: its pending context_state rows must NOT relay.
    store.mark_session_left("01a223b3-dead", now + 5.0).unwrap();

    // Live session relays ONLY its newest context_state (91%), never stale 80%.
    let pushed = store.select_for_push("claude-viewer", now + 10.0).unwrap();
    assert_eq!(pushed.len(), 1, "expected one pushed entry");
    assert_eq!(pushed[0].origin.session, "codex-live");
    assert!(
        pushed[0].summary == "Codex is at 91% of its window",
        "expected the latest context summary"
    );

    // Once context_state ages past 10 minutes, it must not relay either.
    let stale_pushed = store.select_for_push("claude-viewer", now + 700.0).unwrap();
    assert!(stale_pushed.is_empty(), "stale entry was pushed");
}
