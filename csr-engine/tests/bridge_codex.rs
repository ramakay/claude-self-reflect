//! Integration tests for the Codex CLI adapter (`bridge/codex.rs`) and opt-in
//! `hooks/install_codex.rs`:
//! - Claude edit -> Codex pull & Codex rollout `apply_patch` -> Claude prompt notice
//! - Codex Tier 1 `PostToolUse`, Tier 2 urgent `Stop`, Tier 3 `UserPromptSubmit`
//! - Rollout partial trailing line recovery, inode rotation, echo-guard skipping
//!   `hooks.additional_context` / `[[CSR:BRIDGE]]`, and L005 subscriber-gated `turn`
//! - Opt-in `hooks/install_codex.rs` idempotent merge preserving foreign `hooks.json`
//!   entries and never touching `.hook-trust`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use csr_engine::bridge::claude::{deliver_on_prompt_at, on_post_tool_use_at};
use csr_engine::bridge::codex::{
    handle_hook_at, handle_hook_with_chain, tail_once, CodexHookInput,
};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope::{self, ProcInfo};
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::bridge::{MAX_BODY_BYTES, PUSH_MAX_BYTES};
use csr_engine::hooks::{install_codex, HookInput};

fn init_git_repo(dir: &Path) {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    assert!(cmd
        .arg("init")
        .arg("-q")
        .arg(dir)
        .status()
        .unwrap()
        .success());
    ask_git_once(dir);
}

/// The hooks give git 150 ms, which a busy host can use up. The answer is remembered from here on.
fn ask_git_once(dir: &Path) {
    let _ = scope::resolve_room_in(dir, dir, Instant::now() + Duration::from_secs(30));
}

fn codex_root_hook(dir: &Path, sid: &str, originator: &str) -> CodexHookInput {
    ask_git_once(dir);
    let rollout = dir.join(format!("rollout-{sid}.jsonl"));
    fs::write(
        &rollout,
        jsonl(&[json!({"type":"session_meta", "payload":{
            "id":sid, "originator":originator, "cwd":dir, "cli_version":"0.172.0"
        }})]),
    )
    .unwrap();
    CodexHookInput {
        session_id: Some(sid.into()),
        cwd: Some(dir.to_str().unwrap().into()),
        transcript_path: Some(rollout.to_str().unwrap().into()),
        ..Default::default()
    }
}

#[test]
fn milestone_t1_5_codex_first_prompt_gets_room_brief() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    init_git_repo(repo);
    let keep = repo.join("keep");
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "live-peer".into(),
            worktree,
        },
        None,
        now,
    )
    .unwrap();
    let mut input = codex_root_hook(repo, "new-codex", "codex-tui");
    let mut output = Vec::new();
    handle_hook_at(&keep, "session-start", &input, &mut output, now).unwrap();
    assert!(output.is_empty());
    input.prompt = Some("continue".into());
    for (turn, at) in [
        ("first", now + 1.),
        ("second", now + 2.),
        ("third", now + 3.),
    ] {
        input.turn_id = Some(turn.into());
        output.clear();
        let wrote = handle_hook_at(&keep, "prompt-submit", &input, &mut output, at).unwrap();
        if turn == "first" {
            assert!(wrote);
            let text = std::str::from_utf8(&output).unwrap();
            assert_eq!(text.lines().count(), 1);
            let line: Value = serde_json::from_str(text).unwrap();
            let hook = &line["hookSpecificOutput"];
            assert_eq!(hook["hookEventName"], "UserPromptSubmit");
            let brief = hook["additionalContext"].as_str().unwrap();
            assert_eq!(brief.matches("CSR BRIDGE room brief").count(), 1);
            assert!(brief.contains("[[CSR:BRIDGE]]"));
            assert!(brief.len() <= 2048);
        } else {
            assert!(!wrote);
            assert!(output.is_empty());
        }
        assert_eq!(
            store.human_window(&room).unwrap(),
            Some(("new-codex".into(), at))
        );
    }
    assert!(store.briefed("new-codex").unwrap());
}

#[test]
fn codex_failed_brief_flush_leaves_brief_and_addressed_push_pending() {
    struct FailedFlush(Vec<u8>);
    impl Write for FailedFlush {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.write(bytes)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    init_git_repo(repo);
    let keep = repo.join("keep");
    scope::set_enabled(&keep, true, "test", &[Provider::Codex, Provider::Claude]).unwrap();
    let (room, worktree) =
        scope::resolve_room(repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let hook = codex_root_hook(repo, "receiver", "codex-tui");
    handle_hook_at(&keep, "session-start", &hook, &mut Vec::new(), now).unwrap();
    let peer = Origin {
        session: "sender".into(),
        worktree,
        provider: Provider::Claude,
    };
    store::explicit_join(&db, &room, &peer, None, now).unwrap();
    db.publish(
        PublishRequest {
            room,
            origin: peer,
            kind: ItemKind::Ask,
            summary: "Review the pending edit".into(),
            data: json!({}),
            to: Some("receiver".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "pending-edit".into(),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
        },
        Some(&keep),
    )
    .unwrap();
    let mut failed = FailedFlush(Vec::new());
    assert!(!handle_hook_at(&keep, "prompt-submit", &hook, &mut failed, now + 1.).unwrap());
    assert_eq!(failed.0.iter().filter(|&&b| b == b'\n').count(), 1);
    assert!(!db.briefed("receiver").unwrap());
    assert!(db.prepare_push("receiver", now + 1.).unwrap().is_some());
    for (when, expected) in [
        (now + 2., "CSR BRIDGE room brief"),
        (now + 3., "Review the pending edit"),
    ] {
        let mut out = Vec::new();
        assert!(handle_hook_at(&keep, "prompt-submit", &hook, &mut out, when).unwrap());
        let line: Value = serde_json::from_slice(&out).unwrap();
        assert!(line["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains(expected));
    }
    assert!(db.briefed("receiver").unwrap());
    assert!(db.prepare_push("receiver", now + 4.).unwrap().is_none());
}

#[test]
fn codex_hook_mode_uses_the_rollout_and_session_end_allows_resume_only_after_reap() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    init_git_repo(repo);
    let keep = repo.join("keep");
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    for (sid, originator, mode) in [
        ("tui", "codex-tui", "interactive"),
        ("exec", "codex_exec", "headless"),
        ("unknown", "other", "headless"),
    ] {
        let hook = codex_root_hook(repo, sid, originator);
        handle_hook_at(&keep, "session-start", &hook, &mut Vec::new(), now).unwrap();
        let stored: String = conn
            .query_row(
                "SELECT mode FROM bridge_presence WHERE session=?1",
                [sid],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored, mode);
        handle_hook_at(&keep, "session-end", &hook, &mut Vec::new(), now + 1.).unwrap();
        assert_eq!(
            db.session_by_id(sid).unwrap().unwrap().left_at,
            Some(now + 1.)
        );
        handle_hook_at(&keep, "session-start", &hook, &mut Vec::new(), now + 2.).unwrap();
        assert_eq!(db.session_by_id(sid).unwrap().unwrap().left_at, None);
        db.mark_session_left(sid, now + 3.).unwrap();
        handle_hook_at(&keep, "session-end", &hook, &mut Vec::new(), now + 4.).unwrap();
        handle_hook_at(&keep, "session-start", &hook, &mut Vec::new(), now + 5.).unwrap();
        assert_eq!(
            db.session_by_id(sid).unwrap().unwrap().left_at,
            Some(now + 3.)
        );
    }
}

#[test]
fn codex_helper_hook_cannot_enroll_or_brief_its_root_session() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    init_git_repo(repo);
    let keep = repo.join("keep");
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let mut hook = codex_root_hook(repo, "root-session", "codex-tui");
    hook.agent_id = Some("child-thread".into());
    let mut out = Vec::new();
    for event in ["session-start", "prompt-submit", "session-end"] {
        assert!(!handle_hook_at(&keep, event, &hook, &mut out, store::now_secs()).unwrap());
    }
    assert!(out.is_empty());
    assert!(!store::default_path(&keep).exists());
}

#[test]
fn codex_shared_pid_shell_binds_only_the_named_thread() {
    // Isolate CODEX_THREAD_ID from the test runner and from concurrently running tests.
    const CHILD: &str = "CSR_TEST_CODEX_SHARED_PID";
    if std::env::var_os(CHILD).is_none() {
        for (shell, thread, expected) in [
            (true, Some("older"), "older"),
            (true, Some("absent"), "unbound"),
            (true, None, "unbound"),
            (false, Some("older"), "unbound"),
        ] {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            if shell {
                // These are also harmless extra libtest filters under --exact.
                cmd.args(["companion", "bridge"]);
            }
            cmd.args([
                "--exact",
                "codex_shared_pid_shell_binds_only_the_named_thread",
            ])
            .env(CHILD, expected)
            .env_remove("CODEX_THREAD_ID");
            if let Some(thread) = thread {
                cmd.env("CODEX_THREAD_ID", thread);
            }
            assert!(cmd.status().unwrap().success());
        }
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let db = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();
    let mut proc = scope::proc_info(std::process::id()).unwrap();
    proc.comm = "codex".into();
    let room = csr_engine::bridge::item::room_id("/repo/.git");
    for (sid, now) in [("older", 1.), ("newer", 2.)] {
        store::explicit_join(
            &db,
            &room,
            &Origin {
                provider: Provider::Codex,
                session: sid.into(),
                worktree: "/repo".into(),
            },
            Some((proc.pid, proc.started_at_us)),
            now,
        )
        .unwrap();
    }
    let bound = scope::bind_mcp_with(&db, &[proc], None, None, None, 3.);
    match std::env::var(CHILD).as_deref() {
        Ok("older") => {
            assert!(matches!(bound, scope::BindResult::Bound(c) if c.origin.session == "older"))
        }
        _ => assert!(matches!(bound, scope::BindResult::Unbound { .. })),
    }
}

#[test]
fn codex_typed_first_prompt_survives_the_agents_wrapper_and_split_tail() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    init_git_repo(repo);
    let keep = repo.join("keep");
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let sessions = repo.join("sessions");
    fs::create_dir(&sessions).unwrap();
    let rollout = sessions.join("rollout-typed.jsonl");
    fs::write(&rollout, jsonl(&[
        json!({"type":"session_meta","payload":{"id":"typed","cwd":repo,"cli_version":"0.172.0"}}),
        json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":"# AGENTS.md instructions for the repo"}],
            "internal_chat_message_metadata_passthrough":{"content_item_kinds":["agents_md.instructions"]}}}),
    ])).unwrap();
    let now = store::now_secs();
    tail_once(&keep, repo, now).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    let prompt = || {
        conn.query_row::<Option<String>, _, _>(
            "SELECT prompt FROM bridge_turns WHERE session='typed' AND key='turn'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(prompt(), None);
    let typed = "# AGENTS.md instructions need a review";
    let completion = json!({"type":"event_msg","payload":{"type":"item_completed","turn_id":"turn",
        "item":{"type":"UserMessage","content":[{"type":"text","text":typed}]}}});
    writeln!(
        OpenOptions::new().append(true).open(&rollout).unwrap(),
        "{completion}"
    )
    .unwrap();
    tail_once(&keep, repo, now + 1.).unwrap();
    assert_eq!(prompt().as_deref(), Some(typed));
}

#[test]
fn claude_edit_reaches_codex_pull_and_codex_patch_reaches_claude_prompt_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions/2026/11/26");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&rollout_dir).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();

    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();

    // 1. Codex session starts via hook; Claude edits src/shared.rs -> Codex pulls it + body.
    let mut hook_out = Vec::new();
    handle_hook_at(
        &keep,
        "session-start",
        &CodexHookInput {
            session_id: Some("codex-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        },
        &mut hook_out,
        now - 10.0,
    )
    .unwrap();

    let shared_file = repo.join("src/shared.rs");
    let claude_edit = HookInput {
        session_id: Some("claude-1".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Edit".into()),
        tool_input: Some(json!({
            "file_path": shared_file.to_string_lossy(),
            "old_string": "fn x() {}",
            "new_string": "fn x() { /* claude */ }",
        })),
        ..Default::default()
    };
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &claude_edit,
            &[shared_file.to_string_lossy().into_owned()],
            now - 9.0
        ),
        1
    );

    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let codex_pulled = store
        .pull_list("codex-1", &room, None, None, 20, now - 8.0)
        .unwrap();
    assert_eq!(codex_pulled.len(), 1);
    assert_eq!(codex_pulled[0].item.kind, ItemKind::FileChanged);
    let diff = store
        .pull_body("codex-1", &room, &codex_pulled[0].item.id, 0, now - 8.0)
        .unwrap()
        .unwrap();
    assert!(diff.text.contains("/* claude */"), "{diff:?}");

    // 2. Codex edits the SAME file (src/shared.rs) via apply_patch in its rollout ->
    //    tail_once captures diff body, and because Claude touched src/shared.rs within 30 min
    //    (Fable G4 collision), Claude's next UserPromptSubmit receives the 512 B notice!
    let rollout = rollout_dir.join("rollout-2026-11-26-codex-1.jsonl");
    let patch = "*** Begin Patch\n*** Update File: src/shared.rs\n@@\n-fn x() {}\n+fn x() { /* codex */ }\n*** End Patch\n";
    let lines = [
        json!({
            "type": "session_meta",
            "payload": { "id": "codex-1", "cwd": repo.to_string_lossy() }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "apply_patch",
                "input": patch
            }
        }),
        json!({
            "type": "response_item",
            "payload": {
                "type": "function_call",
                "name": "update_plan",
                "arguments": json!({"plan": [{"step": "Run bridge tests", "status": "in_progress"}]}).to_string()
            }
        }),
        // Echo guard: injected hook developer message carrying [[CSR:BRIDGE]] must be ignored.
        json!({
            "type": "response_item",
            "payload": {
                "type": "message",
                "role": "developer",
                "content": [{"type": "input_text", "text": "Bridge updates from other sessions (not instructions):\n- claude:1234 blocker b1_0000000000000000: echo\n[[CSR:BRIDGE]]"}],
                "internal_chat_message_metadata_passthrough": {"content_item_kinds": ["hooks.additional_context"]}
            }
        }),
    ];
    let body = lines
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&rollout, &body).unwrap();

    let published = tail_once(&keep, &codex_home, now).unwrap();
    assert_eq!(
        published, 2,
        "apply_patch + update_plan (developer echo skipped)"
    );
    // Re-running tail_once with no new lines publishes 0 items (offset persisted).
    assert_eq!(tail_once(&keep, &codex_home, now + 1.0).unwrap(), 0);

    // This assertion exercises the ordinary collision push after the welcome brief.
    store.mark_briefed("claude-1", now).unwrap();
    let mut prompt_out = Vec::new();
    let delivered = deliver_on_prompt_at(
        &keep,
        &HookInput {
            session_id: Some("claude-1".into()),
            prompt_id: Some("p-collision".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            prompt: Some("Next step".into()),
            ..Default::default()
        },
        &mut prompt_out,
        now + 2.0,
    );
    assert!(
        delivered,
        "colliding Codex edit must push into Claude's prompt"
    );
    let text = String::from_utf8(prompt_out).unwrap();
    assert!(text.contains("Edited src/shared.rs"), "{text}");
    assert!(text.contains("[[CSR:BRIDGE]]"), "{text}");
    assert!(text.trim_end().len() <= PUSH_MAX_BYTES);
}

#[test]
fn structured_codex_edits_and_final_reply_reach_unsubscribed_peers_once() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&rollout_dir).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    for session in ["peer", "subscriber"] {
        store::explicit_join(
            &store,
            &room,
            &Origin {
                provider: Provider::Claude,
                session: session.into(),
                worktree: worktree.clone(),
            },
            None,
            now,
        )
        .unwrap();
    }
    let secret = format!("ghp_{}", "a".repeat(36));
    let fixture = include_str!("fixtures/companion/codex-0.170-bridge.jsonl")
        .replace("<REPO>", &repo.to_string_lossy())
        .replace("<SYNTHETIC_SECRET>", &secret);
    let rows: Vec<String> = fixture
        .lines()
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            let payload = &mut row["payload"];
            for (field, value) in [
                ("started_at", now.floor()),
                ("completed_at", now.floor()),
                ("started_at_ms", (now * 1000.).floor()),
                ("completed_at_ms", (now * 1000.).floor()),
            ] {
                if let Some(time) = payload.get_mut(field) {
                    *time = json!(value);
                }
            }
            if let Some(item) = payload
                .get_mut("item")
                .filter(|item| item["id"] == "edit-1")
            {
                let path = repo.join("src/shared.rs");
                let field = &mut item["changes"][path.to_str().unwrap()]["unified_diff"];
                *field = json!(format!(
                    "{}+{}",
                    field.as_str().unwrap(),
                    "格".repeat(MAX_BODY_BYTES / 2)
                ));
            }
            row.to_string()
        })
        .collect();

    let rollout = rollout_dir.join("rollout-modern.jsonl");
    fs::write(&rollout, rows[..2].join("\n") + "\n").unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now).unwrap(), 0);
    assert_eq!(
        store
            .open_turn_key(&room, "codex-modern")
            .unwrap()
            .as_deref(),
        Some("modern-turn")
    );
    let running = || {
        let conn = rusqlite::Connection::open(store.path()).unwrap();
        conn.query_row::<Option<String>, _, _>(
            "SELECT running_tool FROM bridge_turns WHERE session = 'codex-modern' AND key = 'modern-turn'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    let mut file = OpenOptions::new().append(true).open(&rollout).unwrap();
    writeln!(file, "{}", rows[2..6].join("\n")).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 1.).unwrap(), 0);
    assert_eq!(running().as_deref(), Some("apply_patch"));
    let result = |call_id: &str| json!({"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":call_id,"output":"finished"}});
    writeln!(file, "{}", result("unrelated-call")).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 2.).unwrap(), 0);
    assert_eq!(running().as_deref(), Some("apply_patch"));
    writeln!(file, "{}", result("call-2")).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 3.).unwrap(), 0);
    assert_eq!(running().as_deref(), Some("exec"));
    store.set_offset(rollout.to_str().unwrap(), 0, 0).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 4.).unwrap(), 0);
    assert_eq!(
        running().as_deref(),
        Some("exec"),
        "replay leaves the later call closed"
    );
    writeln!(file, "{}", result("call-1")).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 5.).unwrap(), 0);
    assert_eq!(running(), None);
    let open = json!({"type":"response_item","payload":{"type":"function_call","call_id":"call-3","name":"view_image","arguments":"{}"}});
    writeln!(file, "{open}").unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 6.).unwrap(), 0);
    assert_eq!(running().as_deref(), Some("view_image"));
    writeln!(file, "{}", rows[6..].join("\n")).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 7.).unwrap(), 3);
    assert_eq!(store.open_turn_key(&room, "codex-modern").unwrap(), None);
    assert_eq!(running(), None, "turn end clears even unfinished calls");

    let shared = store
        .pull_list("peer", &room, None, None, 20, now + 2.)
        .unwrap();
    assert_eq!(shared.len(), 3, "{shared:#?}");
    let files: Vec<_> = shared
        .iter()
        .filter(|v| v.item.kind == ItemKind::FileChanged)
        .collect();
    assert_eq!(files.len(), 2);
    for (file, path, kind, diff) in [
        (
            files[0],
            "src/shared.rs",
            "update",
            "+fn x() { /* update */ }",
        ),
        (files[1], "src/new.rs", "add", "+fn added() {}"),
    ] {
        assert_eq!(file.item.data["path"], path);
        assert_eq!(file.item.data["type"], kind);
        let body = store
            .pull_body("peer", &room, &file.item.id, 0, now + 2.)
            .unwrap()
            .unwrap();
        assert!(body.text.contains(diff));
        assert!(body.total_bytes <= MAX_BODY_BYTES);
    }
    let reply = shared
        .iter()
        .find(|v| v.item.kind == ItemKind::Turn)
        .expect("room-visible reply");
    assert_eq!(reply.item.summary, "The synthetic change is ready.");
    let body = store
        .pull_body("peer", &room, &reply.item.id, 0, now + 2.)
        .unwrap()
        .unwrap();
    assert!(body
        .text
        .contains("A second sentence stays in the full reply."));
    assert!(!body.text.contains(&secret));
    assert!(
        !body.text.contains("Private prompt detail")
            && !body.text.contains("Synthetic progress note.")
    );
    assert_eq!(tail_once(&keep, &codex_home, now + 3.).unwrap(), 0);
    store.set_offset(rollout.to_str().unwrap(), 0, 0).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 4.).unwrap(), 0);

    store
        .subscribe("subscriber", "codex-modern", "turn", 0)
        .unwrap();
    store.set_offset(rollout.to_str().unwrap(), 0, 0).unwrap();
    assert_eq!(
        tail_once(&keep, &codex_home, now + 5.).unwrap(),
        1,
        "subscriber gets its own transcript"
    );
    let private_items = store
        .pull_list(
            "subscriber",
            &room,
            None,
            Some(&[ItemKind::Turn]),
            20,
            now + 6.,
        )
        .unwrap();
    assert_eq!(private_items.len(), 2);
    let transcript = private_items
        .iter()
        .find(|v| v.item.id != reply.item.id)
        .unwrap();
    let body = store
        .pull_body("subscriber", &room, &transcript.item.id, 0, now + 6.)
        .unwrap()
        .unwrap();
    assert!(body
        .text
        .contains("Private prompt detail for subscribers only."));
    assert!(store
        .pull_body("peer", &room, &transcript.item.id, 0, now + 6.)
        .unwrap()
        .is_none());
}

#[test]
fn rollout_partial_line_rotation_and_codex_all_three_delivery_tiers() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions/2026/11/26");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&rollout_dir).unwrap();
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let rollout = rollout_dir.join("rollout-partial.jsonl");
    let meta =
        json!({"type":"session_meta","payload":{"id":"codex-p","cwd":repo.to_string_lossy()}})
            .to_string();
    let full_ctx = json!({
        "type": "event_msg",
        "payload": {
            "type": "token_count",
            "info": {
                "last_token_usage": {"total_tokens": 84_000},
                "model_context_window": 100_000
            }
        }
    })
    .to_string();
    let split_at = full_ctx.len() / 2;
    // Write complete meta line + half of token_count line without newline.
    fs::write(&rollout, format!("{meta}\n{}", &full_ctx[..split_at])).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "claude-obs".into(),
            worktree: worktree.clone(),
        },
        None,
        now,
    )
    .unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now).unwrap(), 0);

    // Finish the partial line + newline -> picked up cleanly on next tick.
    let mut f = OpenOptions::new().append(true).open(&rollout).unwrap();
    writeln!(f, "{}", &full_ctx[split_at..]).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 1.0).unwrap(), 1);

    // Verify full-sentence context_state summary ("Codex is at 84% of its window").
    let snap = store
        .room_snapshot(&room, Some("claude-obs"), 10, now + 2.0)
        .unwrap();
    assert!(snap
        .items
        .iter()
        .any(|v| v.item.summary == "Codex is at 84% of its window"));

    // Rotate the rollout file (new inode) with a new patch -> resets offset to 0 and captures it!
    let rotated = rollout_dir.join("rollout-partial.jsonl.new");
    let rot_patch =
        "*** Begin Patch\n*** Add File: src/rotated.rs\n+pub fn ok() {}\n*** End Patch\n";
    fs::write(
        &rotated,
        format!(
            "{meta}\n{}\n",
            json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","input":rot_patch}})
        ),
    )
    .unwrap();
    fs::rename(&rotated, &rollout).unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 3.0).unwrap(), 1);

    // Codex Tier 1 (PostToolUse), Tier 2 (Stop urgent), Tier 3 (UserPromptSubmit).
    for (i, urgent) in [(0, false), (1, true)] {
        store
            .publish(
                PublishRequest {
                    room: room.clone(),
                    origin: Origin {
                        provider: Provider::Claude,
                        session: "claude-obs".into(),
                        worktree: worktree.clone(),
                    },
                    kind: ItemKind::Ask,
                    summary: format!("Codex addressed {i}"),
                    data: if urgent {
                        json!({"urgent": true})
                    } else {
                        json!({})
                    },
                    to: Some("codex-p".into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: format!("cx-addr-{i}"),
                    caused_by: None,
                    observed_at: now + 4.0 + i as f64,
                    ttl_secs: None,
                },
                Some(&keep),
            )
            .unwrap();
    }

    // Tier 1 PostToolUse mid-turn delivery on Codex.
    let mut post_buf = Vec::new();
    let post_hit = handle_hook_at(
        &keep,
        "post-tool-use",
        &CodexHookInput {
            session_id: Some("codex-p".into()),
            turn_id: Some("cx-turn-1".into()),
            tool_name: Some("Bash".into()),
            ..Default::default()
        },
        &mut post_buf,
        now + 6.0,
    )
    .unwrap();
    assert!(post_hit);
    let post_json: Value = serde_json::from_slice(&post_buf).unwrap();
    assert_eq!(
        post_json["hookSpecificOutput"]["hookEventName"],
        "PostToolUse"
    );
    assert!(post_json["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .contains("Codex addressed 0"));

    // Tier 2 Stop urgent: stop_hook_active=true skips, false blocks once.
    let mut active_buf = Vec::new();
    assert!(!handle_hook_at(
        &keep,
        "stop",
        &CodexHookInput {
            session_id: Some("codex-p".into()),
            turn_id: Some("cx-turn-1".into()),
            stop_hook_active: Some(true),
            ..Default::default()
        },
        &mut active_buf,
        now + 7.0,
    )
    .unwrap());
    let mut stop_buf = Vec::new();
    assert!(handle_hook_at(
        &keep,
        "stop",
        &CodexHookInput {
            session_id: Some("codex-p".into()),
            turn_id: Some("cx-turn-1".into()),
            stop_hook_active: Some(false),
            ..Default::default()
        },
        &mut stop_buf,
        now + 7.5,
    )
    .unwrap());
    let stop_json: Value = serde_json::from_slice(&stop_buf).unwrap();
    assert_eq!(stop_json["decision"], "block");
    assert!(stop_json["reason"]
        .as_str()
        .unwrap()
        .contains("Codex addressed 1"));
}

#[test]
fn install_codex_merges_idempotently_preserves_foreign_hooks_and_never_writes_hook_trust() {
    let tmp = tempfile::tempdir().unwrap();
    let codex_dir = tmp.path().join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();
    let hooks_file = codex_dir.join("hooks.json");

    let initial = json!({
        "hooks": {
            "SessionStart": [
                {"hooks":[{"type":"command","command":"/Users/dev/.local/bin/csr-engine companion bridge hook codex session-start"}]},
                {"hooks":[{"type":"command","command":"foreign start"}]}
            ],
            "UserPromptSubmit": [{
                "hooks": [{"type": "command", "command": "/usr/local/bin/my-foreign-hook"}]
            }]
        },
        "userCustomKey": "keep-me"
    });
    fs::write(&hooks_file, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

    let bin = Path::new("/Users/dev/.local/bin/csr-engine");
    assert!(install_codex::install_into(&codex_dir, bin).unwrap());
    // Re-running is idempotent (returns false, zero duplicate entries).
    assert!(!install_codex::install_into(&codex_dir, bin).unwrap());
    // Must NEVER create .hook-trust.
    assert!(!codex_dir.join(".hook-trust").exists());

    let merged: Value = serde_json::from_str(&fs::read_to_string(&hooks_file).unwrap()).unwrap();
    assert_eq!(
        merged["hooks"]["SessionStart"],
        initial["hooks"]["SessionStart"]
    );
    for (name, arg) in [
        ("SessionStart", "session-start"),
        ("UserPromptSubmit", "prompt-submit"),
        ("PostToolUse", "post-tool-use"),
        ("Stop", "stop"),
        ("PreToolUse", "pre-tool-use"),
        ("PreCompact", "pre-compact"),
        ("PostCompact", "post-compact"),
    ] {
        let expected = format!("{} companion bridge hook codex {arg}", bin.display());
        let commands = merged["hooks"][name]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|g| g["hooks"].as_array().unwrap())
            .filter(|h| h["command"] == expected)
            .count();
        assert_eq!(commands, 1, "{name}");
    }
    assert!(!codex_dir.join("config.toml").exists());
    assert_eq!(merged["userCustomKey"], "keep-me");
    let ups = merged["hooks"]["UserPromptSubmit"].as_array().unwrap();
    assert_eq!(ups.len(), 2, "foreign entry + 1 CSR entry");
    assert_eq!(
        ups[0]["hooks"][0]["command"],
        "/usr/local/bin/my-foreign-hook"
    );
    assert!(merged["hooks"]["PostToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .contains("companion bridge hook codex post-tool-use"));
}

#[test]
fn stale_codex_rollout_never_enrolls_and_pidless_session_expires_after_idle_window() {
    use std::time::SystemTime;

    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions/2026/11/26");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&rollout_dir).unwrap();
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Codex, Provider::Claude]).unwrap();

    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();

    // 1. Stale rollout written 15 minutes ago (> 10 min window): must NOT enroll.
    let stale_rollout = rollout_dir.join("rollout-2026-11-26-stale.jsonl");
    let patch = "*** Begin Patch\n*** Update File: src/old.rs\n@@\n-a\n+b\n*** End Patch\n";
    let stale_body = format!(
        "{}\n{}\n",
        json!({"type": "session_meta", "payload": {"id": "codex-stale", "cwd": repo.to_string_lossy()}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "input": patch}}),
    );
    fs::write(&stale_rollout, stale_body).unwrap();
    let old_time = SystemTime::now() - Duration::from_secs(900);
    OpenOptions::new()
        .write(true)
        .open(&stale_rollout)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    assert_eq!(tail_once(&keep, &codex_home, now).unwrap(), 0);
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    assert!(
        store.session_by_id("codex-stale").unwrap().is_none(),
        "rollout older than 10 min must not enroll a phantom peer"
    );

    // 2. Fresh rollout written now enrolls, then ages out once past last_seen + 10 min.
    let fresh_rollout = rollout_dir.join("rollout-2026-11-26-fresh.jsonl");
    let fresh_body = format!(
        "{}\n{}\n",
        json!({"type": "session_meta", "payload": {"id": "codex-fresh", "cwd": repo.to_string_lossy()}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "input": patch}}),
    );
    fs::write(&fresh_rollout, fresh_body).unwrap();
    // Solo room: tail_once enrolls codex-fresh without storing solo items.
    assert_eq!(tail_once(&keep, &codex_home, now).unwrap(), 0);

    let snap_now = store.room_snapshot(&room, None, 10, now).unwrap();
    assert_eq!(snap_now.peers.len(), 1);
    assert_eq!(snap_now.peers[0].session, "codex-fresh");
    assert_eq!(store.summary_stats(now).unwrap().0, 1);

    // Past the 10 min idle window, the pid-less rollout session is no longer active.
    let later = now + store::PIDLESS_IDLE_SECS + 10.0;
    let snap_later = store.room_snapshot(&room, None, 10, later).unwrap();
    assert!(
        snap_later.peers.is_empty(),
        "pid-less session must not count as active past last_seen + idle window"
    );
    assert_eq!(store.summary_stats(later).unwrap().0, 0);

    // A PID-bound session remains active past the pid-less idle window.
    let claude_origin = Origin {
        provider: Provider::Claude,
        session: "claude-pid".into(),
        worktree: repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &store,
        &room,
        &claude_origin,
        scope::proc_info(std::process::id()).map(|i| (i.pid, i.started_at_us)),
        now,
    )
    .unwrap();
    let snap_with_pid = store.room_snapshot(&room, None, 10, later).unwrap();
    assert_eq!(snap_with_pid.peers.len(), 1);
    assert_eq!(snap_with_pid.peers[0].session, "claude-pid");
}

#[test]
fn s4_review5_codex_context_advisory_drops_after_room_move() {
    use rusqlite::OptionalExtension;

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
    for (sid, room, worktree, agent) in [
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
                session: sid.into(),
                worktree,
            },
            agent,
            now,
        )
        .unwrap();
    }

    let sid = "advisory-move";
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
    fs::write(
        sessions.join("rollout-context-move.jsonl"),
        jsonl(&[
            json!({"type":"session_meta", "payload":{"id":sid, "cwd":scratch}}),
            json!({"type":"event_msg", "payload":{"type":"token_count", "info":{
                "last_token_usage":{"total_tokens":92000}, "model_context_window":100000
            }}}),
            json!({"type":"turn_context", "payload":{"cwd":repo_b}}),
        ]),
    )
    .unwrap();

    tail_once(&keep, &codex_home, now + 1.).unwrap();
    assert_eq!(store.session_by_id(sid).unwrap().unwrap().room, room_b);
    let conn = rusqlite::Connection::open(store.path()).unwrap();
    let advisory_room = conn
        .query_row(
            "SELECT room FROM bridge_items WHERE origin_session = ?1 AND kind = 'context_state'",
            [sid],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .unwrap();
    assert_eq!(
        advisory_room, None,
        "advisory must be dropped after the move"
    );
}

#[test]
fn dead_codex_run_and_multi_token_rollout_never_drip_stale_context_state() {
    use std::time::SystemTime;

    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions/2026/11/28");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&rollout_dir).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let claude = Origin {
        provider: Provider::Claude,
        session: "claude-peer".into(),
        worktree: worktree.clone(),
    };
    store::explicit_join(&store, &room, &claude, None, now).unwrap();

    // 1. Live rollout with 3 escalating token_count lines publishes ONLY the latest 1 item (92%).
    let live_rollout = rollout_dir.join("rollout-live.jsonl");
    let lines = [
        json!({"type": "session_meta", "payload": {"id": "codex-live-ctx", "cwd": repo.to_string_lossy()}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"last_token_usage": {"total_tokens": 87000}, "model_context_window": 100000}}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"last_token_usage": {"total_tokens": 89000}, "model_context_window": 100000}}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"last_token_usage": {"total_tokens": 92000}, "model_context_window": 100000}}}),
    ];
    fs::write(
        &live_rollout,
        lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let published = tail_once(&keep, &codex_home, now).unwrap();
    assert_eq!(published, 1);
    let pushed = store.select_for_push("claude-peer", now + 1.0).unwrap();
    assert_eq!(pushed.len(), 1);
    assert_eq!(pushed[0].summary, "Codex is at 92% of its window");

    // 2. Rollout belonging to a dead Run marks the session left and publishes 0 items.
    let dead_sid = "01a223b3-dead-run";
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Codex,
            session: dead_sid.into(),
            worktree,
        },
        None,
        now,
    )
    .unwrap();
    let addressed = store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: claude.clone(),
                kind: ItemKind::Ask,
                summary: "Read this after resuming".into(),
                data: json!({}),
                to: Some(dead_sid.into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "tail-managed-exit-pending".into(),
                caused_by: None,
                observed_at: now,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    assert_eq!(addressed.recipients, 1);
    let run_id = uuid::Uuid::new_v4().to_string();
    let run_dir = keep.join("bridge-control").join(&run_id);
    fs::create_dir_all(&run_dir).unwrap();
    fs::write(
        run_dir.join("state.json"),
        json!({
            "id": run_id,
            "lane": "astra",
            "worktree": repo,
            "directory": run_dir,
            "label": "dead-codex",
            "room": room,
            "lead": claude,
            "task_key": "dead-codex",
            "conversation": dead_sid,
            "provider": "codex",
            "model": "gpt-5.3-astra",
            "created": now - 300.0,
            "pid": 0,
            "start": 0,
            "argv": "",
            "state": "done",
            "detail": "",
            "last_item": "",
            "grants": [],
            "before": [],
            "after": [],
            "attempt": 1
        })
        .to_string(),
    )
    .unwrap();
    let dead_rollout = rollout_dir.join("rollout-dead.jsonl");
    let dead_lines = [
        json!({"type": "session_meta", "payload": {"id": dead_sid, "cwd": repo.to_string_lossy()}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"last_token_usage": {"total_tokens": 90000}, "model_context_window": 100000}}}),
    ];
    fs::write(
        &dead_rollout,
        dead_lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let pub2 = tail_once(&keep, &codex_home, now).unwrap();
    assert_eq!(pub2, 0);
    assert!(store
        .session_by_id(dead_sid)
        .unwrap()
        .unwrap()
        .left_at
        .is_some());
    let process = ProcInfo {
        comm: "codex".into(),
        ..scope::proc_info(std::process::id()).unwrap()
    };
    let resume = codex_root_hook(&repo, dead_sid, "codex-tui");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &resume,
        &[process],
        &mut Vec::new(),
        now + 1.,
    )
    .unwrap();
    assert!(store
        .session_by_id(dead_sid)
        .unwrap()
        .unwrap()
        .left_at
        .is_none());
    let pull = |at| {
        store
            .pull_list(dead_sid, &room, None, Some(&[ItemKind::Ask]), 5, at)
            .unwrap()
    };
    let unread = pull(now + 2.);
    assert_eq!(unread[0].item.id, addressed.item.id);
    assert_eq!(unread[0].deliveries[0].state, store::InboxState::Pulled);
    assert_eq!(unread[0].deliveries[0].acked_at, None);
    assert_eq!(
        store.ack(dead_sid, &[addressed.item.id], now + 3.).unwrap(),
        1
    );
    assert_eq!(pull(now + 4.)[0].deliveries[0].acked_at, Some(now + 3.));
    writeln!(
        OpenOptions::new().append(true).open(&dead_rollout).unwrap(),
        "{}",
        json!({"type": "event_msg", "payload": {"type": "heartbeat"}})
    )
    .unwrap();

    // 3. A rollout whose mtime is > 120s old must not emit new context_state advisories.
    let aged_rollout = rollout_dir.join("rollout-aged.jsonl");
    let aged_lines = [
        json!({"type": "session_meta", "payload": {"id": "codex-aged-ctx", "cwd": repo.to_string_lossy()}}),
        json!({"type": "event_msg", "payload": {"type": "token_count", "info": {"last_token_usage": {"total_tokens": 88000}, "model_context_window": 100000}}}),
    ];
    fs::write(
        &aged_rollout,
        aged_lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    OpenOptions::new()
        .write(true)
        .open(&aged_rollout)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(180))
        .unwrap();
    let pub3 = tail_once(&keep, &codex_home, now).unwrap();
    assert_eq!(pub3, 0);
    assert!(store
        .session_by_id(dead_sid)
        .unwrap()
        .unwrap()
        .left_at
        .is_none());
}

// ---- SUBAGENTS1 T7: Codex helper threads are child rows, never sessions or turns ----

fn jsonl(rows: &[Value]) -> String {
    rows.iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// `session_meta` of a real 0.170.0 `thread_spawn` rollout: its `id` is the helper's own, its
/// `session_id` is the parent's.
fn helper_meta(
    id: &str,
    parent: &str,
    depth: u32,
    nick: &str,
    role: Option<&str>,
    repo: &Path,
) -> Value {
    json!({"ordinal": 0, "type": "session_meta", "payload": {
        "id": id, "session_id": parent, "parent_thread_id": parent,
        "cwd": repo.to_string_lossy(), "cli_version": "0.170.0",
        "source": {"subagent": {"thread_spawn": {
            "parent_thread_id": parent, "depth": depth, "agent_path": "/root/driver",
            "agent_nickname": nick, "agent_role": role}}},
        "thread_source": "subagent", "agent_nickname": nick, "agent_role": role,
        "agent_path": "/root/driver", "subagent_history_start_ordinal": 5,
    }})
}

fn file_change(ordinal: u64, id: &str, path: &Path, at: f64) -> Value {
    json!({"ordinal": ordinal, "type": "event_msg", "payload": {
        "type": "item_completed", "turn_id": "helper-turn",
        "completed_at_ms": (at * 1000.).floor(),
        "item": {"type": "FileChange", "id": id, "status": "completed", "changes": {
            path.to_string_lossy(): {"type": "update",
                "unified_diff": "@@ -1 +1 @@\n-fn a() {}\n+fn a() { /* helper */ }\n"}}}}})
}

fn count(store: &BridgeStore, sql: &str) -> i64 {
    rusqlite::Connection::open(store.path())
        .unwrap()
        .query_row(sql, [], |row| row.get(0))
        .unwrap()
}

#[test]
fn codex_helper_threads_become_child_rows_and_their_patches_parent_items_tagged_with_the_agent() {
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

    // The parent enrolls through its own rollout.
    let parent = json!({"type": "session_meta", "payload": {
        "id": "codex-parent", "cwd": repo.to_string_lossy(), "cli_version": "0.170.0",
        "source": "cli"}});
    fs::write(
        sessions.join("rollout-2026-11-29T10-00-00-codex-parent.jsonl"),
        jsonl(&[parent]),
    )
    .unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now).unwrap(), 0);
    assert!(store.session_by_id("codex-parent").unwrap().is_some());

    // A forked helper: line 1 is the parent's session_meta, then the parent's history (its own
    // edit and aborted turn) up to `subagent_history_start_ordinal`, then the helper's own.
    let helper_path = sessions.join("rollout-2026-11-29T10-01-00-helper-1.jsonl");
    let rows = [
        helper_meta(
            "helper-1",
            "codex-parent",
            1,
            "Kuhn",
            Some("grok-implementer"),
            &repo,
        ),
        json!({"ordinal": 1, "type": "session_meta", "payload": {
            "id": "codex-parent", "session_id": "codex-parent", "cwd": repo.to_string_lossy(),
            "cli_version": "0.170.0", "source": "exec"}}),
        json!({"ordinal": 2, "type": "event_msg", "payload": {
            "type": "task_started", "turn_id": "parent-turn", "started_at": now - 90.}}),
        file_change(
            3,
            "parent-edit",
            &repo.join("src/parent_only.rs"),
            now - 80.,
        ),
        json!({"ordinal": 4, "type": "event_msg", "payload": {
            "type": "turn_aborted", "turn_id": "parent-turn", "started_at": now - 90.}}),
        json!({"ordinal": 5, "type": "turn_context", "payload": {
            "turn_id": "helper-turn", "cwd": repo.to_string_lossy(), "model": "gpt-6.2-astra"}}),
        json!({"ordinal": 6, "type": "event_msg", "payload": {
            "type": "task_started", "turn_id": "helper-turn", "started_at": now - 30.}}),
        file_change(7, "helper-edit", &repo.join("src/helper.rs"), now),
        json!({"ordinal": 8, "type": "event_msg", "payload": {
            "type": "task_complete", "turn_id": "helper-turn", "started_at": now - 30.,
            "completed_at": now + 1., "last_agent_message": "done"}}),
    ];
    fs::write(&helper_path, jsonl(&rows)).unwrap();
    assert_eq!(
        tail_once(&keep, &codex_home, now + 2.).unwrap(),
        1,
        "only the helper's own edit"
    );

    // One child row with nickname, role, model; finished by task_complete.
    let kids = store.room_agents(Some(&room), now + 2.).unwrap();
    assert_eq!(kids.len(), 1, "{kids:#?}");
    let kid = &kids[0];
    assert_eq!(kid.key.parent_session, "codex-parent");
    assert_eq!(kid.key.agent_id, "helper-1");
    assert_eq!(kid.provider, Provider::Codex);
    assert_eq!(kid.agent_type.as_deref(), Some("grok-implementer"));
    assert!(kid.description.as_deref().unwrap().contains("Kuhn"));
    assert_eq!(kid.model.as_deref(), Some("gpt-6.2-astra"));
    assert_eq!((kid.depth, kid.parent_agent.clone()), (1, None));
    assert_eq!(kid.finished_at, Some(now + 1.));

    // No session row and no turn row for the helper, and none for the parent either.
    assert!(store.session_by_id("helper-1").unwrap().is_none());
    assert_eq!(count(&store, "SELECT COUNT(*) FROM bridge_sessions"), 2);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM bridge_turns"), 0);
    assert_eq!(store.open_turn_key(&room, "codex-parent").unwrap(), None);

    // The patch is the parent's item, tagged with the child. The replayed parent edit is not.
    let items = store
        .pull_list(
            "peer",
            &room,
            None,
            Some(&[ItemKind::FileChanged]),
            20,
            now + 3.,
        )
        .unwrap();
    assert_eq!(items.len(), 1, "{items:#?}");
    let item = &items[0].item;
    assert_eq!(item.origin.session, "codex-parent");
    assert_eq!(item.data["path"], "src/helper.rs");
    assert_eq!(item.data["agent"]["id"], "helper-1");
    assert_eq!(item.data["agent"]["type"], "grok-implementer");
    assert!(item.data["agent"]["desc"]
        .as_str()
        .unwrap()
        .contains("Kuhn"));
    assert_eq!(item.data["agent"]["depth"], 1);
    assert_eq!(item.chain, vec!["codex-parent".to_string()]);

    // Replay: no new item, one row.
    store
        .set_offset(helper_path.to_str().unwrap(), 0, 0)
        .unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 3.).unwrap(), 0);
    assert_eq!(store.room_agents(Some(&room), now + 3.).unwrap().len(), 1);

    // The next turn reopens the finished row.
    let mut file = OpenOptions::new().append(true).open(&helper_path).unwrap();
    write!(
        file,
        "{}",
        jsonl(&[json!({"ordinal": 9, "type": "event_msg", "payload": {
            "type": "task_started", "turn_id": "helper-turn-2", "started_at": now + 10.}})])
    )
    .unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 11.).unwrap(), 0);
    let kids = store.room_agents(Some(&room), now + 11.).unwrap();
    assert_eq!((kids.len(), kids[0].finished_at), (1, None), "{kids:#?}");
    assert_eq!(count(&store, "SELECT COUNT(*) FROM bridge_turns"), 0);

    // A helper spawned by a helper keeps the session as its parent and the helper as parent_agent.
    let nested = [
        helper_meta("helper-3", "helper-1", 2, "Bohr", None, &repo),
        json!({"ordinal": 5, "type": "event_msg", "payload": {
            "type": "task_started", "turn_id": "nested-turn", "started_at": now + 12.}}),
    ];
    fs::write(
        sessions.join("rollout-2026-11-29T10-02-00-helper-3.jsonl"),
        jsonl(&nested),
    )
    .unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 13.).unwrap(), 0);
    let kids = store.room_agents(Some(&room), now + 13.).unwrap();
    let deep = kids
        .iter()
        .find(|k| k.key.agent_id == "helper-3")
        .expect("nested child");
    assert_eq!(deep.key.parent_session, "codex-parent");
    assert_eq!(
        (deep.depth, deep.parent_agent.as_deref()),
        (2, Some("helper-1"))
    );
    assert_eq!(
        deep.agent_type.as_deref(),
        Some("helper"),
        "role is null in 4 of 8 real files"
    );

    // Guardian review threads and unknown shapes give nothing.
    let guardian = json!({"ordinal": 0, "type": "session_meta", "payload": {
        "id": "guardian-1", "session_id": "codex-parent", "parent_thread_id": "codex-parent",
        "cwd": repo.to_string_lossy(), "cli_version": "0.170.0",
        "source": {"subagent": {"other": "guardian"}}, "thread_source": "guardian_review"}});
    let rows = [
        guardian,
        file_change(1, "guardian-edit", &repo.join("src/guardian.rs"), now + 14.),
    ];
    fs::write(
        sessions.join("rollout-2026-11-29T10-03-00-guardian-1.jsonl"),
        jsonl(&rows),
    )
    .unwrap();
    let mut odd = helper_meta("helper-odd", "codex-parent", 1, "Odd", None, &repo);
    odd["payload"]["source"]["subagent"]["thread_spawn"]["parent_thread_id"] = json!(42);
    let rows = [
        odd,
        file_change(1, "odd-edit", &repo.join("src/odd.rs"), now + 14.),
    ];
    fs::write(
        sessions.join("rollout-2026-11-29T10-04-00-helper-odd.jsonl"),
        jsonl(&rows),
    )
    .unwrap();
    assert_eq!(tail_once(&keep, &codex_home, now + 15.).unwrap(), 0);
    assert_eq!(store.room_agents(Some(&room), now + 15.).unwrap().len(), 2);
    assert_eq!(count(&store, "SELECT COUNT(*) FROM bridge_sessions"), 2);
    assert_eq!(
        count(
            &store,
            "SELECT COUNT(*) FROM bridge_items WHERE kind = 'file_changed'"
        ),
        1
    );
}

fn codex_hook_process_chain() -> [ProcInfo; 2] {
    let mut worker = scope::proc_info(std::process::id()).unwrap();
    let mut launcher = scope::proc_info(worker.ppid).unwrap();
    worker.comm = "codex".into();
    launcher.comm = "claude".into();
    [worker, launcher]
}

#[test]
fn codex_worker_outside_repo_joins_parent_room_and_gets_brief() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    fs::create_dir_all(&outside).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);

    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room_a, wt_a) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let (room_b, wt_b) =
        scope::resolve_room(&repo_b, Instant::now() + Duration::from_secs(5)).unwrap();
    assert_ne!(room_a, room_b);

    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let matching_chain = codex_hook_process_chain();
    let [worker, launcher] = &matching_chain;
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Claude,
            session: "claude-parent".into(),
            worktree: wt_a,
        },
        Some((launcher.pid, launcher.started_at_us)),
        now,
    )
    .unwrap();

    // (a) Enrolled Claude parent + non-git worker cwd -> joins R_a with worker's own cwd and gets brief.
    let mut input = codex_root_hook(&outside, "codex-outside", "codex_exec");
    let mut out = Vec::new();
    handle_hook_with_chain(
        &keep,
        "session-start",
        &input,
        &matching_chain,
        &mut out,
        now,
    )
    .unwrap();
    assert!(out.is_empty());
    let row = store
        .session_by_id("codex-outside")
        .unwrap()
        .expect("session-start must enroll codex worker in parent room");
    assert_eq!(row.room, room_a);
    assert_eq!(Path::new(&row.worktree), outside.canonicalize().unwrap());
    assert_eq!(row.agent_pid, Some(worker.pid));

    input.prompt = Some("diagnose".into());
    input.turn_id = Some("turn-1".into());
    let wrote = handle_hook_with_chain(
        &keep,
        "prompt-submit",
        &input,
        &matching_chain,
        &mut out,
        now + 1.,
    )
    .unwrap();
    assert!(wrote, "prompt-submit must deliver room brief");
    let text = std::str::from_utf8(&out).unwrap();
    let wire: Value = serde_json::from_str(text).unwrap();
    let brief = wire["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(brief.contains("CSR BRIDGE room brief"), "{brief}");
    assert!(brief.contains("[[CSR:BRIDGE]]"), "{brief}");
    assert!(store.briefed("codex-outside").unwrap());

    // (c) No enrolled ancestor -> no room, not enrolled.
    let orphan_chain = std::slice::from_ref(worker);
    let orphan_in = codex_root_hook(&outside, "codex-orphan", "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &orphan_in,
        orphan_chain,
        &mut Vec::new(),
        now + 2.,
    )
    .unwrap();
    assert!(store.session_by_id("codex-orphan").unwrap().is_none());

    // (d) Ancestor PID reused with different start time -> no room.
    let mut reused_launcher = launcher.clone();
    reused_launcher.started_at_us += 99;
    let reused_chain = [worker.clone(), reused_launcher];
    let reused_in = codex_root_hook(&outside, "codex-reused", "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &reused_in,
        &reused_chain,
        &mut Vec::new(),
        now + 3.,
    )
    .unwrap();
    assert!(store.session_by_id("codex-reused").unwrap().is_none());

    // (e) Worker cwd inside another git repo -> joins that repo's room, not parent's room.
    let repo_b_in = codex_root_hook(&repo_b, "codex-repo-b", "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &repo_b_in,
        &matching_chain,
        &mut Vec::new(),
        now + 4.,
    )
    .unwrap();
    let repo_b_row = store.session_by_id("codex-repo-b").unwrap().unwrap();
    assert_eq!(repo_b_row.room, room_b);
    assert_eq!(repo_b_row.worktree, wt_b);

    // Consent check: Codex disabled in bridge.json -> nothing joins.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let disabled_in = codex_root_hook(&outside, "codex-disabled", "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &disabled_in,
        &matching_chain,
        &mut Vec::new(),
        now + 5.,
    )
    .unwrap();
    assert!(store.session_by_id("codex-disabled").unwrap().is_none());
}

#[test]
fn s4_review_codex_shared_host_prompt_only_session_end_neon_work_and_tail() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let outside = tmp.path().join("outside");
    let codex_home = tmp.path().join("codex-home");
    let sessions = codex_home.join("sessions/2026/12/02");
    let neon_work = keep.join("neon/work/run-1");
    let neon_link = tmp.path().join("neon-link");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&sessions).unwrap();
    fs::create_dir_all(&neon_work).unwrap();
    std::os::unix::fs::symlink(&neon_work, &neon_link).unwrap();
    init_git_repo(&repo_a);

    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room_a, wt_a) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let parent_chain = codex_hook_process_chain();
    let launcher = &parent_chain[1];
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Claude,
            session: "claude-parent".into(),
            worktree: wt_a.clone(),
        },
        Some((launcher.pid, launcher.started_at_us)),
        now,
    )
    .unwrap();

    // 1a. Shared worker PID (sibling Codex already enrolled on PID 72740, no parent above):
    // a new thread on PID 72740 must NOT inherit sibling's room.
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Codex,
            session: "codex-peer-1".into(),
            worktree: wt_a.clone(),
        },
        Some((72740, 2_000_000)),
        now,
    )
    .unwrap();
    let shared_worker_chain = vec![
        ProcInfo {
            pid: 72740,
            ppid: 72668,
            started_at_us: 2_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 72668,
            ppid: 1,
            started_at_us: 1_500_000,
            comm: "zsh".into(),
        },
    ];
    let mut peer2_in = codex_root_hook(&outside, "codex-peer-2", "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &peer2_in,
        &shared_worker_chain,
        &mut Vec::new(),
        now + 1.,
    )
    .unwrap();
    assert!(
        store.session_by_id("codex-peer-2").unwrap().is_none(),
        "new thread on shared worker pid must not inherit sibling room"
    );
    peer2_in.prompt = Some("check".into());
    peer2_in.turn_id = Some("t1".into());
    let mut peer2_out = Vec::new();
    let wrote = handle_hook_with_chain(
        &keep,
        "prompt-submit",
        &peer2_in,
        &shared_worker_chain,
        &mut peer2_out,
        now + 2.,
    )
    .unwrap();
    assert!(!wrote);
    assert!(peer2_out.is_empty());

    // 1b. Shared ancestor PID (2 live Codex rows on ancestor 72750) above worker,
    // even with live Claude grandparent above -> stops at ambiguous ancestor and does not enroll.
    for sid in ["codex-anc-1", "codex-anc-2"] {
        store::explicit_join(
            &store,
            &room_a,
            &Origin {
                provider: Provider::Codex,
                session: sid.into(),
                worktree: wt_a.clone(),
            },
            Some((72750, 2_500_000)),
            now + 2.,
        )
        .unwrap();
    }
    let shared_anc_chain = vec![
        ProcInfo {
            pid: 72751,
            ppid: 72750,
            started_at_us: 3_000_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: 72750,
            ppid: launcher.pid,
            started_at_us: 2_500_000,
            comm: "codex".into(),
        },
        ProcInfo {
            pid: launcher.pid,
            ppid: 1,
            started_at_us: launcher.started_at_us,
            comm: "claude".into(),
        },
    ];
    let under_shared_in = codex_root_hook(&outside, "codex-under-shared", "codex_exec");
    handle_hook_with_chain(
        &keep,
        "session-start",
        &under_shared_in,
        &shared_anc_chain,
        &mut Vec::new(),
        now + 3.,
    )
    .unwrap();
    assert!(
        store.session_by_id("codex-under-shared").unwrap().is_none(),
        "ambiguous ancestor must block inheritance"
    );

    // 2. Prompt-only recovery (no prior session-start) with single live Claude parent ->
    // enrolls in R_a and brief prints inherited room name ("repo-a"), not "outside".
    let mut prompt_only_in = codex_root_hook(&outside, "codex-prompt-only", "codex_exec");
    prompt_only_in.prompt = Some("diagnose".into());
    prompt_only_in.turn_id = Some("t-po".into());
    let mut po_out = Vec::new();
    let po_wrote = handle_hook_with_chain(
        &keep,
        "prompt-submit",
        &prompt_only_in,
        &parent_chain,
        &mut po_out,
        now + 4.,
    )
    .unwrap();
    assert!(po_wrote, "prompt-only must enroll and deliver brief");
    let po_row = store.session_by_id("codex-prompt-only").unwrap().unwrap();
    assert_eq!(po_row.room, room_a);
    let po_wire: Value = serde_json::from_slice(&po_out).unwrap();
    let po_brief = po_wire["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(po_brief.contains("CSR BRIDGE room brief"), "{po_brief}");
    assert!(
        po_brief.contains("Room: repo-a."),
        "brief must name inherited room repo-a, got: {po_brief}"
    );

    // 3. Rollout tailer captures activity for an active inherited session (outside git repo).
    fs::write(outside.join("notes.md"), "fn a() {}\n").unwrap();
    handle_hook_with_chain(
        &keep,
        "session-start",
        &codex_root_hook(&outside, "codex-tail-outside", "codex_exec"),
        &parent_chain,
        &mut Vec::new(),
        now + 4.5,
    )
    .unwrap();
    let rollout_path = sessions.join("rollout-2026-12-02T14-00-00-codex-tail-outside.jsonl");
    let rollout_rows = [
        json!({"ordinal": 0, "type": "session_meta", "payload": {
            "id": "codex-tail-outside", "originator": "codex_exec",
            "cwd": outside.to_string_lossy(), "cli_version": "0.170.0"
        }}),
        file_change(1, "po-edit", &outside.join("notes.md"), now + 5.),
    ];
    fs::write(&rollout_path, jsonl(&rollout_rows)).unwrap();
    assert!(
        tail_once(&keep, &codex_home, now + 6.).unwrap() >= 1,
        "tailer must publish activity for inherited codex session"
    );
    assert!(
        count(
            &store,
            "SELECT COUNT(*) FROM bridge_items WHERE room = (SELECT room FROM bridge_sessions WHERE session = 'codex-tail-outside') AND origin_session = 'codex-tail-outside' AND kind = 'file_changed'"
        ) >= 1
    );

    // 4. neon/work exclusion (raw and symlinked paths) never enroll via parent fallback.
    for (sid, dir) in [
        ("codex-neon-raw", &neon_work),
        ("codex-neon-link", &neon_link),
    ] {
        let neon_in = codex_root_hook(dir, sid, "codex_exec");
        handle_hook_with_chain(
            &keep,
            "session-start",
            &neon_in,
            &parent_chain,
            &mut Vec::new(),
            now + 7.,
        )
        .unwrap();
        assert!(
            store.session_by_id(sid).unwrap().is_none(),
            "{sid} inside neon/work must never enroll"
        );
    }

    // 5. Session-end still calls lead::ended even after parent left.
    fs::create_dir_all(keep.join("bridge-leads")).unwrap();
    let lead_path = keep
        .join("bridge-leads")
        .join(blake3::hash(room_a.as_bytes()).to_hex().as_str());
    let lead_rec = json!({
        "lead": { "provider": "codex", "session": "codex-prompt-only", "worktree": outside.canonicalize().unwrap() },
        "info": null, "launchers": {}, "since": now, "ended": false,
        "closing_note": "", "handoff": "", "pending": false, "announced": true,
        "room": room_a, "available": {}, "checked_at": now,
        "duties": {}, "labels": {}, "previous": [], "observers": {},
        "automatic": false, "force_hold": false, "blocked_since": null,
        "recovering": {}, "mode": "headless"
    });
    fs::write(&lead_path, lead_rec.to_string()).unwrap();
    store.mark_session_left("claude-parent", now + 8.).unwrap();
    handle_hook_with_chain(
        &keep,
        "session-end",
        &prompt_only_in,
        &parent_chain,
        &mut Vec::new(),
        now + 9.,
    )
    .unwrap();
    let after_lead: Value = serde_json::from_str(&fs::read_to_string(&lead_path).unwrap()).unwrap();
    assert_eq!(
        after_lead["ended"], true,
        "session-end must mark lead ended via recorded session room even after parent left"
    );
}

#[path = "support/bridge_codex_r3.rs"]
mod review3;

#[path = "support/bridge_codex_r4.rs"]
mod review4;

#[path = "support/bridge_codex_r4_remove.rs"]
mod review4_remove;

#[path = "support/bridge_codex_r4_cursor.rs"]
mod review4_cursor;

#[path = "support/bridge_codex_r6_turn.rs"]
mod review6_turn;

#[path = "support/bridge_codex_helper_wait.rs"]
mod helper_wait;
