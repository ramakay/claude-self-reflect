use super::*;

/// The production write path (`store_reflection_internal`, real embeddings)
/// for a story and a ledger row with the same words: every tool that reads
/// reflections returns the story and never the shift.
#[tokio::test]
async fn shift_ledger_rows_written_for_real_never_reach_the_search_tools() {
    let storage = Arc::new(Storage::open_memory().unwrap());
    let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
    let search = Arc::new(RwLock::new(SearchEngine::new(EmbeddingEngine::dimension())));
    let words = "the scheduler now retries the upload queue after a timeout";
    store_reflection_internal(
        &storage,
        &embeddings,
        &search,
        &format!("{words} STORYPROSE"),
        &[
            "session_story".to_string(),
            "project_shiftleak".to_string(),
            "conv_leak1".to_string(),
        ],
    )
    .await
    .unwrap();
    store_reflection_internal(
        &storage,
        &embeddings,
        &search,
        &format!("[shift: model-derived] {words} LEAKEDSHIFT"),
        &[
            "narrative_shift".to_string(),
            "shift_project:shiftleak".to_string(),
            "shift_conv:leak1".to_string(),
            "shift_sig_00aa11bb22cc33dd".to_string(),
        ],
    )
    .await
    .unwrap();
    assert_eq!(
        storage
            .get_ledger_reflections_by_tag("narrative_shift", 5)
            .unwrap()
            .len(),
        1,
        "the ledger row is stored (never deleted)"
    );

    let replies = [
        reflect_on_past(&storage, &embeddings, &search, words, 5, 0.0, None)
            .await
            .unwrap(),
        get_more_results(&storage, &embeddings, &search, words, 0, 5, 0.0, None)
            .await
            .unwrap(),
        why(
            &storage,
            &embeddings,
            &search,
            words,
            None,
            &crate::search::reinstatement::ReinstateConfig::default(),
        )
        .await
        .unwrap(),
        quick_check(&storage, &embeddings, &search, words, 0.0, None)
            .await
            .unwrap(),
        search_insights(&storage, &embeddings, &search, words, None)
            .await
            .unwrap(),
        search_by_concept(&storage, &embeddings, &search, words, 5, None)
            .await
            .unwrap(),
    ];
    for (i, reply) in replies.iter().enumerate() {
        assert!(!reply.contains("LEAKEDSHIFT"), "tool {i} leaked:\n{reply}");
    }
    assert!(
        replies[0].contains("STORYPROSE"),
        "the story still comes back:\n{}",
        replies[0]
    );
}
