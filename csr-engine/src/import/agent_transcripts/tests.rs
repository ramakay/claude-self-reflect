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

#[path = "watch_replay.rs"]
mod watch_replay;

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
    let vendor = dir.join(".codex/sessions/2026/11/27");
    fs::create_dir_all(&vendor).unwrap();
    let path = vendor.join("rollout-sample-codex-fixture.jsonl");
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
    let mut paths = crate::companion::paths::Paths::new(dir.into());
    paths.db = dir.join("test.db");
    let mut pane = pane_source::View::default();
    let sid = "codex:codex-fixture";
    assert!(fs::read_to_string(pane.refresh(&paths, sid).unwrap())
        .unwrap()
        .contains("Check the queue"));
    capture_codex(&db, dir, &projects, &path).unwrap();
    let mirror = crate::mirror::transcripts_dir(dir).join("agent-codex/codex-fixture.jsonl.zst");
    assert!(source_note(&mirror, Some(dir))
        .unwrap()
        .contains("still present"));
    fs::remove_file(path).unwrap();
    assert!(fs::read_to_string(pane.refresh(&paths, sid).unwrap())
        .unwrap()
        .contains("The queue is empty."));
    assert!(source_note(&mirror, Some(dir)).unwrap().contains("is gone"));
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

#[test]
fn pane_reads_live_agy_steps_and_tracks_wal_commits() {
    let home = tempfile::tempdir().unwrap();
    let paths = crate::companion::paths::Paths::new(home.path().into());
    let vendor = home.path().join(".gemini/antigravity-cli/conversations");
    fs::create_dir_all(&vendor).unwrap();
    let db = fixture(&vendor.join("fixture.db"), home.path(), "Which session?");
    let mut view = pane_source::View::default();
    let text = fs::read_to_string(view.refresh(&paths, "agy:fixture").unwrap()).unwrap();
    assert!(text.contains("Which session?"));
    db.execute(
        "insert into steps values(2,14,?)",
        [wire(19, &wire(2, b"Another turn"))],
    )
    .unwrap();
    let frozen = view.refresh(&paths, "agy:fixture").unwrap().to_owned();
    assert!(fs::read_to_string(&frozen)
        .unwrap()
        .contains("Another turn"));
    let observed: Vec<(std::path::PathBuf, Option<crate::companion::gate::Stamp>)> =
        serde_json::from_str(&view.release().unwrap()).unwrap();
    assert!(!frozen.exists());
    db.execute(
        "insert into steps values(3,14,?)",
        [wire(19, &wire(2, b"Wake the pane"))],
    )
    .unwrap();
    assert!(observed
        .iter()
        .any(|(p, stamp)| crate::companion::gate::Stamp::of(p) != *stamp));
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
fn vendor_capture_resumes_after_interruption_and_survives_deletion() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let home = tmp.path().join("home");
    let projects = home.join(".claude/projects");
    let archive = home.join(".gemini/antigravity-cli/conversations");
    fs::create_dir_all(&archive).unwrap();
    let input = archive.join("archived.db");
    drop(fixture(
        &input,
        Path::new("/repo"),
        "Inspect the archive queue",
    ));
    fs::create_dir_all(&data).unwrap();
    let db_path = data.join("csr-engine.db");
    let engine = Engine::new(&db_path, &projects).unwrap();
    // Simulate interruption after durable frame installation but before the
    // per-file checkpoint. Reopening the engine must finish the same session.
    capture(&engine, &input, "agy").unwrap();
    let mut kept = engine
        .storage()
        .mirror_row("agent-agy/archived.jsonl")
        .unwrap()
        .unwrap();
    // Keep the regression independent of whether the restart crosses a second.
    kept.updated_at = "2026-01-01T00:00:00Z".into();
    engine.storage().mirror_upsert(&kept).unwrap();
    drop(engine);
    let restarted = Engine::new(&db_path, &projects).unwrap();
    assert_eq!(watch::sweep(&restarted, &home).unwrap(), 1);
    assert_eq!(watch::sweep(&restarted, &home).unwrap(), 0);
    assert_eq!(restarted.storage().mirror_totals().unwrap().files, 1);
    assert_eq!(
        restarted
            .storage()
            .mirror_row("agent-agy/archived.jsonl")
            .unwrap()
            .unwrap(),
        kept
    );
    assert!(
        view(&projects, &data, "agy:archived", "yourasks").contains("Inspect the archive queue")
    );
    let keep = data.join("csr-companion");
    scope::set_enabled(&keep, true, "test", &[Provider::Agy]).unwrap();
    BridgeStore::open(&store::default_path(&keep))
        .unwrap()
        .upsert_session(
            &SessionRecord {
                session: "archived".into(),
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
    assert_eq!(watch::sweep(&restarted, &home).unwrap(), 1);
    assert!(!restarted
        .storage()
        .get_chunk_ids_for_conversation("agy:archived")
        .unwrap()
        .is_empty());
    fs::create_dir_all(keep.join("neon/sessions")).unwrap();
    fs::write(
        keep.join("neon/sessions/look"),
        br#"{"thread":{"id":"archived"}}"#,
    )
    .unwrap();
    assert_eq!(watch::sweep(&restarted, &home).unwrap(), 1);
    assert_eq!(watch::sweep(&restarted, &home).unwrap(), 0);
    assert!(restarted
        .storage()
        .get_chunk_ids_for_conversation("agy:archived")
        .unwrap()
        .is_empty());
    fs::remove_file(input).unwrap();
    assert_eq!(watch::sweep(&restarted, &home).unwrap(), 0);
    assert_eq!(
        restarted
            .storage()
            .mirror_row("agent-agy/archived.jsonl")
            .unwrap()
            .unwrap(),
        kept
    );
    assert!(
        view(&projects, &data, "agy:archived", "yourasks").contains("Inspect the archive queue")
    );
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
    conn.execute(
        "insert into steps values(3,900,?)",
        [wire(
            77,
            &wire(
                2,
                format!("\u{1b}[1mRecovered wire text\u{1b}[0m {secret}").as_bytes(),
            ),
        )],
    )
    .unwrap();
    conn.execute(
        "update steps set step_payload=? where idx=1",
        [[
            wire(20, &wire(1, b"The queue is drained.")),
            wire(59, b"Extra known-step field"),
        ]
        .concat()],
    )
    .unwrap();
    assert!(capture(&engine, &source, "agy").unwrap());
    let result = view(&projects, data, "agy:agy-fixture", "yourasks");
    assert!(
        result.contains("Check the queue"),
        "the view lost the user's ask"
    );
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
    let mut mirror_text = String::new();
    std::io::Read::read_to_string(
        &mut crate::mirror::open_transcript(
            &crate::mirror::transcripts_dir(data).join("agent-agy/agy-fixture.jsonl.zst"),
        )
        .unwrap(),
        &mut mirror_text,
    )
    .unwrap();
    assert!(
        mirror_text.contains("Recovered wire text")
            && mirror_text.contains("Extra known-step field")
    );
    assert!(!mirror_text.contains(&secret));
    assert!(view(&projects, data, id, "stats").contains("unrecognized=\"2\""));
    assert!(!mirror_text.contains(&secret) && !mirror_text.contains("echo-canary"));
    let hits = db
        .with_connection(|c| {
            Ok(c.query_row(
                "select count(*) from chunks_fts where chunks_fts match ?",
                [format!("\"{secret}\"")],
                |r| r.get::<_, i64>(0),
            )?)
        })
        .unwrap();
    assert_eq!(hits, 0);
    let reader = data.join("reader.db");
    let _r = fixture(&reader, &keep.join("neon/work"), "reader-only");
    assert!(capture(&engine, &reader, "agy").unwrap());
    assert!(db.mirror_row("agent-agy/reader.jsonl").unwrap().is_some());
    assert!(db
        .get_chunk_ids_for_conversation("agy:reader")
        .unwrap()
        .is_empty());
    assert_eq!(
        db.get_meta("agent_reader:agy:reader").unwrap().as_deref(),
        Some("neon-dreamer")
    );
    // A committed WAL snapshot is readable during a writer's next turn.
    conn.execute_batch("begin immediate; update steps set step_payload=x'01' where idx=0;")
        .unwrap();
    capture(&engine, &source, "agy").unwrap();
    assert!(view(&projects, data, id, "yourasks").contains("Check the queue"));
    conn.execute_batch("rollback;").unwrap();
    let before = db
        .get_chunk_ids_for_conversation("agy:agy-fixture")
        .unwrap();
    capture(&engine, &source, "agy").unwrap();
    assert_eq!(
        db.get_chunk_ids_for_conversation("agy:agy-fixture")
            .unwrap(),
        before
    );
    conn.execute_batch("update steps set step_payload=x'01' where idx=0;")
        .unwrap();
    fn files(dir: &Path) -> std::collections::BTreeSet<std::path::PathBuf> {
        let mut found = std::collections::BTreeSet::new();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                found.extend(files(&entry.path()));
            } else {
                found.insert(entry.path());
            }
        }
        found
    }
    let prior_files = files(data);
    capture(&engine, &source, "agy").unwrap();
    assert_eq!(
        files(data),
        prior_files,
        "a schema miss creates no extra file"
    );
    assert!(db.get_meta_counter("aux_schema_miss:agy").unwrap().unwrap() > 0);
    assert!(source.exists());
    assert!(view(&projects, data, id, "yourasks").contains("Check the queue"));
    drop(conn);
    fs::remove_file(source).unwrap();
    assert!(!data.join("capture").exists());
    assert!(view(&projects, data, id, "slice").contains("The queue is drained."));
}

#[test]
fn locked_agy_is_retried_without_checkpointing_partial_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let archive = data.join("home/.gemini/antigravity-cli/conversations");
    fs::create_dir_all(&archive).unwrap();
    let path = archive.join("locked.db");
    let writer = fixture(&path, Path::new("/repo"), "Check the queue after commit");
    writer
        .execute_batch("pragma journal_mode=delete; begin exclusive;")
        .unwrap();
    let engine = Engine::new(&data.join("csr-engine.db"), &data.join("projects")).unwrap();
    assert!(watch::sweep(&engine, &data.join("home")).is_err());
    assert!(engine
        .storage()
        .mirror_row("agent-agy/locked.jsonl")
        .unwrap()
        .is_none());
    writer.execute_batch("commit").unwrap();
    assert_eq!(watch::sweep(&engine, &data.join("home")).unwrap(), 1);
    assert!(
        view(engine.projects_dir(), data, "agy:locked", "yourasks").contains("queue after commit")
    );
}

#[test]
fn agy_repairs_edited_steps_and_drops_stale_tail_chunks() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let projects = data.join("projects");
    let engine = Engine::new(&data.join("csr-engine.db"), &projects).unwrap();
    let db = engine.storage();
    db.with_transaction(|tx| {
        crate::storage::queries::upsert_import_state_explicit(
            tx,
            &projects
                .join("-synthetic-repo/eligibility.jsonl")
                .to_string_lossy(),
            "synthetic-eligibility",
            0,
            "2026-01-01T00:00:00Z",
        )
    })
    .unwrap();
    let source = data.join("edits.db");
    let writer = fixture(
        &source,
        Path::new("/synthetic-repo"),
        "Stable synthetic prompt.",
    );
    let mut cursor = None;
    let latest = "Source appended a new tail.";
    writer
        .execute(
            "insert into steps values(2,15,?)",
            [wire(20, &wire(1, latest.as_bytes()))],
        )
        .unwrap();
    assert!(agy::capture(&engine, &source, &mut cursor).unwrap());

    // Edit a step older than the cursor's mutable tail, then shorten the
    // source with the index fingerprint out of date.
    let corrected = "An older step has been amended.";
    writer
        .execute(
            "update steps set step_payload=? where idx=1",
            [wire(20, &wire(1, corrected.as_bytes()))],
        )
        .unwrap();
    assert!(agy::capture(&engine, &source, &mut cursor).unwrap());
    let contents = || {
        let ids = db.get_chunk_ids_for_conversation("agy:edits").unwrap();
        let mut chunks = db.get_chunks_by_ids(&ids).unwrap();
        chunks.sort_by_key(|chunk| chunk.seq);
        chunks
            .into_iter()
            .map(|chunk| chunk.content)
            .collect::<Vec<_>>()
    };
    assert_eq!(contents(), ["Stable synthetic prompt.", corrected, latest]);
    db.set_meta("agent_index:agy:edits", "stale-fingerprint")
        .unwrap();
    writer.execute("delete from steps where idx=2", []).unwrap();
    assert!(agy::capture(&engine, &source, &mut cursor).unwrap());
    assert_eq!(contents(), ["Stable synthetic prompt.", corrected]);
    let mirror_path = mirror::transcripts_dir(data).join("agent-agy/edits.jsonl.zst");
    let mut stored = String::new();
    std::io::Read::read_to_string(
        &mut mirror::open_transcript(&mirror_path).unwrap(),
        &mut stored,
    )
    .unwrap();
    assert_eq!(stored.lines().count(), 2);
    assert!(stored.contains(corrected));
    assert!(!stored.contains(latest));
}

#[test]
fn codex_snapshot_strips_image_and_second_capture_is_a_noop() {
    use std::os::unix::fs::MetadataExt;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let projects = dir.join("projects");
    let vendor = dir.join(".codex/sessions/2026/12/06");
    fs::create_dir_all(&vendor).unwrap();
    let path = vendor.join("rollout-sample-codex-img-digest.jsonl");

    let jpeg_payload = crate::mirror_images::fixtures::make_jpeg(2048);
    assert!(!jpeg_payload.contains(&crate::mirror_images::fixtures::fake_google_key()));
    let inner_output = json!({
        "status": "ok",
        "screenshot": format!("data:image/jpeg;base64,{jpeg_payload}")
    })
    .to_string();
    let rows = [
        json!({"type":"session_meta","payload":{"id":"codex-img-digest","cwd":"/repo"}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Check the screenshot"}]}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"call_img","output":inner_output}}),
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

    let rel = "agent-codex/codex-img-digest.jsonl";
    let mirror_path = crate::mirror::transcripts_dir(dir).join(format!("{rel}.zst"));
    let mut stored = String::new();
    std::io::Read::read_to_string(
        &mut mirror::open_transcript(&mirror_path).unwrap(),
        &mut stored,
    )
    .unwrap();
    assert!(!stored.contains(&jpeg_payload));
    assert!(stored.contains("[image omitted by Self-Reflect: jpeg "));
    let parsed_lines: Vec<Value> = stored
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(parsed_lines.len(), 2);
    let inner_str = parsed_lines[1]["message"]["content"][0]["content"]
        .as_str()
        .unwrap();
    let inner_parsed: Value = serde_json::from_str(inner_str).unwrap();
    assert!(inner_parsed["screenshot"]
        .as_str()
        .unwrap()
        .starts_with("data:image/jpeg;base64,[image omitted by Self-Reflect: jpeg "));

    let row_before = db.mirror_row(rel).unwrap().unwrap();
    let meta_before = fs::metadata(&mirror_path).unwrap();
    capture_codex(&db, dir, &projects, &path).unwrap();
    let row_after = db.mirror_row(rel).unwrap().unwrap();
    let meta_after = fs::metadata(&mirror_path).unwrap();
    assert_eq!(row_after, row_before);
    assert_eq!(
        (meta_after.dev(), meta_after.ino(), meta_after.len()),
        (meta_before.dev(), meta_before.ino(), meta_before.len())
    );
}
