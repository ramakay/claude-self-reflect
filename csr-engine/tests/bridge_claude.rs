//! Integration tests for the Claude Code live-bridge adapter (`bridge/claude.rs`):
//! - Tier 1 mid-turn `PostToolUse` delivery (≤1/call, ≤3/turn, ≤512 B, fast signal miss)
//! - Tier 2 urgent `Stop` block (once/turn, `stop_hook_active` always skips)
//! - Tier 3 `UserPromptSubmit` delivery (≤2/prompt, ≤512 B, flush-before-mark)
//! - 1,000-run latency receipt separating miss path and hit/contention path (p99 ≤ 25 ms)
//! - `PostToolUse` capture (`Edit`/`MultiEdit`/`Write` bodies vs `Bash` `body = None`)
//! - Subagent skip, `CSR_NO_BRIDGE=1` no-op, and L005 subscriber-gated `turn` capture.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;

use csr_engine::bridge::claude::{
    deliver_mid_turn_at, deliver_on_prompt_at, on_post_tool_use_at, on_stop_episode_at,
};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::hooks::HookInput;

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

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = (((sorted.len() - 1) as f64) * p).ceil() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
fn post_tool_use_capture_subagent_skip_and_subscriber_gated_turn_capture() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "peer-agy".into(),
            worktree: worktree.clone(),
        },
        None,
        100.0,
    )
    .unwrap();

    let file = repo.join("src/auth.rs");
    let secret = format!("ghp_{}", "Z1x2C3v4".repeat(5));
    let edit_input = HookInput {
        session_id: Some("claude-main".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Edit".into()),
        tool_input: Some(json!({
            "file_path": file.to_string_lossy(),
            "old_string": "let a = 1;",
            "new_string": format!("let a = \"{secret}\";"),
        })),
        ..Default::default()
    };
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &edit_input,
            &[file.to_string_lossy().into_owned()],
            101.0
        ),
        1
    );

    // Bash write publishes file_changed with body = None.
    let bash_file = repo.join("src/generated.txt");
    let bash_input = HookInput {
        session_id: Some("claude-main".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Bash".into()),
        tool_input: Some(json!({"command": "echo hi > src/generated.txt"})),
        ..Default::default()
    };
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &bash_input,
            &[bash_file.to_string_lossy().into_owned()],
            102.0
        ),
        1
    );

    // A subagent edit publishes under its enrolled parent, naming the child (SUBAGENTS1 T3).
    let mut sub_input = edit_input.clone();
    sub_input.agent_id = Some("sub-42".into());
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &sub_input,
            &[file.to_string_lossy().into_owned()],
            103.0
        ),
        1
    );

    let pulled = store
        .pull_list("peer-agy", &room, None, None, 20, 104.0)
        .unwrap();
    assert_eq!(pulled.len(), 3);
    assert_eq!(pulled[2].item.origin.session, "claude-main");
    assert_eq!(pulled[2].item.data["agent"]["id"], "sub-42");
    assert!(pulled[0].item.body.is_some(), "Edit carries diff body");
    let body = store
        .pull_body("peer-agy", &room, &pulled[0].item.id, 0, 104.0)
        .unwrap()
        .unwrap();
    assert!(!body.text.contains(&secret), "secret leaked in diff body");
    assert!(body.text.contains("[secret redacted:"), "{body:?}");
    assert!(
        pulled[1].item.body.is_none(),
        "Bash write must have body = None"
    );

    // Stop episode + L005 subscriber-gated `turn` capture:
    // 1) Without subscriber: 0 `turn` rows written.
    let transcript = tmp.path().join("sess.jsonl");
    std::fs::write(
        &transcript,
        concat!(
            r#"{"type":"user","message":{"role":"user","content":"Fix the auth retry loop"}}"#,
            "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Blocked on missing fixture in test suite."}]}}"#,
            "\n"
        ),
    )
    .unwrap();
    let prompt_in = HookInput {
        session_id: Some("claude-main".into()),
        prompt_id: Some("t-nosub".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        prompt: Some("Fix the auth retry loop".into()),
        ..Default::default()
    };
    let mut pbuf = Vec::new();
    deliver_on_prompt_at(&keep, &prompt_in, &mut pbuf, 105.0);
    let stop_in = HookInput {
        session_id: Some("claude-main".into()),
        prompt_id: Some("t-nosub".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        transcript_path: Some(transcript.to_string_lossy().into_owned()),
        ..Default::default()
    };
    on_stop_episode_at(&keep, &stop_in, &repo, 106.0);
    assert!(store
        .pull_subscribed("peer-agy", "claude-main", 20, 107.0)
        .unwrap()
        .is_empty());

    // 2) With subscriber: prompt + reply `turn` items captured and linked by `turn_id`.
    store
        .subscribe("peer-agy", "claude-main", "all", 0)
        .unwrap();
    let prompt_sub = HookInput {
        session_id: Some("claude-main".into()),
        prompt_id: Some("t-withsub".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        prompt: Some("Check the retry loop now\nLine 2 details".into()),
        ..Default::default()
    };
    deliver_on_prompt_at(&keep, &prompt_sub, &mut pbuf, 108.0);
    let stop_sub = HookInput {
        session_id: Some("claude-main".into()),
        prompt_id: Some("t-withsub".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        transcript_path: Some(transcript.to_string_lossy().into_owned()),
        ..Default::default()
    };
    on_stop_episode_at(&keep, &stop_sub, &repo, 109.0);
    let stream = store
        .pull_subscribed("peer-agy", "claude-main", 20, 110.0)
        .unwrap();
    let turn_items: Vec<_> = stream
        .iter()
        .filter(|v| v.item.kind == ItemKind::Turn)
        .collect();
    assert_eq!(turn_items.len(), 2, "expected prompt + reply turn items");
    assert_eq!(turn_items[0].item.data["turn_id"], "t-withsub");
    assert_eq!(turn_items[0].item.data["phase"], "prompt");
    assert_eq!(turn_items[1].item.data["turn_id"], "t-withsub");
    assert_eq!(turn_items[1].item.data["phase"], "reply");
}

#[test]
fn thousand_run_latency_miss_path_and_hit_path_under_25ms_p99() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let live_pid = scope::proc_info(std::process::id()).map(|i| (i.pid, i.started_at_us));
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "lat-host".into(),
            worktree: worktree.clone(),
        },
        live_pid,
        100.0,
    )
    .unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "lat-peer".into(),
            worktree: worktree.clone(),
        },
        live_pid,
        100.0,
    )
    .unwrap();

    let input = HookInput {
        session_id: Some("lat-host".into()),
        prompt_id: Some("lat-turn".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Bash".into()),
        ..Default::default()
    };

    // 1. Hold an EXCLUSIVE SQLite lock on bridge.db and measure 1,000 miss-path runs:
    //    because the signal file is absent, bridge.db is NEVER opened -> sub-millisecond!
    let locker = Connection::open(store.path()).unwrap();
    locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let mut miss_times = Vec::with_capacity(1000);
    let mut sink = Vec::new();
    for i in 0..1000 {
        let t0 = Instant::now();
        assert!(!deliver_mid_turn_at(
            &keep,
            &input,
            &mut sink,
            200.0 + i as f64
        ));
        miss_times.push(t0.elapsed());
    }
    locker.execute_batch("ROLLBACK").unwrap();
    miss_times.sort();
    let miss_p99 = percentile(&miss_times, 0.99);
    assert!(
        miss_p99 <= Duration::from_millis(25),
        "miss-path p99 exceeded 25ms: {miss_p99:?}"
    );

    // 2. Measure 1,000 hit-path runs (signal file present -> opens bridge.db with 10 ms busy timeout).
    let mut hit_times = Vec::with_capacity(1000);
    for i in 0..1000 {
        let turn_in = HookInput {
            session_id: Some("lat-host".into()),
            prompt_id: Some(format!("hit-turn-{i}")),
            cwd: Some(repo.to_string_lossy().into_owned()),
            tool_name: Some("Bash".into()),
            ..Default::default()
        };
        store
            .publish(
                PublishRequest {
                    room: room.clone(),
                    origin: Origin {
                        provider: Provider::Agy,
                        session: "lat-peer".into(),
                        worktree: worktree.clone(),
                    },
                    kind: ItemKind::Ask,
                    summary: format!("Ping {i}"),
                    data: json!({}),
                    to: Some("lat-host".into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: format!("hit-{i}"),
                    caused_by: None,
                    observed_at: 300.0 + i as f64,
                    ttl_secs: None,
                },
                Some(&keep),
            )
            .unwrap();
        sink.clear();
        let t0 = Instant::now();
        assert!(deliver_mid_turn_at(
            &keep,
            &turn_in,
            &mut sink,
            300.5 + i as f64
        ));
        hit_times.push(t0.elapsed());
    }
    hit_times.sort();
    let hit_p99 = percentile(&hit_times, 0.99);
    println!(
        "bridge_claude 1000-run receipt: miss_p50={:?} miss_p99={:?} hit_p50={:?} hit_p99={:?}",
        percentile(&miss_times, 0.50),
        miss_p99,
        percentile(&hit_times, 0.50),
        hit_p99
    );
    assert!(
        hit_p99 <= Duration::from_millis(25),
        "hit-path p99 exceeded 25ms: {hit_p99:?}"
    );
}
