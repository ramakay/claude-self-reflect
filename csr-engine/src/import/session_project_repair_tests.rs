use super::*;
use std::path::Path;

use crate::import::{generate_chunk_id, ConversationChunk};

fn meta_line(id: &str, cwd: Option<&str>) -> String {
    let mut payload = serde_json::json!({ "id": id });
    if let Some(cwd) = cwd {
        payload["cwd"] = serde_json::json!(cwd);
    }
    serde_json::json!({"timestamp":"2026-08-06T12:00:00Z","type":"session_meta","payload":payload})
        .to_string()
}

fn user_line(i: usize) -> String {
    serde_json::json!({"timestamp":"2026-08-06T12:00:01Z","type":"response_item","payload":{
        "type":"message","id":format!("u{i}"),"role":"user",
        "content":[{"type":"input_text","text":format!("Check build failure number {i}")}]}})
    .to_string()
}

fn rollout(path: &Path, id: &str, cwd: Option<&str>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("{}\n{}\n", meta_line(id, cwd), user_line(0))).unwrap();
}

/// Rows as a build that used the last part of the folder left them.
fn stored(storage: &Storage, conversation: &str, project: &str, source: &str, rows: usize) {
    for seq in 0..rows {
        let chunk = ConversationChunk {
            id: generate_chunk_id(conversation, seq),
            conversation_id: conversation.to_string(),
            project_name: project.to_string(),
            timestamp: "2026-08-06T12:00:00Z".to_string(),
            content: format!("zebrafish passage {conversation} {seq}"),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq,
            is_sidechain: false,
        };
        storage
            .insert_chunk_with_source(&chunk, &[0.0; 384], source)
            .unwrap();
    }
}

fn recorded(storage: &Storage, path: &Path, conversation: &str) {
    storage
        .upsert_import_state_explicit(&path.to_string_lossy(), conversation, 1, "m")
        .unwrap();
}

fn projects_of(storage: &Storage, conversation: &str) -> Vec<(String, usize)> {
    storage
        .with_connection(|conn| {
            let mut stmt = conn.prepare(
                "SELECT project_name, count(*) FROM chunks WHERE conversation_id=?1
                 GROUP BY 1 ORDER BY 1",
            )?;
            let rows = stmt
                .query_map([conversation], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as usize))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap()
}

fn one(project: &str, rows: usize) -> Vec<(String, usize)> {
    vec![(project.to_string(), rows)]
}

#[test]
fn a_repair_stopped_between_batches_finishes_on_the_next_run() {
    let root = tempfile::tempdir().unwrap();
    let storage = Storage::open_memory().unwrap();
    for (name, rows) in [("big", 1201), ("small", 3)] {
        let path = root.path().join(format!("sessions/rollout-{name}.jsonl"));
        rollout(&path, name, Some("/Users/n/projects/repo/sub"));
        let conversation = format!("codex:{name}");
        stored(&storage, &conversation, "sub", "codex_rollout", rows);
        recorded(&storage, &path, &conversation);
    }
    let mut pass = Pass::default();
    assert!(!pass.run(&storage, true, &mut || true).unwrap());
    assert_eq!(pass.stats.rows_moved, BATCH_ROWS);
    assert_eq!(
        projects_of(&storage, "codex:big"),
        vec![
            ("repo".to_string(), BATCH_ROWS),
            ("sub".to_string(), 1201 - BATCH_ROWS)
        ]
    );
    assert_eq!(projects_of(&storage, "codex:small"), one("sub", 3));
    assert!(storage.get_meta(DONE_KEY).unwrap().is_none());

    assert!(pass.run(&storage, true, &mut || false).unwrap());
    assert_eq!(pass.stats.rows_moved, 1201 + 3);
    assert_eq!(pass.stats.conversations_moved, 2);
    assert_eq!(projects_of(&storage, "codex:big"), one("repo", 1201));
    assert_eq!(projects_of(&storage, "codex:small"), one("repo", 3));
    // The mark is the time the pass began, not the time it ended.
    assert_eq!(storage.get_meta(DONE_KEY).unwrap(), pass.began);
}
