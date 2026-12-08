use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

use csr_engine::bridge::{
    feed::{collect, FeedOptions},
    item::{item_id, ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use serde_json::{json, Value};

#[test]
fn cli_answer_matches_by_thread_when_its_parent_is_missing() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let repo = home.join("repo");
    fs::create_dir(&repo).unwrap();
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .env("HOME", &home)
            .status()
            .unwrap()
            .success(),
        "fixture git init"
    );
    let keep = home.join(".claude-self-reflect/csr-companion");
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let parent_process = scope::proc_info(std::process::id()).unwrap();
    let author = Origin {
        provider: Provider::Codex,
        session: "cli-answer-author".into(),
        worktree: worktree.clone(),
    };
    let now = store::now_secs();
    store::explicit_join(
        &db,
        &room,
        &author,
        Some((parent_process.pid, parent_process.started_at_us)),
        now,
    )
    .unwrap();
    let peer = Origin {
        provider: Provider::Codex,
        session: "cli-answer-peer".into(),
        worktree,
    };
    db.publish(
        PublishRequest {
            room: room.clone(),
            origin: peer.clone(),
            kind: ItemKind::Ask,
            summary: "Thread question".into(),
            data: json!({"thread": "cli-thread"}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "cli-thread-ask".into(),
            caused_by: None,
            observed_at: now - 1.,
            ttl_secs: None,
        },
        Some(&keep),
    )
    .unwrap();

    let parent = item_id(&room, &peer.session, ItemKind::Decision, "never-published");
    let result = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .current_dir(&repo)
        .env_clear()
        .env("HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .args([
            "companion",
            "bridge",
            "publish",
            "--kind",
            "answer",
            "--summary",
            "Thread answer",
            "--data",
            r#"{"thread":"cli-thread"}"#,
            "--caused-by",
            &parent,
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "CLI answer publishes");
    let answer: Value = serde_json::from_slice(&result.stdout).unwrap();
    let answer_id = answer["id"].as_str().unwrap();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    let stored_parent: Option<String> = conn
        .query_row(
            "SELECT caused_by FROM bridge_items WHERE id = ?1",
            [answer_id],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        stored_parent.as_deref() == Some(parent.as_str()),
        "CLI parent retained"
    );
    let feed = collect(
        &keep,
        Some(&db),
        &room,
        FeedOptions::default(),
        store::now_secs(),
    )
    .unwrap();
    let ask = feed.rows.iter().find(|row| row.kind == "ask").unwrap();
    assert_eq!(
        ask.state.as_deref(),
        Some("answered"),
        "CLI thread ask state"
    );
    assert!(ask.proof.as_deref() == Some(answer_id), "CLI answer proof");
    assert_eq!(feed.ask_stats.answered_count, 1);
    assert_eq!(feed.ask_stats.owed_count, 0);
}
