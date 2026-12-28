use super::*;
use crate::{embeddings::EmbeddingEngine, search::SearchEngine};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use tokio::sync::RwLock;

fn fixture(engine: &Engine, name: &str, at: u64) -> PathBuf {
    let path = engine
        .projects_dir()
        .join("proj")
        .join(format!("{name}.jsonl"));
    let body = serde_json::json!({"type":"user","uuid":format!("{name}-0"),"timestamp":"2026-12-20T10:00:00Z","message":{"content":format!("start of {name}")}});
    std::fs::write(&path, format!("{body}\n")).unwrap();
    std::fs::File::open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(at))
        .unwrap();
    path
}

async fn damaged(engine: &Engine, name: &str, at: u64) -> PathBuf {
    let path = fixture(engine, name, at);
    engine.import_file(&path, "proj").await.unwrap();
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    let body = serde_json::json!({"type":"assistant","uuid":format!("{name}-1"),"timestamp":"2026-12-20T10:01:00Z","message":{"content":[{"type":"text","text":format!("{name}missingword")} ]}});
    writeln!(file, "{body}").unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(at + 1))
        .unwrap();
    engine.storage().mark_file_imported(&path, 1).unwrap();
    path
}

#[tokio::test]
async fn tail_heal_resumes_frozen_newest_first_list_and_skips_failures() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("proj")).unwrap();
    let storage = Arc::new(Storage::open(&dir.path().join("csr-engine.db")).unwrap());
    assert_eq!(storage.get_meta(KEY).unwrap().as_deref(), Some("done"));
    let engine = Engine::from_parts_with_index_dir(
        storage.clone(),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        projects,
        dir.path().join("index-v3"),
    );
    let old = damaged(&engine, "old", 1_700_000_000).await;
    let newest = damaged(&engine, "newest", 1_700_000_020).await;
    let failing = damaged(&engine, "failing", 1_700_000_010).await;
    let deleted = damaged(&engine, "deleted", 1_700_000_030).await;
    std::fs::remove_file(deleted).unwrap();
    storage
        .with_connection(|c| {
            c.execute("DELETE FROM meta WHERE key=?1", [KEY])?;
            Ok(())
        })
        .unwrap();
    let mut pass = Pass::open(&engine).unwrap().unwrap();
    assert_eq!(
        pass.files,
        vec![newest.clone(), failing.clone(), old.clone()]
    );
    assert!(
        Pass::open(&engine).unwrap().is_none(),
        "only one repair owner"
    );
    pass.step(&engine).await.unwrap();
    assert_eq!(pass.progress.next, 1);
    drop(pass);
    let late = damaged(&engine, "late", 1_700_000_040).await;
    std::fs::remove_file(failing).unwrap();
    let mut pass = Pass::open(&engine).unwrap().unwrap();
    assert_eq!(pass.progress.next, 1);
    assert!(!pass.files.contains(&late));
    while !pass.done() {
        pass.step(&engine).await.unwrap();
    }
    pass.finish(&engine).await.unwrap();
    assert!(pass.done());
    assert_eq!(pass.progress.repaired, 2);
    assert_eq!(pass.progress.pieces, 2);
    assert_eq!(pass.progress.failed, 1);
    assert_eq!(storage.get_meta(KEY).unwrap().as_deref(), Some("done"));
    assert!(storage.get_meta(FILES).unwrap().is_none());
    for word in ["oldmissingword", "newestmissingword"] {
        assert_eq!(storage.fts5_chunk_doc_count(word, 2).unwrap(), 1);
    }
    assert_eq!(
        storage.fts5_chunk_doc_count("latemissingword", 2).unwrap(),
        0
    );
    assert_eq!(
        storage
            .fts5_chunk_doc_count("deletedmissingword", 2)
            .unwrap(),
        0
    );
    drop(pass);
    assert!(Pass::open(&engine).unwrap().is_none());
}

#[tokio::test]
async fn tail_heal_refreshes_a_stale_cache_without_rewriting_a_correct_vector() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("proj")).unwrap();
    let storage = Arc::new(Storage::open(&dir.path().join("csr-engine.db")).unwrap());
    let engine = Engine::from_parts_with_index_dir(
        storage.clone(),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        projects,
        dir.path().join("index-v3"),
    );
    let source = fixture(&engine, "correct", 1_700_000_000);
    engine.import_file(&source, "proj").await.unwrap();
    let ids = storage.get_chunk_ids_for_conversation("correct").unwrap();
    let vector = storage.get_chunk_vectors_by_ids(&ids).unwrap().remove(0).1;
    {
        let mut index = engine.search().write().await;
        index.remove_chunk(&ids[0]);
        index.insert_chunk(ids[0].clone(), vector.iter().map(|v| -v).collect());
        assert!(index.search_chunks(&vector, 5, 0.9).is_empty());
    }
    let fence = storage.latest_embedding_change_seq().unwrap();
    storage
        .with_connection(|c| {
            c.execute("DELETE FROM meta WHERE key=?1", [KEY])?;
            Ok(())
        })
        .unwrap();
    foreground(&engine, false).await.unwrap();
    assert!(indexes_ready(&storage).unwrap());
    assert_eq!(storage.latest_embedding_change_seq().unwrap(), fence);
    assert_eq!(storage.get_meta(KEY).unwrap().as_deref(), Some("done"));
    let summary: Progress =
        serde_json::from_str(&storage.get_meta(SUMMARY).unwrap().unwrap()).unwrap();
    assert_eq!((summary.repaired, summary.pieces), (0, 0));
    let hits = engine.search().read().await.search_chunks(&vector, 5, 0.99);
    assert!(hits.iter().any(|hit| hit.id == ids[0]));
}

#[tokio::test]
async fn tail_heal_unchanged_file_only_updates_a_changed_import_stamp() {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("proj")).unwrap();
    let storage = Arc::new(Storage::open(&dir.path().join("csr-engine.db")).unwrap());
    let engine = Engine::from_parts_with_index_dir(
        storage.clone(),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        projects,
        dir.path().join("index-v3"),
    );
    let path = fixture(&engine, "unchanged", 1_700_000_000);
    engine.import_file(&path, "proj").await.unwrap();
    storage.prepare_import_indexes().unwrap();
    let changes = || {
        storage
            .with_connection(|db| Ok(db.total_changes()))
            .unwrap()
    };
    let scan = || {
        crate::import::watcher::content_diff(
            &storage,
            engine.embeddings(),
            engine.search(),
            engine.projects_dir(),
            &path,
            true,
        )
    };
    let before = changes();
    assert_eq!(scan().await.unwrap(), 0);
    assert_eq!(changes(), before, "unchanged scan writes nothing");
    std::fs::File::open(&path)
        .unwrap()
        .set_modified(UNIX_EPOCH + Duration::from_secs(1_700_000_001))
        .unwrap();
    assert_eq!(scan().await.unwrap(), 0);
    assert!(storage.is_file_imported(&path).unwrap());
    let after = changes();
    assert!(after > before);
    assert_eq!(scan().await.unwrap(), 0);
    assert_eq!(changes(), after);

    // An unplaceable pre-scrubber row must still be protected and reported.
    // Subsequent forced comparisons need no new waiting mark.
    storage
        .with_connection(|db| {
            db.execute("UPDATE import_state SET secrets_redacted=NULL", [])?;
            db.execute(
                "UPDATE chunks SET content='legacy text absent from the transcript'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(scan().await.unwrap(), 0);
    assert_eq!(storage.legacy_frontier_counts().unwrap(), (0, 1));
    let waiting = changes();
    assert_eq!(scan().await.unwrap(), 0);
    assert_eq!(changes(), waiting);
}

/// Exercise the actual damaged published-build fixture when supplied by the
/// Studio repair harness. No other store is opened by this test.
#[tokio::test]
#[ignore = "requires the synthetic published-build repair fixture"]
async fn tail_heal_published_fixture_search() {
    let home = PathBuf::from(std::env::var_os("CSR_TAIL_HEAL_PROOF_HOME").unwrap());
    let fixture: serde_json::Value =
        serde_json::from_slice(&std::fs::read(home.join("fixture.json")).unwrap()).unwrap();
    let engine = Engine::new(
        &home.join(".claude-self-reflect/csr-engine.db"),
        &home.join(".claude/projects"),
    )
    .unwrap();
    assert_eq!(
        engine.storage().get_meta(KEY).unwrap().as_deref(),
        Some("done")
    );
    for name in ["plain", "legacy", "image", "sub"] {
        let conv = fixture["ids"][name].as_str().unwrap();
        for n in 0..40 {
            let word = format!("{name}marker{n:03}");
            let hits = engine.storage().fts5_search_expr(&word, 10, None).unwrap();
            assert!(
                hits.iter().any(|(hit, _, _)| hit.conversation_id == conv),
                "missing word {word}"
            );
        }
        let ids = engine
            .storage()
            .get_chunk_ids_for_conversation(conv)
            .unwrap();
        let chunks = engine.storage().get_chunks_by_ids(&ids).unwrap();
        assert_eq!(chunks.len(), 4);
        for chunk in chunks {
            let query = engine.embeddings().embed_single(&chunk.content).unwrap();
            let hits = engine.search().read().await.search_chunks(&query, 20, 0.0);
            assert!(
                hits.iter()
                    .any(|hit| hit.id == chunk.id && hit.score > 0.99),
                "stale vector for {name}"
            );
        }
    }
}
