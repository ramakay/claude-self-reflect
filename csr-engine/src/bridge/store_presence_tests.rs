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
}
