use super::*;

fn json_row(id: &str, text: &str) -> String {
    format!(
        "{}\n{}",
        serde_json::json!({"type":"session_meta","payload":{"id":id}}),
        serde_json::json!({"type":"message","role":"user","content":text})
    )
}

#[test]
fn a_swept_rollout_replays_to_one_clean_copy_and_its_fork_imports() {
    let root = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), root.path());
    let key = format!("phx_{}", "L2m4N6p8".repeat(5));
    let mut raw = format!("warehouse {key} {}", "dispatch ".repeat(110));
    raw.truncate(905);
    let clean = crate::redact::redact_secrets(&raw).into_owned();
    assert!(clean.len() < 900);
    let parent = json_row("parent-sweep", &raw);
    let child = [
        serde_json::json!({"ordinal":0,"type":"session_meta","payload":{"id":"child-sweep","parent_thread_id":"parent-sweep","forked_from_id":"parent-sweep","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent-sweep"}}},"subagent_history_start_ordinal":3}}),
        serde_json::json!({"ordinal":1,"type":"session_meta","payload":{"id":"parent-sweep"}}),
        serde_json::json!({"ordinal":2,"type":"message","role":"user","content":raw}),
        serde_json::json!({"ordinal":3,"type":"message","role":"user","content":"child request"}),
    ].iter().map(serde_json::Value::to_string).collect::<Vec<_>>().join("\n");
    let import = |name: &str, text: &str| {
        let path = root.path().join(format!("rollout-{name}.jsonl"));
        std::fs::write(&path, format!("{text}\n")).unwrap();
        import_rollout(
            &engine,
            &RolloutFile {
                path,
                mtime: "test".into(),
            },
            &mut |_| {},
        )
        .unwrap()
        .unwrap();
    };
    let texts = |id: &str| {
        storage
            .with_connection(|db| {
                let mut stmt =
                    db.prepare("SELECT content FROM chunks WHERE conversation_id=?1 ORDER BY seq")?;
                let rows = stmt
                    .query_map([id], |r| r.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .unwrap()
    };
    {
        let _off = crate::redact::DisabledForTest::set(true);
        import("parent", &parent);
    }
    assert_eq!(texts("codex:parent-sweep").len(), 2);
    assert!(
        crate::secret_sweep::run(&storage, false)
            .unwrap()
            .texts_changed
            > 0
    );
    import("child", &child);
    assert!(texts("codex:child-sweep")
        .iter()
        .all(|text| !text.contains(&key)));
    import("parent", &parent);
    import("parent", &parent);
    assert_eq!(texts("codex:parent-sweep"), [clean.trim()]);
    import("child", &child);
    assert_eq!(texts("codex:child-sweep"), ["child request"]);
}
