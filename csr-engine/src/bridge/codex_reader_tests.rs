use super::*;
use crate::bridge::store::BridgeStore;
use std::os::unix::fs::symlink;

/// Claim a feed its reader has just let go of.
fn claim_freed(home: &Path, periodic: bool) -> HeldFlock {
    claim(home, home, periodic)
        .unwrap()
        .expect("the feed stayed busy")
}

#[test]
fn a_copy_of_the_lock_in_a_starting_child_does_not_keep_the_feed_busy() {
    let root = tempfile::tempdir().unwrap();
    let owner = claim(root.path(), root.path(), false).unwrap().unwrap();
    let copy = owner.try_clone().unwrap();
    assert!(claim(root.path(), root.path(), false).unwrap().is_none());
    drop(owner);
    drop(claim_freed(root.path(), false));
    drop(copy);
}

#[test]
fn followers_skip_held_or_recent_feeds_and_recover() {
    let root = tempfile::tempdir().unwrap();
    let keep = root.path();
    let other = tempfile::tempdir().unwrap();
    let alias = keep.join("alias");
    symlink(keep, &alias).unwrap();
    let owner = claim(keep, keep, true).unwrap().unwrap();
    let agent_owner = claude_scan(keep, keep).unwrap().unwrap();
    assert!(claude_scan(keep, &alias).unwrap().is_none());
    drop(agent_owner);
    for _ in 0..22 {
        assert!(claim(keep, &alias, true).unwrap().is_none());
    }
    assert!(claim(keep, other.path(), true).unwrap().is_some());
    drop(owner);
    assert!(claim(keep, keep, true).unwrap().is_none());
    let manual = claim_freed(keep, false);
    manual.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    assert!(age(&manual).unwrap().unwrap() >= STALLED);
    assert!(claim(keep, keep, false).unwrap().is_none());
    drop(manual);
    let recovered = claim_freed(keep, true);
    recovered
        .set_modified(SystemTime::now() + Duration::from_secs(300))
        .unwrap();
    drop(recovered);
    claim_freed(keep, true);
}

#[test]
fn stale_tail_cannot_move_another_readers_cursor_back_or_undo_rotation() {
    let root = tempfile::tempdir().unwrap();
    let store = BridgeStore::open(&root.path().join("bridge.db")).unwrap();
    let key = "test-rollout";
    store
        .advance_rollout(key, None, 42, 80, Some("/one"))
        .unwrap();
    store.advance_rollout(key, None, 42, 35, None).unwrap();
    let initial = store.get_offset(key).unwrap();
    assert_eq!(initial, Some((42, 80)));
    store
        .advance_rollout(key, initial, 42, 90, Some("/two"))
        .unwrap();
    store
        .advance_rollout(key, initial, 42, 85, Some("/old"))
        .unwrap();
    let current = store.rollout_cursor(key).unwrap().unwrap();
    assert_eq!((current.offset, current.cwd.as_deref()), (90, Some("/two")));
    store
        .advance_rollout(key, Some((42, 90)), 43, 1, None)
        .unwrap();
    store
        .advance_rollout(key, Some((42, 90)), 42, 100, None)
        .unwrap();
    assert_eq!(store.get_offset(key).unwrap(), Some((43, 1)));
    store
        .advance_rollout(key, Some((43, 1)), 43, 0, None)
        .unwrap();
    assert_eq!(store.get_offset(key).unwrap(), Some((43, 0)));
}

#[test]
fn reader_never_writes_through_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let key = blake3::hash(root.canonicalize().unwrap().as_os_str().as_encoded_bytes()).to_hex();
    let target = root.join("protected");
    std::fs::write(&target, "private").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    symlink(
        &target,
        root.join(format!("codex-reader-{}.lock", &key[..32])),
    )
    .unwrap();
    assert!(claim(root, root, true).is_err());
    assert_eq!(std::fs::read_to_string(target).unwrap(), "private");
}

#[test]
fn retry_storage_failures_but_skip_invalid_events() {
    assert!(!published(Err(sanitize::SanitizeError::UnredactableSecret.into())).unwrap());
    assert!(published(Err(anyhow::anyhow!("storage failure"))).is_err());
    let e =
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY), None);
    assert!(published(Err(anyhow::Error::new(e).context("write"))).is_err());
    for code in [
        rusqlite::ffi::SQLITE_TOOBIG,
        rusqlite::ffi::SQLITE_CONSTRAINT,
    ] {
        let e = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
        assert!(!published(Err(e.into())).unwrap());
    }
}

#[test]
fn same_offset_after_rotation_preserves_changed_plan_and_patch_once_each() {
    use crate::bridge::item::{BodyKind, ItemKind, Provider, Trust};
    use serde_json::json;
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path();
    super::super::scope::set_enabled(keep, true, "test", &[Provider::Codex]).unwrap();
    let db = BridgeStore::open(&super::super::store::default_path(keep)).unwrap();
    let origin = Origin {
        provider: Provider::Codex,
        session: "rotating".into(),
        worktree: keep.to_string_lossy().into_owned(),
    };
    let now = super::super::store::now_secs();
    let room = "r_123456abcdef";
    super::super::store::explicit_join(&db, room, &origin, None, now).unwrap();
    for kind in [ItemKind::FileChanged, ItemKind::Task] {
        let send = |value: &str| {
            let patch = kind == ItemKind::FileChanged;
            let req = PublishRequest {
                room: room.into(),
                origin: origin.clone(),
                kind,
                summary: if patch { "Edited src/file.rs" } else { value }.to_string(),
                data: json!({}),
                to: None,
                body: patch.then(|| (BodyKind::Diff, format!("+{value}"))),
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: "same-offset".into(),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            };
            publish_at_offset(&db, keep, req).unwrap()
        };
        assert!(send("initial"));
        assert!(!send("initial"));
        assert!(send("rotated"));
        assert!(!send("rotated"));
        assert!(!send("initial"));
        assert!(send("regrown"));
        assert!(!send("regrown"));
    }
}
