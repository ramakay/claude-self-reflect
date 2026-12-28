use super::*;
use crate::storage::sidechain_provenance::relink_tests::compare;
use serde_json::json;

#[test]
fn round3_codex_fork_compression_and_interruption() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Arc::new(Storage::open_memory()?);
    while store.import_index_step()? {}
    let engine = test_engine(store.clone(), dir.path());
    let put =
        |name: &str, rows: &[serde_json::Value], compressed: bool| -> anyhow::Result<RolloutFile> {
            let ext = if compressed { "jsonl.zst" } else { "jsonl" };
            let path = dir.path().join(format!("rollout-{name}.{ext}"));
            let bytes = rows
                .iter()
                .map(|r| format!("{r}\n"))
                .collect::<String>()
                .into_bytes();
            std::fs::write(
                &path,
                if compressed {
                    zstd::stream::encode_all(&bytes[..], 1)?
                } else {
                    bytes
                },
            )?;
            Ok(RolloutFile {
                path,
                mtime: "new".into(),
            })
        };
    let check = |id: &str| {
        store.with_connection(|db| {
            let n: i64 = db.query_row("SELECT count(*) FROM relink_dirty", [], |r| r.get(0))?;
            assert_eq!(n, 0);
            compare(db, id)
        })
    };
    let parent = json!({"ordinal":1,"type":"session_meta","payload":{"id":"parent"}});
    let message = json!({"ordinal":2,"type":"message","role":"user","content":"parent only"});
    let child = json!({"ordinal":0,"type":"session_meta","payload":{"id":"child","parent_thread_id":"parent",
        "forked_from_id":"parent","subagent_history_start_ordinal":3,"source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}}}});
    let mut rows = vec![
        child,
        parent.clone(),
        message.clone(),
        json!({"ordinal":3,"type":"message","role":"user","content":"child only"}),
    ];
    let file = put("child", &rows, false)?;
    import_rollout(&engine, &file, &mut |_| {})?.unwrap();
    check("codex:child")?;
    assert_eq!(
        store.get_chunk_ids_for_conversation("codex:child")?.len(),
        2
    );
    import_rollout(
        &engine,
        &put("parent", &[parent, message], false)?,
        &mut |_| {},
    )?
    .unwrap();
    check("codex:parent")?;
    import_rollout(&engine, &file, &mut |_| {})?.unwrap();
    check("codex:child")?;
    assert_eq!(
        store.get_chunk_ids_for_conversation("codex:child")?.len(),
        1
    );
    for i in 0..(ROLLOUT_EMBED_BATCH_SIZE + 5) {
        rows.push(
            json!({"ordinal":4+i,"type":"message","role":"user","content":format!("tail {i}")}),
        );
    }
    let z = put("child", &rows, true)?;
    let mut injected = false;
    let result = import_rollout(&engine, &z, &mut |_| {
        if !injected {
            store.with_connection(|db| {
                db.execute_batch("CREATE TEMP TRIGGER interrupt BEFORE INSERT ON chunk_spans BEGIN SELECT RAISE(ABORT,'stop after batch'); END;")?;
                Ok(())
            }).unwrap();
            injected = true;
        }
    });
    assert!(injected && result.is_err());
    let partial = store.get_chunk_ids_for_conversation("codex:child")?.len();
    assert!(partial > 1 && partial < ROLLOUT_EMBED_BATCH_SIZE + 6);
    assert!(store
        .get_import_state_mtime(&z.path.to_string_lossy())?
        .is_none());
    store.with_connection(|db| {
        db.execute_batch("DROP TRIGGER interrupt")?;
        compare(db, "codex:child")
    })?;
    import_rollout(&engine, &z, &mut |_| {})?.unwrap();
    check("codex:child")?;
    assert_eq!(
        store.get_chunk_ids_for_conversation("codex:child")?.len(),
        ROLLOUT_EMBED_BATCH_SIZE + 6
    );
    // A committed batch may have left work for a retry that changes no vectors.
    store.with_connection(|db| {
        db.execute(
            "UPDATE chunks SET content=content WHERE conversation_id='codex:child'",
            [],
        )?;
        assert!(
            db.query_row("SELECT count(*) FROM relink_dirty", [], |r| r
                .get::<_, i64>(0))?
                > 0
        );
        Ok(())
    })?;
    import_rollout(&engine, &z, &mut |_| {})?.unwrap();
    check("codex:child")
}
