use super::*;

#[test]
fn codex_helper_waits_for_an_enrolled_parent_then_publishes_without_loss() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let codex_home = tmp.path().join("codex-home");
    let sessions = codex_home.join("sessions/2026/11/29");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs().floor();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let join = |provider, session: &str, at| {
        store::explicit_join(
            &store,
            &room,
            &Origin {
                provider,
                session: session.into(),
                worktree: worktree.clone(),
            },
            None,
            at,
        )
        .unwrap();
    };
    join(Provider::Claude, "peer", now);

    let helper_path = sessions.join("rollout-2026-11-29T11-00-00-helper-w.jsonl");
    let rows = [
        helper_meta("helper-w", "late-parent", 1, "Pasteur", None, &repo),
        json!({"ordinal": 6, "type": "event_msg", "payload": {
            "type": "task_started", "turn_id": "w-turn", "started_at": now}}),
        file_change(7, "w-edit", &repo.join("src/w.rs"), now),
    ];
    fs::write(&helper_path, jsonl(&rows)).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 1.).unwrap(), 0);
    assert_eq!(
        count(&store, "SELECT COUNT(*) FROM bridge_agents"),
        0,
        "no parent, no row"
    );
    assert_eq!(
        store.get_offset(helper_path.to_str().unwrap()).unwrap(),
        None,
        "the offset waits for the parent"
    );

    // The parent enrolls: the helper's edit and row arrive on the next pass.
    join(Provider::Codex, "late-parent", now + 2.);
    assert_eq!(tail_once(&keep, &codex_home, now + 3.).unwrap(), 1);
    let kids = store.room_agents(Some(&room), now + 3.).unwrap();
    assert_eq!(kids.len(), 1, "{kids:#?}");
    assert_eq!(kids[0].finished_at, None);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM bridge_sessions"), 2);
}
