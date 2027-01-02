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

#[test]
fn codex_pane_incremental_view_keeps_the_tailer_and_recovers_on_reset() {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;

    let home = tempfile::tempdir().unwrap();
    let paths = crate::companion::paths::Paths::new(home.path().into());
    let vendor = paths.home.join(".codex/sessions/2026/12/23");
    fs::create_dir_all(&vendor).unwrap();
    let source = vendor.join("rollout-sample-pane-fixture.jsonl");
    let sid = "codex:pane-fixture";
    let header = json!({"type":"session_meta","payload":{"id":"pane-fixture","cwd":"/repo"}});
    let message = |role: &str, text: &str| json!({"type":"response_item","timestamp":"2026-12-23T01:00:00Z","payload":{"type":"message","role":role,"content":[{"type":if role == "user" {"input_text"} else {"output_text"},"text":text}]}});
    let prompt = message("user", "Original private view prompt.");
    let answer = message("assistant", "New appended answer.");
    fs::write(&source, format!("{header}\n{prompt}\n")).unwrap();
    let append = |bytes: &[u8]| {
        fs::OpenOptions::new()
            .append(true)
            .open(&source)
            .unwrap()
            .write_all(bytes)
            .unwrap();
    };
    let mut view = pane_source::View::default();
    let first = view.refresh(&paths, sid).unwrap().to_owned();
    let original = fs::read(&first).unwrap();
    let first_inode = fs::metadata(&first).unwrap().ino();
    assert_eq!(original.iter().filter(|b| **b == b'\n').count(), 1);

    // No new displayed row for usage-only events or a repeated user message.
    let usage = json!({"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":123}}}});
    append(format!("{usage}\n{prompt}\n").as_bytes());
    assert_eq!(view.refresh(&paths, sid).unwrap(), first);
    assert_eq!(fs::read(&first).unwrap(), original);
    let partial = answer.to_string();
    let middle = partial.len() / 2;
    append(&partial.as_bytes()[..middle]);
    assert_eq!(view.refresh(&paths, sid).unwrap(), first);
    assert_eq!(fs::read(&first).unwrap(), original);
    append(partial.as_bytes().get(middle..).unwrap());
    // Even a valid JSON object is not a complete live record until its newline.
    assert_eq!(view.refresh(&paths, sid).unwrap(), first);
    assert_eq!(fs::read(&first).unwrap(), original);
    append(b"\n");
    assert_eq!(view.refresh(&paths, sid).unwrap(), first);
    let appended = fs::read(&first).unwrap();
    assert!(appended.starts_with(&original));
    assert_eq!(
        fs::metadata(&first).unwrap().ino(),
        first_inode,
        "append must not reset the pane tailer"
    );
    assert_eq!(appended.iter().filter(|b| **b == b'\n').count(), 2);
    assert!(String::from_utf8_lossy(&appended[original.len()..]).contains("New appended answer"));

    // A newer background mirror alone does not change the live view's inode.
    let mirror = crate::mirror::transcripts_dir(paths.db.parent().unwrap())
        .join("agent-codex/pane-fixture.jsonl.zst");
    fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    fs::write(
        &mirror,
        zstd::stream::encode_all(original.as_slice(), 1).unwrap(),
    )
    .unwrap();
    assert_eq!(view.refresh(&paths, sid).unwrap(), first);
    assert_eq!(fs::read(&first).unwrap(), appended);

    // A same-length source rotation resets the normalized output identity.
    let replacement = message("user", "Rotated Codex source.");
    let mut body = format!("{header}\n{replacement}\n");
    let old = fs::metadata(&source).unwrap();
    body.push_str(&" ".repeat(old.len() as usize - body.len()));
    let rotated = source.with_extension("tmp");
    fs::write(&rotated, body).unwrap();
    fs::File::open(&rotated)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(old.modified().unwrap()))
        .unwrap();
    fs::rename(rotated, &source).unwrap();
    let second = view.refresh(&paths, sid).unwrap().to_owned();
    assert_ne!(second, first);
    assert!(!first.exists());
    let text = fs::read_to_string(&second).unwrap();
    assert!(text.contains("Rotated Codex source"));
    assert!(!text.contains("New appended answer"));

    // Same inode truncation must also reset, not extend the prior parser.
    let shorter = message("user", "Truncated source.");
    fs::write(&source, format!("{header}\n{shorter}\n")).unwrap();
    let third = view.refresh(&paths, sid).unwrap().to_owned();
    assert_ne!(third, second);
    assert!(fs::read_to_string(&third)
        .unwrap()
        .contains("Truncated source"));
    assert!(!second.exists());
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
pub(super) fn fixture(path: &Path, workspace: &Path, question: &str) -> Connection {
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
fn periodic_policy_facts_notice_reader_enrollment_and_newly_indexed_workspace() {
    let _enabled = scope::KillSwitchForTest::set(false);
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let home = tmp.path().join("home");
    let projects = home.join("projects");
    let vendor = home.join(".gemini/antigravity-cli/conversations");
    let keep = data.join("csr-companion");
    fs::create_dir_all(&vendor).unwrap();
    fs::create_dir_all(&data).unwrap();
    let engine = Engine::new(&data.join("csr-engine.db"), &projects).unwrap();
    scope::set_enabled(&keep, true, "test", &[Provider::Agy]).unwrap();
    let bridge = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let mut writers = Vec::new();
    for (id, workspace) in [
        ("reader-change", "/reader-repo"),
        ("join-change", "/join-repo"),
        ("index-change", "/index-repo/sub"),
    ] {
        writers.push(fixture(
            &vendor.join(format!("{id}.db")),
            Path::new(workspace),
            "A synthetic question about a warehouse queue.",
        ));
    }
    assert_eq!(watch::sweep(&engine, &home).unwrap(), 3);
    assert_eq!(watch::sweep(&engine, &home).unwrap(), 0);
    fs::create_dir_all(keep.join("neon/sessions")).unwrap();
    fs::write(
        keep.join("neon/sessions/reader.json"),
        r#"{"thread":{"id":"reader-change"}}"#,
    )
    .unwrap();
    bridge
        .upsert_session(
            &SessionRecord {
                session: "join-change".into(),
                provider: Provider::Agy,
                room: "room".into(),
                worktree: "/join-repo".into(),
                agent_pid: None,
                agent_started_at: None,
                last_seen: 1.,
                muted_until: None,
                left_at: None,
            },
            true,
        )
        .unwrap();
    let project_file = projects.join("-index-repo/one.jsonl");
    engine
        .storage()
        .upsert_import_state_explicit(
            &project_file.to_string_lossy(),
            "synthetic-eligibility",
            1,
            "2026-01-01T00:00:00Z",
        )
        .unwrap();
    assert_eq!(watch::sweep(&engine, &home).unwrap(), 3);
    assert!(engine
        .storage()
        .get_meta("agent_reader:agy:reader-change")
        .unwrap()
        .is_some());
    for id in ["agy:join-change", "agy:index-change"] {
        assert!(!engine
            .storage()
            .get_chunk_ids_for_conversation(id)
            .unwrap()
            .is_empty());
    }
    assert_eq!(watch::sweep(&engine, &home).unwrap(), 0);
}

#[test]
fn an_agy_session_in_a_subfolder_is_filed_under_its_project() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let projects = tmp.path().join("claude-projects");
    fs::create_dir_all(&data).unwrap();
    let input = tmp.path().join("filed.db");
    let vendor = fixture(
        &input,
        Path::new("/Users/n/projects/repo/sub"),
        "Inspect the subfolder queue",
    );
    let engine = Engine::new(&data.join("csr-engine.db"), &projects).unwrap();
    // An indexed Claude transcript of the parent folder admits the session.
    let seen = projects.join("-Users-n-projects-repo/seen.jsonl");
    engine
        .storage()
        .upsert_import_state_explicit(&seen.to_string_lossy(), "seen", 1, "m")
        .unwrap();
    capture(&engine, &input, "agy").unwrap();
    let filed = || {
        let ids = engine
            .storage()
            .get_chunk_ids_for_conversation("agy:filed")
            .unwrap();
        let chunks = engine.storage().get_chunks_by_ids(&ids).unwrap();
        assert!(chunks.iter().all(|chunk| chunk.project_name == "repo"));
        chunks.len()
    };
    let first = filed();
    assert!(first > 0);

    // An older build left its rows under the last folder. The session is read
    // unchanged, then grows: a cursor writes only the new end.
    engine
        .storage()
        .with_connection(|c| Ok(c.execute("UPDATE chunks SET project_name='sub'", [])?))
        .unwrap();
    let mut cursor = None;
    agy::capture(&engine, &input, &mut cursor).unwrap();
    for (idx, text) in [(2, "Which worker owns the retry?"), (4, "And the alarm?")] {
        vendor
            .execute(
                "insert into steps values(?1,14,?2)",
                rusqlite::params![idx, wire(19, &wire(2, text.as_bytes()))],
            )
            .unwrap();
        vendor
            .execute(
                "insert into steps values(?1,15,?2)",
                rusqlite::params![idx + 1, wire(20, &wire(1, b"The second worker does."))],
            )
            .unwrap();
        agy::capture(&engine, &input, &mut cursor).unwrap();
    }
    assert!(filed() > first);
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
    assert!(!capture(&engine, &reader, "agy").unwrap());
    assert!(db.mirror_row("agent-agy/reader.jsonl").unwrap().is_none());
    assert!(db
        .get_chunk_ids_for_conversation("agy:reader")
        .unwrap()
        .is_empty());
    assert_eq!(
        db.get_meta("agent_reader:agy:reader").unwrap().as_deref(),
        None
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
    while db.import_index_step().unwrap() {}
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

    db.with_connection(|conn| {
        assert_eq!(
            conn.query_row("SELECT count(*) FROM relink_dirty", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    })
    .unwrap();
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

/// A pass that lost its place reads the whole session again. Each message used
/// to rewrite every row then, about 290 MB for a session of 1,700.
#[test]
fn a_long_agy_session_writes_only_the_rows_that_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path();
    let projects = data.join("projects");
    let engine = Engine::new(&data.join("csr-engine.db"), &projects).unwrap();
    let db = engine.storage();
    let seen = projects.join("-synthetic-repo/eligibility.jsonl");
    db.upsert_import_state_explicit(&seen.to_string_lossy(), "seen", 0, "m")
        .unwrap();
    let source = data.join("long.db");
    let writer = fixture(&source, Path::new("/synthetic-repo"), "First prompt.");
    let put = |idx: i64, text: &str| {
        writer
            .execute(
                "insert or replace into steps(idx,step_type,step_payload) values(?1,15,?2)",
                rusqlite::params![idx, wire(20, &wire(1, text.as_bytes()))],
            )
            .unwrap();
    };
    for idx in 2..60 {
        put(idx, &format!("Answer number {idx}."));
    }
    // Every pass starts without a cursor. `written`: the rows it wrote.
    let mark = std::cell::Cell::new(0_i64);
    let written = || {
        assert!(agy::capture(&engine, &source, &mut None).unwrap());
        db.with_connection(|conn| {
            let mut changed = conn.prepare(
                "SELECT c.content FROM embedding_changes e JOIN chunks c ON c.id=e.id
                 WHERE e.kind=0 AND e.seq>?1 ORDER BY c.seq",
            )?;
            let rows = changed
                .query_map([mark.get()], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            mark.set(conn.query_row("SELECT max(seq) FROM embedding_changes", [], |r| r.get(0))?);
            Ok(rows)
        })
        .unwrap()
    };
    let times = || {
        let ids = db.get_chunk_ids_for_conversation("agy:long").unwrap();
        let mut chunks = db.get_chunks_by_ids(&ids).unwrap();
        chunks.sort_by_key(|chunk| chunk.seq);
        chunks
            .into_iter()
            .map(|chunk| chunk.timestamp)
            .collect::<Vec<_>>()
    };
    let first = written();
    assert!(first.len() >= 59, "the first pass writes all: {first:?}");
    let before = times();

    put(60, "The new answer.");
    assert_eq!(written(), ["The new answer."]);
    let after = times();
    assert_eq!(after[..before.len()], before, "older rows keep their time");
    assert_eq!(after.len(), before.len() + 1);

    put(30, "Answer number 30, amended.");
    assert_eq!(written(), ["Answer number 30, amended."]);

    // A row that lost its vector or its evidence is written again.
    db.with_connection(|c| {
        c.execute(
            "DELETE FROM chunk_spans WHERE chunk_id=(SELECT id FROM chunks WHERE content='Answer number 7.')",
            [],
        )?;
        Ok(())
    })
    .unwrap();
    db.set_meta("agent_index:agy:long", "stale").unwrap();
    assert_eq!(written(), ["Answer number 7."]);

    writer
        .execute("delete from steps where idx=60", [])
        .unwrap();
    assert!(written().is_empty(), "a removed step rewrites no other row");
    assert_eq!(times().len(), before.len());
}

#[test]
fn codex_snapshot_preserves_stringified_image_and_second_capture_is_a_noop() {
    use std::os::unix::fs::MetadataExt;

    let _keep = crate::mirror_images::KeepImagesForTest::set(true);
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
    assert!(stored.contains(&jpeg_payload));
    assert!(!stored.contains("[image omitted by Self-Reflect: jpeg "));
    let parsed_lines: Vec<Value> = stored
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(parsed_lines.len(), 2);
    let inner_str = parsed_lines[1]["message"]["content"][0]["content"]
        .as_str()
        .unwrap();
    let inner_parsed: Value = serde_json::from_str(inner_str).unwrap();
    assert_eq!(
        inner_parsed["screenshot"],
        format!("data:image/jpeg;base64,{jpeg_payload}")
    );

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
