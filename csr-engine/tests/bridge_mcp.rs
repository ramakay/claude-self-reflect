//! End-to-end in-process MCP (`CsrServer::serve_io`) and CLI tests for the
//! CSR live bridge tools (`csr_bridge_publish`, `csr_bridge_pull`,
//! `csr_bridge_ack`, `csr_bridge_mute`).

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::RwLock;

use csr_engine::bridge::item::{Origin, Provider};
use csr_engine::bridge::scope::{self, ProcInfo};
use csr_engine::bridge::store::{self, BridgeStore};
use csr_engine::bridge::{MAX_BODY_BYTES, PULL_PAGE_BYTES};
use csr_engine::embeddings::EmbeddingEngine;
use csr_engine::mcp::CsrServer;
use csr_engine::search::SearchEngine;
use csr_engine::storage::Storage;

struct ChildGuard(std::process::Child);

#[path = "support/bridge_goal_declarations.rs"]
mod goal_declarations;

#[path = "support/lead_handoff.rs"]
mod lead_handoff;

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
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

fn make_server(data_dir: &Path, chain: Option<Vec<ProcInfo>>) -> CsrServer {
    let storage = Arc::new(Storage::open_memory().unwrap());
    let embeddings = Arc::new(EmbeddingEngine::disabled());
    let search = Arc::new(RwLock::new(SearchEngine::new(16)));
    let srv = CsrServer::new(
        storage,
        embeddings,
        search,
        data_dir.join("projects"),
        data_dir.join("index-v3"),
        None,
        None,
    );
    match chain {
        Some(c) => srv.with_bridge_chain_for_test(c),
        None => srv,
    }
}

async fn run_rpc_session(server: CsrServer, calls: &[Value]) -> Vec<Value> {
    let (server_io, client_io) = tokio::io::duplex(1 << 20);
    let server_task = tokio::spawn(async move {
        let (read, write) = tokio::io::split(server_io);
        if let Ok(running) = server.serve_io(read, write).await {
            let _ = running.waiting().await;
        }
    });

    let (read, mut write) = tokio::io::split(client_io);
    let mut lines = BufReader::new(read).lines();

    let init = json!({
        "jsonrpc": "2.0",
        "id": "init",
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "bridge-test", "version": "1.0"}
        }
    });
    write
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    write.flush().await.unwrap();
    let _init_reply = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    let initialized = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    write
        .write_all(format!("{initialized}\n").as_bytes())
        .await
        .unwrap();
    write.flush().await.unwrap();

    let mut replies = Vec::with_capacity(calls.len());
    for req in calls {
        write
            .write_all(format!("{req}\n").as_bytes())
            .await
            .unwrap();
        write.flush().await.unwrap();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("MCP server timed out")
            .unwrap()
            .expect("MCP server closed stream");
        replies.push(serde_json::from_str(&line).unwrap());
    }

    server_task.abort();
    replies
}

fn tool_text(reply: &Value) -> Value {
    let text = reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("expected tool text in {reply}"));
    serde_json::from_str(text).unwrap_or_else(|e| panic!("invalid JSON tool text {text:?}: {e}"))
}

#[tokio::test]
async fn default_tools_stay_at_16_when_bridge_off_and_gain_6_tools_when_enabled() {
    assert_eq!(CsrServer::tool_count(), 16);
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path();
    let keep = data_dir.join("csr-companion");

    let list_req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});

    // Off by default -> 16 tools.
    let off_replies =
        run_rpc_session(make_server(data_dir, None), std::slice::from_ref(&list_req)).await;
    let off_tools = off_replies[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(off_tools.len(), 16);
    assert!(!off_tools
        .iter()
        .any(|t| t["name"].as_str().unwrap().starts_with("csr_bridge_")));

    // Opted in also exposes the room handoff.
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
    let on_replies =
        run_rpc_session(make_server(data_dir, None), std::slice::from_ref(&list_req)).await;
    let on_tools = on_replies[0]["result"]["tools"].as_array().unwrap();
    assert_eq!(on_tools.len(), 22);
    let mut bridge_names: Vec<&str> = on_tools
        .iter()
        .filter_map(|t| t["name"].as_str())
        .filter(|n| n.starts_with("csr_bridge_"))
        .collect();
    bridge_names.sort();
    assert_eq!(
        bridge_names,
        [
            "csr_bridge_ack",
            "csr_bridge_mute",
            "csr_bridge_publish",
            "csr_bridge_pull",
            "csr_bridge_status",
            "csr_bridge_take_lead",
        ]
    );
}

#[tokio::test]
async fn two_bound_sessions_publish_pull_page_ack_mute_and_reject_unbound_or_impersonation() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let keep = data_dir.join("csr-companion");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();

    let (room, worktree) =
        scope::resolve_room(&repo, std::time::Instant::now() + Duration::from_secs(5)).unwrap();
    let child_b = ChildGuard(Command::new("sleep").arg("60").spawn().unwrap());
    let proc_a = scope::proc_info(std::process::id()).expect("self proc_info");
    let proc_b = scope::proc_info(child_b.0.id()).expect("child proc_info");

    let bridge_store = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    store::explicit_join(
        &bridge_store,
        &room,
        &Origin {
            provider: Provider::Claude,
            session: "claude-a".into(),
            worktree: worktree.clone(),
        },
        Some((proc_a.pid, proc_a.started_at_us)),
        now,
    )
    .unwrap();
    store::explicit_join(
        &bridge_store,
        &room,
        &Origin {
            provider: Provider::Agy,
            session: "agy-b".into(),
            worktree,
        },
        Some((proc_b.pid, proc_b.started_at_us)),
        now,
    )
    .unwrap();
    drop(bridge_store);

    let chain_a = vec![ProcInfo {
        pid: proc_a.pid,
        ppid: 1,
        started_at_us: proc_a.started_at_us,
        comm: "claude".into(),
    }];
    let chain_b = vec![ProcInfo {
        pid: proc_b.pid,
        ppid: 1,
        started_at_us: proc_b.started_at_us,
        comm: "agy".into(),
    }];
    let chain_unbound = vec![ProcInfo {
        pid: 99_999,
        ppid: 1,
        started_at_us: 999_999,
        comm: "codex".into(),
    }];

    // 1. Session A publishes a file_changed item with 25 KiB diff body containing a secret canary.
    let canary = format!("ghp_{}", "M4n5B6v7".repeat(5));
    let mut big_body = format!("+const TOKEN = \"{canary}\";\n");
    big_body.push_str(&"x".repeat(25_000));
    let pub_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_a.clone())),
        &[json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "csr_bridge_publish",
                "arguments": {
                    "kind": "file_changed",
                    "summary": format!("Updated auth.rs carrying {canary}"),
                    "data": {"path": "src/auth.rs"},
                    "body": big_body,
                    "body_kind": "diff",
                    "event_key": "edit-1"
                }
            }
        })],
    )
    .await;
    let pub_json = tool_text(&pub_replies[0]);
    assert_eq!(pub_json["created"], true);
    assert_eq!(pub_json["recipients"], 1);
    assert!(pub_json["redacted_secrets"].as_u64().unwrap() >= 2);
    let item_id = pub_json["id"].as_str().unwrap().to_string();

    // 2. Session B lists items, pages the 25 KiB body in 16 KiB slices, acks, then mutes.
    let b_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_b.clone())),
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "csr_bridge_pull", "arguments": {}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "csr_bridge_pull", "arguments": {"id": item_id, "offset": 0}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {"name": "csr_bridge_pull", "arguments": {"id": item_id, "offset": PULL_PAGE_BYTES}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {"name": "csr_bridge_ack", "arguments": {"ids": [item_id]}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {"name": "csr_bridge_mute", "arguments": {"muted": true}}
            }),
        ],
    )
    .await;

    let list = tool_text(&b_replies[0]);
    assert_eq!(list["session"], "agy-b");
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["item"]["id"], item_id);
    assert!(!list.to_string().contains(&canary), "canary leaked in list");

    let page1 = tool_text(&b_replies[1]);
    assert_eq!(page1["offset"], 0);
    assert_eq!(page1["next_offset"], PULL_PAGE_BYTES);
    assert_eq!(page1["text"].as_str().unwrap().len(), PULL_PAGE_BYTES);
    assert!(!page1["text"].as_str().unwrap().contains(&canary));
    assert!(b_replies[1].to_string().len() < 20 * 1024);

    let page2 = tool_text(&b_replies[2]);
    assert_eq!(page2["offset"], PULL_PAGE_BYTES);
    assert!(page2["next_offset"].is_null());
    assert!(!page2["text"].as_str().unwrap().is_empty());

    assert_eq!(tool_text(&b_replies[3])["acked"], 1);
    assert_eq!(tool_text(&b_replies[4])["muted"], true);

    // 3. While B is muted, A's next publish fans out to 0 recipients.
    let while_muted = run_rpc_session(
        make_server(&data_dir, Some(chain_a.clone())),
        &[json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "csr_bridge_publish",
                "arguments": {"kind": "blocker", "summary": "Blocked during mute", "data": {"step":"build"}, "event_key": "m1"}
            }
        })],
    )
    .await;
    assert_eq!(tool_text(&while_muted[0])["recipients"], 0);

    let bodyless_id = tool_text(&while_muted[0])["id"].clone();
    let pull = |id: Value| {
        json!({"jsonrpc":"2.0","id":8,"method":"tools/call",
            "params":{"name":"csr_bridge_pull","arguments":{"id":id}}})
    };
    let reads = run_rpc_session(
        make_server(&data_dir, Some(chain_a.clone())),
        &[pull(bodyless_id.clone()), pull(json!(item_id))],
    )
    .await;
    let bodyless = tool_text(&reads[0]);
    assert_eq!(bodyless["summary"], "Blocked during mute");
    assert_eq!(bodyless["kind"], "blocker");
    assert_eq!(bodyless["data"], json!({"step": "build"}));
    assert_eq!(bodyless["origin"]["session"], "claude-a");
    assert!(bodyless.get("text").is_none());
    let with_body = tool_text(&reads[1]);
    assert_eq!(with_body["data"]["path"], "src/auth.rs");
    assert_eq!(with_body["kind"], "file_changed");
    assert_eq!(with_body["text"], page1["text"]);

    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let mut caller = db.session_by_id("claude-a").unwrap().unwrap();
    caller.room = "different-room".into();
    db.upsert_session(&caller, true).unwrap();
    let denied = run_rpc_session(make_server(&data_dir, Some(chain_a)), &[pull(bodyless_id)]).await;
    assert_eq!(denied[0]["error"]["code"], -32602);

    // 4. Unbound caller is strictly rejected; extra identity fields, `turn` kind, and >64 KiB body fail.
    let unbound_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_unbound)),
        &[json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {"name": "csr_bridge_pull", "arguments": {}}
        })],
    )
    .await;
    assert!(
        unbound_replies[0]["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("not bound"),
        "expected unbound error: {}",
        unbound_replies[0]
    );

    let bad_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_b)),
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_publish",
                    "arguments": {"kind": "decision", "summary": "Spoof", "origin": "claude-a"}
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_publish",
                    "arguments": {"kind": "turn", "summary": "Hook-only kind"}
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_publish",
                    "arguments": {"kind": "decision", "summary": "Too big", "body": "a".repeat(MAX_BODY_BYTES + 10)}
                }
            }),
        ],
    )
    .await;
    for reply in &bad_replies {
        let is_err = reply.get("error").is_some() || reply["result"]["isError"] == true;
        assert!(is_err, "expected error: {reply}");
    }
}

#[tokio::test]
async fn codex_under_claude_binds_after_enrollment_and_pulls_its_addressed_item() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let keep = data_dir.join("csr-companion");
    let repo = tmp.path().join("repo");
    let claude_sessions = tmp.path().join("claude-sessions");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&claude_sessions).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Codex]).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).expect("test git room");

    let child = ChildGuard(Command::new("sleep").arg("60").spawn().unwrap());
    let claude = ProcInfo {
        comm: "claude".into(),
        ..scope::proc_info(std::process::id()).expect("outer process")
    };
    let codex = ProcInfo {
        comm: "codex".into(),
        ..scope::proc_info(child.0.id()).expect("inner process")
    };
    let chain = vec![codex.clone(), claude.clone()];
    let claude_id = "outer-claude";
    let codex_id = "inner-codex";
    std::fs::write(
        claude_sessions.join(format!("{}.json", claude.pid)),
        json!({"pid": claude.pid, "sessionId": claude_id, "cwd": repo}).to_string(),
    )
    .unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let now = store::now_secs();
    let claude_origin = Origin {
        provider: Provider::Claude,
        session: claude_id.into(),
        worktree: worktree.clone(),
    };
    store::explicit_join(
        &db,
        &room,
        &claude_origin,
        Some((claude.pid, claude.started_at_us)),
        now,
    )
    .unwrap();

    // The MCP child may start before the Codex SessionStart hook completes.
    let bind_with_inherited_claude_env = || {
        scope::bind_mcp_with(
            &db,
            &chain,
            Some(&claude_sessions),
            Some(claude_id),
            Some(&repo),
            now,
        )
    };
    assert!(matches!(
        bind_with_inherited_claude_env(),
        scope::BindResult::Unbound { .. }
    ));

    // SessionStart enrolls the hook's session ID with the shared Codex parent.
    let codex_origin = Origin {
        provider: Provider::Codex,
        session: codex_id.into(),
        worktree,
    };
    assert!(store::ensure_enrolled(
        &db,
        &room,
        &codex_origin,
        Some((codex.pid, codex.started_at_us)),
        now,
    )
    .unwrap());
    assert_eq!(
        bind_with_inherited_claude_env(),
        scope::BindResult::Bound(scope::BoundCaller {
            room: room.clone(),
            origin: codex_origin,
        })
    );

    let publish = |to, summary| {
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "csr_bridge_publish",
                "arguments": {"kind": "task", "summary": summary, "to": to}
            }
        })
    };
    let sent = run_rpc_session(
        make_server(&data_dir, Some(vec![claude])),
        &[publish(codex_id, "Review the bridge change")],
    )
    .await;
    let sent = tool_text(&sent[0]);
    assert_eq!(sent["recipients"], 1);
    let item_id = sent["id"].as_str().unwrap();
    let deliveries = || db.pull_list(claude_id, &room, None, None, 20, store::now_secs());
    assert_eq!(
        deliveries().unwrap()[0].deliveries[0].state.as_str(),
        "pending"
    );

    let codex_replies = run_rpc_session(
        make_server(&data_dir, Some(chain)),
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "csr_bridge_pull", "arguments": {}}
            }),
            publish(claude_id, "Review complete"),
        ],
    )
    .await;
    let pulled = tool_text(&codex_replies[0]);
    assert_eq!(pulled["session"], codex_id);
    assert_eq!(pulled["items"][0]["item"]["id"], item_id);
    assert_eq!(pulled["items"][0]["deliveries"][0]["recipient"], codex_id);
    assert_eq!(pulled["items"][0]["deliveries"][0]["state"], "pulled");

    let response = tool_text(&codex_replies[1]);
    assert_eq!(response["recipients"], 1);
    let persisted = deliveries().unwrap();
    assert_eq!(persisted[0].deliveries[0].recipient, codex_id);
    assert_eq!(persisted[0].deliveries[0].state.as_str(), "pulled");
    assert_eq!(persisted[1].item.id, response["id"].as_str().unwrap());
    assert_eq!(persisted[1].item.origin.session, codex_id);
    assert_eq!(persisted[1].item.origin.provider, Provider::Codex);
}

#[test]
fn companion_bridge_cli_toggle_join_status_leave_and_csr_tool_suppression() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .arg("companion")
            .arg("bridge")
            .args(args)
            .env("HOME", &home)
            .env_remove("CSR_NO_BRIDGE")
            .output()
            .unwrap()
    };

    let on = run(&["on"]);
    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );

    let joined = run(&[
        "join",
        "--provider",
        "codex",
        "--session",
        "codex-cli-1",
        "--cwd",
        repo.to_str().unwrap(),
    ]);
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let j: Value = serde_json::from_slice(&joined.stdout).unwrap();
    assert_eq!(j["joined"], true);
    assert_eq!(j["provider"], "codex");

    let status = run(&["status", "--cwd", repo.to_str().unwrap(), "--json"]);
    assert!(status.status.success());
    let s: Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(s["enabled"], true);
    assert_eq!(s["room_peers"], 1);

    let left = run(&["leave", "--session", "codex-cli-1"]);
    assert!(left.status.success());

    let off = run(&["off"]);
    assert!(off.status.success());
    let status2 = run(&["status", "--cwd", repo.to_str().unwrap(), "--json"]);
    let s2: Value = serde_json::from_slice(&status2.stdout).unwrap();
    assert_eq!(s2["enabled"], false);
    assert_eq!(s2["room_peers"], 0);
}

#[tokio::test]
async fn codex_app_server_first_call_enrolls_once_rebinds_and_rejects_non_agent_or_hijack() {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());
    struct CodexHomeGuard {
        prev: Option<std::ffi::OsString>,
        _guard: std::sync::MutexGuard<'static, ()>,
    }
    impl CodexHomeGuard {
        fn set(path: &Path) -> Self {
            let guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let prev = std::env::var_os("CODEX_HOME");
            std::env::set_var("CODEX_HOME", path);
            Self {
                prev,
                _guard: guard,
            }
        }
    }
    impl Drop for CodexHomeGuard {
        fn drop(&mut self) {
            match self.prev.take() {
                Some(v) => std::env::set_var("CODEX_HOME", v),
                None => std::env::remove_var("CODEX_HOME"),
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let keep = data_dir.join("csr-companion");
    let repo = tmp.path().join("repo");
    let codex_home = tmp.path().join("codex-home");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&codex_home).unwrap();
    init_git_repo(&repo);
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let (room, _) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).expect("test git room");

    let _codex_home = CodexHomeGuard::set(&codex_home);
    let state_db = rusqlite::Connection::open(codex_home.join("state_5.sqlite")).unwrap();
    state_db
        .execute_batch(
            "CREATE TABLE threads (id TEXT, cwd TEXT, rollout_path TEXT, archived INTEGER);",
        )
        .unwrap();
    for (id, source) in [
        ("work-1", json!("vscode")),
        ("work-2", json!("vscode")),
        ("sub-1", json!({"subagent": "review"})),
    ] {
        let rollout = codex_home.join(format!("rollout-{id}.jsonl"));
        std::fs::write(
            &rollout,
            format!(
                "{}\n",
                json!({"type": "session_meta", "payload": {"id": id, "source": source}})
            ),
        )
        .unwrap();
        state_db
            .execute(
                "INSERT INTO threads VALUES (?1, ?2, ?3, 0)",
                (id, repo.to_str().unwrap(), rollout.to_str().unwrap()),
            )
            .unwrap();
    }
    drop(state_db);

    let spawn_app_server = || {
        ChildGuard(
            Command::new("yes")
                .arg0("codex")
                .arg("app-server")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let app1_child = spawn_app_server();
    let app2_child = spawn_app_server();
    let zsh_child = ChildGuard(Command::new("sleep").arg("60").spawn().unwrap());

    let app1_proc = scope::proc_info(app1_child.0.id()).expect("app1 proc");
    let app2_proc = scope::proc_info(app2_child.0.id()).expect("app2 proc");
    let zsh_proc = scope::proc_info(zsh_child.0.id()).expect("zsh proc");
    let chain_app1 = vec![ProcInfo {
        comm: "codex".into(),
        ..app1_proc.clone()
    }];
    let chain_app2 = vec![ProcInfo {
        comm: "codex".into(),
        ..app2_proc.clone()
    }];
    let chain_zsh = vec![ProcInfo {
        comm: "zsh".into(),
        ..zsh_proc.clone()
    }];

    // 1. First call from app-server thread enrolls once and binds; second call rebinds same session.
    let replies = run_rpc_session(
        make_server(&data_dir, Some(chain_app1.clone())),
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_pull",
                    "arguments": {},
                    "_meta": {"threadId": "work-1"}
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_publish",
                    "arguments": {"kind": "decision", "summary": "First call enrolled"},
                    "_meta": {"threadId": "work-1"}
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_pull",
                    "arguments": {},
                    "_meta": {"threadId": "work-1"}
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_pull",
                    "arguments": {},
                    "_meta": {"threadId": "sub-1", "sessionId": "work-1"}
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "csr_bridge_pull",
                    "arguments": {},
                    "_meta": {"threadId": "sub-1"}
                }
            }),
        ],
    )
    .await;

    assert_eq!(tool_text(&replies[0])["session"], "work-1");
    assert_eq!(tool_text(&replies[1])["created"], true);
    assert_eq!(tool_text(&replies[2])["session"], "work-1");
    for idx in [3, 4] {
        assert_eq!(replies[idx]["error"]["code"], -32602);
        assert!(replies[idx]["error"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("Session is not bound"));
    }

    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let work1 = db.session_by_id("work-1").unwrap().unwrap();
    assert_eq!(work1.room, room);
    assert_eq!(work1.agent_pid, Some(app1_proc.pid));
    assert_eq!(work1.agent_started_at, Some(app1_proc.started_at_us));
    assert!(db.session_by_id("sub-1").unwrap().is_none());

    // 2. Non-agent ancestry stays unbound and never enrolls.
    let zsh_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_zsh)),
        &[json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "csr_bridge_pull",
                "arguments": {},
                "_meta": {"threadId": "work-2"}
            }
        })],
    )
    .await;
    assert_eq!(zsh_replies[0]["error"]["code"], -32602);
    assert!(zsh_replies[0]["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("Session is not bound"));
    assert!(db.session_by_id("work-2").unwrap().is_none());

    // 3. Another live app-server cannot impersonate or hijack work-1.
    let hijack_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_app2)),
        &[json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "csr_bridge_pull",
                "arguments": {},
                "_meta": {"threadId": "work-1"}
            }
        })],
    )
    .await;
    assert_eq!(hijack_replies[0]["error"]["code"], -32602);
    assert!(hijack_replies[0]["error"]["message"]
        .as_str()
        .unwrap_or("")
        .contains("Session is not bound"));
    assert_eq!(
        db.session_by_id("work-1").unwrap().unwrap().agent_pid,
        Some(app1_proc.pid)
    );

    // 4. Existing hook-enrolled session on the same app-server binds cleanly without re-enrolling.
    let hook_room = csr_engine::bridge::item::room_id("/hook-repo/.git");
    let hook_origin = Origin {
        provider: Provider::Codex,
        session: "hook-1".into(),
        worktree: "/hook-repo".into(),
    };
    assert!(store::ensure_enrolled(
        &db,
        &hook_room,
        &hook_origin,
        Some((app1_proc.pid, app1_proc.started_at_us)),
        100.0,
    )
    .unwrap());
    let hook_replies = run_rpc_session(
        make_server(&data_dir, Some(chain_app1)),
        &[json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "csr_bridge_pull",
                "arguments": {},
                "_meta": {"threadId": "hook-1", "sessionId": "hook-1"}
            }
        })],
    )
    .await;
    assert_eq!(tool_text(&hook_replies[0])["session"], "hook-1");
    assert_eq!(db.session_by_id("hook-1").unwrap().unwrap().room, hook_room);
}
