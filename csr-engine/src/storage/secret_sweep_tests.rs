use super::*;

fn planted() -> String {
    format!(
        "warehouse ghp_{} phx_{} dispatch",
        "A1b2C3d4".repeat(5),
        "D4e5F6g7".repeat(5)
    )
}

#[test]
fn sweeps_all_tables_and_fts_and_keeps_chunk_identity() {
    let store = Storage::open_memory().unwrap();
    let raw = planted();
    store.with_connection(|c| {
        c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,summary,message_count,min_trust) VALUES('c','s','p','now',?1,?1,1,3)", [&raw])?;
        queries::write_chunk_postings(c, "c", &raw)?;
        c.execute("INSERT OR IGNORE INTO identifier_postings(term,kind,chunk_rowid) SELECT ?1,2,rowid FROM chunks WHERE id='c'", [raw.split_whitespace().nth(1).unwrap()])?;
        c.execute("INSERT INTO chunk_embeddings(chunk_id,embedding) VALUES('c',x'01020304')", [])?;
        c.execute("INSERT INTO provenance_events VALUES('e','s','m',0,'user_message',3,NULL,'jsonl',NULL,'now')", [])?;
        c.execute("INSERT INTO chunk_spans VALUES('c','e',0,?1,?2)", params![raw.chars().count() as i64, crate::provenance::content_hash(&raw)])?;
        c.execute("INSERT INTO reflections(id,content,tags,timestamp) VALUES('r',?1,'[]','now')", [&raw])?;
        c.execute("INSERT INTO rerank_reaction_labels(session_id,assistant_turn,next_user_turn,reaction,confidence,runner_up_score,margin,next_user_text,classifier_hash,transcript_mtime,harvested_at) VALUES('s',1,2,'acceptance',1,0,1,?1,'h',0,'now')", [&raw])?;
        c.execute("INSERT INTO reaction_shadow_scores(turn_uuid,model,model_sha256,session_id,project_dir,p_correction,p_acceptance,n_tokens,previous_human_request,assistant_tail,human_turn,scored_at) VALUES('t','m','h','s','p',0,1,1,?1,?1,?1,'now')", [&raw])?;
        for key in ["story_map:s", "shift_ledger:p"] {
            c.execute("INSERT INTO meta(key,value) VALUES(?1,?2)", params![key, serde_json::json!({"nested":[raw], "n":2}).to_string()])?;
        }
        c.execute("INSERT INTO meta(key,value) VALUES('unrelated',?1)", [serde_json::json!({"text":raw}).to_string()])?;
        c.execute("INSERT INTO meta(key,value) VALUES('unrelated_binary',x'ff')", [])?;
        Ok(())
    }).unwrap();
    let before = store.with_connection(|c| Ok(c.total_changes())).unwrap();
    let preview = run(&store, true).unwrap();
    assert_eq!(
        store.with_connection(|c| Ok(c.total_changes())).unwrap(),
        before
    );
    assert_eq!(preview.texts_changed, 9);
    assert!(!status(&store).unwrap().done);
    assert_eq!(
        store
            .with_connection(|c| Ok(
                c.query_row("SELECT content FROM chunks", [], |r| r.get::<_, String>(0))?
            ))
            .unwrap(),
        raw
    );
    let cleaned = run(&store, false).unwrap();
    assert_eq!(preview, cleaned);
    store.with_connection(|c| {
        for sql in ["SELECT content FROM chunks", "SELECT summary FROM chunks", "SELECT content FROM reflections", "SELECT next_user_text FROM rerank_reaction_labels", "SELECT previous_human_request FROM reaction_shadow_scores", "SELECT assistant_tail FROM reaction_shadow_scores", "SELECT human_turn FROM reaction_shadow_scores"] {
            let value: String = c.query_row(sql, [], |r| r.get(0))?;
            assert_eq!(value, crate::redact::redact_secrets(&raw));
        }
        for key in ["story_map:s", "shift_ledger:p"] {
            let value: serde_json::Value = serde_json::from_str(&queries::get_meta(c, key)?.unwrap())?;
            assert_eq!(value["nested"][0], crate::redact::redact_secrets(&raw).as_ref());
            assert_eq!(value["n"], 2);
        }
        assert_eq!(queries::get_meta(c, "unrelated")?.unwrap(), serde_json::json!({"text":raw}).to_string());
        let count = |sql| c.query_row(sql, [], |r| r.get::<_, i64>(0));
        assert_eq!(count("SELECT count(*) FROM chunks WHERE id='c' AND conversation_id='s' AND project_name='p' AND timestamp='now' AND min_trust=0")?, 1);
        assert_eq!(count("SELECT count(*) FROM chunk_embeddings WHERE chunk_id='c' AND embedding=x'01020304'")?, 1);
        assert_eq!(count("SELECT count(*) FROM chunk_spans")?, 0);
        assert_eq!(count("SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'warehouse'")?, 1);
        assert_eq!(count("SELECT count(*) FROM reflections_fts WHERE reflections_fts MATCH 'warehouse'")?, 1);
        assert_eq!(c.query_row("SELECT count(*) FROM identifier_postings WHERE term=?1", [raw.split_whitespace().nth(1).unwrap()], |r| r.get::<_, i64>(0))?, 0);
        assert_eq!(c.query_row("SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH ?1", [format!("\"{}\"", raw.split_whitespace().nth(1).unwrap())], |r| r.get::<_, i64>(0))?, 0);
        assert_eq!(c.query_row("SELECT count(*) FROM reflections_fts WHERE reflections_fts MATCH ?1", [format!("\"{}\"", raw.split_whitespace().nth(1).unwrap())], |r| r.get::<_, i64>(0))?, 0);
        Ok(())
    }).unwrap();
    assert!(status(&store).unwrap().done);
    assert_eq!(run(&store, false).unwrap().texts_changed, 0);
}

#[test]
fn kill_switch_leaves_the_cursor_and_text_alone() {
    let store = Storage::open_memory().unwrap();
    store.with_connection(|c| {
        c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES('c','s','p','now',?1,1)", [planted()])?;
        Ok(())
    }).unwrap();
    {
        let _off = redact::DisabledForTest::set(true);
        assert_eq!(run(&store, true).unwrap().texts_changed, 0);
        assert_eq!(run(&store, false).unwrap().texts_changed, 0);
        let mut sweep = Sweep::new(&store).unwrap();
        assert!(sweep.step(&store, BATCH).unwrap().done);
        assert!(!status(&store).unwrap().done);
    }
    assert_eq!(run(&store, false).unwrap().texts_changed, 1);
}

#[test]
fn batches_resume_and_a_new_hash_runs_again() {
    let store = Storage::open_memory().unwrap();
    let seed = |id: &str| {
        store.with_connection(|c| {
        c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES(?1,'s','p','now',?2,1)", params![id,planted()])?;
        Ok(())
    }).unwrap()
    };
    seed("one");
    seed("two");
    let mut sweep = Sweep::for_hash(&store, "one".into()).unwrap();
    assert!(!sweep.step(&store, 1).unwrap().done);
    assert_eq!(load(&store, "one").unwrap().counts.texts_changed, 1);
    let mut sweep = Sweep::for_hash(&store, "one".into()).unwrap();
    while !sweep.step(&store, 1).unwrap().done {}
    assert_eq!(load(&store, "one").unwrap().counts.texts_changed, 2);
    seed("three");
    let mut sweep = Sweep::for_hash(&store, "two".into()).unwrap();
    while !sweep.step(&store, 1).unwrap().done {}
    assert_eq!(load(&store, "two").unwrap().counts.texts_changed, 1);
}

fn clean_chunks(store: &Storage, n: usize) {
    store
        .with_connection(|c| {
            c.execute(
                "WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n<?1)
            INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count)
            SELECT CAST(n AS TEXT),'s','p','now','ordinary text',1 FROM ids",
                [n as i64],
            )?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn clean_windows_checkpoint_at_table_end_and_pass_end() {
    let store = Storage::open_memory().unwrap();
    clean_chunks(&store, 5_000);
    let before = store.with_connection(|c| Ok(c.total_changes())).unwrap();
    assert_eq!(run(&store, false).unwrap().texts_changed, 0);
    let after = store.with_connection(|c| Ok(c.total_changes())).unwrap();
    assert!(
        after - before <= 2,
        "clean pass wrote {} rows",
        after - before
    );
    assert!(status(&store).unwrap().done);
}

#[test]
fn dirty_third_window_saves_its_cursor_and_shutdown_saves_clean_progress() {
    let store = Storage::open_memory().unwrap();
    clean_chunks(&store, 6_001);
    store
        .with_connection(|c| {
            c.execute("UPDATE chunks SET content=?1 WHERE id='4001'", [planted()])?;
            Ok(())
        })
        .unwrap();
    let mut sweep = Sweep::for_hash(&store, "windows".into()).unwrap();
    for _ in 0..2 {
        assert_eq!(sweep.step(&store, BATCH).unwrap().counts.texts_changed, 0);
    }
    assert_eq!(load(&store, "windows").unwrap().position.after, None);
    assert_eq!(sweep.step(&store, BATCH).unwrap().counts.texts_changed, 1);
    assert_eq!(load(&store, "windows").unwrap().position.after, Some(6_000));
    assert_eq!(load(&store, "windows").unwrap().counts.texts_changed, 1);
    let text = store.get_chunk_content("4001").unwrap().unwrap();
    assert_eq!(text, redact::redact_secrets(&planted()));

    let mut sweep = Sweep::for_hash(&store, "shutdown".into()).unwrap();
    sweep.step(&store, BATCH).unwrap();
    assert_eq!(load(&store, "shutdown").unwrap().position.after, None);
    sweep.flush(&store).unwrap();
    assert_eq!(
        load(&store, "shutdown").unwrap().position.after,
        Some(2_000)
    );
}

#[test]
fn write_window_compares_each_cell_and_preserves_concurrent_text() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("csr.db");
    let store = Storage::open(&db).unwrap();
    let other = Storage::open(&db).unwrap();
    let raw = planted();
    store.with_connection(|c| {
        c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,summary,message_count) VALUES('c','s','p','now',?1,?1,1)", [&raw])?;
        c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count,min_trust) VALUES('d','s','p','now',?1,1,3)", [&raw])?;
        Ok(())
    }).unwrap();
    let mut sweep = Sweep::for_hash(&store, "race".into()).unwrap();
    let window = store
        .with_connection(|c| scan(c, sweep.position, BATCH))
        .unwrap();
    other
        .with_connection(|c| {
            c.execute(
                "UPDATE chunks SET content='new clean text' WHERE id IN ('c','d')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let batch = sweep.finish_window(&store, window).unwrap();
    assert_eq!(batch.counts.texts_changed, 1);
    assert_eq!(
        store.get_chunk_content("c").unwrap().unwrap(),
        "new clean text"
    );
    assert_eq!(
        store.get_chunk_content("d").unwrap().unwrap(),
        "new clean text"
    );
    assert_eq!(
        store.get_chunk_min_trust("d").unwrap(),
        crate::provenance::TrustTier::UserHistory
    );
    store
        .with_connection(|c| {
            let summary: String =
                c.query_row("SELECT summary FROM chunks WHERE id='c'", [], |r| r.get(0))?;
            assert_eq!(summary, redact::redact_secrets(&raw));
            Ok(())
        })
        .unwrap();
    assert_eq!(load(&store, "race").unwrap().counts.texts_changed, 1);
}

#[test]
fn swept_chunk_becomes_due_for_provenance_after_cursor_passed_it() {
    let store = Storage::open_memory().unwrap();
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.jsonl");
    let raw = planted();
    let line = serde_json::json!({"type":"user","uuid":"message-one","message":{"content":raw}});
    std::fs::write(&path, format!("{line}\n")).unwrap();
    store.with_connection(|c| {
        c.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES('c','session','demo','2026-12-25',?1,1)", [&raw])?;
        c.execute("INSERT INTO chunk_embeddings(chunk_id,embedding) VALUES('c',x'01020304')", [])?;
        Ok(())
    }).unwrap();
    store
        .mark_file_imported_with_suppression(&path, 1, Default::default())
        .unwrap();
    let old_row = store
        .list_provenance_backfill_candidates(None, 100, false)
        .unwrap();
    let backfill = || {
        crate::import::provenance_backfill::backfill_incremental(&store, root.path(), 100).unwrap()
    };
    assert_eq!(backfill().chunks_reconstructed, 1);
    assert_eq!(backfill().chunks_scanned, 0);
    assert_eq!(run(&store, false).unwrap().texts_changed, 1);
    let stale = crate::provenance::ChunkEvidence {
        chunk_id: "c".into(),
        events: vec![crate::provenance::ProvenanceEvent {
            event_id: "stale-event".into(),
            conversation_id: "session".into(),
            message_key: "message-one".into(),
            seq: 0,
            channel: "user_message".into(),
            trust_tier: crate::provenance::TrustTier::UserHistory,
            parent_event_id: None,
            receipt_kind: "jsonl".into(),
            receipt_ref: None,
            observed_at: "now".into(),
        }],
        spans: vec![crate::provenance::ChunkSpan {
            chunk_id: "c".into(),
            event_id: "stale-event".into(),
            start_char: 0,
            end_char: raw.chars().count(),
            content_hash: crate::provenance::content_hash(&raw),
        }],
        min_trust: crate::provenance::TrustTier::UserHistory,
        tool_result_share: Some(0.0),
    };
    assert_eq!(
        store
            .replace_backfill_evidence_checked(&[stale], &old_row, true)
            .unwrap(),
        0
    );
    assert_eq!(backfill().chunks_reconstructed, 1);
    assert_eq!(backfill().chunks_scanned, 0);
    store
        .with_connection(|c| {
            let hash: String = c.query_row(
                "SELECT content_hash FROM chunk_spans WHERE chunk_id='c'",
                [],
                |r| r.get(0),
            )?;
            assert_eq!(
                hash,
                crate::provenance::content_hash(&crate::redact::redact_secrets(&raw))
            );
            Ok(())
        })
        .unwrap();
}
