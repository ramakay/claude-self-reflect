use super::*;

#[test]
fn s4_review4_removed_named_room_stops_hook_and_tail_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let folder = tmp.path().join("named");
    let scratch = tmp.path().join("scratch");
    let codex_home = tmp.path().join("codex");
    let sessions = codex_home.join("sessions/2026/12/02");
    for dir in [&folder, &scratch, &sessions] {
        fs::create_dir_all(dir).unwrap();
    }
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    scope::folder_rooms::add(&keep, &tmp.path().join("home"), &folder, deadline).unwrap();
    let (room, worktree) = scope::resolve_room_in(&keep, &folder, deadline).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let mut worker = scope::proc_info(std::process::id()).unwrap();
    worker.comm = "codex".into();
    let launcher = ProcInfo {
        pid: u32::MAX,
        ppid: 0,
        started_at_us: 1,
        comm: "claude".into(),
    };
    let worker_only = [worker.clone()];
    let inheritance_chain = [worker.clone(), launcher.clone()];
    let join = |sid: &str, agent| {
        store::explicit_join(
            &store,
            &room,
            &Origin {
                provider: Provider::Claude,
                session: sid.into(),
                worktree: worktree.clone(),
            },
            agent,
            now,
        )
        .unwrap();
    };
    join(
        "folder-launcher",
        Some((launcher.pid, launcher.started_at_us)),
    );
    join("folder-peer", None);

    let direct = codex_root_hook(&folder, "folder-direct", "codex_exec");
    let inherited = codex_root_hook(&scratch, "folder-inherited", "codex_exec");
    for (input, chain) in [
        (&direct, worker_only.as_slice()),
        (&inherited, inheritance_chain.as_slice()),
    ] {
        handle_hook_with_chain(&keep, "session-start", input, chain, &mut Vec::new(), now).unwrap();
        let row = store
            .session_by_id(input.session_id.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(row.room, room);
    }

    let rollout = |input: &CodexHookInput| {
        sessions.join(format!(
            "rollout-{}-test.jsonl",
            input.session_id.as_ref().unwrap()
        ))
    };
    for input in [&direct, &inherited] {
        fs::write(
            rollout(input),
            jsonl(&[
                json!({"type":"session_meta", "payload":{
                    "id":input.session_id, "cwd":input.cwd, "cli_version":"0.172.0"
                }}),
                review3::update_plan(1, "Before removal"),
            ]),
        )
        .unwrap();
    }
    tail_once(&keep, &codex_home, now + 1.).unwrap();
    let plan_count = || {
        count(
            &store,
            "SELECT COUNT(*) FROM bridge_items WHERE kind = 'task' AND origin_session IN ('folder-direct', 'folder-inherited')",
        )
    };
    assert_eq!(
        plan_count(),
        2,
        "both sessions can capture before room removal"
    );
    assert!(scope::folder_rooms::remove(&keep, &folder)
        .unwrap()
        .is_some());

    let refreshed = [&direct, &inherited].map(|input| {
        let sid = input.session_id.as_ref().unwrap();
        let before = store.session_by_id(sid).unwrap().unwrap().last_seen;
        handle_hook_with_chain(
            &keep,
            "session-start",
            input,
            &worker_only,
            &mut Vec::new(),
            now + 2.,
        )
        .unwrap();
        store.session_by_id(sid).unwrap().unwrap().last_seen != before
    });
    for input in [&direct, &inherited] {
        OpenOptions::new()
            .append(true)
            .open(rollout(input))
            .unwrap()
            .write_all(jsonl(&[review3::update_plan(2, "After removal")]).as_bytes())
            .unwrap();
    }
    tail_once(&keep, &codex_home, now + 3.).unwrap();
    assert_eq!((refreshed, plan_count()), ([false, false], 2));
}
