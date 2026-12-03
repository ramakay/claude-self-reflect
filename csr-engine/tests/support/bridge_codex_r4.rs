use super::*;

#[test]
fn s4_review4_codex_hook_preserves_trailing_space_in_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    let spaced_repo = tmp.path().join("repo ");
    init_git_repo(&repo);
    init_git_repo(&spaced_repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (other_room, _) = scope::resolve_room_in(&keep, &repo, deadline).unwrap();
    let (room, worktree) = scope::resolve_room_in(&keep, &spaced_repo, deadline).unwrap();
    assert_ne!(room, other_room);

    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let sid = "codex-spaced-cwd";
    let input = codex_root_hook(&spaced_repo, sid, "codex_exec");
    handle_hook_with_chain(&keep, "session-start", &input, &[], &mut Vec::new(), now).unwrap();
    let row = store.session_by_id(sid).unwrap().unwrap();
    assert_eq!(row.room, room);
    assert_eq!(row.worktree, worktree);
}
