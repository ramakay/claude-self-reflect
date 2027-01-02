//! `bridge_presence` store tests. Owner: worker T (design Appendix B, T10). E's I1 smoke test
//! proves the store round-trips; T adds the rest.
use super::super::{default_path, explicit_join, BridgeStore};
use super::*;
use crate::bridge::item::{Origin, Provider};

fn store_in_room(sessions: &[&str], room: &str) -> (tempfile::TempDir, BridgeStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&default_path(&dir.path().join("keep"))).unwrap();
    for s in sessions {
        let origin = Origin {
            provider: Provider::Claude,
            session: (*s).into(),
            worktree: "/repo".into(),
        };
        explicit_join(&store, room, &origin, None, 100.).unwrap();
    }
    (dir, store)
}

// ---- T10: an old-schema database, a reader in a read transaction, 50 concurrent opens -------

#[test]
fn fifty_concurrent_opens_make_the_table_once_beside_an_open_reader() {
    let (dir, store) = store_in_room(&["a"], "room");
    let path = store.path().to_path_buf();
    store
        .note_presence("a", Mode::Interactive, true, 10.)
        .unwrap();
    // The old schema: a database an older binary made, with no bridge_presence.
    store
        .with_conn(|c| Ok(c.execute_batch("DROP TABLE bridge_presence")?))
        .unwrap();
    drop(store);
    // A reader that sits inside a read transaction while the opens run.
    let reader = rusqlite::Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    let before: i64 = reader
        .query_row("SELECT COUNT(*) FROM bridge_sessions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(before, 1, "control: the reader sees the seeded session");

    // A long busy wait: on a crowded host fifty opens can queue past the normal half second, and
    // this test is about the table being made once, not about how long an open may wait.
    let wait = std::time::Duration::from_secs(20);
    let open = || BridgeStore::open_with_busy(&path, wait).map(|opened| opened.briefed("a"));
    let results: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..50).map(|_| s.spawn(open)).collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for r in &results {
        assert!(r.as_ref().is_ok_and(|b| b.is_ok()), "{r:?}");
    }
    // The reader's next query still works inside its transaction.
    let after: i64 = reader
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    assert!(after >= 0);
    reader.execute_batch("COMMIT").unwrap();
    // Made once, and the file is sound.
    let check = rusqlite::Connection::open(&path).unwrap();
    let made: i64 = check
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'bridge_presence'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(made, 1);
    let ok: String = check
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ok, "ok");
    drop(dir);
}
