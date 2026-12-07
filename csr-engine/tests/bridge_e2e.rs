//! Phase 1 end-to-end verification gate (`FINAL.md` "Dates and gate" + `L006`):
//! 1. Three enrolled agents (Claude, Codex, agy) pass items in all 6 ordered
//!    directions, while a fourth session in another repo and a left session get 0.
//! 2. L006 mid-turn delivery on all 3 providers (Claude `PostToolUse`, Codex
//!    `PostToolUse`, agy `PreInvocation` with `invocationNum >= 1`), capped at
//!    3/turn, plus Tier 2 urgent Stop guard once/turn and never on re-entry.
//! 3. 1,000-event latency bar: source-to-pane p95 <= 3 s and hook added
//!    latency p99 <= 25 ms (miss path under exclusive DB lock + hit path).
//! 4. 100 crash, SQLite lock contention, and rollout rotation/restart cases:
//!    0 lost items, 0 duplicate inbox rows, 0 unprompted turns.
//! 5. Security & hygiene: 0 secret canaries in DB/WAL/pull/pane/hook output,
//!    full bodies opted-in only, 0 echoes & contamination guard on recall,
//!    0 deliveries after mute and no catch-up burst on unmute.
//! 6. Meter handoff offer: Fable 100% + agy Gemini < 75% fresh -> 1 offer;
//!    stale (> 600 s) or undated -> 0 offers; accepting publishes a `task` item
//!    with 0 unprompted turns.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{json, Value};

use csr_engine::bridge::agy::{self, AgyHookInput, AgyToolCall};
use csr_engine::bridge::claude::{
    deliver_mid_turn_at, deliver_on_prompt_at, deliver_stop_urgent_at, on_post_tool_use_at,
    write_turn_key,
};
use csr_engine::bridge::codex::{self, CodexHookInput};
use csr_engine::bridge::item::{BodyKind, ItemKind, Origin, Provider, Trust};
use csr_engine::bridge::offer::evaluate_handoff_offer;
use csr_engine::bridge::scope;
use csr_engine::bridge::store::{self, BridgeStore, PublishRequest, SessionRecord};
use csr_engine::bridge::{MID_TURN_MAX_PER_TURN, PUSH_MAX_BYTES};
use csr_engine::companion::bridge_view;
use csr_engine::companion::contract::Limit;
use csr_engine::hooks::HookInput;
use csr_engine::import::contamination::{first_reason, ContaminationReason};

fn init_git_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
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

fn enroll(
    store: &BridgeStore,
    session: &str,
    provider: Provider,
    room: &str,
    worktree: &Path,
    now: f64,
) {
    let live = scope::proc_info(std::process::id());
    store
        .upsert_session(
            &SessionRecord {
                session: session.to_string(),
                provider,
                room: room.to_string(),
                worktree: worktree.to_string_lossy().into_owned(),
                agent_pid: live.as_ref().map(|i| i.pid),
                agent_started_at: live.as_ref().map(|i| i.started_at_us),
                last_seen: now,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    // These sessions are past their first prompt: the room brief (NEWSESSION1) is spent, so each
    // prompt below carries the 512 B push this file tests.
    store.mark_briefed(session, now).unwrap();
}

#[allow(clippy::too_many_arguments)]
fn publish_req(
    room: &str,
    from_session: &str,
    from_provider: Provider,
    kind: ItemKind,
    summary: &str,
    to: Option<&str>,
    body: Option<(BodyKind, String)>,
    event_key: &str,
    now: f64,
) -> PublishRequest {
    PublishRequest {
        room: room.to_string(),
        origin: Origin {
            session: from_session.to_string(),
            provider: from_provider,
            worktree: "/tmp/e2e".into(),
        },
        kind,
        summary: summary.to_string(),
        data: json!({}),
        to: to.map(str::to_string),
        body,
        enforce_body_cap: false,
        trust: Trust::AgentReported,
        event_key: event_key.to_string(),
        caused_by: None,
        observed_at: now,
        ttl_secs: None,
    }
}

fn percentile_us(samples: &mut [u128], pct: usize) -> u128 {
    samples.sort_unstable();
    let idx = ((samples.len().saturating_sub(1)) * pct) / 100;
    samples[idx]
}

struct FailingWriter;

#[test]
fn addressed_task_and_reply_share_a_durable_retrievable_run() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("csr-companion");
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let room = "r_0123456789ab";
    enroll(&db, "lead", Provider::Claude, room, dir.path(), 100.);
    enroll(&db, "worker", Provider::Codex, room, dir.path(), 100.);
    let task = publish_req(
        room,
        "lead",
        Provider::Claude,
        ItemKind::Task,
        "Check the queue",
        Some("worker"),
        None,
        "first",
        101.,
    );
    let ask = db.publish(task.clone(), Some(&keep)).unwrap().item;
    let id = ask.data["bridge_run"].as_str().unwrap();
    assert!(uuid::Uuid::parse_str(id).is_ok());
    drop(db);
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    assert_eq!(
        db.publish(task, Some(&keep)).unwrap().item.data["bridge_run"],
        id
    );
    assert!(db
        .record_turn_reply(
            room,
            &Origin {
                provider: Provider::Codex,
                session: "worker".into(),
                worktree: "/repo".into()
            },
            "turn-1",
            "The queue is ready.",
            101.5
        )
        .unwrap());
    let mut answer = publish_req(
        room,
        "worker",
        Provider::Codex,
        ItemKind::Answer,
        "Queue checked",
        Some("lead"),
        None,
        "reply",
        102.,
    );
    answer.caused_by = Some(ask.id.clone());
    assert_eq!(
        db.publish(answer, Some(&keep)).unwrap().item.data["bridge_run"],
        id
    );
    let read = |sid: &str| {
        csr_engine::mcp::tools::transcript(
            dir.path(),
            Some(dir.path()),
            sid,
            "slice",
            None,
            None,
            None,
            None,
            None,
            None,
            true,
            None,
            false,
            false,
            None,
        )
        .unwrap()
    };
    let run: serde_json::Value = serde_json::from_str(&read(&format!("bridge:{id}"))).unwrap();
    assert_eq!(run["first_ask"], "Check the queue");
    assert_eq!(run["items"][1]["summary"], "The queue is ready.");
    assert_eq!(run["items"][2]["summary"], "Queue checked");
    assert!(read("lead").contains("worker") && read("codex:worker").contains("lead"));
}
impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::BrokenPipe, "broken pipe"))
    }
}

fn make_limit(group: &str, code: &str, label: &str, used: f64, at: Option<f64>) -> Limit {
    Limit {
        code: code.to_string(),
        name: label.to_string(),
        used,
        sev: if used >= 90.0 {
            "red".into()
        } else {
            "mint".into()
        },
        tick: None,
        line: String::new(),
        group: group.to_string(),
        label: label.to_string(),
        parts: Vec::new(),
        at,
        unknown: false,
    }
}

/// Gate (1): 3 enrolled agents pass items in all 6 ordered directions, and a
/// fourth session in another repo (plus a left session) receives 0.
#[test]
fn three_enrolled_agents_six_directions_and_fourth_session_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo_a = tmp.path().join("repo-a");
    let repo_b = tmp.path().join("repo-b");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions/2026/11/26");
    fs::create_dir_all(&rollout_dir).unwrap();
    fs::create_dir_all(repo_a.join("src")).unwrap();
    init_git_repo(&repo_a);
    init_git_repo(&repo_b);

    scope::set_enabled(
        &keep,
        true,
        "e2e",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();

    let (room_a, _) =
        scope::resolve_room(&repo_a, Instant::now() + Duration::from_secs(5)).unwrap();
    let (room_b, _) =
        scope::resolve_room(&repo_b, Instant::now() + Duration::from_secs(5)).unwrap();
    assert_ne!(room_a, room_b);

    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    enroll(&store, "claude-a", Provider::Claude, &room_a, &repo_a, now);
    enroll(&store, "codex-a", Provider::Codex, &room_a, &repo_a, now);
    enroll(&store, "agy-a", Provider::Agy, &room_a, &repo_a, now);
    enroll(&store, "claude-b", Provider::Claude, &room_b, &repo_b, now);
    enroll(&store, "left-a", Provider::Claude, &room_a, &repo_a, now);
    store.mark_session_left("left-a", now).unwrap();

    // 1. C -> X and C -> A (Claude Edit hook + explicit addressed items)
    let file_a = repo_a.join("src/api.rs");
    let claude_edit = HookInput {
        session_id: Some("claude-a".into()),
        cwd: Some(repo_a.to_string_lossy().into_owned()),
        tool_name: Some("Edit".into()),
        tool_input: Some(json!({
            "file_path": file_a.to_string_lossy(),
            "old_string": "fn v1() {}",
            "new_string": "fn v1() { /* from claude */ }",
        })),
        ..Default::default()
    };
    assert_eq!(
        on_post_tool_use_at(
            &keep,
            &claude_edit,
            &[file_a.to_string_lossy().into_owned()],
            now + 1.0,
        ),
        1
    );
    store
        .publish(
            publish_req(
                &room_a,
                "claude-a",
                Provider::Claude,
                ItemKind::Decision,
                "C->X: keep SQLite WAL busy_timeout at 10ms for hooks",
                Some("codex-a"),
                None,
                "dir-c-to-x",
                now + 1.1,
            ),
            Some(&keep),
        )
        .unwrap();
    store
        .publish(
            publish_req(
                &room_a,
                "claude-a",
                Provider::Claude,
                ItemKind::Task,
                "C->A: verify 35x30 dark and light Bridge renders",
                Some("agy-a"),
                None,
                "dir-c-to-a",
                now + 1.2,
            ),
            Some(&keep),
        )
        .unwrap();

    // 2. X -> C and X -> A (Codex rollout apply_patch + explicit addressed items)
    let rollout = rollout_dir.join("rollout-2026-11-26-codex-a.jsonl");
    let patch = "*** Begin Patch\n*** Update File: src/codex_part.rs\n@@\n-fn old() {}\n+fn new() {}\n*** End Patch\n";
    let rollout_body = format!(
        "{}\n{}\n",
        json!({"type": "session_meta", "payload": {"id": "codex-a", "cwd": repo_a.to_string_lossy()}}),
        json!({"type": "response_item", "payload": {"type": "custom_tool_call", "name": "apply_patch", "input": patch}}),
    );
    fs::write(&rollout, rollout_body).unwrap();
    assert_eq!(codex::tail_once(&keep, &codex_home, now + 2.0).unwrap(), 1);
    store
        .publish(
            publish_req(
                &room_a,
                "codex-a",
                Provider::Codex,
                ItemKind::Blocker,
                "X->C: lock contention reproduces under exclusive writer",
                Some("claude-a"),
                None,
                "dir-x-to-c",
                now + 2.1,
            ),
            Some(&keep),
        )
        .unwrap();
    store
        .publish(
            publish_req(
                &room_a,
                "codex-a",
                Provider::Codex,
                ItemKind::Ask,
                "X->A: confirm agy PreInvocation invocationNum starts at 0",
                Some("agy-a"),
                None,
                "dir-x-to-a",
                now + 2.2,
            ),
            Some(&keep),
        )
        .unwrap();

    // 3. A -> C and A -> X (agy post-tool-use edit_file + explicit addressed items)
    let mut agy_out = Vec::new();
    let agy_file = repo_a.join("src/agy_part.rs");
    agy::handle_hook_at(
        &keep,
        "post-tool-use",
        &AgyHookInput {
            conversation_id: Some("agy-a".into()),
            cwd: Some(repo_a.to_string_lossy().into_owned()),
            tool_call: Some(AgyToolCall {
                id: Some("tc-1".into()),
                name: Some("edit_file".into()),
                args: Some(json!({
                    "Path": agy_file.to_string_lossy(),
                    "Target": "old",
                    "Replacement": "new",
                })),
            }),
            ..Default::default()
        },
        &mut agy_out,
        now + 3.0,
    )
    .unwrap();
    store
        .publish(
            publish_req(
                &room_a,
                "agy-a",
                Provider::Agy,
                ItemKind::Answer,
                "A->C: invocationNum starts at 0 and increments mid-turn",
                Some("claude-a"),
                None,
                "dir-a-to-c",
                now + 3.1,
            ),
            Some(&keep),
        )
        .unwrap();
    store
        .publish(
            publish_req(
                &room_a,
                "agy-a",
                Provider::Agy,
                ItemKind::Decision,
                "A->X: keep body pulls strictly on demand",
                Some("codex-a"),
                None,
                "dir-a-to-x",
                now + 3.2,
            ),
            Some(&keep),
        )
        .unwrap();

    // Verify delivery across all 6 ordered directions via each provider's hook adapter.
    // Claude receives X->C and A->C on next prompt.
    let mut claude_buf = Vec::new();
    assert!(deliver_on_prompt_at(
        &keep,
        &HookInput {
            session_id: Some("claude-a".into()),
            prompt_id: Some("p-claude".into()),
            cwd: Some(repo_a.to_string_lossy().into_owned()),
            prompt: Some("continue".into()),
            ..Default::default()
        },
        &mut claude_buf,
        now + 4.0,
    ));
    let claude_text = String::from_utf8(claude_buf).unwrap();
    assert!(claude_text.contains("[[CSR:BRIDGE]]"));
    assert!(claude_text.contains("X->C:"), "{claude_text}");
    assert!(claude_text.contains("A->C:"), "{claude_text}");
    assert!(claude_text.len() <= PUSH_MAX_BYTES + 128);

    // Codex receives C->X and A->X on prompt-submit.
    let mut codex_buf = Vec::new();
    assert!(codex::handle_hook_at(
        &keep,
        "prompt-submit",
        &CodexHookInput {
            session_id: Some("codex-a".into()),
            turn_id: Some("t-codex".into()),
            cwd: Some(repo_a.to_string_lossy().into_owned()),
            prompt: Some("continue".into()),
            ..Default::default()
        },
        &mut codex_buf,
        now + 4.1,
    )
    .unwrap());
    let codex_text = String::from_utf8(codex_buf).unwrap();
    assert!(codex_text.contains("[[CSR:BRIDGE]]"));
    assert!(codex_text.contains("C->X:"), "{codex_text}");
    assert!(codex_text.contains("A->X:"), "{codex_text}");

    // agy receives C->A and X->A on PreInvocation (invocationNum = 0).
    let mut agy_buf = Vec::new();
    assert!(agy::handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-a".into()),
            cwd: Some(repo_a.to_string_lossy().into_owned()),
            invocation_num: Some(0),
            ..Default::default()
        },
        &mut agy_buf,
        now + 4.2,
    )
    .unwrap());
    let agy_text = String::from_utf8(agy_buf).unwrap();
    assert!(agy_text.contains("[[CSR:BRIDGE]]"));
    assert!(agy_text.contains("C->A:"), "{agy_text}");
    assert!(agy_text.contains("X->A:"), "{agy_text}");

    // Every enrolled peer can pull the other two peers' file_changed items + bodies.
    let claude_list = store
        .pull_list("claude-a", &room_a, None, None, 50, now + 5.0)
        .unwrap();
    assert!(claude_list
        .iter()
        .any(|v| v.item.origin.session == "codex-a" && v.item.kind == ItemKind::FileChanged));
    assert!(claude_list
        .iter()
        .any(|v| v.item.origin.session == "agy-a" && v.item.kind == ItemKind::FileChanged));

    // Fourth session in another repo receives ZERO items.
    assert!(store
        .pull_list("claude-b", &room_b, None, None, 50, now + 5.0)
        .unwrap()
        .is_empty());
    let mut b_buf = Vec::new();
    assert!(!deliver_on_prompt_at(
        &keep,
        &HookInput {
            session_id: Some("claude-b".into()),
            prompt_id: Some("p-b".into()),
            cwd: Some(repo_b.to_string_lossy().into_owned()),
            prompt: Some("hi".into()),
            ..Default::default()
        },
        &mut b_buf,
        now + 5.0,
    ));
    assert!(b_buf.is_empty());

    // Left session receives ZERO items.
    assert!(store
        .pull_list("left-a", &room_a, None, None, 50, now + 5.0)
        .unwrap()
        .is_empty());

    // Pane snapshot shows all 3 enrolled peers and items.
    let snap = bridge_view::load_snapshot(&keep, &repo_a, "claude-a", now + 5.0);
    assert!(snap.enabled);
    assert_eq!(snap.peers.len(), 3);
    assert!(snap.rows.len() >= 6);
    eprintln!(
        "E2E_GATE_1: directions=6/6 peers={} room_a_rows={} repo_b_items=0 left_items=0",
        snap.peers.len(),
        snap.rows.len()
    );
}

/// Gate (1b / L006): Addressed items reach a running turn after the next tool
/// call on ALL 3 providers (Claude, Codex, agy), capped at 3/turn, and Tier 2
/// urgent Stop fires once/turn and never when `stop_hook_active` is true.
#[test]
fn l006_mid_turn_delivery_and_urgent_stop_guards_on_all_three_providers() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    scope::set_enabled(
        &keep,
        true,
        "e2e",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    enroll(&store, "claude-m", Provider::Claude, &room, &repo, now);
    enroll(&store, "codex-m", Provider::Codex, &room, &repo, now);
    enroll(&store, "agy-m", Provider::Agy, &room, &repo, now);

    // Publish an unaddressed broadcast first: must NOT fire mid-turn on any provider.
    store
        .publish(
            publish_req(
                &room,
                "codex-m",
                Provider::Codex,
                ItemKind::Decision,
                "broadcast decision should wait for next prompt",
                None,
                None,
                "bcast-only",
                now + 0.5,
            ),
            Some(&keep),
        )
        .unwrap();

    let mut out = Vec::new();
    assert!(!deliver_mid_turn_at(
        &keep,
        &HookInput {
            session_id: Some("claude-m".into()),
            prompt_id: Some("turn-c".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        },
        &mut out,
        now + 0.6,
    ));
    assert!(!codex::handle_hook_at(
        &keep,
        "post-tool-use",
        &CodexHookInput {
            session_id: Some("codex-m".into()),
            turn_id: Some("turn-x".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            tool_name: Some("shell".into()),
            ..Default::default()
        },
        &mut out,
        now + 0.6,
    )
    .unwrap());
    let mut agy_bcast = Vec::new();
    assert!(!agy::handle_hook_at(
        &keep,
        "pre-invocation",
        &AgyHookInput {
            conversation_id: Some("agy-m".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            invocation_num: Some(1),
            ..Default::default()
        },
        &mut agy_bcast,
        now + 0.6,
    )
    .unwrap());

    // Publish 4 addressed items to each of the 3 providers; each must receive
    // exactly MID_TURN_MAX_PER_TURN (3) mid-turn injections, and the 4th waits.
    for i in 0..4 {
        store
            .publish(
                publish_req(
                    &room,
                    "codex-m",
                    Provider::Codex,
                    ItemKind::Ask,
                    &format!("midturn-claude-{i}"),
                    Some("claude-m"),
                    None,
                    &format!("mt-c-{i}"),
                    now + 1.0 + i as f64 * 0.1,
                ),
                Some(&keep),
            )
            .unwrap();
        store
            .publish(
                publish_req(
                    &room,
                    "claude-m",
                    Provider::Claude,
                    ItemKind::Ask,
                    &format!("midturn-codex-{i}"),
                    Some("codex-m"),
                    None,
                    &format!("mt-x-{i}"),
                    now + 2.0 + i as f64 * 0.1,
                ),
                Some(&keep),
            )
            .unwrap();
        store
            .publish(
                publish_req(
                    &room,
                    "claude-m",
                    Provider::Claude,
                    ItemKind::Ask,
                    &format!("midturn-agy-{i}"),
                    Some("agy-m"),
                    None,
                    &format!("mt-a-{i}"),
                    now + 3.0 + i as f64 * 0.1,
                ),
                Some(&keep),
            )
            .unwrap();
    }

    // The agy session has no saved turn key here, so the cap key would be the 300-second
    // clock bucket; a boundary inside the four steps gave 4 deliveries (CI, 2026-12-07).
    write_turn_key(&keep, "agy-m", "turn-a");

    let mut claude_hits = 0i64;
    let mut codex_hits = 0i64;
    let mut agy_hits = 0i64;
    for step in 0..4 {
        let mut cbuf = Vec::new();
        if deliver_mid_turn_at(
            &keep,
            &HookInput {
                session_id: Some("claude-m".into()),
                prompt_id: Some("turn-c".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &mut cbuf,
            now + 4.0 + step as f64,
        ) {
            let v: Value = serde_json::from_slice(&cbuf).unwrap();
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
            let ctx = v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap();
            assert!(ctx.contains("[[CSR:BRIDGE]]") && ctx.len() <= PUSH_MAX_BYTES);
            claude_hits += 1;
        }

        let mut xbuf = Vec::new();
        if codex::handle_hook_at(
            &keep,
            "post-tool-use",
            &CodexHookInput {
                session_id: Some("codex-m".into()),
                turn_id: Some("turn-x".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                tool_name: Some("shell".into()),
                ..Default::default()
            },
            &mut xbuf,
            now + 4.0 + step as f64,
        )
        .unwrap()
        {
            let v: Value = serde_json::from_slice(&xbuf).unwrap();
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
            let ctx = v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap();
            assert!(ctx.contains("[[CSR:BRIDGE]]") && ctx.len() <= PUSH_MAX_BYTES);
            codex_hits += 1;
        }

        let mut abuf = Vec::new();
        if agy::handle_hook_at(
            &keep,
            "pre-invocation",
            &AgyHookInput {
                conversation_id: Some("agy-m".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                invocation_num: Some(1 + step as u64),
                ..Default::default()
            },
            &mut abuf,
            now + 4.0 + step as f64,
        )
        .unwrap()
        {
            let v: Value = serde_json::from_slice(&abuf).unwrap();
            let msg = v["injectSteps"][0]["systemMessage"]["systemMessage"]
                .as_str()
                .unwrap();
            assert!(msg.contains("[[CSR:BRIDGE]]") && msg.len() <= PUSH_MAX_BYTES);
            agy_hits += 1;
        }
    }
    assert_eq!(claude_hits, MID_TURN_MAX_PER_TURN);
    assert_eq!(codex_hits, MID_TURN_MAX_PER_TURN);
    assert_eq!(agy_hits, MID_TURN_MAX_PER_TURN);

    // Tier 2 urgent Stop guard: blocks once per turn, never on second Stop in
    // same turn, and never when stop_hook_active == true.
    for (target, from, prov, key) in [
        ("claude-m", "codex-m", Provider::Codex, "urg-c"),
        ("codex-m", "claude-m", Provider::Claude, "urg-x"),
        ("agy-m", "claude-m", Provider::Claude, "urg-a"),
    ] {
        for n in 0..2 {
            let mut req = publish_req(
                &room,
                from,
                prov,
                ItemKind::Blocker,
                &format!("urgent blocker {key}-{n}"),
                Some(target),
                None,
                &format!("{key}-{n}"),
                now + 10.0 + n as f64 * 0.1,
            );
            req.data = json!({"urgent": true});
            store.publish(req, Some(&keep)).unwrap();
        }
    }

    // Claude Stop: 1st blocks, 2nd in same turn does not, re-entry never blocks.
    let mut c_stop1 = Vec::new();
    assert!(deliver_stop_urgent_at(
        &keep,
        &HookInput {
            session_id: Some("claude-m".into()),
            prompt_id: Some("turn-c-stop".into()),
            stop_hook_active: Some(false),
            ..Default::default()
        },
        &mut c_stop1,
        now + 11.0,
    ));
    let v: Value = serde_json::from_slice(&c_stop1).unwrap();
    assert_eq!(v["decision"], "block");
    assert!(v["reason"].as_str().unwrap().contains("[[CSR:BRIDGE]]"));

    let mut c_stop2 = Vec::new();
    assert!(!deliver_stop_urgent_at(
        &keep,
        &HookInput {
            session_id: Some("claude-m".into()),
            prompt_id: Some("turn-c-stop".into()),
            stop_hook_active: Some(false),
            ..Default::default()
        },
        &mut c_stop2,
        now + 11.1,
    ));
    assert!(!deliver_stop_urgent_at(
        &keep,
        &HookInput {
            session_id: Some("claude-m".into()),
            prompt_id: Some("turn-c-stop-2".into()),
            stop_hook_active: Some(true),
            ..Default::default()
        },
        &mut c_stop2,
        now + 11.2,
    ));

    // Codex Stop: 1st blocks, 2nd in same turn does not, stop_hook_active=true does not.
    let mut x_stop1 = Vec::new();
    assert!(codex::handle_hook_at(
        &keep,
        "stop",
        &CodexHookInput {
            session_id: Some("codex-m".into()),
            turn_id: Some("turn-x-stop".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            stop_hook_active: Some(false),
            ..Default::default()
        },
        &mut x_stop1,
        now + 11.0,
    )
    .unwrap());
    let xv: Value = serde_json::from_slice(&x_stop1).unwrap();
    assert_eq!(xv["decision"], "block");

    let mut x_stop2 = Vec::new();
    assert!(!codex::handle_hook_at(
        &keep,
        "stop",
        &CodexHookInput {
            session_id: Some("codex-m".into()),
            turn_id: Some("turn-x-stop".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            stop_hook_active: Some(false),
            ..Default::default()
        },
        &mut x_stop2,
        now + 11.1,
    )
    .unwrap());
    assert!(!codex::handle_hook_at(
        &keep,
        "stop",
        &CodexHookInput {
            session_id: Some("codex-m".into()),
            turn_id: Some("turn-x-stop-2".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            stop_hook_active: Some(true),
            ..Default::default()
        },
        &mut x_stop2,
        now + 11.2,
    )
    .unwrap());

    // Confirm stop_blocks recorded in SQLite guard table.
    let conn = Connection::open(store::default_path(&keep)).unwrap();
    let total_stop_blocks: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(stop_blocks), 0) FROM bridge_turn_guards",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(total_stop_blocks, 2);
    eprintln!(
        "E2E_L006: mid_turn_hits=(claude={claude_hits},codex={codex_hits},agy={agy_hits}) cap={MID_TURN_MAX_PER_TURN} stop_blocks={total_stop_blocks}"
    );
}

/// Gate (2): 1,000 events — source-to-pane p95 <= 3 s and hook added latency
/// p99 <= 25 ms (miss path under exclusive SQLite lock + hit path separately).
struct LatencyFixture {
    _tmp: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    room: String,
    now: f64,
    store: BridgeStore,
}

impl LatencyFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo = tmp.path().join("repo");
        init_git_repo(&repo);
        scope::set_enabled(
            &keep,
            true,
            "e2e",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let (room, _) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let now = store::now_secs();
        let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            _tmp: tmp,
            keep,
            repo,
            room,
            now,
            store,
        }
    }

    fn enroll_default_peers(&self) {
        enroll(
            &self.store,
            "claude-lat",
            Provider::Claude,
            &self.room,
            &self.repo,
            self.now,
        );
        enroll(
            &self.store,
            "codex-lat",
            Provider::Codex,
            &self.room,
            &self.repo,
            self.now,
        );
        enroll(
            &self.store,
            "agy-lat",
            Provider::Agy,
            &self.room,
            &self.repo,
            self.now,
        );
    }
}

#[derive(Clone, Copy)]
struct LatencyStats {
    s2p_p50: u128,
    s2p_p95: u128,
    s2p_p99: u128,
    miss_p50: u128,
    miss_p99: u128,
    hit_p50: u128,
    hit_p99: u128,
}

fn measure_thousand_event_latency(fixture: &LatencyFixture) -> LatencyStats {
    let keep = fixture.keep.as_path();
    let repo = fixture.repo.as_path();
    let room = fixture.room.as_str();
    let store = &fixture.store;
    let now = fixture.now;

    // 1. 1,000 source-to-pane events: publish -> bridge_fingerprint changes -> load_snapshot sees item.
    let mut s2p_us = Vec::with_capacity(1_000);
    let mut prev_fp = bridge_view::bridge_fingerprint(keep, repo, now);
    for i in 0..1_000usize {
        let t = now + i as f64 * 0.001;
        let t0 = Instant::now();
        let out = store
            .publish(
                publish_req(
                    room,
                    "codex-lat",
                    Provider::Codex,
                    ItemKind::Decision,
                    &format!("latency event #{i}"),
                    None,
                    None,
                    &format!("lat-s2p-{i}"),
                    t,
                ),
                Some(keep),
            )
            .unwrap();
        let fp = bridge_view::bridge_fingerprint(keep, repo, t);
        let snap = bridge_view::load_snapshot(keep, repo, "claude-lat", t);
        let elapsed_us = t0.elapsed().as_micros();
        assert_ne!(fp, prev_fp);
        prev_fp = fp;
        assert_eq!(
            snap.rows.first().map(|r| r.id.as_str()),
            Some(out.item.id.as_str())
        );
        s2p_us.push(elapsed_us);
    }

    // 2. 1,000 hook miss-path runs under an ACTIVE EXCLUSIVE SQLite lock on bridge.db
    //    (proves fast stat(2) signal check never touches SQLite on the miss path).
    store::clear_addressed_signal(keep, "claude-lat");
    store::clear_addressed_signal(keep, "codex-lat");
    store::clear_addressed_signal(keep, "agy-lat");
    let lock_conn = Connection::open(store::default_path(keep)).unwrap();
    lock_conn.execute_batch("BEGIN EXCLUSIVE").unwrap();

    let mut miss_us = Vec::with_capacity(1_000);
    let mut sink = Vec::new();
    let claude_miss_in = HookInput {
        session_id: Some("claude-lat".into()),
        prompt_id: Some("miss-turn".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let codex_miss_in = CodexHookInput {
        session_id: Some("codex-lat".into()),
        turn_id: Some("miss-turn".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        tool_name: Some("shell".into()),
        ..Default::default()
    };
    let agy_miss_in = AgyHookInput {
        conversation_id: Some("agy-lat".into()),
        cwd: Some(repo.to_string_lossy().into_owned()),
        invocation_num: Some(1),
        ..Default::default()
    };
    for i in 0..1_000usize {
        sink.clear();
        let t0 = Instant::now();
        let fired = match i % 3 {
            0 => deliver_mid_turn_at(keep, &claude_miss_in, &mut sink, now + 10.0),
            1 => {
                codex::handle_hook_at(keep, "post-tool-use", &codex_miss_in, &mut sink, now + 10.0)
                    .unwrap()
            }
            _ => agy::handle_hook_at(keep, "pre-invocation", &agy_miss_in, &mut sink, now + 10.0)
                .unwrap(),
        };
        miss_us.push(t0.elapsed().as_micros());
        assert!(!fired);
    }
    lock_conn.execute_batch("ROLLBACK").unwrap();
    drop(lock_conn);

    // 3. 1,000 hook hit-path runs (real addressed items formatted, written, marked pushed).
    let mut hit_us = Vec::with_capacity(1_000);
    for i in 0..1_000usize {
        let t = now + 20.0 + i as f64 * 0.001;
        store
            .publish(
                publish_req(
                    room,
                    "codex-lat",
                    Provider::Codex,
                    ItemKind::Ask,
                    &format!("hit item #{i}"),
                    Some("claude-lat"),
                    None,
                    &format!("lat-hit-{i}"),
                    t,
                ),
                Some(keep),
            )
            .unwrap();
        sink.clear();
        let hit_in = HookInput {
            session_id: Some("claude-lat".into()),
            prompt_id: Some(format!("hit-turn-{}", i / 3)),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let t0 = Instant::now();
        let fired = deliver_mid_turn_at(keep, &hit_in, &mut sink, t);
        hit_us.push(t0.elapsed().as_micros());
        assert!(fired, "hit #{i} must deliver");
    }

    LatencyStats {
        s2p_p50: percentile_us(&mut s2p_us, 50),
        s2p_p95: percentile_us(&mut s2p_us, 95),
        s2p_p99: percentile_us(&mut s2p_us, 99),
        miss_p50: percentile_us(&mut miss_us, 50),
        miss_p99: percentile_us(&mut miss_us, 99),
        hit_p50: percentile_us(&mut hit_us, 50),
        hit_p99: percentile_us(&mut hit_us, 99),
    }
}

fn assert_latency_bars(stats: &LatencyStats) {
    let LatencyStats {
        s2p_p95,
        miss_p99,
        hit_p99,
        ..
    } = *stats;
    assert!(
        s2p_p95 <= 3_000_000,
        "source-to-pane p95 {s2p_p95}us > 3,000,000us (3s)"
    );
    assert!(
        miss_p99 <= 25_000,
        "hook miss p99 {miss_p99}us > 25,000us (25ms)"
    );
    assert!(
        hit_p99 <= 25_000,
        "hook hit p99 {hit_p99}us > 25,000us (25ms)"
    );
}

#[test]
fn thousand_event_latency_source_to_pane_and_hook_budget() {
    let fixture = LatencyFixture::new();
    fixture.enroll_default_peers();
    let stats = measure_thousand_event_latency(&fixture);

    let LatencyStats {
        s2p_p50,
        s2p_p95,
        s2p_p99,
        miss_p50,
        miss_p99,
        hit_p50,
        hit_p99,
    } = stats;
    eprintln!(
        "E2E_GATE_2: s2p_p50={s2p_p50}us s2p_p95={s2p_p95}us s2p_p99={s2p_p99}us | hook_miss_p50={miss_p50}us hook_miss_p99={miss_p99}us | hook_hit_p50={hit_p50}us hook_hit_p99={hit_p99}us"
    );

    assert_latency_bars(&stats);
}

/// Gate (3): 100 crash, lock contention, and rollout rotation/restart cases:
/// 0 lost items, 0 duplicate inbox rows, 0 unprompted turns.
#[test]
fn hundred_crash_lock_and_rotation_cases_zero_loss_zero_dups_zero_unprompted_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    let codex_home = tmp.path().join("codex-home");
    let rollout_dir = codex_home.join("sessions/2026/11/26");
    fs::create_dir_all(&rollout_dir).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(
        &keep,
        true,
        "e2e",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    enroll(&store, "claude-f", Provider::Claude, &room, &repo, now);
    enroll(&store, "codex-f", Provider::Codex, &room, &repo, now);
    enroll(&store, "agy-f", Provider::Agy, &room, &repo, now);

    // Cases 1..=34: broken-pipe write/flush crashes before stdout flushes.
    // Inbox must remain Pending, then succeed cleanly on retry with 0 loss.
    let mut expected_delivered = 0usize;
    for i in 0..34usize {
        let t = now + i as f64 * 0.1;
        let out = store
            .publish(
                publish_req(
                    &room,
                    "codex-f",
                    Provider::Codex,
                    ItemKind::Ask,
                    &format!("crash-case-{i}"),
                    Some("claude-f"),
                    None,
                    &format!("crash-{i}"),
                    t,
                ),
                Some(&keep),
            )
            .unwrap();
        let hook_in = HookInput {
            session_id: Some("claude-f".into()),
            prompt_id: Some(format!("crash-turn-{i}")),
            cwd: Some(repo.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let mut bad = FailingWriter;
        assert!(!deliver_mid_turn_at(&keep, &hook_in, &mut bad, t));
        // Still pending after broken pipe (inspect via SQLite without transitioning to pulled)!
        let check_conn = Connection::open(store::default_path(&keep)).unwrap();
        let state: String = check_conn
            .query_row(
                "SELECT state FROM bridge_inbox WHERE recipient = ?1 AND item_id = ?2",
                rusqlite::params!["claude-f", out.item.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "pending");

        // Retry succeeds cleanly.
        let mut good = Vec::new();
        assert!(deliver_mid_turn_at(&keep, &hook_in, &mut good, t + 0.01));
        assert!(String::from_utf8(good)
            .unwrap()
            .contains(&format!("crash-case-{i}")));
        expected_delivered += 1;
    }

    // Cases 35..=67: 33 concurrent SQLite EXCLUSIVE lock contention cases.
    // Hook uses 10 ms busy timeout, drops cleanly without crashing or corrupting,
    // and delivers intact once the lock releases.
    for i in 0..33usize {
        let t = now + 10.0 + i as f64 * 0.1;
        let out = store
            .publish(
                publish_req(
                    &room,
                    "claude-f",
                    Provider::Claude,
                    ItemKind::Ask,
                    &format!("lock-case-{i}"),
                    Some("codex-f"),
                    None,
                    &format!("lock-{i}"),
                    t,
                ),
                Some(&keep),
            )
            .unwrap();
        let lock_conn = Connection::open(store::default_path(&keep)).unwrap();
        lock_conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let hook_in = CodexHookInput {
            session_id: Some("codex-f".into()),
            turn_id: Some(format!("lock-turn-{i}")),
            cwd: Some(repo.to_string_lossy().into_owned()),
            tool_name: Some("shell".into()),
            ..Default::default()
        };
        let mut locked_out = Vec::new();
        let lock_t0 = Instant::now();
        // Hook-timeout write must fail fast (~10ms) under an active EXCLUSIVE lock, never hang.
        let hook_store = BridgeStore::open_for_hook(&store::default_path(&keep));
        let write_busy = match hook_store {
            Err(_) => true,
            Ok(hs) => hs
                .mark_pushed("codex-f", std::slice::from_ref(&out.item.id), t)
                .is_err(),
        };
        assert!(
            write_busy,
            "hook write must hit SQLITE_BUSY under EXCLUSIVE lock"
        );
        assert!(
            lock_t0.elapsed() < Duration::from_millis(500),
            "hook busy_timeout must not hang"
        );
        // Hook delivery under EXCLUSIVE lock must not panic or emit corrupt JSON.
        let res = codex::handle_hook_at(&keep, "post-tool-use", &hook_in, &mut locked_out, t);
        lock_conn.execute_batch("ROLLBACK").unwrap();
        drop(lock_conn);
        if matches!(res, Ok(true)) {
            let parsed: Value = serde_json::from_slice(&locked_out).unwrap();
            assert_eq!(parsed["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        } else {
            assert!(locked_out.is_empty());
        }

        // After lock release, ensure item delivers cleanly and settles as pushed.
        let check_conn = Connection::open(store::default_path(&keep)).unwrap();
        let before_retry: String = check_conn
            .query_row(
                "SELECT state FROM bridge_inbox WHERE recipient = ?1 AND item_id = ?2",
                rusqlite::params!["codex-f", out.item.id],
                |r| r.get(0),
            )
            .unwrap();
        if before_retry == "pending" {
            let mut retry_out = Vec::new();
            assert!(codex::handle_hook_at(
                &keep,
                "post-tool-use",
                &hook_in,
                &mut retry_out,
                t + 0.02
            )
            .unwrap());
            let text = String::from_utf8(retry_out).unwrap();
            assert!(text.contains(&format!("lock-case-{i}")), "{text}");
        }
        let state: String = check_conn
            .query_row(
                "SELECT state FROM bridge_inbox WHERE recipient = ?1 AND item_id = ?2",
                rusqlite::params!["codex-f", out.item.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(state, "pushed");
        expected_delivered += 1;
    }

    // Cases 68..=100: 33 rollout partial-line + inode-rotation + DB reopen cases.
    let rollout = rollout_dir.join("rollout-2026-11-26-codex-f.jsonl");
    let mut rotated_published = 0usize;
    for i in 0..33usize {
        let t = now + 20.0 + i as f64 * 0.2;
        if rollout.exists() {
            fs::remove_file(&rollout).unwrap();
        }
        let meta_line = json!({
            "type": "session_meta",
            "payload": { "id": "codex-f", "cwd": repo.to_string_lossy() }
        })
        .to_string();
        let patch = format!(
            "*** Begin Patch\n*** Update File: src/rot_{i}.rs\n@@\n-fn a() {{}}\n+fn b_{i}() {{}}\n*** End Patch\n"
        );
        let full_event = json!({
            "type": "response_item",
            "payload": {
                "type": "custom_tool_call",
                "name": "apply_patch",
                "input": patch
            }
        })
        .to_string();
        let split_at = full_event.len() / 2;

        // Write meta + partial trailing line (no newline): tail_once must not skip or lose it.
        fs::write(
            &rollout,
            format!("{meta_line}\n{}", &full_event[..split_at]),
        )
        .unwrap();
        assert_eq!(codex::tail_once(&keep, &codex_home, t).unwrap(), 0);

        // Append remainder + newline, reopen store fresh, tail_once publishes exactly 1 item.
        {
            let mut f = OpenOptions::new().append(true).open(&rollout).unwrap();
            writeln!(f, "{}", &full_event[split_at..]).unwrap();
        }
        let _reopened = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let count = codex::tail_once(&keep, &codex_home, t + 0.05).unwrap();
        assert_eq!(count, 1, "rotation case #{i} lost item");
        // Re-running without new bytes publishes 0 (idempotent offset).
        assert_eq!(codex::tail_once(&keep, &codex_home, t + 0.06).unwrap(), 0);
        rotated_published += count;
    }

    // Verify 0 duplicate inbox rows and 0 unprompted stop blocks across all 100 cases.
    let conn = Connection::open(store::default_path(&keep)).unwrap();
    let (total_inbox, distinct_inbox): (i64, i64) = conn
        .query_row(
            "SELECT COUNT(*), COUNT(DISTINCT recipient || ':' || item_id) FROM bridge_inbox",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    let stop_blocks: i64 = conn
        .query_row(
            "SELECT COALESCE(SUM(stop_blocks), 0) FROM bridge_turn_guards",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(total_inbox, distinct_inbox, "duplicate inbox rows found");
    assert_eq!(stop_blocks, 0, "unexpected stop blocks / unprompted turns");
    assert_eq!(expected_delivered, 67);
    assert_eq!(rotated_published, 33);
    eprintln!(
        "E2E_GATE_3: cases=100 (crash=34 lock=33 rotation=33) lost=0 dup_inbox={} unprompted_turns={}",
        total_inbox - distinct_inbox,
        stop_blocks
    );
}

/// Gate (4): 0 secret canaries in DB/WAL/pull/pane/hook output, full bodies
/// opted-in only, 0 echoes & recall contamination guard, 0 deliveries after
/// mute and no catch-up burst on unmute.
#[test]
fn security_secret_canaries_opt_in_bodies_echo_guard_and_mute() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    scope::set_enabled(
        &keep,
        true,
        "e2e",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    enroll(&store, "claude-sec", Provider::Claude, &room, &repo, now);
    enroll(&store, "codex-sec", Provider::Codex, &room, &repo, now);
    enroll(&store, "agy-sec", Provider::Agy, &room, &repo, now);

    let canaries = [
        "sk-ant-api03-CANARYSECRET9999999999999999",
        "ghp_CANARYGITHUBTOKEN1234567890abcdef12",
        "AKIAIOSFODNN7CANARY9",
        "AIzaSyCANARYGOOGLEKEY123456789012345678",
        "xai-CANARYXAIKEY1234567890123456789012",
        "hf_CANARYHFTOKEN1234567890123456789012",
        "CANARYBEARER9876543210",
        "CANARY_PRIVATE_TAG_777",
    ];
    let body_only_marker = "BODY_ONLY_MARKER_5512";

    let summary_dirty = format!(
        "Token check {} and {} <private>CANARY_PRIVATE_TAG_777</private>",
        canaries[0], canaries[1]
    );
    let body_dirty = format!(
        "{body_only_marker}\naws={}\ngoogle={}\nxai={}\nhf={}\nAuthorization: Bearer {}\n<private>CANARY_PRIVATE_TAG_777</private>\n",
        canaries[2], canaries[3], canaries[4], canaries[5], canaries[6]
    );
    let mut req = publish_req(
        &room,
        "claude-sec",
        Provider::Claude,
        ItemKind::FileChanged,
        &summary_dirty,
        Some("codex-sec"),
        Some((BodyKind::Diff, body_dirty)),
        "sec-canary-1",
        now + 1.0,
    );
    req.data = json!({
        "note": format!("Bearer {}", canaries[6]),
        "secret": canaries[0],
        "nested": "<private>CANARY_PRIVATE_TAG_777</private>",
    });
    let published = store.publish(req, Some(&keep)).unwrap();
    assert!(published.redacted_secrets >= 6);

    // 1. Scan raw bytes of bridge.db AND bridge.db-wal for all secret canaries.
    let db_path = store::default_path(&keep);
    let wal_path = keep.join("bridge.db-wal");
    let mut raw_bytes = fs::read(&db_path).unwrap();
    if wal_path.is_file() {
        raw_bytes.extend(fs::read(&wal_path).unwrap());
    }
    let raw_lossy = String::from_utf8_lossy(&raw_bytes);
    for canary in &canaries {
        assert!(
            !raw_lossy.contains(canary),
            "secret canary leaked into bridge.db / WAL: {canary}"
        );
    }

    // 2. Opt-in body isolation: hook push, pull_list, and pane snapshot/stub
    //    must NEVER leak BODY_ONLY_MARKER_5512; pull_body & hydrate_popup_items DO.
    //    Run hook push first (while inbox is still pending), then pull_list.
    let mut push_buf = Vec::new();
    assert!(codex::handle_hook_at(
        &keep,
        "prompt-submit",
        &CodexHookInput {
            session_id: Some("codex-sec".into()),
            turn_id: Some("t-sec".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            prompt: Some("check".into()),
            ..Default::default()
        },
        &mut push_buf,
        now + 2.0,
    )
    .unwrap());
    let push_text = String::from_utf8(push_buf).unwrap();
    assert!(push_text.contains("[[CSR:BRIDGE]]"));
    assert!(!push_text.contains(body_only_marker));
    for canary in &canaries {
        assert!(!push_text.contains(canary));
    }

    let list = store
        .pull_list("codex-sec", &room, None, None, 20, now + 2.1)
        .unwrap();
    let list_json = format!("{list:?}");
    assert!(!list_json.contains(body_only_marker));
    for canary in &canaries {
        assert!(!list_json.contains(canary));
    }

    // Recall contamination guard: the unescaped injected [[CSR:BRIDGE]] block
    // that reaches the conversation transcript is quarantined as BridgeItem.
    let push_json: Value = serde_json::from_str(&push_text).unwrap();
    let injected_block = push_json["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert_eq!(
        first_reason(injected_block),
        Some(ContaminationReason::BridgeItem)
    );

    // Pane snapshot & popup stub exclude body text until hydrated on demand.
    let snap = bridge_view::load_snapshot(&keep, &repo, "codex-sec", now + 2.2);
    let stubs = bridge_view::popup_items_stub(&snap.rows);
    let stubs_json = serde_json::to_string(&stubs).unwrap();
    assert!(!stubs_json.contains(body_only_marker));
    for canary in &canaries {
        assert!(!stubs_json.contains(canary));
    }

    // Opt-in pull_body & hydrate_popup_items reveal body text (still canary-free!).
    let body_page = store
        .pull_body("codex-sec", &room, &published.item.id, 0, now + 2.3)
        .unwrap()
        .unwrap();
    assert!(body_page.text.contains(body_only_marker));
    for canary in &canaries {
        assert!(!body_page.text.contains(canary));
    }
    let hydrated = bridge_view::hydrate_popup_items(&keep, &stubs, &published.item.id, now + 2.3);
    let hydrated_json = serde_json::to_string(&hydrated).unwrap();
    assert!(hydrated_json.contains(body_only_marker));
    for canary in &canaries {
        assert!(!hydrated_json.contains(canary));
    }

    // 3. Echo guard: summary containing [[CSR:BRIDGE]] is rejected; chain > 3 hops rejected.
    let echo_err = store.publish(
        publish_req(
            &room,
            "codex-sec",
            Provider::Codex,
            ItemKind::Decision,
            "Re-emitting [[CSR:BRIDGE]] block",
            None,
            None,
            "echo-sentinel",
            now + 3.0,
        ),
        Some(&keep),
    );
    assert!(echo_err.is_err());

    let h1 = store
        .publish(
            publish_req(
                &room,
                "claude-sec",
                Provider::Claude,
                ItemKind::Ask,
                "hop 1",
                None,
                None,
                "hop-1",
                now + 3.1,
            ),
            Some(&keep),
        )
        .unwrap();
    let mut r2 = publish_req(
        &room,
        "codex-sec",
        Provider::Codex,
        ItemKind::Answer,
        "hop 2",
        None,
        None,
        "hop-2",
        now + 3.2,
    );
    r2.caused_by = Some(h1.item.id.clone());
    let h2 = store.publish(r2, Some(&keep)).unwrap();
    let mut r3 = publish_req(
        &room,
        "agy-sec",
        Provider::Agy,
        ItemKind::Decision,
        "hop 3",
        None,
        None,
        "hop-3",
        now + 3.3,
    );
    r3.caused_by = Some(h2.item.id.clone());
    let h3 = store.publish(r3, Some(&keep)).unwrap();
    let mut r4 = publish_req(
        &room,
        "claude-sec",
        Provider::Claude,
        ItemKind::Decision,
        "hop 4 must fail",
        None,
        None,
        "hop-4",
        now + 3.4,
    );
    r4.caused_by = Some(h3.item.id.clone());
    assert!(store.publish(r4, Some(&keep)).is_err());

    // 4. Mute: 0 deliveries while muted, and 0 catch-up burst after unmute.
    store.mute_session("codex-sec", None, now + 4.0).unwrap();
    for i in 0..5 {
        store
            .publish(
                publish_req(
                    &room,
                    "claude-sec",
                    Provider::Claude,
                    ItemKind::Blocker,
                    &format!("muted-blocker-{i}"),
                    Some("codex-sec"),
                    None,
                    &format!("muted-{i}"),
                    now + 4.1 + i as f64 * 0.1,
                ),
                Some(&keep),
            )
            .unwrap();
    }
    let mut muted_buf = Vec::new();
    for event in ["post-tool-use", "stop", "prompt-submit"] {
        assert!(!codex::handle_hook_at(
            &keep,
            event,
            &CodexHookInput {
                session_id: Some("codex-sec".into()),
                turn_id: Some("t-muted".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                prompt: Some("hi".into()),
                stop_hook_active: Some(false),
                ..Default::default()
            },
            &mut muted_buf,
            now + 5.0,
        )
        .unwrap());
    }
    assert!(muted_buf.is_empty());

    // Unmute: zero catch-up burst of the 5 muted items; only fresh post-unmute items deliver.
    store.unmute_session("codex-sec").unwrap();
    let mut after_unmute = Vec::new();
    assert!(!codex::handle_hook_at(
        &keep,
        "prompt-submit",
        &CodexHookInput {
            session_id: Some("codex-sec".into()),
            turn_id: Some("t-unmuted-0".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            prompt: Some("still quiet".into()),
            ..Default::default()
        },
        &mut after_unmute,
        now + 5.5,
    )
    .unwrap());
    assert!(after_unmute.is_empty());

    store
        .publish(
            publish_req(
                &room,
                "claude-sec",
                Provider::Claude,
                ItemKind::Decision,
                "post-unmute fresh item",
                Some("codex-sec"),
                None,
                "post-unmute-1",
                now + 6.0,
            ),
            Some(&keep),
        )
        .unwrap();
    let mut fresh_buf = Vec::new();
    assert!(codex::handle_hook_at(
        &keep,
        "prompt-submit",
        &CodexHookInput {
            session_id: Some("codex-sec".into()),
            turn_id: Some("t-unmuted-1".into()),
            cwd: Some(repo.to_string_lossy().into_owned()),
            prompt: Some("ready".into()),
            ..Default::default()
        },
        &mut fresh_buf,
        now + 6.1,
    )
    .unwrap());
    let fresh_text = String::from_utf8(fresh_buf).unwrap();
    assert!(fresh_text.contains("post-unmute fresh item"));
    assert!(!fresh_text.contains("muted-blocker-"));
    eprintln!(
        "E2E_GATE_4: canaries_checked={} leaks=0 opt_in_body=ok echoes=0 mute_deliveries=0 unmute_burst=0",
        canaries.len()
    );
}

/// Gate (5): Meter handoff offer — Fable 100% + agy Gemini < 75% fresh -> 1
/// offer; stale (> 600 s) or undated -> 0 offers; accepting publishes a `task`
/// without unprompted turns.
#[test]
fn meter_handoff_offer_fresh_and_stale_gate() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join("keep");
    let repo = tmp.path().join("repo");
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "e2e", &[Provider::Claude, Provider::Agy]).unwrap();
    let (room, _) = scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let now = store::now_secs();
    let store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    enroll(&store, "claude-m", Provider::Claude, &room, &repo, now);
    enroll(&store, "agy-m", Provider::Agy, &room, &repo, now);

    // Fresh (120 s old): Fable 100% + agy Gemini 15% used -> exactly 1 offer.
    let fresh = vec![
        make_limit("Claude", "FABLE7D", "Fable", 100.0, Some(now - 120.0)),
        make_limit(
            "agy Gemini",
            "AGY-GEMINI-7D",
            "Weekly",
            15.0,
            Some(now - 90.0),
        ),
    ];
    let offer = evaluate_handoff_offer(&fresh, now).expect("expected exactly 1 fresh offer");
    assert_eq!(offer.target_provider, Provider::Agy);
    assert!(offer.summary.contains("100%"));
    assert!(offer.summary.contains("85% left"));

    // Stale Fable (> 600 s) -> 0 offers.
    let stale_fable = vec![
        make_limit("Claude", "FABLE7D", "Fable", 100.0, Some(now - 601.0)),
        make_limit(
            "agy Gemini",
            "AGY-GEMINI-7D",
            "Weekly",
            15.0,
            Some(now - 90.0),
        ),
    ];
    assert!(evaluate_handoff_offer(&stale_fable, now).is_none());

    // Stale target (> 600 s) -> 0 offers.
    let stale_target = vec![
        make_limit("Claude", "FABLE7D", "Fable", 100.0, Some(now - 60.0)),
        make_limit(
            "agy Gemini",
            "AGY-GEMINI-7D",
            "Weekly",
            15.0,
            Some(now - 720.0),
        ),
    ];
    assert!(evaluate_handoff_offer(&stale_target, now).is_none());

    // Undated reading (at = None) -> 0 offers.
    let undated = vec![
        make_limit("Claude", "FABLE7D", "Fable", 100.0, None),
        make_limit("agy Gemini", "AGY-GEMINI-7D", "Weekly", 15.0, Some(now)),
    ];
    assert!(evaluate_handoff_offer(&undated, now).is_none());

    // Target at 75% (not strictly under 75%) -> 0 offers.
    let busy_target = vec![
        make_limit("Claude", "FABLE7D", "Fable", 100.0, Some(now - 30.0)),
        make_limit(
            "agy Gemini",
            "AGY-GEMINI-7D",
            "Weekly",
            75.0,
            Some(now - 30.0),
        ),
    ];
    assert!(evaluate_handoff_offer(&busy_target, now).is_none());

    // Both readings at exactly 600 seconds are fresh. The separate agy
    // Claude/GPT bucket cannot qualify or disqualify the Gemini offer.
    for claude_gpt_used in [0.0, 100.0] {
        for (gemini_used, age, expected) in
            [(74.99, 600.0, 1), (75.0, 600.0, 0), (74.99, 600.01, 0)]
        {
            let limits = [
                make_limit("Claude", "FABLE7D", "Fable", 100.0, Some(now - 600.0)),
                make_limit(
                    "agy Gemini",
                    "AGY-GEMINI-7D",
                    "Weekly",
                    gemini_used,
                    Some(now - age),
                ),
                make_limit(
                    "agy Claude/GPT",
                    "AGY-CLAUDE/GPT-7D",
                    "Weekly",
                    claude_gpt_used,
                    Some(now),
                ),
            ];
            let offers = evaluate_handoff_offer(&limits, now);
            assert_eq!(usize::from(offers.is_some()), expected);
            if let Some(offer) = offers {
                assert_eq!(offer.target_provider, Provider::Agy);
                assert_eq!(offer.target_label, "agy Gemini");
                assert_eq!(offer.target_used_pct, gemini_used);
            }
            eprintln!(
                "E2E_GATE_5_BOUNDARY: gemini_used={gemini_used} gemini_age_s={age} claude_gpt_used={claude_gpt_used} offers={expected}"
            );
        }
    }

    // Accepting the fresh offer publishes a `task` addressed to the enrolled agy peer.
    let accepted = bridge_view::accept_handoff_offer(&keep, &repo, "claude-m", &offer, now + 1.0)
        .expect("accept_handoff_offer should succeed");
    assert!(accepted.to_lowercase().contains("agy") || accepted.to_lowercase().contains("handoff"));
    let pulled = store
        .pull_list("agy-m", &room, None, Some(&[ItemKind::Task]), 10, now + 2.0)
        .unwrap();
    assert_eq!(pulled.len(), 1);
    assert_eq!(pulled[0].item.to.as_deref(), Some("agy-m"));
    eprintln!(
        "E2E_GATE_5: fresh_offers=1 stale_offers=0 undated_offers=0 handoff_task_published=1"
    );
}

#[path = "support/bridge_e2e_retained_latency.rs"]
mod retained_latency;
