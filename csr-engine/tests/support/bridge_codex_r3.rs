use super::*;

pub(super) fn update_plan(ordinal: u64, step: &str) -> Value {
    json!({
        "ordinal": ordinal,
        "type": "response_item",
        "payload": {
            "type": "function_call",
            "name": "update_plan",
            "arguments": json!({"plan": [{"step": step, "status": "in_progress"}]}).to_string()
        }
    })
}

#[test]
fn s4_review3_codex_tailer_skips_unresolved_cwd_neon_work_and_pidless_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let outside = tmp.path().join("outside");
    let neon_work = keep.join("neon/work/task-1");
    let codex_home = tmp.path().join("codex-home");
    let sessions = codex_home.join("sessions/2026/12/02");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&neon_work).unwrap();
    fs::create_dir_all(&sessions).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&neon_work);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();

    let (room_a, worktree_a) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let me = scope::proc_info(std::process::id()).unwrap();

    // Live peer in room_a so brief delivery and peer-gated items fire if room_a resolves.
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Claude,
            session: "claude-peer".into(),
            worktree: worktree_a.clone(),
        },
        Some((me.pid, me.started_at_us)),
        now,
    )
    .unwrap();

    // Case A: Enrolled in repo_a with live PID, rollout switches turn_context.cwd to unnamed `outside`.
    let sid_unnamed = "codex-turn-unnamed";
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Codex,
            session: sid_unnamed.into(),
            worktree: worktree_a.clone(),
        },
        Some((me.pid, me.started_at_us)),
        now + 0.5,
    )
    .unwrap();
    fs::write(
        sessions.join("rollout-2026-12-02T17-30-00-unnamed.jsonl"),
        jsonl(&[
            json!({"ordinal": 0, "type": "session_meta", "payload": {
                "id": sid_unnamed, "originator": "codex_exec",
                "cwd": repo_a.to_string_lossy(), "cli_version": "0.172.0"
            }}),
            json!({"ordinal": 1, "type": "turn_context", "payload": {
                "cwd": outside.to_string_lossy(), "turn_id": "t-unnamed"
            }}),
            update_plan(2, "Activity in unnamed folder must not leak into room_a"),
        ]),
    )
    .unwrap();

    // Case B: Enrolled in repo_a with live PID, rollout switches turn_context.cwd into `neon/work/task-1`.
    let sid_neon = "codex-turn-neon";
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Codex,
            session: sid_neon.into(),
            worktree: worktree_a.clone(),
        },
        Some((me.pid, me.started_at_us)),
        now + 0.5,
    )
    .unwrap();
    fs::write(neon_work.join("b.rs"), "fn b() {}\n").unwrap();
    fs::write(
        sessions.join("rollout-2026-12-02T17-30-01-neon.jsonl"),
        jsonl(&[
            json!({"ordinal": 0, "type": "session_meta", "payload": {
                "id": sid_neon, "originator": "codex_exec",
                "cwd": repo_a.to_string_lossy(), "cli_version": "0.172.0"
            }}),
            json!({"ordinal": 1, "type": "turn_context", "payload": {
                "cwd": neon_work.to_string_lossy(), "turn_id": "t-neon"
            }}),
            update_plan(2, "Activity in neon/work must not leak into room_a"),
        ]),
    )
    .unwrap();

    // Case C: PID-less row enrolled in repo_a, rollout & hook run from `outside`.
    let sid_pidless = "codex-pidless-cwd";
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Codex,
            session: sid_pidless.into(),
            worktree: worktree_a,
        },
        None,
        now + 0.5,
    )
    .unwrap();
    fs::write(
        sessions.join("rollout-2026-12-02T17-30-02-pidless.jsonl"),
        jsonl(&[
            json!({"ordinal": 0, "type": "session_meta", "payload": {
                "id": sid_pidless, "originator": "codex_exec",
                "cwd": outside.to_string_lossy(), "cli_version": "0.172.0"
            }}),
            update_plan(1, "PID-less row with changed cwd must not leak into room_a"),
        ]),
    )
    .unwrap();

    tail_once(&keep, &codex_home, now + 3.).unwrap();
    assert_eq!(
        count(
            &store,
            &format!("SELECT COUNT(*) FROM bridge_items WHERE origin_session = '{sid_unnamed}'"),
        ),
        0,
        "tailer must skip activity when turn_context.cwd moves to an unnamed folder"
    );
    assert_eq!(
        count(
            &store,
            &format!("SELECT COUNT(*) FROM bridge_items WHERE origin_session = '{sid_neon}'"),
        ),
        0,
        "tailer must skip activity when turn_context.cwd is in neon/work"
    );
    assert_eq!(
        count(
            &store,
            &format!("SELECT COUNT(*) FROM bridge_items WHERE origin_session = '{sid_pidless}'"),
        ),
        0,
        "tailer must not reuse room for PID-less row after cwd change"
    );

    let mut hook_in = codex_root_hook(&outside, sid_pidless, "codex_exec");
    hook_in.prompt = Some("check".into());
    hook_in.turn_id = Some("t-pidless".into());
    let mut hook_out = Vec::new();
    let wrote = handle_hook_with_chain(
        &keep,
        "prompt-submit",
        &hook_in,
        &[],
        &mut hook_out,
        now + 4.,
    )
    .unwrap();
    assert!(
        !wrote,
        "prompt-submit must not reuse room_a for PID-less row after cwd change"
    );
}

#[test]
fn s4_review3_codex_session_end_in_neon_work_cleans_row_and_lead() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let neon_work = keep.join("neon/work/task-1");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&neon_work).unwrap();
    init_git_repo(&repo_a);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();

    let (room_a, worktree_a) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let me = scope::proc_info(std::process::id()).unwrap();
    let sid = "codex-neon-end";
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Codex,
            session: sid.into(),
            worktree: worktree_a.clone(),
        },
        Some((me.pid, me.started_at_us)),
        now,
    )
    .unwrap();

    fs::create_dir_all(keep.join("bridge-leads")).unwrap();
    let lead_path = keep
        .join("bridge-leads")
        .join(blake3::hash(room_a.as_bytes()).to_hex().as_str());
    let lead_rec = json!({
        "lead": { "provider": "codex", "session": sid, "worktree": worktree_a },
        "info": null, "launchers": {}, "since": now, "ended": false,
        "closing_note": "", "handoff": "", "pending": false, "announced": true,
        "room": room_a, "available": {}, "checked_at": now,
        "duties": {}, "labels": {}, "previous": [], "observers": {},
        "automatic": false, "force_hold": false, "blocked_since": null,
        "recovering": {}, "mode": "headless"
    });
    fs::write(&lead_path, lead_rec.to_string()).unwrap();

    let end_in = codex_root_hook(&neon_work, sid, "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-end",
        &end_in,
        &[],
        &mut Vec::new(),
        now + 5.,
    )
    .unwrap();
    let row = store.session_by_id(sid).unwrap().unwrap();
    assert!(
        row.left_at.is_some(),
        "session-end in neon/work must still mark the enrolled row left"
    );
    let after_lead: Value = serde_json::from_str(&fs::read_to_string(&lead_path).unwrap()).unwrap();
    assert_eq!(
        after_lead["ended"], true,
        "session-end in neon/work must still mark lead ended"
    );
}
