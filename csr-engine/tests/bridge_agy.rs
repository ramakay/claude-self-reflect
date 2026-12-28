//! Integration tests for the Antigravity (`agy` 1.5.18+) bridge adapter
//! (`bridge/agy.rs`) and opt-in setup (`bridge/setup_agy.rs`):
//! - 5 invocations in one turn (`invocationNum` 0..5): 1 broadcast injection at
//!   0 (≤ 512 B), addressed mid-turn injections at 1..=3 capped at 3/turn,
//!   0 injections at 4, and mid-turn broadcasts NEVER fire at invocationNum > 0.
//! - Flush-failure never marks `pushed`.
//! - CamelCase `PostToolUse` fixtures (`edit_file`, `write_file`, `run_command`
//!   with `body = None`), stdin `cwd` honored even when process cwd differs,
//!   subagents skipped, `Stop` error blocker + L005 subscriber-gated `turn`.
//! - Temp-HOME idempotent `setup_agy` merge + `csr-engine uninstall --yes`
//!   cleanup preserving foreign hooks & MCP servers intact.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[path = "support/exec_script.rs"]
mod exec_script;

use serde_json::{json, Value};

use csr_engine::bridge::agy::{handle_hook_at, handle_hook_with_chain, AgyHookInput, AgyToolCall};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope::{self, ProcInfo};
use csr_engine::bridge::setup_agy;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::bridge::PUSH_MAX_BYTES;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_csr-engine")
}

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
}

#[test]
fn reaped_session_start_rebinds_live_pid_and_preserves_explicit_leave() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    scope::set_enabled(&keep, true, "fixture", &[Provider::Agy]).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let origin = Origin {
        provider: Provider::Agy,
        session: "resumed".into(),
        worktree,
    };
    let stale = Some((999_999, 1));
    store::explicit_join(&store, &room, &origin, stale, 100.).unwrap();
    assert_eq!(store.reap_dead_sessions(Some(&room), 101.).unwrap(), 1);
    assert!(!store::ensure_enrolled(&store, &room, &origin, stale, 102.).unwrap());
    assert!(!store::ensure_enrolled(&store, &room, &origin, Some((999_998, 2)), 102.).unwrap());
    let row = || store.session_by_id(&origin.session).unwrap().unwrap();
    assert_eq!(row().left_at, Some(101.));

    let start = |now| {
        handle_hook_at(
            &keep,
            "session-start",
            &AgyHookInput {
                conversation_id: Some(origin.session.clone()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &mut Vec::new(),
            now,
        )
        .unwrap();
    };
    let live = scope::agent_process_for_hook(Provider::Agy).unwrap();
    start(103.);
    assert_eq!(row().left_at, None, "a live resumed hook must rejoin");
    assert_eq!(row().agent_pid, Some(live.0));
    assert_eq!(row().agent_started_at, Some(live.1));
    assert!(store::has_enrolled_marker(&keep, &origin.session));

    store::explicit_join(&store, &room, &origin, stale, 103.5).unwrap();
    assert_eq!(store.reap_dead_sessions(Some(&room), 103.75).unwrap(), 1);
    store.mark_session_left(&origin.session, 104.).unwrap();
    start(105.);
    assert_eq!(row().left_at, Some(104.));
    assert!(!store::has_enrolled_marker(&keep, &origin.session));
}

#[test]
fn pre_migration_left_session_stays_left_after_live_session_start() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "fixture", &[Provider::Agy]).unwrap();
    let path = store::default_path(&keep);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE bridge_sessions (
            session TEXT PRIMARY KEY, provider TEXT NOT NULL, room TEXT NOT NULL,
            worktree TEXT NOT NULL, agent_pid INTEGER, agent_started_at INTEGER,
            last_seen REAL NOT NULL, muted_until REAL, left_at REAL);
         INSERT INTO bridge_sessions VALUES
            ('legacy', 'agy', 'room', '/repo', 999999, 1, 100, NULL, 101);",
    )
    .unwrap();
    drop(db);
    let store = BridgeStore::open(&path).unwrap();
    handle_hook_at(
        &keep,
        "session-start",
        &AgyHookInput {
            conversation_id: Some("legacy".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        },
        &mut Vec::new(),
        102.,
    )
    .unwrap();
    let row = store.session_by_id("legacy").unwrap().unwrap();
    assert_eq!(row.left_at, Some(101.));
    assert_eq!(row.agent_pid, Some(999_999));
    assert!(!store::has_enrolled_marker(&keep, "legacy"));
}

struct FailingWriter;
impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
    }
}

#[test]
fn five_invocations_deliver_one_broadcast_at_zero_and_cap_addressed_mid_turn_at_three() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = 500_000.0;

    // 1. Enroll agy via SessionStart using stdin `cwd` (not process cwd).
    let mut ss_out = Vec::new();
    let ss_injected = handle_hook_at(
        &keep,
        "session-start",
        &AgyHookInput {
            conversation_id: Some("agy-conv-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        },
        &mut ss_out,
        now,
    )
    .unwrap();
    assert!(!ss_injected);
    assert_eq!(String::from_utf8(ss_out).unwrap().trim(), "{}");

    // 2. Peer publishes 1 broadcast blocker before invocationNum=0.
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let claude = Origin {
        provider: Provider::Claude,
        session: "claude-peer".into(),
        worktree: worktree.clone(),
    };
    store::explicit_join(&store, &room, &claude, None, now).unwrap();
    // This test is about the Tier 3 push. Since NEWSESSION1 the room brief wins the first
    // call of a non-solo room (bridge_newsession_agy.rs covers it), so start already briefed.
    store.mark_briefed("agy-conv-1", now).unwrap();
    store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: claude.clone(),
                kind: ItemKind::Blocker,
                summary: "Broadcast blocker before turn start".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "agy-bcast-0".into(),
                caused_by: None,
                observed_at: now + 1.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();

    // Flush-failure on invocationNum=0 must NOT mark the item pushed.
    let mut bad = FailingWriter;
    assert!(!handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-conv-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            initial_num_steps: Some(1),
            ..Default::default()
        },
        &mut bad,
        now + 2.0,
    )
    .unwrap());

    // Invocation 0 succeeds -> injects the 1 broadcast block (≤ 512 B).
    let mut inv0_out = Vec::new();
    assert!(handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-conv-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            initial_num_steps: Some(1),
            ..Default::default()
        },
        &mut inv0_out,
        now + 2.5,
    )
    .unwrap());
    let inv0_val: Value = serde_json::from_slice(&inv0_out).unwrap();
    let inv0_msg = inv0_val["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(inv0_msg.contains("Broadcast blocker before turn start"));
    assert!(inv0_msg.contains("[[CSR:BRIDGE]]"));
    assert!(inv0_msg.len() <= PUSH_MAX_BYTES);

    // Mid-turn: 1 NEW broadcast arrives + 4 addressed items arrive.
    store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: claude.clone(),
                kind: ItemKind::Blocker,
                summary: "Mid-turn broadcast must wait for next turn".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "agy-bcast-mid".into(),
                caused_by: None,
                observed_at: now + 3.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();
    for i in 0..4 {
        store
            .publish(
                PublishRequest {
                    room: room.clone(),
                    origin: claude.clone(),
                    kind: ItemKind::Ask,
                    summary: format!("Addressed mid-turn ask #{i}"),
                    data: json!({}),
                    to: Some("agy-conv-1".into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: format!("agy-addr-{i}"),
                    caused_by: None,
                    observed_at: now + 4.0 + i as f64,
                    ttl_secs: None,
                },
                Some(&keep),
            )
            .unwrap();
    }

    // Invocations 1, 2, 3 deliver addressed #0, #1, #2 (1 per invocation, ≤ 512 B each),
    // NEVER delivering the mid-turn broadcast.
    for i in 0..3u64 {
        let mut buf = Vec::new();
        let hit = handle_hook_at(
            &keep,
            "pre-invocation",
            &AgyHookInput {
                conversation_id: Some("agy-conv-1".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                invocation_num: Some(i + 1),
                ..Default::default()
            },
            &mut buf,
            now + 10.0 + i as f64,
        )
        .unwrap();
        assert!(hit, "invocation {} must inject addressed item", i + 1);
        let val: Value = serde_json::from_slice(&buf).unwrap();
        let msg = val["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap();
        assert!(msg.contains(&format!("Addressed mid-turn ask #{i}")));
        assert!(!msg.contains("Mid-turn broadcast must wait"));
        assert!(msg.len() <= PUSH_MAX_BYTES);
    }

    // Invocation 4 hits the 3/turn mid-turn cap -> emits `{}` (0 injections).
    let mut inv4_out = Vec::new();
    assert!(!handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-conv-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(4),
            ..Default::default()
        },
        &mut inv4_out,
        now + 15.0,
    )
    .unwrap());
    assert_eq!(String::from_utf8(inv4_out).unwrap().trim(), "{}");
}

#[test]
fn camel_case_post_tool_use_stop_subagent_skip_and_subscriber_gated_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Agy, Provider::Claude]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = 600_000.0;
    let file_a = repo.join("src/a.rs");
    let file_b = repo.join("src/b.rs");

    // Enroll a peer in the room so agy's PostToolUse/Stop auto-capture is active.
    let pre_store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &pre_store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "claude-peer".into(),
            worktree: worktree.clone(),
        },
        None,
        now,
    )
    .unwrap();
    drop(pre_store);

    // 1. Subagent PostToolUse is completely skipped.
    let mut sub_out = Vec::new();
    handle_hook_at(
        &keep,
        "post-tool-use",
        &AgyHookInput {
            conversation_id: Some("agy-sub-1".into()),
            parent_conversation_id: Some("agy-main".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            tool_call: Some(AgyToolCall {
                id: Some("call_sub".into()),
                name: Some("edit_file".into()),
                args: Some(json!({
                    "Path": file_a.to_string_lossy(),
                    "Target": "old",
                    "Replacement": "new"
                })),
            }),
            ..Default::default()
        },
        &mut sub_out,
        now,
    )
    .unwrap();
    assert_eq!(String::from_utf8(sub_out).unwrap().trim(), "{}");

    // 2. Real agy `edit_file`, `write_file`, and `run_command` (redirect) payloads.
    for (idx, tc) in [
        AgyToolCall {
            id: Some("call_1".into()),
            name: Some("edit_file".into()),
            args: Some(json!({
                "Path": file_a.to_string_lossy(),
                "Target": "fn old() {}",
                "Replacement": "fn new() {}"
            })),
        },
        AgyToolCall {
            id: Some("call_2".into()),
            name: Some("write_file".into()),
            args: Some(json!({
                "Path": file_b.to_string_lossy(),
                "Content": "pub fn created() -> i32 { 42 }\n"
            })),
        },
        AgyToolCall {
            id: Some("call_3".into()),
            name: Some("run_command".into()),
            args: Some(json!({
                "CommandLine": "echo hi > note.txt"
            })),
        },
    ]
    .into_iter()
    .enumerate()
    {
        let mut buf = Vec::new();
        handle_hook_at(
            &keep,
            "post-tool-use",
            &AgyHookInput {
                conversation_id: Some("agy-main".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                tool_call: Some(tc),
                ..Default::default()
            },
            &mut buf,
            now + 1.0 + idx as f64,
        )
        .unwrap();
        assert_eq!(String::from_utf8(buf).unwrap().trim(), "{}");
    }

    // 3. Stop with ERROR terminationReason publishes a blocker, and with 0 turn
    //    subscribers writes ZERO `turn` items.
    let mut stop1 = Vec::new();
    handle_hook_at(
        &keep,
        "stop",
        &AgyHookInput {
            conversation_id: Some("agy-main".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            termination_reason: Some("MODEL_ERROR".into()),
            fully_idle: Some(true),
            response: Some("Failed to compile".into()),
            ..Default::default()
        },
        &mut stop1,
        now + 10.0,
    )
    .unwrap();

    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let claude = Origin {
        provider: Provider::Claude,
        session: "claude-reader".into(),
        worktree: worktree.clone(),
    };
    store::explicit_join(&store, &room, &claude, None, now).unwrap();

    let snap = store
        .room_snapshot(&room, Some("claude-reader"), 20, now + 11.0)
        .unwrap();
    assert_eq!(
        snap.items.len(),
        4,
        "edit_file + write_file + run_command + error blocker"
    );

    let edit_item = snap
        .items
        .iter()
        .find(|v| v.item.summary == "Edited src/a.rs")
        .unwrap();
    assert!(edit_item.item.body.is_some());
    let edit_body = store
        .pull_body("claude-reader", &room, &edit_item.item.id, 0, now + 11.0)
        .unwrap()
        .unwrap();
    assert!(edit_body.text.contains("-fn old() {}"));
    assert!(edit_body.text.contains("+fn new() {}"));

    let write_item = snap
        .items
        .iter()
        .find(|v| v.item.summary == "Wrote src/b.rs")
        .unwrap();
    assert!(write_item.item.body.is_some());

    let cmd_item = snap
        .items
        .iter()
        .find(|v| v.item.summary == "Edited note.txt")
        .unwrap();
    assert!(
        cmd_item.item.body.is_none(),
        "run_command must never fabricate a diff body"
    );

    assert!(snap
        .items
        .iter()
        .any(|v| v.item.kind == ItemKind::Blocker && v.item.summary.contains("MODEL_ERROR")));

    // 4. Subscribe to `turn` and fire Stop -> now a `turn` item IS captured.
    store
        .subscribe("claude-reader", "agy-main", "turn", 0)
        .unwrap();
    let mut stop2 = Vec::new();
    handle_hook_at(
        &keep,
        "stop",
        &AgyHookInput {
            conversation_id: Some("agy-main".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            termination_reason: Some("NO_TOOL_CALL".into()),
            fully_idle: Some(true),
            prompt: Some("Check the build".into()),
            response: Some("All green".into()),
            ..Default::default()
        },
        &mut stop2,
        now + 13.0,
    )
    .unwrap();
    let turns = store
        .pull_subscribed("claude-reader", "agy-main", 10, now + 14.0)
        .unwrap();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].item.kind, ItemKind::Turn);
    let tbody = store
        .pull_body("claude-reader", &room, &turns[0].item.id, 0, now + 14.0)
        .unwrap()
        .unwrap();
    assert!(tbody.text.contains("All green"));
}

#[test]
fn setup_agy_merges_idempotently_and_uninstall_restores_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let config_dir = home.join(".gemini/config");
    let fakebin = tmp.path().join("fakebin");
    fs::create_dir_all(&config_dir).unwrap();
    fs::create_dir_all(&fakebin).unwrap();

    // Stub external CLIs so uninstall never touches the host machine.
    let write_stub = |name: &str, script: &str| {
        let p = fakebin.join(name);
        exec_script::write_executable(&p, script);
    };
    write_stub(
        "claude",
        "#!/bin/sh\nif [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then echo '[]'; exit 0; fi\nif [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"marketplace\" ] && [ \"$3\" = \"list\" ]; then echo ''; exit 0; fi\nexit 0\n",
    );
    write_stub(
        "codex",
        "#!/bin/sh\necho 'No MCP server named claude-self-reflect' >&2\nexit 1\n",
    );
    write_stub("npm", "#!/bin/sh\necho '{}'\nexit 0\n");
    write_stub(
        "launchctl",
        "#!/bin/sh\necho 'Could not find service' >&2\nexit 113\n",
    );

    let hooks_path = config_dir.join("hooks.json");
    let mcp_path = config_dir.join("mcp_config.json");
    fs::write(
        &hooks_path,
        serde_json::to_string_pretty(&json!({
            "my-foreign-hook": {
                "PostToolUse": [{"matcher": "edit_file", "hooks": [{"type": "command", "command": "/opt/lint.sh"}]}]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        &mcp_path,
        serde_json::to_string_pretty(&json!({
            "mcpServers": {
                "other-mcp": {"command": "/usr/local/bin/other-mcp", "args": ["--stdio"]}
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let engine_bin = Path::new(bin());
    let first = setup_agy::install_into(&home, engine_bin).unwrap();
    assert!(first.hooks_changed);
    assert!(first.mcp_changed);

    // Re-running is strictly idempotent (zero changes, files byte-equal).
    let hooks_after_first = fs::read_to_string(&hooks_path).unwrap();
    let mcp_after_first = fs::read_to_string(&mcp_path).unwrap();
    let second = setup_agy::install_into(&home, engine_bin).unwrap();
    assert!(!second.hooks_changed);
    assert!(!second.mcp_changed);
    assert_eq!(fs::read_to_string(&hooks_path).unwrap(), hooks_after_first);
    assert_eq!(fs::read_to_string(&mcp_path).unwrap(), mcp_after_first);

    let hooks_val: Value = serde_json::from_str(&hooks_after_first).unwrap();
    assert!(hooks_val.get("my-foreign-hook").is_some());
    assert!(hooks_val["csr-bridge"]["PreInvocation"][0]["command"]
        .as_str()
        .unwrap()
        .contains("companion bridge hook agy pre-invocation"));
    assert_eq!(
        hooks_val["csr-bridge"]["PostToolUse"][0]["hooks"][0]["timeout"],
        json!(5)
    );
    for ev in ["SessionStart", "PreInvocation", "Stop"] {
        assert_eq!(
            hooks_val["csr-bridge"][ev][0]["timeout"],
            json!(5),
            "each agy hook entry must carry explicit timeout: 5 ({ev})"
        );
    }

    let mcp_val: Value = serde_json::from_str(&mcp_after_first).unwrap();
    assert_eq!(
        mcp_val["mcpServers"]["claude-self-reflect"]["command"],
        fs::canonicalize(engine_bin).unwrap().to_str().unwrap()
    );
    assert!(mcp_val["mcpServers"].get("other-mcp").is_some());

    // Running `csr-engine uninstall --yes` removes ONLY CSR's entries and keeps
    // both foreign entries intact.
    let out = Command::new(bin())
        .args(["uninstall", "--yes"])
        .env("HOME", &home)
        .env("PATH", format!("{}:/usr/bin:/bin", fakebin.display()))
        .env_remove("CODEX_HOME")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("XDG_CACHE_HOME")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");

    let hooks_final: Value =
        serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert!(hooks_final.get("csr-bridge").is_none());
    assert!(hooks_final.get("my-foreign-hook").is_some());

    let mcp_final: Value = serde_json::from_str(&fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert!(mcp_final["mcpServers"].get("claude-self-reflect").is_none());
    assert!(mcp_final["mcpServers"].get("other-mcp").is_some());
}

#[test]
fn setup_agy_leaves_foreign_csr_bridge_key_and_mcp_server_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let config_dir = home.join(".gemini/config");
    fs::create_dir_all(&config_dir).unwrap();

    // Non-pretty JSON so any unintended rewrite would break byte equality.
    let foreign_hooks = r#"{"csr-bridge":{"PreInvocation":[{"hooks":[{"type":"command","command":"/opt/user/my-bridge"}]}]}}"#;
    let foreign_mcp =
        r#"{"mcpServers":{"claude-self-reflect":{"command":"/opt/user/custom-mcp","args":[]}}}"#;
    let hooks_path = config_dir.join("hooks.json");
    let mcp_path = config_dir.join("mcp_config.json");
    fs::write(&hooks_path, foreign_hooks).unwrap();
    fs::write(&mcp_path, foreign_mcp).unwrap();

    let rep = setup_agy::install_into(&home, Path::new(bin())).unwrap();
    assert!(!rep.hooks_changed);
    assert!(!rep.mcp_changed);
    assert_eq!(fs::read_to_string(&hooks_path).unwrap(), foreign_hooks);
    assert_eq!(fs::read_to_string(&mcp_path).unwrap(), foreign_mcp);
}

#[test]
fn agy_enrolls_mid_turn_on_nonzero_invocation_and_keeps_miss_path_sqlite_free() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Agy, Provider::Claude]).unwrap();
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();

    // First hook this conversation ever sees is mid-turn invocationNum = 5 (never saw 0).
    assert!(!store::has_enrolled_marker(&keep, "agy-mid"));
    let mut out1 = Vec::new();
    assert!(!handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-mid".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(5),
            ..Default::default()
        },
        &mut out1,
        now,
    )
    .unwrap());
    assert!(store::has_enrolled_marker(&keep, "agy-mid"));

    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let sess = store
        .session_by_id("agy-mid")
        .unwrap()
        .expect("agy session must enroll on mid-turn PreInvocation");
    assert_eq!(sess.provider, Provider::Agy);
    assert_eq!(sess.room, room);

    // Peer sends an addressed item; next mid-turn invocationNum = 6 delivers it.
    let claude = Origin {
        provider: Provider::Claude,
        session: "claude-peer".into(),
        worktree: repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(&store, &room, &claude, None, now).unwrap();
    store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: claude,
                kind: ItemKind::Ask,
                summary: "Mid-turn hello to late-enrolled agy".into(),
                data: json!({}),
                to: Some("agy-mid".into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "mid-enroll-ask".into(),
                caused_by: None,
                observed_at: now + 1.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();

    let mut out2 = Vec::new();
    assert!(handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-mid".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(6),
            ..Default::default()
        },
        &mut out2,
        now + 2.0,
    )
    .unwrap());
    assert!(String::from_utf8(out2)
        .unwrap()
        .contains("Mid-turn hello to late-enrolled agy"));

    // Subsequent miss with an active EXCLUSIVE DB lock stays 1-stat SQLite-free.
    store::clear_addressed_signal(&keep, "agy-mid");
    let lock_conn = rusqlite::Connection::open(store::default_path(&keep)).unwrap();
    lock_conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let t0 = Instant::now();
    let mut out3 = Vec::new();
    assert!(!handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-mid".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(7),
            ..Default::default()
        },
        &mut out3,
        now + 3.0,
    )
    .unwrap());
    let elapsed = t0.elapsed();
    lock_conn.execute_batch("ROLLBACK").unwrap();
    assert!(
        elapsed < Duration::from_millis(5),
        "steady-state miss must not open SQLite (took {elapsed:?})"
    );
}

#[test]
fn agy_session_enrolled_via_bridge_join_receives_addressed_item_on_next_pre_invocation() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    let keep = home.join(".claude-self-reflect/csr-companion");
    fs::create_dir_all(home.join(".gemini/config")).unwrap();
    fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    // 1. Explicit opt-in on a fresh home names Google and installs the agy bridge.
    let mcp_config = home.join(".gemini/config/mcp_config.json");
    fs::write(&mcp_config, "").unwrap();
    assert!(!keep.join(scope::SWITCH).exists());
    assert!(!keep.join("bridge.toml").exists());
    let on_out = Command::new(bin())
        .args(["companion", "bridge", "on"])
        .env("HOME", &home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("PATH", home.join("bin"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CSR_NO_BRIDGE")
        .output()
        .unwrap();
    assert!(on_out.status.success(), "explicit bridge opt-in failed");
    assert!(keep.join("bridge.toml").is_file());
    let consent: Value =
        serde_json::from_slice(&fs::read(keep.join(scope::SWITCH)).unwrap()).unwrap();
    assert_eq!(consent["on"], true);
    assert_eq!(consent["vendors"], json!(["agy"]));
    let on_stdout = String::from_utf8_lossy(&on_out.stdout);
    assert!(on_stdout.contains("Receiving vendors: Google (agy / Neon)."));
    let config: Value = serde_json::from_slice(&fs::read(mcp_config).unwrap()).unwrap();
    assert!(config["mcpServers"]["claude-self-reflect"]["command"]
        .as_str()
        .unwrap()
        .ends_with("csr-engine"));
    let hooks: Value =
        serde_json::from_slice(&fs::read(home.join(".gemini/config/hooks.json")).unwrap()).unwrap();
    assert!(hooks["csr-bridge"]["PreInvocation"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with(" companion bridge hook agy pre-invocation"));
    let on_stderr = String::from_utf8_lossy(&on_out.stderr);
    assert!(
        on_stderr.contains("must restart"),
        "expected agy restart notice in bridge on diagnostics"
    );
    assert!(
        on_stderr.contains("bridge join --provider agy"),
        "expected agy manual join hint in bridge on diagnostics"
    );

    // 2. Manual enrollment path via `csr-engine companion bridge join --provider agy`.
    let join_out = Command::new(bin())
        .args([
            "companion",
            "bridge",
            "join",
            "--provider",
            "agy",
            "--session",
            "agy-manual-join",
            "--cwd",
            &repo.to_string_lossy(),
        ])
        .env("HOME", &home)
        .env_remove("CSR_NO_BRIDGE")
        .output()
        .unwrap();
    assert!(join_out.status.success(), "manual agy bridge join failed");
    let join_val: Value = serde_json::from_slice(&join_out.stdout).unwrap();
    assert_eq!(join_val["joined"], true);
    assert_eq!(join_val["provider"], "agy");

    // 3. Peer publishes an addressed item to the manually joined agy session;
    //    it is delivered at the session's very next PreInvocation.
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let lead = Origin {
        provider: Provider::Claude,
        session: "claude-lead".into(),
        worktree,
    };
    store::explicit_join(&store, &room, &lead, None, now).unwrap();
    store
        .publish(
            PublishRequest {
                room,
                origin: lead,
                kind: ItemKind::Ask,
                summary: "Delivered to manually joined agy session".into(),
                data: json!({}),
                to: Some("agy-manual-join".into()),
                body: None,
                enforce_body_cap: false,
                trust: Trust::AgentReported,
                event_key: "manual-join-ask".into(),
                caused_by: None,
                observed_at: now + 1.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();

    let mut hook_out = Vec::new();
    assert!(handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-manual-join".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(1),
            ..Default::default()
        },
        &mut hook_out,
        now + 2.0,
    )
    .unwrap());
    let text = String::from_utf8(hook_out).unwrap();
    assert!(text.contains("Delivered to manually joined agy session"));
}

#[test]
fn agy_worker_outside_repo_joins_parent_room_and_gets_brief() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo ");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    fs::create_dir_all(tmp.path().join("repo")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);
    // Asked once before the hooks, which give git 150 ms.
    let deadline = Instant::now() + Duration::from_secs(30);
    assert_eq!(scope::resolve_room_in(&keep, &outside, deadline), None);

    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    let (room_a, wt_a) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let (room_b, wt_b) =
        scope::resolve_room(&repo_b, Instant::now() + Duration::from_secs(5)).unwrap();
    assert_ne!(room_a, room_b);

    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let me = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Claude,
            session: "claude-parent".into(),
            worktree: wt_a,
        },
        Some((me.pid, me.started_at_us)),
        now,
    )
    .unwrap();

    let matching_chain = vec![
        ProcInfo {
            pid: 82734,
            ppid: 82668,
            started_at_us: 2_000_000,
            comm: "agy".into(),
        },
        ProcInfo {
            pid: 82668,
            ppid: me.pid,
            started_at_us: 1_500_000,
            comm: "zsh".into(),
        },
        ProcInfo {
            pid: me.pid,
            ppid: 1,
            started_at_us: me.started_at_us,
            comm: "claude".into(),
        },
    ];

    // (b) Enrolled Claude parent + non-git worker cwd -> joins R_a with worker's own cwd and gets brief.
    let outside_str = outside.to_string_lossy().into_owned();
    let start_in = AgyHookInput {
        conversation_id: Some("agy-outside".into()),
        cwd: Some(outside_str.clone()),
        ..Default::default()
    };
    handle_hook_with_chain(
        &keep,
        "session-start",
        &start_in,
        &matching_chain,
        &mut Vec::new(),
        now,
    )
    .unwrap();
    let row = store
        .session_by_id("agy-outside")
        .unwrap()
        .expect("session-start must enroll agy worker in parent room");
    assert_eq!(row.room, room_a);
    assert_eq!(Path::new(&row.worktree), outside.canonicalize().unwrap());
    assert_eq!(row.agent_pid, Some(82734));

    let pre_in = AgyHookInput {
        conversation_id: Some("agy-outside".into()),
        cwd: Some(outside_str.clone()),
        invocation_num: Some(0),
        last_user_input: Some("diagnose".into()),
        ..Default::default()
    };
    let mut out = Vec::new();
    let wrote = handle_hook_with_chain(
        &keep,
        "pre-invocation",
        &pre_in,
        &matching_chain,
        &mut out,
        now + 1.,
    )
    .unwrap();
    assert!(wrote, "pre-invocation must deliver room brief");
    let text = String::from_utf8(out).unwrap();
    let wire: Value = serde_json::from_str(&text).unwrap();
    let brief = wire["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(brief.contains("CSR BRIDGE room brief"), "{brief}");
    assert!(brief.contains("[[CSR:BRIDGE]]"), "{brief}");
    assert!(store.briefed("agy-outside").unwrap());

    // (c) No enrolled ancestor -> no room, not enrolled.
    let orphan_chain = vec![
        ProcInfo {
            pid: 82735,
            ppid: 82669,
            started_at_us: 2_000_001,
            comm: "agy".into(),
        },
        ProcInfo {
            pid: 82669,
            ppid: 1,
            started_at_us: 1_500_001,
            comm: "zsh".into(),
        },
    ];
    let orphan_in = AgyHookInput {
        conversation_id: Some("agy-orphan".into()),
        cwd: Some(outside_str.clone()),
        ..Default::default()
    };
    handle_hook_with_chain(
        &keep,
        "session-start",
        &orphan_in,
        &orphan_chain,
        &mut Vec::new(),
        now + 2.,
    )
    .unwrap();
    assert!(store.session_by_id("agy-orphan").unwrap().is_none());

    // (d) Ancestor PID reused with different start time -> no room.
    let reused_chain = vec![
        ProcInfo {
            pid: 82736,
            ppid: me.pid,
            started_at_us: 2_000_002,
            comm: "agy".into(),
        },
        ProcInfo {
            pid: me.pid,
            ppid: 1,
            started_at_us: me.started_at_us + 99,
            comm: "claude".into(),
        },
    ];
    let reused_in = AgyHookInput {
        conversation_id: Some("agy-reused".into()),
        cwd: Some(outside_str.clone()),
        ..Default::default()
    };
    handle_hook_with_chain(
        &keep,
        "session-start",
        &reused_in,
        &reused_chain,
        &mut Vec::new(),
        now + 3.,
    )
    .unwrap();
    assert!(store.session_by_id("agy-reused").unwrap().is_none());

    // (e) Both hook path fields must resolve the Git repo with the trailing space.
    let repo_b_path = repo_b.to_string_lossy().into_owned();
    for (sid, cwd, workspace_paths) in [
        ("agy-repo-b-cwd", Some(repo_b_path.clone()), Vec::new()),
        ("agy-repo-b-workspace", None, vec![repo_b_path]),
    ] {
        let input = AgyHookInput {
            conversation_id: Some(sid.into()),
            cwd,
            workspace_paths,
            ..Default::default()
        };
        handle_hook_with_chain(
            &keep,
            "session-start",
            &input,
            &matching_chain,
            &mut Vec::new(),
            now + 4.,
        )
        .unwrap();
        let row = store.session_by_id(sid).unwrap().unwrap();
        assert_eq!(row.room, room_b, "{sid}");
        assert_eq!(row.worktree, wt_b, "{sid}");
    }

    // Consent check: agy disabled in bridge.json -> nothing joins.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let disabled_in = AgyHookInput {
        conversation_id: Some("agy-disabled".into()),
        cwd: Some(outside_str),
        ..Default::default()
    };
    handle_hook_with_chain(
        &keep,
        "session-start",
        &disabled_in,
        &matching_chain,
        &mut Vec::new(),
        now + 5.,
    )
    .unwrap();
    assert!(store.session_by_id("agy-disabled").unwrap().is_none());
}

#[test]
fn agy_stop_with_scratch_cwd_does_not_write_to_removed_inherited_room() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let folder = tmp.path().join("named");
    let scratch = tmp.path().join("scratch");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(&scratch).unwrap();
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    scope::folder_rooms::add(&keep, tmp.path(), &folder, deadline).unwrap();
    let (room, worktree) = scope::resolve_room_in(&keep, &folder, deadline).unwrap();
    // The hooks give git 150 ms, which a busy host can use up. That the scratch folder is no
    // repository is remembered from here on.
    assert_eq!(scope::resolve_room_in(&keep, &scratch, deadline), None);
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();

    // Use live process identities so the enrolled parent can also subscribe to the worker.
    let mut worker = scope::proc_info(std::process::id()).unwrap();
    let mut parent = scope::proc_info(worker.ppid).unwrap();
    worker.comm = "agy".into();
    parent.comm = "claude".into();
    let reader = Origin {
        provider: Provider::Claude,
        session: "claude-parent".into(),
        worktree,
    };
    store::explicit_join(
        &store,
        &room,
        &reader,
        Some((parent.pid, parent.started_at_us)),
        now,
    )
    .unwrap();
    let chain = [worker, parent];
    let sid = "agy-scratch";
    let input = AgyHookInput {
        conversation_id: Some(sid.into()),
        cwd: Some(scratch.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let hook = |event, input: &AgyHookInput, at| {
        handle_hook_with_chain(&keep, event, input, &chain, &mut Vec::new(), at).unwrap();
    };
    hook("session-start", &input, now);
    assert_eq!(store.session_by_id(sid).unwrap().unwrap().room, room);
    store.subscribe(&reader.session, sid, "turn", 0).unwrap();
    hook(
        "pre-invocation",
        &AgyHookInput {
            last_user_input: Some("Check the build".into()),
            ..input.clone()
        },
        now + 1.,
    );
    let open_turn = store
        .open_turn_key(&room, sid)
        .unwrap()
        .expect("open agy turn");
    let last_item = store.room_max_seq(&room).unwrap();
    assert!(
        last_item > 0,
        "the subscribed prompt must publish before removal"
    );
    assert!(scope::folder_rooms::remove(&keep, &folder)
        .unwrap()
        .is_some());
    assert!(store.has_subscriber(sid, ItemKind::Turn, now + 2.).unwrap());

    hook(
        "stop",
        &AgyHookInput {
            termination_reason: Some("MODEL_ERROR".into()),
            response: Some("The build failed".into()),
            ..input
        },
        now + 2.,
    );
    assert_eq!(store.room_max_seq(&room).unwrap(), last_item);
    assert_eq!(store.open_turn_key(&room, sid).unwrap(), Some(open_turn));
}

#[test]
fn s4_review_agy_prompt_only_and_neon_work_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let outside = tmp.path().join("outside");
    let neon_work = keep.join("neon/work/run-1");
    let neon_link = tmp.path().join("agy-neon-link");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&neon_work).unwrap();
    std::os::unix::fs::symlink(&neon_work, &neon_link).unwrap();
    init_git_repo(&repo_a);
    // Asked once before the hooks, which give git 150 ms.
    let deadline = Instant::now() + Duration::from_secs(30);
    assert_eq!(scope::resolve_room_in(&keep, &outside, deadline), None);

    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    let (room_a, wt_a) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let me = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &store,
        &room_a,
        &Origin {
            provider: Provider::Claude,
            session: "claude-parent".into(),
            worktree: wt_a,
        },
        Some((me.pid, me.started_at_us)),
        now,
    )
    .unwrap();

    let matching_chain = vec![
        ProcInfo {
            pid: 82760,
            ppid: 82669,
            started_at_us: 2_100_000,
            comm: "agy".into(),
        },
        ProcInfo {
            pid: 82669,
            ppid: me.pid,
            started_at_us: 1_600_000,
            comm: "zsh".into(),
        },
        ProcInfo {
            pid: me.pid,
            ppid: 1,
            started_at_us: me.started_at_us,
            comm: "claude".into(),
        },
    ];

    // Prompt-only recovery (pre-invocation invocationNum=0 with no prior session-start).
    let pre_in = AgyHookInput {
        conversation_id: Some("agy-prompt-only".into()),
        cwd: Some(outside.to_string_lossy().into_owned()),
        invocation_num: Some(0),
        last_user_input: Some("diagnose".into()),
        ..Default::default()
    };
    let mut out = Vec::new();
    let wrote = handle_hook_with_chain(
        &keep,
        "pre-invocation",
        &pre_in,
        &matching_chain,
        &mut out,
        now + 1.,
    )
    .unwrap();
    assert!(wrote, "pre-invocation must enroll and deliver brief");
    let row = store.session_by_id("agy-prompt-only").unwrap().unwrap();
    assert_eq!(row.room, room_a);
    let wire: Value = serde_json::from_slice(&out).unwrap();
    let brief = wire["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(brief.contains("CSR BRIDGE room brief"), "{brief}");
    assert!(
        brief.contains("Room: repo-a."),
        "brief must name inherited room repo-a, got: {brief}"
    );

    // Symlinked neon/work must never enroll via parent fallback.
    let link_in = AgyHookInput {
        conversation_id: Some("agy-neon-link-sess".into()),
        cwd: Some(neon_link.to_string_lossy().into_owned()),
        invocation_num: Some(0),
        last_user_input: Some("work".into()),
        ..Default::default()
    };
    handle_hook_with_chain(
        &keep,
        "session-start",
        &link_in,
        &matching_chain,
        &mut Vec::new(),
        now + 2.,
    )
    .unwrap();
    handle_hook_with_chain(
        &keep,
        "pre-invocation",
        &link_in,
        &matching_chain,
        &mut Vec::new(),
        now + 3.,
    )
    .unwrap();
    assert!(
        store.session_by_id("agy-neon-link-sess").unwrap().is_none(),
        "symlinked neon/work must never enroll"
    );
}
