use super::*;

/// A legacy chunk with no chunk_provenance row has an unknown author, not
/// a tool author: predictive context does not inject it either.
#[tokio::test]
async fn a_legacy_csr_text_chunk_without_provenance_is_not_injected() {
    let root = tempfile::tempdir().unwrap();
    let storage = std::sync::Arc::new(crate::storage::Storage::open_memory().unwrap());
    let mut search = crate::search::SearchEngine::new(8);
    for (id, content) in [
        ("legacy-rule", "A standing rule from 10-12: “Keep receipts”"),
        ("plain", "we moved the index load out of the hook"),
    ] {
        let chunk = crate::import::ConversationChunk {
            id: id.into(),
            conversation_id: format!("conv-{id}"),
            project_name: "project".into(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq: 0,
            is_sidechain: false,
        };
        storage.insert_chunk(&chunk, &[1.0, 0.0]).unwrap();
        search.insert_chunk(id.to_string(), vec![1.0, 0.0]);
    }
    let engine = crate::engine::Engine::from_parts(
        storage,
        std::sync::Arc::new(crate::embeddings::EmbeddingEngine::new().unwrap()),
        std::sync::Arc::new(tokio::sync::RwLock::new(search)),
        root.path().to_path_buf(),
    );
    let results = search_chunks_with_vec_core(
        &engine,
        "",
        crate::search::hybrid::SearchMode::Vector,
        &[1.0, 0.0],
        5,
        0.0,
        "project",
        None,
        |_, _| Default::default(),
    )
    .await;
    let ids: Vec<_> = results
        .iter()
        .filter_map(|r| r.memory_id.as_deref())
        .collect();
    assert_eq!(ids, ["plain"]);
}
