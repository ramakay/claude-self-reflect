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

#[test]
fn i1_presence_store_round_trips() {
    let (_dir, store) = store_in_room(&["a", "b", "h"], "room");
    let (live, quiet) = (Mode::Interactive, Mode::Headless);
    assert!(!store.briefed("a").unwrap());
    store.note_presence("a", live, true, 10.).unwrap();
    store.note_presence("b", live, true, 20.).unwrap();
    // A headless prompt never counts as the owner's window.
    store.note_presence("h", quiet, true, 30.).unwrap();
    assert_eq!(store.human_window("room").unwrap(), Some(("b".into(), 20.)));
    // A hook with no typed prompt keeps the old stamp.
    store.note_presence("b", live, false, 40.).unwrap();
    assert_eq!(store.human_window("room").unwrap(), Some(("b".into(), 20.)));
    store.mark_briefed("a", 50.).unwrap();
    assert!(store.briefed("a").unwrap());
    assert!(!store.briefed("b").unwrap());
    // A later presence note leaves the brief stamp alone.
    store.note_presence("a", live, false, 60.).unwrap();
    assert!(store.briefed("a").unwrap());
    assert_eq!(store.human_window("other").unwrap(), None);

    let rows = read_presence(store.path(), "room").unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].session, "a");
    assert_eq!(rows[0].briefed_at, Some(50.));
    assert_eq!(rows[2].mode, Mode::Headless);
}

#[test]
fn i1_read_presence_without_table_is_empty() {
    let (_dir, store) = store_in_room(&["a"], "room");
    store
        .with_conn(|c| Ok(c.execute_batch("DROP TABLE bridge_presence")?))
        .unwrap();
    assert!(read_presence(store.path(), "room").unwrap().is_empty());
    // A reader never creates the table it found missing.
    let tables = |s: &BridgeStore| -> i64 {
        s.with_conn(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'bridge_presence'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap()
    };
    assert_eq!(tables(&store), 0);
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

// ---- presence behavior the brief leans on ---------------------------------------------------

#[test]
fn a_session_that_left_the_room_is_not_the_owners_window() {
    let (_dir, store) = store_in_room(&["a", "b"], "room");
    store
        .note_presence("a", Mode::Interactive, true, 10.)
        .unwrap();
    store
        .note_presence("b", Mode::Interactive, true, 20.)
        .unwrap();
    assert_eq!(store.human_window("room").unwrap().unwrap().0, "b");
    store.mark_session_left("b", 30.).unwrap();
    assert_eq!(store.human_window("room").unwrap(), Some(("a".into(), 10.)));
}

#[test]
fn legacy_prompt_timestamps_locate_delivery_but_cannot_claim_the_seat() {
    let (_dir, store) = store_in_room(&["a", "b"], "room");
    store
        .note_verified_human("a", Mode::Interactive, true, 10.)
        .unwrap();
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO bridge_presence(session,mode,human_at) VALUES ('b','interactive',20.)",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(store.human_window("room").unwrap(), Some(("b".into(), 20.)));
    assert_eq!(
        store.verified_human_window("room").unwrap(),
        Some(("a".into(), 10.))
    );
    store
        .note_presence("b", Mode::Interactive, false, 30.)
        .unwrap();
    assert_eq!(store.human_window("room").unwrap(), Some(("b".into(), 20.)));
    assert_eq!(
        store.verified_human_window("room").unwrap(),
        Some(("a".into(), 10.))
    );
}

#[test]
fn a_later_note_changes_the_mode_and_a_headless_stamp_never_counts() {
    let (_dir, store) = store_in_room(&["a", "b"], "room");
    store
        .note_presence("a", Mode::Interactive, true, 10.)
        .unwrap();
    // The same session reads headless on a later hook: it stops being a candidate for the window.
    store.note_presence("a", Mode::Headless, true, 20.).unwrap();
    assert_eq!(store.human_window("room").unwrap(), None);
    let rows = read_presence(store.path(), "room").unwrap();
    assert_eq!(
        rows.iter().find(|p| p.session == "a").unwrap().mode,
        Mode::Headless
    );
    // An unknown mode word reads as headless: it never takes and never counts as the owner.
    assert_eq!(Mode::parse("interactive"), Mode::Interactive);
    assert_eq!(Mode::parse("tui"), Mode::Headless);
    assert_eq!(Mode::Interactive.as_str(), "interactive");
}

#[test]
fn presence_is_read_per_room_and_a_brief_stamp_survives_other_hooks() {
    let (_dir, store) = store_in_room(&["a"], "room");
    let other = Origin {
        provider: Provider::Codex,
        session: "z".into(),
        worktree: "/repo".into(),
    };
    explicit_join(&store, "elsewhere", &other, None, 100.).unwrap();
    store
        .note_presence("a", Mode::Interactive, true, 10.)
        .unwrap();
    store
        .note_presence("z", Mode::Interactive, true, 11.)
        .unwrap();
    store.mark_briefed("a", 20.).unwrap();
    for t in 0..5 {
        store
            .note_presence("a", Mode::Interactive, t % 2 == 0, 30. + f64::from(t))
            .unwrap();
    }
    assert!(
        store.briefed("a").unwrap(),
        "later hooks leave the brief stamp"
    );
    let rows = read_presence(store.path(), "room").unwrap();
    assert_eq!(
        rows.iter().map(|p| p.session.as_str()).collect::<Vec<_>>(),
        ["a"]
    );
    assert_eq!(rows[0].briefed_at, Some(20.));
    assert_eq!(
        store.human_window("elsewhere").unwrap(),
        Some(("z".into(), 11.))
    );
}

#[test]
fn hooks_from_many_threads_note_presence_without_losing_the_brief_stamp() {
    let (_dir, store) = store_in_room(&["a"], "room");
    store.mark_briefed("a", 5.).unwrap();
    let path = store.path().to_path_buf();
    std::thread::scope(|s| {
        for i in 0..8 {
            let path = &path;
            s.spawn(move || {
                let hook = BridgeStore::open(path).unwrap();
                for k in 0..10 {
                    hook.note_presence("a", Mode::Interactive, true, f64::from(i * 10 + k))
                        .unwrap();
                }
            });
        }
    });
    assert!(store.briefed("a").unwrap());
    assert_eq!(read_presence(&path, "room").unwrap().len(), 1);
}
