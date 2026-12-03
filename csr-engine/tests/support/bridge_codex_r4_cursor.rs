use super::*;
use std::os::unix::fs::MetadataExt;

#[test]
fn s4_review5_legacy_cursor_uses_header_cwd_with_bridge_marker() {
    assert_marked_header_cursor(true);
}

#[test]
fn s4_review6_fresh_cursor_uses_header_cwd_with_bridge_marker() {
    assert_marked_header_cursor(false);
}

fn assert_marked_header_cursor(legacy_cursor: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    let codex_home = tmp.path().join("codex-home");
    let sessions = codex_home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "peer".into(),
            worktree,
        },
        None,
        now,
    )
    .unwrap();

    let path = sessions.join("rollout-marked-header.jsonl");
    fs::write(
        &path,
        jsonl(&[json!({"type":"session_meta", "payload":{
            "id":"marked-header", "cwd":repo, "cli_version":"0.172.0",
            "instructions":"Instructions quote the room marker [[CSR:BRIDGE]]."
        }})]),
    )
    .unwrap();
    let meta = fs::metadata(&path).unwrap();
    if legacy_cursor {
        store
            .set_offset(path.to_str().unwrap(), meta.ino(), meta.len())
            .unwrap();
    } else {
        assert_eq!(store.get_offset(path.to_str().unwrap()).unwrap(), None);
        assert_eq!(tail_once(&keep, &codex_home, now).unwrap(), 0);
        assert_eq!(
            store.session_by_id("marked-header").unwrap().unwrap().room,
            room
        );
        assert_eq!(
            store.get_offset(path.to_str().unwrap()).unwrap(),
            Some((meta.ino(), meta.len()))
        );
    }
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(jsonl(&[review3::update_plan(2, "Plan after marked header")]).as_bytes())
        .unwrap();

    assert_eq!(tail_once(&keep, &codex_home, now + 1.).unwrap(), 1);
    let conn = rusqlite::Connection::open(store.path()).unwrap();
    let captured_room: String = conn
        .query_row(
            "SELECT room FROM bridge_items WHERE origin_session = 'marked-header' AND kind = 'task'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(captured_room, room);
}

#[test]
fn s4_review7_codex_routes_turn_context_with_bridge_marker() {
    assert_marked_turn_context_routes_plan(false);
}

#[test]
fn s4_review7_codex_recovers_turn_context_with_bridge_marker() {
    assert_marked_turn_context_routes_plan(true);
}

fn assert_marked_turn_context_routes_plan(legacy_cursor: bool) {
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
    let mut worker = scope::proc_info(std::process::id()).unwrap();
    worker.comm = "codex".into();
    let launcher = ProcInfo {
        pid: u32::MAX,
        ppid: 0,
        started_at_us: 1,
        comm: "claude".into(),
    };
    for (session, room, worktree, agent) in [
        ("peer-a", &room_a, worktree_a.clone(), None),
        ("peer-b", &room_b, worktree_b, None),
        (
            "launcher",
            &room_a,
            worktree_a,
            Some((launcher.pid, launcher.started_at_us)),
        ),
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
    let sid = "marked-move";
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

    let path = sessions.join("rollout-marked-move.jsonl");
    fs::write(
        &path,
        jsonl(&[
            json!({"type":"session_meta", "payload":{"id":sid, "cwd":scratch}}),
            json!({"type":"turn_context", "payload":{
                "cwd":repo_b, "instructions":"Instructions quote [[CSR:BRIDGE]]."
            }}),
        ]),
    )
    .unwrap();
    if legacy_cursor {
        let meta = fs::metadata(&path).unwrap();
        store
            .set_offset(path.to_str().unwrap(), meta.ino(), meta.len())
            .unwrap();
    }
    let plan = "Plan after marked cwd move";
    OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(
            jsonl(&[
                review3::update_plan(1, "Injected plan [[CSR:BRIDGE]]"),
                review3::update_plan(2, plan),
            ])
            .as_bytes(),
        )
        .unwrap();
    tail_once(&keep, &codex_home, now + 1.).unwrap();

    let conn = rusqlite::Connection::open(store.path()).unwrap();
    let items = conn
        .prepare("SELECT room, kind, summary FROM bridge_items WHERE origin_session = ?1")
        .unwrap()
        .query_map([sid], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(items, [(room_b.clone(), "task".into(), plan.into())]);
    assert_eq!(store.session_by_id(sid).unwrap().unwrap().room, room_b);
}

#[test]
fn s4_review4_codex_tail_keeps_effective_cwd_across_passes() {
    assert_tail_after_move(false);
}

#[test]
fn s4_review4_codex_tail_recovers_effective_cwd_for_legacy_cursor() {
    assert_tail_after_move(true);
}

fn assert_tail_after_move(legacy_cursor: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let parent = tmp.path().join("parent");
    let scratch = tmp.path().join("scratch");
    let unnamed = tmp.path().join("unnamed");
    let neon = keep.join("neon/work/test");
    let codex_home = tmp.path().join("codex-home");
    let sessions = codex_home.join("sessions/2026/12/02");
    for dir in [&scratch, &unnamed, &sessions] {
        fs::create_dir_all(dir).unwrap();
    }
    init_git_repo(&parent);
    init_git_repo(&neon);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (parent_room, parent_worktree) = scope::resolve_room_in(&keep, &parent, deadline).unwrap();
    let (neon_room, neon_worktree) = scope::resolve_room_in(&keep, &neon, deadline).unwrap();
    let now = store::now_secs();
    let mut worker = scope::proc_info(std::process::id()).unwrap();
    worker.comm = "codex".into();
    let launcher = ProcInfo {
        pid: u32::MAX,
        ppid: 0,
        started_at_us: 1,
        comm: "claude".into(),
    };
    for (sid, room, worktree, agent) in [
        ("parent-peer", &parent_room, &parent_worktree, None),
        ("neon-peer", &neon_room, &neon_worktree, None),
        (
            "launcher",
            &parent_room,
            &parent_worktree,
            Some((launcher.pid, launcher.started_at_us)),
        ),
    ] {
        store::explicit_join(
            &store,
            room,
            &Origin {
                provider: Provider::Claude,
                session: sid.into(),
                worktree: worktree.clone(),
            },
            agent,
            now,
        )
        .unwrap();
    }

    let chain = [worker, launcher];
    let moves = [("neon-move", &neon), ("unnamed-move", &unnamed)];
    let rollout_path = |session: &str| sessions.join(format!("rollout-{session}.jsonl"));
    for (sid, dest) in moves {
        let input = codex_root_hook(&scratch, sid, "codex_exec");
        handle_hook_with_chain(&keep, "session-start", &input, &chain, &mut Vec::new(), now)
            .unwrap();
        assert_eq!(store.session_by_id(sid).unwrap().unwrap().room, parent_room);
        fs::write(
            rollout_path(sid),
            jsonl(&[
                json!({"type":"session_meta", "payload":{
                    "id":sid, "cwd":scratch, "cli_version":"0.172.0"
                }}),
                json!({"type":"turn_context", "payload":{"cwd":dest}}),
            ]),
        )
        .unwrap();
    }
    assert_eq!(tail_once(&keep, &codex_home, now + 1.).unwrap(), 0);
    assert!(store
        .has_other_active_peer(&parent_room, "neon-move", now)
        .unwrap());
    assert!(store
        .has_other_active_peer(&neon_room, "neon-move", now)
        .unwrap());

    for (sid, _) in moves {
        let path = rollout_path(sid);
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(
            store.get_offset(path.to_str().unwrap()).unwrap(),
            Some((meta.ino(), meta.len()))
        );
        if legacy_cursor {
            store
                .set_offset(path.to_str().unwrap(), meta.ino(), meta.len())
                .unwrap();
        }
        OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(jsonl(&[review3::update_plan(2, "After cwd move")]).as_bytes())
            .unwrap();
    }
    tail_once(&keep, &codex_home, now + 2.).unwrap();
    let conn = rusqlite::Connection::open(store.path()).unwrap();
    let rooms = conn
        .prepare("SELECT room FROM bridge_items WHERE origin_session IN ('neon-move', 'unnamed-move') ORDER BY seq")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(
        rooms.is_empty(),
        "moved sessions must publish in no room: {rooms:?}"
    );
}
