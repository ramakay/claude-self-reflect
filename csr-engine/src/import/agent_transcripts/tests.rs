use super::*;
use crate::{
    bridge::{
        item::Provider,
        scope,
        store::{self, BridgeStore, SessionRecord},
    },
    embeddings::EmbeddingEngine,
    search::SearchEngine,
};
use rusqlite::Connection;
use serde_json::json;
use std::{fs, sync::Arc};

fn view(projects: &Path, data: &Path, id: &str, kind: &str) -> String {
    crate::mcp::tools::transcript(
        projects,
        Some(data),
        id,
        kind,
        None,
        None,
        None,
        None,
        (kind == "grep").then_some("queue"),
        None,
        false,
        None,
        false,
        false,
        None,
    )
    .unwrap()
}

#[test]
fn deleted_codex_rollout_opens_in_native_views() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let projects = dir.join("projects");
    let path = dir.join("rollout-sample.jsonl");
    let rows = [
        json!({"type":"session_meta","payload":{"id":"codex-fixture","cwd":"/repo"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Check the queue please"}]}}),
        json!({"type":"response_item","payload":{"type":"function_call","name":"Read","call_id":"a","arguments":"{\"file_path\":\"queue.rs\"}"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"The queue is empty."}]}}),
    ];
    fs::write(
        &path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    let db = Storage::open_memory().unwrap();
    capture_codex(&db, dir, &projects, &path).unwrap();
    fs::remove_file(path).unwrap();
    for id in ["codex:codex-fixture", "codex-fixture"] {
        assert!(view(&projects, dir, id, "yourasks").contains("Check the queue"));
        assert!(view(&projects, dir, id, "slice").contains("Read"));
        assert!(view(&projects, dir, id, "grep").contains("queue"));
    }
}

fn var(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    while v >= 128 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
    out
}
fn wire(n: u64, data: &[u8]) -> Vec<u8> {
    [var(n * 8 + 2), var(data.len() as u64), data.to_vec()].concat()
}
fn fixture(path: &Path, workspace: &Path, question: &str) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch("pragma journal_mode=wal; create table steps(idx integer primary key,step_type integer,step_payload blob); create table trajectory_metadata_blob(id text,data blob);").unwrap();
    db.execute(
        "insert into trajectory_metadata_blob values('main',?)",
        [wire(
            7,
            format!("file://{}", workspace.display()).as_bytes(),
        )],
    )
    .unwrap();
    db.execute(
        "insert into steps values(0,14,?)",
        [wire(19, &wire(2, question.as_bytes()))],
    )
    .unwrap();
    db.execute(
        "insert into steps values(1,15,?)",
        [wire(20, &wire(1, b"The queue is drained."))],
    )
    .unwrap();
    db
}

#[test]
fn bridge_agy_wal_is_readable_and_sanitized_reader_is_excluded() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let projects = data.join("projects");
    let keep = data.join("csr-companion");
    let db = Arc::new(Storage::open_memory().unwrap());
    let engine = Engine::from_parts_with_index_dir(
        db.clone(),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(tokio::sync::RwLock::new(SearchEngine::new(64))),
        projects.clone(),
        data.join("index"),
    );
    scope::set_enabled(&keep, true, "test", &[Provider::Agy]).unwrap();
    let bridge = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let id = "agy-fixture";
    bridge
        .upsert_session(
            &SessionRecord {
                session: id.into(),
                provider: Provider::Agy,
                room: "room".into(),
                worktree: "/repo".into(),
                agent_pid: None,
                agent_started_at: None,
                last_seen: 1.,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    let secret = format!("ghp_{}", "a".repeat(36));
    let source = data.join("agy-fixture.db");
    let conn = fixture(
        &source,
        Path::new("/repo"),
        &format!("Check the queue {secret}"),
    );
    conn.execute(
        "insert into steps values(2,14,?)",
        [wire(19, &wire(2, b"[[CSR:BRIDGE]] echo-canary"))],
    )
    .unwrap();
    assert!(capture(&engine, &source, "agy").unwrap());
    let result = view(&projects, data, "agy:agy-fixture", "yourasks");
    assert!(result.contains("Check the queue"), "{result}");
    assert!(!result.contains(&secret) && !result.contains("echo-canary"));
    let stored: String = db
        .with_connection(|c| {
            Ok(c.query_row(
                "select group_concat(content) from chunks where source='agy_conversation'",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(
        stored.contains("queue") && !stored.contains(&secret) && !stored.contains("echo-canary")
    );
    let reader = data.join("reader.db");
    let _r = fixture(&reader, &keep.join("neon/work"), "reader-only");
    assert!(!capture(&engine, &reader, "agy").unwrap());
    assert!(db.mirror_row("agent-agy/reader.jsonl").unwrap().is_none());
}
