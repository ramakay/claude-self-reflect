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

#[test]
fn archival_and_tail_views_keep_the_parent() {
    let (_dir, path) = file(&fork());
    let mut full = Vec::new();
    mirror_messages(&path, |m| {
        full.push(m);
        Ok(())
    })
    .unwrap();
    assert_eq!(full.len(), 3);
    let mut tail = Vec::new();
    let bytes = fs::read(&path).unwrap();
    let mid = bytes
        .split_inclusive(|b| *b == b'\n')
        .take(2)
        .map(<[u8]>::len)
        .sum::<usize>();
    let mut reader = RolloutReader::new();
    for (offset, mut part) in [(0, &bytes[..mid]), (mid, &bytes[mid..])] {
        reader
            .read_mirror_tail(&path, &mut part, offset as u64, |m| {
                tail.push(m);
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(tail, full);
}

#[test]
fn ambiguous_fork_keeps_history() {
    for variant in 0..5 {
        let mut rows = fork();
        match variant {
            0 => rows[0]["payload"]["forked_from_id"] = Value::Null,
            1 => rows[0]["payload"]["parent_thread_id"] = json!("elsewhere"),
            2 => rows[1]["payload"]["id"] = json!("different"),
            3 => rows[2]["ordinal"] = Value::Null,
            _ => rows[0]["payload"]["subagent_history_start_ordinal"] = json!("3"),
        }
        let (_dir, path) = file(&rows);
        let metadata = scan_rollout_metadata(&path).unwrap().unwrap();
        assert_eq!(metadata.summary.as_deref(), Some("parent only"));
    }
}

fn review(ordinal: usize, history: &str, action: &str) -> Value {
    let items = [
        "The following is the Codex agent history whose request action you are reviewing.",
        ">>> RETAINED USER INSTRUCTIONS START\n",
        history,
        ">>> RETAINED USER INSTRUCTIONS END",
        ">>> TRANSCRIPT START",
        "unique transcript",
        ">>> TRANSCRIPT END",
        ">>> APPROVAL REQUEST START",
        action,
        ">>> APPROVAL REQUEST END",
    ];
    let content: Vec<_> = items
        .iter()
        .map(|text| json!({"type":"input_text","text":text}))
        .collect();
    json!({"ordinal":ordinal,"type":"response_item","payload":{"role":"user","type":"message","content":content}})
}

#[test]
fn guardian_keeps_decisions_actions_and_changed_instructions() {
    let mut rows = vec![
        json!({"ordinal":0,"type":"session_meta","payload":{"id":"review","thread_source":"guardian_review",
            "parent_thread_id":"parent","subagent_history_start_ordinal":2,"source":{"subagent":{"other":"guardian"}}}}),
        review(2, "first instruction", "action one"),
        json!({"ordinal":3,"type":"message","role":"assistant","content":"deny because unsafe"}),
        review(4, "first instruction", "action two"),
        review(5, "changed instruction", "action three"),
    ];
    for guardian in [true, false] {
        if !guardian {
            rows[0]["payload"]["thread_source"] = json!("other");
        }
        let (_dir, path) = file(&rows);
        let parsed = parse_rollout(&path).unwrap().unwrap();
        let text = rollout_chunks(&parsed)
            .into_iter()
            .map(|c| c.content)
            .collect::<String>();
        for s in [
            "action one",
            "action two",
            "action three",
            "changed instruction",
            "deny because unsafe",
        ] {
            assert!(text.contains(s));
        }
        assert_eq!(text.matches("unique transcript").count(), 3);
        assert_eq!(
            text.matches("first instruction").count(),
            if guardian { 1 } else { 2 }
        );
    }
}
