use super::*;

#[test]
fn fork_requires_all_parent_chunks_before_removing_history() {
    let root = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), root.path());
    let parent = json_row("parent", "parent request");
    let child = [
        r#"{"ordinal":0,"type":"session_meta","payload":{"id":"child","parent_thread_id":"parent","forked_from_id":"parent","source":{"subagent":{"thread_spawn":{"parent_thread_id":"parent"}}},"subagent_history_start_ordinal":4}}"#,
        r#"{"ordinal":1,"type":"session_meta","payload":{"id":"parent"}}"#,
        r#"{"ordinal":2,"type":"message","role":"user","content":"parent request"}"#,
        r#"{"ordinal":3,"type":"message","role":"assistant","content":"essential reply"}"#,
        r#"{"ordinal":4,"type":"message","role":"user","content":"child request"}"#,
    ].join("\n");
    let import = |name: &str, rows: &str| {
        let path = root.path().join(format!("rollout-{name}.jsonl"));
        std::fs::write(&path, format!("{rows}\n")).unwrap();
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
    let check = |expected: &str| {
        storage.with_connection(|db| {
            let text:String = db.query_row("SELECT group_concat(content, '|') FROM (SELECT content FROM chunks WHERE conversation_id='codex:child' ORDER BY seq)",[],|r|r.get(0))?;
            assert_eq!(text,expected);
            let first:String = db.query_row("SELECT summary FROM chunks WHERE conversation_id='codex:child' AND seq=0",[],|r|r.get(0))?;
            assert_eq!(first,expected.split('|').next().unwrap());
            Ok(())
        }).unwrap();
    };
    let all = "parent request|essential reply|child request";
    import("child", &child);
    check(all);
    import("parent", &parent);
    import("child", &child);
    check(all);
    let complete = format!(
        "{parent}\n{}",
        r#"{"type":"message","role":"assistant","content":"essential reply"}"#
    );
    import(
        "parent",
        &complete.replace("essential reply", "different reply"),
    );
    import("child", &child);
    check(all);
    import("parent", &complete);
    storage.with_connection(|db| {
        db.execute("DELETE FROM chunk_embeddings WHERE chunk_id IN (SELECT id FROM chunks WHERE conversation_id='codex:parent' AND seq=1)", [])?;
        Ok(())
    }).unwrap();
    import("child", &child);
    check(all);
    import("parent", &complete);
    let path = root.path().join("rollout-child.jsonl");
    for project in ["other-project", "_unscoped"] {
        storage
            .with_connection(|db| {
                db.execute(
                    "UPDATE chunks SET project_name=?1 WHERE conversation_id='codex:parent'",
                    [project],
                )?;
                Ok(())
            })
            .unwrap();
        if project != "_unscoped" {
            import("child", &child);
            check(all);
        }
    }
    let proof = replay::scan(&storage, &path).unwrap().unwrap();
    assert!(proof.verified.is_some());
    std::fs::write(&path, child.replace("essential reply", "changed reply")).unwrap();
    assert!(stream_rollout_chunk_batches(&path, &proof, 1, |_, _| panic!("stale proof")).is_err());
    let appended = format!(
        "{child}\n{}",
        r#"{"ordinal":5,"type":"message","role":"assistant","content":"child answer"}"#
    );
    import("child", &appended);
    check("child request|child answer");
    import("child", &appended);
    check("child request|child answer");
}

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

fn compressed_receipt_fixture(reverse: bool, stale_summary: bool) {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("rollout-compression.jsonl");
    let zipped = plain.with_extension("jsonl.zst");
    // The receipt suffix is the only changed evidence. A missing source
    // timestamp would fall back to the new file's modification time instead.
    let meta = serde_json::json!({"type":"session_meta","timestamp":"2026-12-25T12:00:00Z","payload":{"id":"comp-fixture"}});
    let message = serde_json::json!({"type":"message","timestamp":"2026-12-25T12:00:01Z","role":"user","content":"word ".repeat(900)});
    let rows = format!("{meta}\n{message}\n");
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), dir.path());
    let disabled = Engine::from_parts(
        storage.clone(),
        Arc::new(EmbeddingEngine::disabled()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        dir.path().to_path_buf(),
    );
    let write = |path: &Path| {
        if path == zipped {
            std::fs::write(path, zstd::stream::encode_all(rows.as_bytes(), 1).unwrap()).unwrap();
        } else {
            std::fs::write(path, &rows).unwrap();
        }
    };
    let (first, second) = if reverse {
        (&zipped, &plain)
    } else {
        (&plain, &zipped)
    };
    write(first);
    let run = |engine: &Engine, path: &Path| {
        import_rollout(
            engine,
            &RolloutFile {
                path: path.to_path_buf(),
                mtime: "test-compressed".into(),
            },
            &mut |_| {},
        )
    };
    run(&engine, first).unwrap().unwrap();
    let first_timestamp = scan_rollout_metadata(first).unwrap().unwrap().timestamp;
    std::fs::remove_file(first).unwrap();
    write(second);
    assert_eq!(
        scan_rollout_metadata(second).unwrap().unwrap().timestamp,
        first_timestamp
    );
    if stale_summary {
        storage
            .with_connection(|db| {
                db.execute("UPDATE chunks SET summary=?1", ["word ".repeat(900)])?;
                Ok(())
            })
            .unwrap();
    }
    storage.with_connection(|db| {
        db.execute_batch("CREATE TEMP TABLE row_writes(kind TEXT);
            CREATE TEMP TRIGGER chunk_added AFTER INSERT ON chunks BEGIN INSERT INTO row_writes VALUES('insert'); END;
            CREATE TEMP TRIGGER chunk_changed AFTER UPDATE ON chunks BEGIN INSERT INTO row_writes VALUES('update'); END;")?;
        Ok(())
    }).unwrap();
    let before = storage.latest_embedding_change_seq().unwrap();
    // The disabled engine makes any attempted embedding an error.
    run(&disabled, second).unwrap().unwrap();
    storage.with_connection(|db| {
        let (count, longest): (i64, i64) = db.query_row("SELECT count(*),max(length(CAST(summary AS BLOB))) FROM chunks", [], |r| Ok((r.get(0)?,r.get(1)?)))?;
        assert!(count > 1);
        assert_eq!(longest, 203);
        let writes: i64 = db.query_row("SELECT count(*) FROM row_writes", [], |row| row.get(0))?;
        assert_eq!(writes, if stale_summary { count } else { 0 });
        let receipts: i64 = db.query_row("SELECT count(*) FROM provenance_events WHERE receipt_kind='jsonl' AND receipt_ref LIKE ?1", [format!("{}#byte=%", first.display())], |r| r.get(0))?;
        assert!(receipts > 0, "stored source receipts must stay intact");
        Ok(())
    }).unwrap();
    assert_eq!(storage.latest_embedding_change_seq().unwrap(), before);
    assert_eq!(
        storage
            .get_import_state_mtime(&second.to_string_lossy())
            .unwrap()
            .as_deref(),
        Some("test-compressed")
    );
    // A different byte position or file must still require the full write path.
    let actual: String = storage
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT receipt_ref FROM provenance_events WHERE receipt_kind='jsonl' LIMIT 1",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    let offset = actual.rsplit_once("#byte=").unwrap().1;
    for wrong in [
        format!("{}#byte=999999", first.display()),
        format!("{}/other.jsonl#byte={offset}", dir.path().display()),
    ] {
        storage
            .with_connection(|db| {
                db.execute(
                    "UPDATE provenance_events SET receipt_ref=?1 WHERE receipt_kind='jsonl'",
                    [&wrong],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(run(&disabled, second).is_err());
    }
}

#[test]
fn compressed_rollout_reuses_plain_receipts_without_embedding() {
    compressed_receipt_fixture(false, false);
    compressed_receipt_fixture(false, true);
}

#[test]
fn plain_rollout_reuses_compressed_receipts_and_repairs_only_summary() {
    compressed_receipt_fixture(true, false);
    compressed_receipt_fixture(true, true);
}

#[test]
fn long_rollout_preview_is_bounded_without_cutting_search_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout-preview.jsonl");
    let meta = r#"{"type":"session_meta","payload":{"id":"preview","cwd":"/tmp/project"}}"#;
    let prompt = format!("{}🦀{}tail", "a".repeat(199), "b".repeat(32_000));
    let message = serde_json::json!({"type":"message","role":"user","content":prompt});
    std::fs::write(&path, format!("{meta}\n{message}\n")).unwrap();
    let metadata = scan_rollout_metadata(&path).unwrap().unwrap();
    let mut text = String::new();
    let mut count = 0;
    stream_rollout_chunk_batches(&path, &metadata, 2, |batch, _| {
        for chunk in batch {
            let preview = chunk.summary.as_deref().unwrap();
            assert!(preview.len() <= 203);
            assert_eq!(preview, format!("{}...", "a".repeat(199)));
            text.push_str(&chunk.content);
            count += 1;
        }
        Ok(())
    })
    .unwrap();
    assert!(count > 2);
    assert_eq!(text, prompt);
}

#[test]
fn long_rollout_preview_converges_on_reimport() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollout-preview.jsonl");
    let meta = r#"{"type":"session_meta","payload":{"id":"preview","cwd":"/tmp/project"}}"#;
    let message = serde_json::json!({"type":"message","role":"user","content":"word ".repeat(900)});
    std::fs::write(&path, format!("{meta}\n{message}\n")).unwrap();
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), dir.path());
    let file = RolloutFile {
        path,
        mtime: "test".into(),
    };
    let replay = || {
        import_rollout(&engine, &file, &mut |_| {})
            .unwrap()
            .unwrap()
    };
    replay();
    storage
        .with_connection(|db| {
            db.execute("UPDATE chunks SET summary = ?1", ["word ".repeat(900)])?;
            db.execute_batch(
                "CREATE TEMP TABLE repairs(n INTEGER);
            CREATE TEMP TRIGGER repaired AFTER UPDATE OF summary ON chunks
            BEGIN INSERT INTO repairs VALUES(1); END;",
            )?;
            Ok(())
        })
        .unwrap();
    let before = storage
        .with_connection(crate::storage::embedding_changes::latest_seq)
        .unwrap();
    replay();
    replay();
    storage.with_connection(|db| {
        let (rows, longest, writes): (i64, i64, i64) = db.query_row(
            "SELECT count(*), max(length(CAST(summary AS BLOB))), (SELECT count(*) FROM repairs) FROM chunks",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        assert!(rows > 1);
        assert_eq!(longest, 203);
        assert_eq!(writes, rows);
        assert_eq!(crate::storage::embedding_changes::latest_seq(db)?, before);
        Ok(())
    }).unwrap();
}

#[test]
fn growing_rollout_writes_only_new_vectors_and_repairs_missing_rows() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rollout-growth.jsonl");
    let mut lines=vec![r#"{"timestamp":"2026-08-06T12:00:00Z","type":"session_meta","payload":{"id":"heat-fixture","cwd":"/workspace/synthetic-project","source":"synthetic"}}"#.to_string()];
    let line = |i: usize| {
        serde_json::json!({"timestamp":"2026-08-06T12:00:01Z","type":"response_item","payload":{"type":"message","id":format!("u{i}"),"role":"user","content":[{"type":"input_text","text":format!("Investigate the workspace build failure in module number {i}")}]}}).to_string()
    };
    lines.extend((0..128).map(line));
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), root.path());
    let replay = |rows: &[String]| {
        std::fs::write(&path, rows.join("\n") + "\n").unwrap();
        let start = std::time::Instant::now();
        let out = import_rollout(
            &engine,
            &RolloutFile {
                path: path.clone(),
                mtime: "test".to_string(),
            },
            &mut |_| {},
        )
        .unwrap()
        .unwrap();
        let elapsed = start.elapsed();
        let writes = storage
            .with_connection(|conn| {
                let writes = conn.query_row("SELECT count(*) FROM embed_writes", [], |r| {
                    r.get::<_, i64>(0)
                })?;
                conn.execute("DELETE FROM embed_writes", [])?;
                Ok(writes)
            })
            .unwrap();
        eprintln!(
            "heat48 rows={} writes={} elapsed_us={}",
            out.chunks,
            writes,
            elapsed.as_micros()
        );
        (out.chunks, writes)
    };
    storage.with_connection(|c|{c.execute_batch("CREATE TEMP TABLE embed_writes(id TEXT); CREATE TEMP TRIGGER after_vector AFTER INSERT ON chunk_embeddings BEGIN INSERT INTO embed_writes VALUES(NEW.chunk_id); END; CREATE TEMP TRIGGER after_rewrite AFTER UPDATE ON chunk_embeddings BEGIN INSERT INTO embed_writes VALUES(NEW.chunk_id); END;")?;Ok(())}).unwrap();
    assert_eq!(replay(&lines), (128, 128));
    lines.push(line(128));
    let append = replay(&lines);
    let identical = replay(&lines);
    let first = crate::import::generate_chunk_id("codex:heat-fixture", 0);
    storage
        .with_connection(|c| {
            c.execute("DELETE FROM chunk_embeddings WHERE chunk_id=?1", [&first])?;
            Ok(())
        })
        .unwrap();
    let repaired = replay(&lines);
    lines[1] = line(9);
    let edit = replay(&lines);
    let tail = crate::import::generate_chunk_id("codex:heat-fixture", 128);
    lines.truncate(66);
    let shrink = replay(&lines);
    assert_eq!(
        storage
            .get_chunk_ids_for_conversation("codex:heat-fixture")
            .unwrap()
            .len(),
        65
    );
    assert!(!engine.search().try_read().unwrap().has_chunk(&tail));
    assert!(engine.search().try_read().unwrap().has_chunk(&first));
    assert_eq!(append, (129, 1));
    assert_eq!(identical, (129, 0));
    assert_eq!(repaired, (129, 1));
    assert_eq!(edit, (129, 1));
    assert_eq!(shrink, (65, 0));
}

#[test]
fn rollout_batch_error_preserves_committed_rows_and_retry_converges() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rollout-retry.jsonl");
    let source = include_str!("../../tests/fixtures/codex_rollout_modern.jsonl");
    std::fs::write(&path, source).unwrap();
    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), root.path());
    let mut file = RolloutFile {
        path: path.clone(),
        mtime: "old".into(),
    };
    import_rollout(&engine, &file, &mut |_| {})
        .unwrap()
        .unwrap();
    let read = || {
        let ids = storage
            .get_chunk_ids_for_conversation("codex:modern-fixture")
            .unwrap();
        let mut rows = storage
            .get_chunks_by_ids(&ids)
            .unwrap()
            .into_iter()
            .map(|c| (c.id, c.content))
            .collect::<Vec<_>>();
        rows.sort();
        rows
    };
    let before = read();
    let key = path.to_string_lossy();
    let changed = source.replace("SYNTHETIC USER REQUEST", "REWRITTEN USER REQUEST");
    assert_ne!(source, changed);
    std::fs::write(&path, &changed).unwrap();
    file.mtime = "new".into();
    storage.with_connection(|c|{
        c.execute_batch("CREATE TEMP TRIGGER fail_evidence BEFORE INSERT ON chunk_spans BEGIN SELECT RAISE(ABORT,'injected write failure'); END;")?;
        Ok(())
    }).unwrap();
    assert!(import_rollout(&engine, &file, &mut |_| {}).is_err());
    assert_eq!(
        storage.get_import_state_mtime(&key).unwrap().as_deref(),
        Some("old")
    );
    assert_eq!(read(), before);
    storage
        .with_connection(|c| {
            c.execute_batch("DROP TRIGGER fail_evidence")?;
            Ok(())
        })
        .unwrap();
    import_rollout(&engine, &file, &mut |_| {})
        .unwrap()
        .unwrap();
    assert_eq!(
        storage.get_import_state_mtime(&key).unwrap().as_deref(),
        Some("new")
    );
    assert!(read()
        .iter()
        .any(|(_, v)| v.contains("REWRITTEN USER REQUEST")));
}
