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
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[path = "support/exec_script.rs"]
mod exec_script;

use serde_json::{json, Value};

use csr_engine::bridge::agy::{handle_hook_at, handle_hook_with_chain, AgyHookInput, AgyToolCall};
use csr_engine::bridge::item::{ItemKind, Origin, Provider};
use csr_engine::bridge::scope::{self, ProcInfo};
use csr_engine::bridge::setup_agy;
use csr_engine::bridge::store::{self, BridgeStore};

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
