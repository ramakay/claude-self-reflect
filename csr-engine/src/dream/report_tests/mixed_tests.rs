use super::*;

/// F5 regression: a fully malformed/unparseable batch reply
/// (`parse_sentence_batch` returns an empty map, exactly as it does for
/// `"not json at all"`) must still leave every card in the batch cached
/// — with its deterministic fallback, since `apply_sentence_replies` is
/// what `curate_sentences_with` now calls unconditionally after
/// `narrative_usage` is recorded, regardless of reply quality.
#[test]
fn malformed_batch_reply_caches_fallbacks_for_every_card_converging_next_pass() {
    let storage = Storage::open_memory().unwrap();
    let mut cards: Vec<StoryCardView> = (0..3)
        .map(|index| {
            build_story_card(&StorySession {
                session_id: format!("mal{index}-malformed-session"),
                project: "proj".into(),
                timestamp: "2026-08-10T00:00:00Z".into(),
                request: Some(format!("do malformed task {index}")),
                outcome: Some("shipped".into()),
                ..Default::default()
            })
        })
        .collect();
    assert_eq!(curation_misses(&storage, &cards).len(), cards.len());

    let hashes: Vec<String> = cards.iter().map(sentence_hash).collect();
    // The exact shape `curate_sentences_with` produces from an
    // unparseable model reply: `parse_sentence_batch` on garbage text.
    let replies = parse_sentence_batch("this is not json at all");
    assert!(replies.is_empty(), "fixture must actually be unparseable");

    let all_indices: Vec<usize> = (0..cards.len()).collect();
    apply_sentence_replies(
        &storage,
        &mut cards,
        &all_indices,
        &hashes,
        &replies,
        "test-model",
    );

    assert!(
        curation_misses(&storage, &cards).is_empty(),
        "a malformed reply must not leave any batch card as a permanent miss"
    );
    for card in &cards {
        let expected_fallback = fallback_sentence("success", card.request_text.as_deref());
        assert_eq!(
            card.summary, expected_fallback,
            "displayed summary must be the deterministic fallback"
        );
        assert_eq!(
            cached_sentence(&storage, &card.session_short, &sentence_hash(card))
                .map(|(headline, _)| headline),
            Some(expected_fallback),
            "cached headline must be the fallback, not any model text"
        );
        assert_eq!(
            cached_model(&storage, &card.session_short).as_deref(),
            Some(FALLBACK_MODEL_TAG),
            "a fallback-cached row must be tagged as such, not attributed to the model"
        );
    }
}
