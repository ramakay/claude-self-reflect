use super::*;

#[test]
fn main_rollout_turn_aborted_ends_the_open_turn_without_a_new_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let origin = Origin {
        provider: Provider::Codex,
        session: uuid::Uuid::new_v4().to_string(),
        worktree,
    };
    let now = store::now_secs().floor();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(&db, &room, &origin, None, now).unwrap();
    let codex_home = tmp.path().join("codex");
    let sessions = codex_home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-aborted.jsonl");
    let append = |record: Value| {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&rollout)
            .unwrap();
        writeln!(file, "{record}").unwrap();
    };
    append(
        json!({"type":"session_meta","payload":{"id":origin.session,"cwd":repo,"source":"cli"}}),
    );
    append(
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"interrupted","started_at":now}}),
    );
    tail_once_with_writer(&keep, &codex_home, now, |_, _, _| false).unwrap();
    assert_eq!(
        db.open_turn_key(&room, &origin.session).unwrap().as_deref(),
        Some("interrupted")
    );
    append(json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"interrupted"}}));
    tail_once_with_writer(&keep, &codex_home, now + 1., |_, _, _| false).unwrap();
    assert_eq!(db.open_turn_key(&room, &origin.session).unwrap(), None);
    let ended: Option<f64> = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT ended_at FROM bridge_turns WHERE session = ?1 AND key = 'interrupted'",
                [&origin.session],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(ended, Some(now + 1.));
}

#[test]
fn tail_restores_only_a_new_task_for_the_exact_reaped_writer() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room_in(&keep, &repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let origin = Origin {
        provider: Provider::Codex,
        session: uuid::Uuid::new_v4().to_string(),
        worktree,
    };
    let proc = scope::proc_info(std::process::id()).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    // Whole seconds: a time with a fraction can come back from the rollout's
    // JSON one step later, and a task as old as the leave then counts as newer.
    let now = store::now_secs().floor();
    store::explicit_join(
        &db,
        &room,
        &origin,
        Some((proc.pid, proc.started_at_us)),
        now - 2.,
    )
    .unwrap();
    host::end_session(&db, &keep, &origin.session, now - 1.).unwrap();

    let codex_home = tmp.path().join("codex");
    let sessions = codex_home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let rollout = sessions.join("rollout-root.jsonl");
    let copy = sessions.join("rollout-copy.jsonl");
    let state = rusqlite::Connection::open(codex_home.join("state_5.sqlite")).unwrap();
    state
        .execute_batch(
            "CREATE TABLE threads (id TEXT, cwd TEXT, rollout_path TEXT, archived INTEGER)",
        )
        .unwrap();
    state
        .execute(
            "INSERT INTO threads VALUES (?1, ?2, ?3, 0)",
            rusqlite::params![origin.session, repo.to_str(), rollout.to_str()],
        )
        .unwrap();

    let append = |path: &Path, record: Value| {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{record}").unwrap();
    };
    let header = json!({
        "type": "session_meta",
        "payload": {"id": origin.session, "cwd": repo, "source": "cli"}
    });
    let task = |key: &str, at: f64| {
        json!({"type": "event_msg", "payload": {
            "type": "task_started", "turn_id": key, "started_at": at
        }})
    };
    let row = || db.session_by_id(&origin.session).unwrap().unwrap();
    let open_turn = || db.open_turn_key(&room, &origin.session).unwrap();
    let writer = |target: &store::SessionRecord, home: &Path, _: Instant| {
        assert_eq!(home, codex_home);
        assert_eq!(target.session, origin.session);
        assert_eq!(target.agent_pid, Some(proc.pid));
        assert_eq!(target.agent_started_at, Some(proc.started_at_us));
        true
    };

    append(&rollout, header.clone());
    append(&rollout, task("stale", now - 1.));
    append(&rollout, task("future", now + 3.));
    append(
        &rollout,
        json!({"type": "event_msg", "payload": {
            "type": "task_started", "turn_id": "missing-time"
        }}),
    );
    append(&copy, header);
    append(&copy, task("copied", now));
    tail_once_with_writer(&keep, &codex_home, now + 1., |_, _, _| {
        panic!("unverified task consulted the writer")
    })
    .unwrap();
    assert_eq!(row().left_at, Some(now - 1.));
    assert_eq!(open_turn(), None);

    append(&rollout, task("no-writer", now + 2.));
    tail_once_with_writer(&keep, &codex_home, now + 2., |_, _, _| false).unwrap();
    assert_eq!(row().left_at, Some(now - 1.));
    assert_eq!(open_turn(), None);

    append(&rollout, task("valid", now + 3.));
    tail_once_with_writer(&keep, &codex_home, now + 3., writer).unwrap();
    assert_eq!(row().left_at, None);
    assert_eq!(open_turn().as_deref(), Some("valid"));

    host::end_session(&db, &keep, &origin.session, now + 4.).unwrap();
    append(&rollout, task("leave-race", now + 5.));
    tail_once_with_writer(&keep, &codex_home, now + 5., |_, _, _| {
        db.mark_session_left(&origin.session, now + 5.).unwrap();
        true
    })
    .unwrap();
    assert_eq!(row().left_at, Some(now + 5.));
    assert_eq!(open_turn().as_deref(), Some("valid"));
    append(&rollout, task("after-leave", now + 6.));
    tail_once_with_writer(&keep, &codex_home, now + 6., |_, _, _| {
        panic!("explicit leave consulted the writer")
    })
    .unwrap();
    assert_eq!(row().left_at, Some(now + 5.));
    assert_eq!(open_turn().as_deref(), Some("valid"));
}
