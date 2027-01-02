use super::*;

#[tokio::test]
async fn e2e_active_forgetting_pagination_is_disjoint_exhaustive_and_repeatable() {
    let (storage, search) = active_forgetting_e2e_fixture();
    let q = [1.0f32, 0.0, 0.0, 0.0];

    // The initial page ends inside the demoted section. Its accelerated
    // order is [new, old], so get_more must continue with old rather than
    // repeat new from the raw-score order [old, new].
    let page1 = reflect_on_past_with_vec(
        &storage,
        &search,
        &q,
        "topic",
        3,
        0.1,
        Some("all"),
        0,
        true,
        ConsumptionMode::Full,
        true,
    )
    .await
    .unwrap();
    let page2 = get_more_results_with_vec_active(
        &storage,
        &search,
        &q,
        "topic",
        3,
        1,
        0.1,
        Some("all"),
        ConsumptionMode::Full,
        true,
    )
    .await
    .unwrap();

    let expected = [
        ("chunk-valid-a", "valid alpha claim"),
        ("chunk-valid-b", "valid beta claim"),
        ("chunk-demoted-new", "recent stale old_fn claim"),
        ("chunk-demoted-old", "old stale old_fn claim"),
    ];
    assert!(expected[..3].windows(2).all(|pair| {
        pos_of(&page1, &format!("<id>{}</id>", pair[0].0))
            < pos_of(&page1, &format!("<id>{}</id>", pair[1].0))
    }));
    assert!(
        page2.contains("old stale old_fn claim"),
        "get_more must continue the initial active-forgetting order:\n{page2}"
    );

    for (id, marker) in &expected[..3] {
        assert!(
            page1.contains(&format!("<id>{id}</id>")) && !page2.contains(marker),
            "{id} must appear only on page 1"
        );
    }
    assert!(
        !page1.contains("<id>chunk-demoted-old</id>") && page2.contains("old stale old_fn claim"),
        "chunk-demoted-old must appear only on page 2"
    );
    assert_eq!(
        expected
            .iter()
            .filter(|(id, marker)| {
                page1.contains(&format!("<id>{id}</id>")) || page2.contains(marker)
            })
            .count(),
        expected.len(),
        "pages must exhaust the active-forgetting candidate set"
    );

    let demoted_page = get_more_results_with_vec_active(
        &storage,
        &search,
        &q,
        "topic",
        2,
        2,
        0.1,
        Some("all"),
        ConsumptionMode::Full,
        true,
    )
    .await
    .unwrap();
    assert!(
        pos_of(&demoted_page, "recent stale old_fn claim")
            < pos_of(&demoted_page, "old stale old_fn claim"),
        "get_more must preserve accelerated ordering within the demoted section:\n{demoted_page}"
    );
    let demoted_page_again = get_more_results_with_vec_active(
        &storage,
        &search,
        &q,
        "topic",
        2,
        2,
        0.1,
        Some("all"),
        ConsumptionMode::Full,
        true,
    )
    .await
    .unwrap();
    assert_eq!(
        demoted_page, demoted_page_again,
        "repeated get_more requests must return identical ordering"
    );
}
