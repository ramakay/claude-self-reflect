use super::*;
use crate::bridge::item::room_id;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;

fn test_store() -> (tempfile::TempDir, PathBuf, BridgeStore) {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("keep");
    let db = default_path(&keep);
    let store = BridgeStore::open(&db).unwrap();
    (dir, keep, store)
}

fn enroll(store: &BridgeStore, provider: Provider, session: &str, room: &str, now: f64) {
    let origin = Origin {
        provider,
        session: session.into(),
        worktree: "/repo".into(),
    };
    explicit_join(store, room, &origin, None, now).unwrap();
}

#[path = "store_offline_delivery_tests.rs"]
mod offline_delivery_tests;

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
