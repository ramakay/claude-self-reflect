//! Read back search through the executable named by agy's standalone MCP registration.
#![cfg(unix)]

#[path = "support/temp_home.rs"]
mod temp_home;

use csr_engine::{
    bridge::setup_agy, import::ConversationChunk, provenance::Speaker, storage::Storage,
};
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[tokio::test]
#[ignore = "requires the offline FastEmbed model cache"]
async fn registered_agy_search_answers_a_query_without_bridge_permissions() {
    let home = temp_home::tempdir().unwrap();
    let root = home.path();
    temp_home::copy_embedding_cache(root);
    let binary = Path::new(env!("CARGO_BIN_EXE_csr-engine"));
    assert!(!setup_agy::mcp_file(root).exists());
    println!("Before registration: MCP, hooks and permissions absent.");
    assert!(setup_agy::install_search_into(root, binary).unwrap());
    let config: Value =
        serde_json::from_slice(&std::fs::read(setup_agy::mcp_file(root)).unwrap()).unwrap();
    let server = &config["mcpServers"][setup_agy::AGY_MCP_NAME];
    let registered = server["command"].as_str().unwrap();
    assert_eq!(Path::new(registered), binary.canonicalize().unwrap());
    assert!(!setup_agy::settings_file(root).exists());
    assert!(!setup_agy::hooks_file(root).exists());
    println!("After registration: {config}");
    let db = root.join(".claude-self-reflect/csr-engine.db");
    let canary = "synthetic-parity-search-canary";
    Storage::open(&db)
        .unwrap()
        .insert_chunk(
            &ConversationChunk {
                id: "agy-search-fixture-chunk".into(),
                conversation_id: "agy:fixture-search-session".into(),
                project_name: "fixture-search".into(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: format!("The test decision is {canary}."),
                message_count: 1,
                summary: None,
                author: Speaker::User,
                seq: 0,
                is_sidechain: false,
            },
            &[0.0; 384],
        )
        .unwrap();

    let mut child = tokio::process::Command::new(registered)
        .env_clear()
        .env("HOME", root)
        .env("PATH", "/usr/bin:/bin")
        .env("CSR_NO_AGY", "1")
        .env("CSR_NO_BRIDGE", "1")
        .env("CSR_NO_DAEMON", "1")
        .env("CSR_NO_DAEMON_PROXY", "1")
        .env("CSR_NO_AI_NARRATIVES", "1")
        .env("CSR_MESSAGE_PARTS", "0")
        .env("HF_HUB_OFFLINE", "1")
        .env("HF_ENDPOINT", "http://127.0.0.1:1")
        .current_dir(root)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"agy-search-fixture","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"csr_quick_check","arguments":{"query":canary,"exact":[canary],"project":"all"}}}),
    ] {
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let Some(id) = request.get("id") else {
            continue;
        };
        let line = tokio::time::timeout(Duration::from_secs(30), output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(&reply["id"], id, "{reply}");
        assert!(reply.get("error").is_none(), "{reply}");
        if id == 2 {
            let body = reply["result"]["content"][0]["text"].as_str().unwrap();
            assert!(
                body.contains(canary) && body.contains("fixture-search-session"),
                "{body}"
            );
            println!("MCP search reply: {body}");
        }
    }
    drop(input);
    assert!(tokio::time::timeout(Duration::from_secs(30), child.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    assert!(!setup_agy::settings_file(root).exists());
}
