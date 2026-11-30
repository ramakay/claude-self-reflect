//! Integration tests for the Claude Code live-bridge adapter (`bridge/claude.rs`):
//! - Tier 1 mid-turn `PostToolUse` delivery (≤1/call, ≤3/turn, ≤512 B, fast signal miss)
//! - Tier 2 urgent `Stop` block (once/turn, `stop_hook_active` always skips)
//! - Tier 3 `UserPromptSubmit` delivery (≤2/prompt, ≤512 B, flush-before-mark)
//! - 1,000-run latency receipt separating miss path and hit/contention path (p99 ≤ 25 ms)
//! - `PostToolUse` capture (`Edit`/`MultiEdit`/`Write` bodies vs `Bash` `body = None`)
//! - Subagent skip, `CSR_NO_BRIDGE=1` no-op, and L005 subscriber-gated `turn` capture.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{json, Value};

use csr_engine::bridge::claude::{
    deliver_mid_turn_at, deliver_on_prompt_at, deliver_stop_urgent_at, on_post_tool_use_at,
    on_stop_episode_at,
};
use csr_engine::bridge::item::{ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
use csr_engine::bridge::PUSH_MAX_BYTES;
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

struct FailingWriter;
impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed stdout"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed stdout"))
    }
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = (((sorted.len() - 1) as f64) * p).ceil() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[test]
fn flush_failure_never_marks_pushed_and_all_three_delivery_tiers_obey_limits() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "claude-host".into(),
            worktree: worktree.clone(),
        },
        None,
        100.0,
    )
    .unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "neon-peer".into(),
            worktree: worktree.clone(),
        },
        None,
        100.0,
    )
    .unwrap();
    // claude-host is past its first prompt: the room brief is spent, so the prompt tier below
    // carries the 512 B push this test measures.
    store.mark_briefed("claude-host", 100.0).unwrap();

    // Publish 4 addressed items to claude-host (4th is urgent) + 1 broadcast blocker.
    for i in 0..4 {
        let mut req = PublishRequest {
            room: room.clone(),
            origin: Origin {
                provider: Provider::Agy,
                session: "neon-peer".into(),
                worktree: worktree.clone(),
            },
            kind: ItemKind::Ask,
            summary: format!("Addressed feedback {i}"),
            data: if i == 3 {
                json!({"urgent": true})
            } else {
                json!({})
            },
            to: Some("claude-host".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: format!("addr-{i}"),
            caused_by: None,
            observed_at: 101.0 + i as f64,
            ttl_secs: None,
        };
        if i == 3 {
            req.kind = ItemKind::Blocker;
        }
        store.publish(req, Some(&keep)).unwrap();
    }
    store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: Origin {
                    provider: Provider::Agy,
                    session: "neon-peer".into(),
                    worktree: worktree.clone(),
                },
                kind: ItemKind::Blocker,
                summary: "Broadcast room blocker".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "bcast-1".into(),
                caused_by: None,
                observed_at: 106.0,
                ttl_secs: None,
            },
            Some(&keep),
        )
        .unwrap();

    let tool_input = HookInput {
        session_id: Some("claude-host".into()),
        prompt_id: Some("turn-alpha".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Bash".into()),
        ..Default::default()
    };

    // Failing stdout flush MUST NOT mark item pushed (0 pushed without flush).
    assert!(!deliver_mid_turn_at(
        &keep,
        &tool_input,
        &mut FailingWriter,
        110.0
    ));
    assert_eq!(
        store.select_for_push("claude-host", 110.0).unwrap().len(),
        2
    );

    // Tier 1: deliver 3 addressed items across 3 PostToolUse calls; 4th call in same turn caps at 3.
    for i in 0..3 {
        let mut buf = Vec::new();
        assert!(deliver_mid_turn_at(
            &keep,
            &tool_input,
            &mut buf,
            111.0 + i as f64
        ));
        let parsed: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(parsed["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let ctx = parsed["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.len() <= PUSH_MAX_BYTES, "len={}", ctx.len());
        assert!(ctx.contains("[[CSR:BRIDGE]]"), "{ctx}");
        assert!(ctx.contains(&format!("Addressed feedback {i}")), "{ctx}");
    }
    let mut cap_buf = Vec::new();
    assert!(!deliver_mid_turn_at(
        &keep,
        &tool_input,
        &mut cap_buf,
        115.0
    ));
    assert!(cap_buf.is_empty());

    // Tier 2 Stop hook: stop_hook_active=true ALWAYS skips.
    let stop_active = HookInput {
        session_id: Some("claude-host".into()),
        prompt_id: Some("turn-alpha".into()),
        stop_hook_active: Some(true),
        ..Default::default()
    };
    let mut active_buf = Vec::new();
    assert!(!deliver_stop_urgent_at(
        &keep,
        &stop_active,
        &mut active_buf,
        116.0
    ));
    assert!(active_buf.is_empty());

    // Tier 2 Stop hook with failing stdout must NOT mark pushed or increment stop_blocks.
    let stop_normal = HookInput {
        session_id: Some("claude-host".into()),
        prompt_id: Some("turn-alpha".into()),
        stop_hook_active: Some(false),
        ..Default::default()
    };
    assert!(!deliver_stop_urgent_at(
        &keep,
        &stop_normal,
        &mut FailingWriter,
        116.0
    ));
    assert_eq!(store.total_stop_blocks(Some("claude-host")).unwrap(), 0);

    // Tier 2 Stop hook with healthy stdout blocks once and increments stop_blocks to 1.
    let mut stop_buf = Vec::new();
    assert!(deliver_stop_urgent_at(
        &keep,
        &stop_normal,
        &mut stop_buf,
        116.5
    ));
    let stop_json: Value = serde_json::from_slice(&stop_buf).unwrap();
    assert_eq!(stop_json["decision"], "block");
    let reason = stop_json["reason"].as_str().unwrap();
    assert!(reason.contains("Addressed feedback 3"), "{reason}");
    assert!(reason.len() <= PUSH_MAX_BYTES);
    assert_eq!(store.total_stop_blocks(Some("claude-host")).unwrap(), 1);

    // Tier 3 UserPromptSubmit delivers the remaining broadcast blocker (and fails safely on broken stdout).
    let prompt_input = HookInput {
        session_id: Some("claude-host".into()),
        prompt_id: Some("turn-beta".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        prompt: Some("Continue building the bridge".into()),
        ..Default::default()
    };
    assert!(!deliver_on_prompt_at(
        &keep,
        &prompt_input,
        &mut FailingWriter,
        120.0
    ));
    let mut prompt_buf = Vec::new();
    assert!(deliver_on_prompt_at(
        &keep,
        &prompt_input,
        &mut prompt_buf,
        120.5
    ));
    let prompt_text = String::from_utf8(prompt_buf).unwrap();
    assert!(
        prompt_text.contains("Broadcast room blocker"),
        "{prompt_text}"
    );
    assert!(prompt_text.contains("[[CSR:BRIDGE]]"), "{prompt_text}");
    assert!(prompt_text.trim_end().len() <= PUSH_MAX_BYTES);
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

#[test]
fn outside_worktree_paths_are_not_published_and_origin_worktree_never_slash() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, real_wt) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let peer = Origin {
        provider: Provider::Agy,
        session: "agy-peer".into(),
        worktree: real_wt.clone(),
    };
    store::explicit_join(&store, &room, &peer, None, now).unwrap();

    let inside = repo.join("src/inside.rs");
    let outside_tmp = "/tmp/claude-501/scratch.md".to_string();
    let outside_mem = "/Users/example/.claude/projects/foo/memory/note.md".to_string();
    let outside_rel = repo.join("../escape.rs").to_string_lossy().into_owned();

    let hook_in = HookInput {
        session_id: Some("claude-wt".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Edit".into()),
        tool_input: Some(json!({
            "file_path": inside.to_string_lossy(),
            "old_string": "a",
            "new_string": "b",
        })),
        ..Default::default()
    };
    let count = on_post_tool_use_at(
        &keep,
        &hook_in,
        &[
            outside_tmp,
            outside_mem,
            outside_rel,
            inside.to_string_lossy().into_owned(),
        ],
        now + 1.0,
    );
    assert_eq!(count, 1, "only paths inside the worktree may be published");

    let pulled = store
        .pull_list("agy-peer", &room, None, None, 20, now + 2.0)
        .unwrap();
    assert_eq!(pulled.len(), 1);
    assert_eq!(pulled[0].item.summary, "Edited src/inside.rs");
    assert_ne!(
        pulled[0].item.origin.worktree, "/",
        "origin.worktree must never fall back to /"
    );
    assert_eq!(pulled[0].item.origin.worktree, real_wt);

    // Explicitly publishing origin.worktree == "/" must fail validation.
    let bad = store.publish(
        PublishRequest {
            room,
            origin: Origin {
                provider: Provider::Claude,
                session: "claude-wt".into(),
                worktree: "/".into(),
            },
            kind: ItemKind::Decision,
            summary: "bad root worktree".into(),
            data: json!({}),
            to: None,
            body: None,
            enforce_body_cap: false,
            trust: Trust::AgentReported,
            event_key: "bad-wt-root".into(),
            caused_by: None,
            observed_at: now + 3.0,
            ttl_secs: None,
        },
        Some(&keep),
    );
    assert!(bad.is_err(), "origin.worktree='/' must be rejected");
}

#[test]
fn solo_room_stores_zero_items_and_bodies_until_second_peer_joins() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, real_wt) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let inside = repo.join("src/solo.rs");
    let edit_in = HookInput {
        session_id: Some("claude-solo".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("Edit".into()),
        tool_input: Some(json!({
            "file_path": inside.to_string_lossy(),
            "old_string": "fn old() {}",
            "new_string": "fn new() {}",
        })),
        ..Default::default()
    };

    // Solo room (no other active peer): enrolls session, stores 0 items and 0 bodies.
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &edit_in,
            &[inside.to_string_lossy().into_owned()],
            now + 1.0,
        ),
        0
    );
    let conn = Connection::open(store::default_path(&keep)).unwrap();
    let item_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    let body_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_bodies", [], |r| r.get(0))
        .unwrap();
    assert_eq!(item_count, 0, "solo room must write 0 bridge_items");
    assert_eq!(body_count, 0, "solo room must write 0 bridge_bodies");

    // Once a second peer joins the room, capture starts immediately.
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "agy-joiner".into(),
            worktree: real_wt,
        },
        None,
        now + 2.0,
    )
    .unwrap();
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &edit_in,
            &[inside.to_string_lossy().into_owned()],
            now + 3.0,
        ),
        1
    );
    let item_count_after: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r.get(0))
        .unwrap();
    let body_count_after: i64 = conn
        .query_row("SELECT COUNT(*) FROM bridge_bodies", [], |r| r.get(0))
        .unwrap();
    assert_eq!(item_count_after, 1);
    assert_eq!(body_count_after, 1);
}
