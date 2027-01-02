use super::*;
use serde_json::{json, Value};

fn file(rows: &[Value]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout-replay.jsonl");
    let text = rows.iter().map(|r| format!("{r}\n")).collect::<String>();
    fs::write(&path, text).unwrap();
    (dir, path)
}

fn fork() -> Vec<Value> {
    vec![
        json!({"ordinal":0,"type":"session_meta","payload":{"id":"child","parent_thread_id":"parent",
            "forked_from_id":"parent","subagent_history_start_ordinal":3,
            "source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}}}}),
        json!({"ordinal":1,"type":"session_meta","payload":{"id":"parent"}}),
        json!({"ordinal":2,"type":"message","role":"user","content":"parent only"}),
        json!({"ordinal":3,"type":"message","role":"user","content":"child request"}),
        json!({"ordinal":4,"type":"message","role":"assistant","content":"child answer"}),
    ]
}

#[test]
fn without_store_keep_history_and_original_receipt_offsets() {
    let rows = fork();
    let (_dir, path) = file(&rows);
    let offset: usize = rows[..3].iter().map(|r| r.to_string().len() + 1).sum();
    let metadata = scan_rollout_metadata(&path).unwrap().unwrap();
    assert!(metadata.is_subagent);
    assert_eq!(metadata.conversation_id, "codex:child");
    assert_eq!(metadata.summary.as_deref(), Some("parent only"));
    let mut texts = Vec::new();
    stream_rollout_chunk_batches(&path, &metadata, 1, |batch, evidence| {
        if texts.len() == 2 {
            assert_eq!(evidence[0].min_trust, TrustTier::Unknown);
        }
        texts.extend(batch.iter().map(|c| c.content.clone()));
        Ok(())
    })
    .unwrap();
    assert_eq!(texts, ["parent only", "child request", "child answer"]);
    let mut raw = Vec::new();
    visit_raw_rollout_messages(&path, None, |m| {
        raw.push(m);
        Ok(())
    })
    .unwrap();
    assert_eq!(raw.len(), 3);
    assert_eq!(
        raw[1]["_csr_receipt_ref"],
        format!("{}#byte={offset}", path.display())
    );
    let mut parts = Vec::new();
    visit_messages_with_thinking(&path, |m| {
        parts.push(m);
        Ok(())
    })
    .unwrap();
    assert_eq!(raw, parts);
}
