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
