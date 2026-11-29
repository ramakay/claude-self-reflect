use super::*;

#[test]
fn message_commands_bind_to_the_enrolled_ancestor_and_keep_its_room() {
    use csr_engine::bridge::{item::Provider, scope, store};

    let f = Fixture::new();
    let now = store::now_secs();
    let (room, worktree) =
        scope::resolve_room(&f.repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let parent = scope::proc_info(std::process::id()).unwrap();
    scope::set_enabled(&f.keep, true, "test", &[Provider::Codex]).unwrap();
    let db = store::BridgeStore::open(&store::default_path(&f.keep)).unwrap();
    for (session, pid, started_at) in [
        ("cli-author", Some(parent.pid), Some(parent.started_at_us)),
        ("cli-peer", None, None),
    ] {
        db.upsert_session(
            &store::SessionRecord {
                session: session.into(),
                provider: Provider::Codex,
                room: room.clone(),
                worktree: worktree.clone(),
                agent_pid: pid,
                agent_started_at: started_at,
                last_seen: now,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    }
    let message = |args: &[&str]| -> Value {
        let out = f
            .cli()
            .current_dir(&f.root)
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .args(args)
            .output()
            .unwrap();
        serde_json::from_str(&ok(out)).unwrap()
    };
    let path = f.root.join("decision.txt");
    fs::write(&path, "The CLI and MCP share the bound store.").unwrap();
    let item = message(&[
        "publish",
        "--kind",
        "decision",
        "--summary",
        "CLI decision",
        "--data",
        r#"{"thread":"cli-test"}"#,
        "--to",
        "cli-peer",
        "--body-file",
        path.to_str().unwrap(),
        "--body-kind",
        "file",
        "--ttl-secs",
        "172800",
        "--event-key",
        "cli-proof",
    ]);
    assert_eq!(item["room"], room);
    assert_eq!(item["recipients"], 1);
    let id = item["id"].as_str().unwrap();
    let list = message(&[
        "pull",
        "--kinds",
        "decision,task",
        "--limit",
        "5",
        "--since",
        "1",
        "--thread",
        "cli-test",
    ]);
    assert_eq!(list["session"], "cli-author");
    assert_eq!(list["items"][0]["item"]["id"], id);
    let read = message(&["read", id, "--offset", "4"]);
    assert_eq!(read["text"], "CLI and MCP share the bound store.");
    assert_eq!(message(&["ack", id])["acked"], 0);
    let status = message(&["status", "--json"]);
    assert_eq!(status["db_bytes"], fs::metadata(db.path()).unwrap().len());
    assert!(status["db_bytes"].as_u64().unwrap() > 0);
    let disabled = f
        .cli()
        .env("CSR_NO_BRIDGE", "1")
        .args(["read", id])
        .output()
        .unwrap();
    assert!(!disabled.status.success());
    assert!(String::from_utf8_lossy(&disabled.stderr).contains("disabled"));
}
