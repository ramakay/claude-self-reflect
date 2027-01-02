use super::*;

#[test]
fn validity_demote_verdict_only_sinks_its_own_chunk_in_shared_conversation() {
    let storage = Arc::new(Storage::open_memory().unwrap());
    let mut enriched = vec![
        enriched_result_conv("chunk-stale", "conv-shared", 0.95, 0),
        enriched_result_conv("chunk-live", "conv-shared", 0.90, 1),
    ];
    // The stored verdict already owns its chunk identity. Neither chunk
    // needs to repeat the symbol/filename text for binding to work.
    enriched[0].chunk.content = "historical implementation discussion".into();
    enriched[1].chunk.content = "unrelated live design discussion".into();
    let live_score = enriched[1].score;
    for result in &enriched {
        storage.insert_chunk(&result.chunk, &[1.0, 0.0]).unwrap();
    }
    let witness_id = install_demote_verdict_for(
        &storage,
        "/repo/src/lib.rs",
        "old_fn",
        "conv-shared",
        "conv-shared",
    );
    assert!(
        resolve_validity_with(
            &storage,
            std::slice::from_ref(&enriched[1].chunk),
            ConsumptionMode::Full,
        )
        .is_empty(),
        "legacy conversation-only identity must abstain when storage contains siblings"
    );
    storage
        .with_connection(|conn| {
            crate::storage::witness_verdicts::bind_witness_to_chunk(
                conn,
                witness_id,
                "chunk-stale",
            )?;
            crate::storage::witness_ledger::insert_witness(
                conn,
                &crate::storage::witness_ledger::WitnessLedgerRow {
                    id: 0,
                    project: "proj".into(),
                    file: "/repo/src/lib.rs".into(),
                    symbol: Some("old_fn".into()),
                    span_start: Some(1),
                    span_end: Some(3),
                    stamp: "b3:2".into(),
                    tier: "committed".into(),
                    at_oid: Some("bbb".into()),
                    source_kind: "backfill".into(),
                    source_id: Some("bbb:old_fn".into()),
                },
            )?;
            let newest_witness = crate::storage::witness_ledger::latest_witness_for_symbol(
                conn,
                "proj",
                "/repo/src/lib.rs",
                Some("old_fn"),
            )?
            .expect("second witness must exist");
            crate::storage::witness_verdicts::insert_verdict_if_changed(
                conn,
                &crate::storage::witness_verdicts::WitnessVerdictRow {
                    witness_id: newest_witness.id,
                    verdict: crate::storage::witness_verdicts::VerdictKind::AnchorObsolete,
                    successor_witness_id: None,
                    receipt_oid: Some("cafebabe".into()),
                    observed_head_oid: "cafebabe".into(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    let chunks: Vec<_> = enriched.iter().map(|result| result.chunk.clone()).collect();
    let validity = resolve_validity_with(&storage, &chunks, ConsumptionMode::Full);

    assert!(is_demote_channel(&validity, "chunk-stale"));
    assert!(!validity.contains_key("chunk-live"));
    assert!(
        resolve_validity_with(
            &storage,
            std::slice::from_ref(&chunks[1]),
            ConsumptionMode::Full,
        )
        .is_empty(),
        "a retrieval window containing only the clean sibling must not inherit the verdict"
    );

    let rerank_ids: Vec<&str> = enriched
        .iter()
        .filter(|result| !is_demote_channel(&validity, &result.chunk.id))
        .map(|result| result.chunk.id.as_str())
        .collect();
    assert_eq!(rerank_ids, ["chunk-live"]);

    let now = chrono::Utc::now();
    let label = crate::storage::ancestry::AncestryLabel {
        conversation_id: "conv-shared".into(),
        state: crate::storage::ancestry::AncestryState::Shipped,
        release_tag: Some("v1.0.0".into()),
        releases_behind: 5,
        repository: "/repo".into(),
        refreshed_at: now.to_rfc3339(),
    };
    let config = decay::DecayConfig::for_search();
    let (_, stale_ancestry_applied) = score_chunk_candidate(
        enriched[0].score,
        &enriched[0].chunk,
        &now,
        &[],
        &config,
        &validity,
        Some(&label),
        false,
        &unscoped_search_scope(),
        RetrievalPolicy::Legacy,
    );
    let (_, live_ancestry_applied) = score_chunk_candidate(
        enriched[1].score,
        &enriched[1].chunk,
        &now,
        &[],
        &config,
        &validity,
        Some(&label),
        false,
        &unscoped_search_scope(),
        RetrievalPolicy::Legacy,
    );
    assert!(!stale_ancestry_applied);
    assert!(live_ancestry_applied);

    apply_validity_partition(&mut enriched, &validity, false);

    assert_eq!(enriched[0].chunk.id, "chunk-live");
    assert_eq!(enriched[0].score.to_bits(), live_score.to_bits());
    assert_eq!(enriched[0].resolution, None);
    assert!(!enriched[0].validity_demoted);
    assert_eq!(enriched[1].chunk.id, "chunk-stale");
    assert!(enriched[1].validity_demoted);
    assert_eq!(
        enriched[1].resolution.as_deref(),
        Some("[stale anchor] old_fn no longer in current code (receipt cafebab)")
    );
}
