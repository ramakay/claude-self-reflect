use super::*;

/// One long message between two short ones, so a chunk boundary falls inside it.
fn long_message_session(src: &Path) {
    let words: Vec<String> = (0..900).map(|n| format!("word{n:04}")).collect();
    let body = [
        session_message(0, "the opening ask"),
        session_message(1, &words.join(" ")),
        session_message(2, "the closing line"),
    ]
    .concat();
    fs::write(src, body).unwrap();
}

/// Leave `conv` as an import that died after two chunks leaves it: those rows,
/// no summary, and the import state as it was before the first of them.
fn die_after_two_chunks(engine: &crate::engine::Engine, conv: &str) {
    engine
        .storage()
        .with_connection(|conn| {
            for table in ["chunk_embeddings", "chunk_provenance", "chunk_spans"] {
                conn.execute(
                    &format!(
                        "DELETE FROM {table} WHERE chunk_id IN
                             (SELECT id FROM chunks WHERE conversation_id = ?1 AND seq >= 2)"
                    ),
                    [conv],
                )?;
            }
            conn.execute(
                "DELETE FROM chunks WHERE conversation_id = ?1 AND seq >= 2",
                [conv],
            )?;
            forget_summary(conn, conv)?;
            conn.execute(
                "UPDATE import_state SET file_mtime = '', chunks_imported = 0
                 WHERE conversation_id = ?1",
                [conv],
            )?;
            Ok(())
        })
        .unwrap();
}

fn forget_summary(conn: &rusqlite::Connection, conv: &str) -> anyhow::Result<()> {
    let id = format!("heuristic_{conv}");
    conn.execute(
        "DELETE FROM reflection_embeddings WHERE reflection_id = ?1",
        [&id],
    )?;
    conn.execute("DELETE FROM reflections WHERE id = ?1", [&id])?;
    conn.execute(
        "DELETE FROM enrichment_state WHERE conversation_id = ?1",
        [conv],
    )?;
    Ok(())
}

fn has_summary(engine: &crate::engine::Engine, conv: &str) -> bool {
    engine
        .storage()
        .get_reflection_by_id(&format!("heuristic_{conv}"))
        .unwrap()
        .is_some()
}

/// Every chunk is stored and the import dies before the summary: the file must
/// still read as not imported, and the next import must write the summary though
/// it finds no chunk to store.
async fn an_import_that_died_before_its_summary_writes_it(via: Via) {
    let rig = Rig::new();
    let engine = engine_for(&rig).await;
    let src = rig.source("sess-late.jsonl");
    long_message_session(&src);
    // The file is marked imported only after its summary: a mark that is refused
    // leaves a summary behind.
    engine
        .storage()
        .with_connection(|conn| {
            Ok(conn.execute_batch(
                "CREATE TRIGGER no_mark BEFORE INSERT ON import_state
                 WHEN NEW.file_mtime <> '' BEGIN SELECT RAISE(FAIL, 'stopped here'); END;",
            )?)
        })
        .unwrap();
    assert!(try_import_via(&engine, &rig, &src, via).await.is_err());
    assert!(has_summary(&engine, "sess-late"));
    assert!(!engine.storage().is_file_imported(&src).unwrap());

    engine
        .storage()
        .with_connection(|conn| {
            conn.execute_batch("DROP TRIGGER no_mark")?;
            forget_summary(conn, "sess-late")
        })
        .unwrap();
    import_via(&engine, &rig, &src, via).await;
    assert!(has_summary(&engine, "sess-late"));
    assert!(engine.storage().is_file_imported(&src).unwrap());
}

#[tokio::test]
async fn an_import_that_died_before_its_summary_writes_it_on_the_engine_path() {
    an_import_that_died_before_its_summary_writes_it(Via::Engine).await;
}

#[tokio::test]
async fn an_import_that_died_before_its_summary_writes_it_on_the_watcher_path() {
    an_import_that_died_before_its_summary_writes_it(Via::Watcher).await;
}

/// The stamp is there before the first chunk row, the file still reads as not
/// imported, and rows that are there without a stamp still read as legacy.
#[tokio::test]
async fn an_import_is_stamped_before_its_first_chunk_is_stored() {
    let rig = Rig::new();
    let engine = engine_for(&rig).await;
    let src = rig.source("sess-begun.jsonl");
    long_message_session(&src);
    assert_eq!(
        resolve(engine.storage(), &src, "sess-begun").unwrap(),
        Resume::Fresh
    );
    assert_eq!(stamp_of(&engine, &src).as_deref(), Some("{}"));
    assert!(!engine.storage().is_file_imported(&src).unwrap());

    let old = rig.source("sess-old.jsonl");
    let conv = legacy_conversation(&engine, &old).await;
    assert!(matches!(
        engine.storage().begin_import(&old, &conv).unwrap(),
        LegacyState::Legacy(_)
    ));
    assert_eq!(stamp_of(&engine, &old), None);
}

async fn an_import_that_died_half_way_is_finished(via: Via) {
    let rig = Rig::new();
    let engine = engine_for(&rig).await;
    let src = rig.source("sess-died.jsonl");
    long_message_session(&src);
    import_via(&engine, &rig, &src, via).await;
    let whole = stored_rows(&engine, "sess-died");
    assert!(whole.len() > 4, "the long message spans several chunks");

    die_after_two_chunks(&engine, "sess-died");
    assert_eq!(stored_rows(&engine, "sess-died").len(), 2);
    import_via(&engine, &rig, &src, via).await;

    assert_eq!(stored_rows(&engine, "sess-died"), whole);
    assert!(has_summary(&engine, "sess-died"));
    assert_eq!(frontier_rows(&engine), 0);
    assert!(engine.storage().is_file_imported(&src).unwrap());
}

#[tokio::test]
async fn an_import_that_died_half_way_is_finished_by_the_engine_path() {
    an_import_that_died_half_way_is_finished(Via::Engine).await;
}

#[tokio::test]
async fn an_import_that_died_half_way_is_finished_by_the_watcher_path() {
    an_import_that_died_half_way_is_finished(Via::Watcher).await;
}

/// A store an earlier build left with both kinds: a frontier on a conversation
/// whose rows a scrubbing build wrote, and one on rows older than the scrubber.
/// The first is dropped and its missing text comes back; the second stands.
#[tokio::test]
async fn a_false_frontier_is_dropped_and_repaired_and_a_true_one_stands() {
    let rig = Rig::new();
    let engine = engine_for(&rig).await;
    let old = rig.source("sess-true.jsonl");
    let true_conv = legacy_conversation(&engine, &old).await;
    filetime_touch(&old);
    import_via(&engine, &rig, &old, Via::Engine).await;
    let old_rows = stored_rows(&engine, &true_conv);
    assert_eq!(frontier_rows(&engine), 1);

    let src = rig.source("sess-false.jsonl");
    long_message_session(&src);
    import_via(&engine, &rig, &src, Via::Watcher).await;
    let whole = stored_rows(&engine, "sess-false");
    die_after_two_chunks(&engine, "sess-false");
    engine
        .storage()
        .record_legacy_frontier("sess-false", 1, 2)
        .unwrap();
    engine
        .storage()
        .with_connection(|conn| {
            conn.execute(
                "UPDATE chunks SET created_at = CASE conversation_id WHEN 'sess-false'
                     THEN datetime('now', '+1 hour') ELSE datetime('now', '-90 days') END",
                [],
            )?;
            conn.execute(
                "DELETE FROM meta WHERE key = ?1",
                [crate::tail_heal::FRONTIERS],
            )?;
            Ok(())
        })
        .unwrap();
    // The state the old build reached: imported, with the long message cut short.
    import_via(&engine, &rig, &src, Via::Watcher).await;
    assert!(engine.storage().is_file_imported(&src).unwrap());
    assert!(stored_rows(&engine, "sess-false").len() < whole.len());

    crate::tail_heal::foreground(&engine, false).await.unwrap();

    assert_eq!(stored_rows(&engine, "sess-false"), whole);
    assert!(engine
        .storage()
        .legacy_frontier("sess-false")
        .unwrap()
        .is_none());
    assert_eq!(frontier_rows(&engine), 1);
    assert_eq!(stored_rows(&engine, &true_conv), old_rows);
}
