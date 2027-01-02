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

use csr_engine::bridge::codex::{handle_hook_with_chain, tail_once, CodexHookInput};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope::{self, ProcInfo};
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::bridge::MAX_BODY_BYTES;
use csr_engine::hooks::install_codex;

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

#[path = "support/bridge_codex_r3.rs"]
mod review3;

#[path = "support/bridge_codex_r4_remove.rs"]
mod review4_remove;

#[path = "support/bridge_codex_r6_turn.rs"]
mod review6_turn;

#[path = "support/bridge_codex_helper_wait.rs"]
mod helper_wait;
