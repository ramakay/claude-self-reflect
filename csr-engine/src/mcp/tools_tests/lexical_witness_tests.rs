use super::*;

fn add_text(storage: &Storage, id: &str, body: &str) {
    let mut row = enriched_result_conv(id, id, 1.0, 0).chunk;
    row.content = body.into();
    storage.insert_chunk(&row, &[1.0, 0.0]).unwrap();
}

fn witness(storage: &Storage, query: &str) -> (Option<String>, Vec<String>) {
    let legs = keyword_legs(storage, query, 30, SearchMode::Hybrid, None).unwrap();
    let (ranked, bm25) = lexical::rank_keywords(
        &legs.keyword.hits,
        &legs.reflection_fts_hits,
        &legs.reflection_prefix_ids,
    );
    let rows: Vec<_> = legs
        .keyword
        .hits
        .into_iter()
        .map(|(chunk, _, _)| EnrichedResult {
            chunk,
            ..enriched_result("unused", 1.0, 0)
        })
        .collect();
    (
        lexical::phrase_witness(query, &bm25, &rows, |_| true).cloned(),
        ranked,
    )
}

#[test]
fn r6_short_japanese_uses_strong_weight_only_with_a_witness() {
    let storage = Storage::open_memory().unwrap();
    let query = "障害復旧";
    add_text(&storage, "discussion", "障害の原因を調べた");
    assert!(lexical::weak_lexical(
        query,
        witness(&storage, query).0.is_some()
    ));
    add_text(&storage, "answer", "障害復旧 を実行しました");
    let hit = witness(&storage, query).0;
    assert_eq!(hit.as_deref(), Some("answer"));
    assert!(!lexical::weak_lexical(query, hit.is_some()));
}

#[test]
fn r6_spanish_function_words_do_not_count_as_phrase_evidence() {
    let storage = Storage::open_memory().unwrap();
    let query = "para los que están";
    add_text(
        &storage,
        "spanish",
        "Consejos para los que están trabajando.",
    );
    let (hit, ranked) = witness(&storage, query);
    assert_eq!(ranked, ["spanish"]);
    assert!(hit.is_none());
    assert!(lexical::weak_lexical(query, hit.is_some()));
}

#[test]
fn r7_uppercase_os_counts_as_a_substantive_word() {
    let storage = Storage::open_memory().unwrap();
    let query = "how to update the OS";
    add_text(&storage, "answer", query);
    let (hit, ranked) = witness(&storage, query);
    assert_eq!(ranked, ["answer"]);
    assert_eq!(hit.as_deref(), Some("answer"));
    assert!(witness(&storage, "how to update the os").0.is_none());
}

#[test]
fn r6_exact_prefix_reflections_do_not_take_bm25_witness_slots() {
    let storage = Storage::open_memory().unwrap();
    let query = "rebuild the damaged catalog";
    for i in 0..12 {
        add_text(
            &storage,
            &format!("other-{i}"),
            "Unrelated inventory entry.",
        );
    }
    for i in 0..5 {
        add_text(
            &storage,
            &format!("terms-{i}"),
            "catalog damaged rebuild the catalog damaged rebuild the catalog damaged rebuild the",
        );
    }
    add_text(
        &storage,
        "answer",
        "We rebuild the damaged catalog every week.",
    );
    for i in 0..3 {
        storage
            .insert_reflection(
                &format!("reflection-{i}"),
                &format!("{query} is an example phrase."),
                &[],
                &[1.0, 0.0],
            )
            .unwrap();
    }
    let (hit, ranked) = witness(&storage, query);
    assert!(ranked[..3].iter().all(|id| id.starts_with("reflection-")));
    assert!(ranked.iter().position(|id| id == "answer").unwrap() >= 8);
    assert_eq!(hit.as_deref(), Some("answer"));
}
