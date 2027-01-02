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

/// Hybrid fixture: one strong semantic chunk, and several chunks that only the
/// keyword channel can reach (their vectors sit below any cosine floor), each
/// failing a different hook filter except `kw-ok`.
async fn hybrid_engine() -> (Engine, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let storage = std::sync::Arc::new(crate::storage::Storage::open_memory().unwrap());
    let mut search = crate::search::SearchEngine::new(8);
    let fresh = chrono::Utc::now().to_rfc3339();
    let old = (chrono::Utc::now() - chrono::Duration::days(60)).to_rfc3339();
    let keyword = "implementation of parse_widget_identifier";
    let csr_rule = format!(
        "A standing rule from 10-12: \u{201c}{} parse_widget_identifier\u{201d}",
        "x".repeat(400)
    );
    let rows = [
        (
            "sem-high",
            "conv-sem",
            "project",
            fresh.as_str(),
            "unrelated conceptual match",
            [1.0, 0.0],
        ),
        (
            "kw-ok",
            "conv-ok",
            "project",
            fresh.as_str(),
            keyword,
            [0.4, 0.916_515_1],
        ),
        (
            "kw-other-project",
            "conv-other",
            "elsewhere",
            fresh.as_str(),
            keyword,
            [0.4, 0.916_515_1],
        ),
        (
            "kw-self",
            "current-session",
            "project",
            fresh.as_str(),
            keyword,
            [0.4, 0.916_515_1],
        ),
        (
            "kw-old",
            "conv-old",
            "project",
            old.as_str(),
            keyword,
            [0.4, 0.916_515_1],
        ),
        (
            "kw-csr",
            "conv-csr",
            "project",
            fresh.as_str(),
            csr_rule.as_str(),
            [0.4, 0.916_515_1],
        ),
        (
            "kw-unrelated",
            "conv-un",
            "project",
            fresh.as_str(),
            "nothing to match here",
            [0.4, 0.916_515_1],
        ),
    ];
    for (seq, (id, conv, project, ts, content, vec)) in rows.iter().enumerate() {
        let chunk = crate::import::ConversationChunk {
            id: (*id).into(),
            conversation_id: (*conv).into(),
            project_name: (*project).into(),
            timestamp: (*ts).into(),
            content: (*content).into(),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq,
            is_sidechain: false,
        };
        storage.insert_chunk(&chunk, vec).unwrap();
        storage
            .insert_chunk_provenance(
                id,
                &crate::provenance::ChunkProvenance {
                    author: crate::provenance::Speaker::User,
                    source_conv_id: chunk.conversation_id.clone(),
                    supersedes: None,
                },
            )
            .unwrap();
        search.insert_chunk(chunk.id.clone(), vec.to_vec());
    }
    let engine = crate::engine::Engine::from_parts(
        storage,
        std::sync::Arc::new(crate::embeddings::EmbeddingEngine::new().unwrap()),
        std::sync::Arc::new(tokio::sync::RwLock::new(search)),
        root.path().to_path_buf(),
    );
    (engine, root)
}

async fn hybrid_ids(
    engine: &Engine,
    mode: crate::search::hybrid::SearchMode,
) -> Vec<(String, f32)> {
    search_chunks_with_vec_core(
        engine,
        "parse_widget_identifier",
        mode,
        &[1.0, 0.0],
        10,
        0.5,
        "project",
        Some("current-session"),
        |_, _| Default::default(),
    )
    .await
    .into_iter()
    .map(|r| (r.memory_id.unwrap(), r.score))
    .collect()
}

#[tokio::test]
async fn hybrid_prompt_search_surfaces_a_keyword_hit_below_the_cosine_floor() {
    use crate::search::hybrid::SearchMode;
    let (engine, _root) = hybrid_engine().await;

    let hybrid = hybrid_ids(&engine, SearchMode::Hybrid).await;
    let names: Vec<&str> = hybrid.iter().map(|(id, _)| id.as_str()).collect();
    // The keyword hit reaches the page; every filter still removes its own victim.
    assert!(names.contains(&"sem-high"), "{names:?}");
    assert!(names.contains(&"kw-ok"), "{names:?}");
    for filtered in [
        "kw-other-project",
        "kw-self",
        "kw-old",
        "kw-csr",
        "kw-unrelated",
    ] {
        assert!(!names.contains(&filtered), "{filtered} leaked: {names:?}");
    }
    // The vector hit keeps its cosine; the keyword-only hit carries the
    // MCP path's decayed keyword score.
    let score = |id: &str| hybrid.iter().find(|(i, _)| i == id).unwrap().1;
    assert!((score("sem-high") - 1.0).abs() < 1e-4, "{hybrid:?}");
    let keyword = score("kw-ok");
    assert!(keyword > 0.40 && keyword <= 0.45, "{keyword}");

    // Vector mode is the old behaviour; fts mode is keyword only.
    let vector = hybrid_ids(&engine, SearchMode::Vector).await;
    assert_eq!(vector.len(), 1);
    assert_eq!(vector[0].0, "sem-high");
    let fts = hybrid_ids(&engine, SearchMode::Fts).await;
    assert_eq!(fts.len(), 1);
    assert_eq!(fts[0].0, "kw-ok");
}
