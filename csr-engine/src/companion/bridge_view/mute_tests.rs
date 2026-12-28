//! `u` on the Bridge page mutes the other session for an hour, and takes that back.
use super::*;
use crate::bridge::item::{Origin, Provider};

#[test]
fn a_second_press_takes_the_mute_back_and_does_not_make_it_ten_years() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("work");
    let mut git = std::process::Command::new("git");
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
        git.env_remove(key);
    }
    let made = git.args(["init", "-q"]).arg(&repo).status().unwrap();
    assert!(made.success());
    let keep = dir.path().join("keep");
    std::fs::create_dir_all(&keep).unwrap();
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) = scope::resolve_room(&repo, Instant::now() + ROOM_BUDGET * 20).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = 1_792_320_000.;
    for (provider, session) in [(Provider::Claude, "me"), (Provider::Codex, "other")] {
        let origin = Origin {
            provider,
            session: session.into(),
            worktree: worktree.clone(),
        };
        store::explicit_join(&store, &room, &origin, None, now - 5.).unwrap();
    }
    let muted_until = || {
        let snap = store.room_snapshot(&room, Some("me"), 0, now).unwrap();
        let other = snap.peers.iter().find(|p| p.session == "other").unwrap();
        other.muted_until.filter(|until| *until > now)
    };
    let press = || toggle_mute_peer(&keep, &repo, "me", now).unwrap();
    assert_eq!(press(), "Muted Codex for 1h.");
    assert_eq!(muted_until(), Some(now + DEFAULT_MUTE_SECS));
    assert_eq!(press(), "Unmuted Codex.");
    assert_eq!(muted_until(), None, "it said unmuted");
    assert_eq!(press(), "Muted Codex for 1h.");
}
