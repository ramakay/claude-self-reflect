use super::*;

#[test]
fn s4_review6_codex_buffered_prompt_stays_in_its_room() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    let scratch = tmp.path().join("scratch");
    let codex_home = tmp.path().join("codex-home");
    let sessions = codex_home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&scratch).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (room_a, worktree_a) = scope::resolve_room_in(&keep, &repo_a, deadline).unwrap();
    let (room_b, worktree_b) = scope::resolve_room_in(&keep, &repo_b, deadline).unwrap();
    assert_ne!(room_a, room_b);

    let now = store::now_secs();
    let sid = "prompt-move";
    let mut worker = scope::proc_info(std::process::id()).unwrap();
    worker.comm = "codex".into();
    let launcher = ProcInfo {
        pid: u32::MAX,
        ppid: 0,
        started_at_us: 1,
        comm: "claude".into(),
    };
    for (session, room, worktree, agent) in [
        (
            "launcher",
            &room_a,
            worktree_a,
            Some((launcher.pid, launcher.started_at_us)),
        ),
        ("subscriber", &room_b, worktree_b, None),
    ] {
        store::explicit_join(
            &store,
            room,
            &Origin {
                provider: Provider::Claude,
                session: session.into(),
                worktree,
            },
            agent,
            now,
        )
        .unwrap();
    }
    handle_hook_with_chain(
        &keep,
        "session-start",
        &codex_root_hook(&scratch, sid, "codex_exec"),
        &[worker, launcher],
        &mut Vec::new(),
        now,
    )
    .unwrap();
    assert_eq!(store.session_by_id(sid).unwrap().unwrap().room, room_a);
    store.subscribe("subscriber", sid, "turn", 0).unwrap();

    let prompt = "Review the scratch workspace notes.";
    let reply = "Room B work is complete.";
    fs::write(
        sessions.join("rollout-prompt-move.jsonl"),
        jsonl(&[
            json!({"type":"session_meta", "payload":{"id":sid, "cwd":scratch}}),
            json!({"type":"event_msg", "payload":{
                "type":"item_completed", "turn_id":"moving-turn",
                "item":{"type":"UserMessage", "content":prompt}
            }}),
            json!({"type":"turn_context", "payload":{"cwd":repo_b, "turn_id":"moving-turn"}}),
            json!({"type":"event_msg", "payload":{
                "type":"task_complete", "turn_id":"moving-turn", "last_agent_message":reply
            }}),
        ]),
    )
    .unwrap();
    tail_once(&keep, &codex_home, now + 1.).unwrap();
    assert_eq!(store.session_by_id(sid).unwrap().unwrap().room, room_b);
    let conn = rusqlite::Connection::open(store.path()).unwrap();
    let captured: String = conn
        .query_row(
            "SELECT prompt FROM bridge_turns WHERE room = ?1 AND session = ?2 AND key = 'moving-turn'",
            [room_a.as_str(), sid],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(captured, prompt);

    let turns = store
        .pull_list(
            "subscriber",
            &room_b,
            None,
            Some(&[ItemKind::Turn]),
            20,
            now + 2.,
        )
        .unwrap();
    let completed = turns
        .iter()
        .find(|entry| entry.item.data["phase"] == "complete")
        .expect("the room B subscriber receives the completed turn");
    let body = store
        .pull_body("subscriber", &room_b, &completed.item.id, 0, now + 2.)
        .unwrap()
        .unwrap();
    assert!(body.text.contains(reply));
    let summary_has_prompt = completed.item.summary.contains(prompt);
    let body_has_prompt = body.text.contains(prompt);
    assert_eq!(
        (summary_has_prompt, body_has_prompt),
        (false, false),
        "the summary and body in room B must omit room A's prompt"
    );
}
