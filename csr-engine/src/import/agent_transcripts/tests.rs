use super::*;
use rusqlite::Connection;
use serde_json::json;
use std::fs;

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
