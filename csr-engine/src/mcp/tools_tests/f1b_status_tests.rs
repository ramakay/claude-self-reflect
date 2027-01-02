use super::*;

#[test]
fn why_evidence_from_a_csr_text_chunk_is_labeled_and_kept() {
    use crate::search::reinstatement::{EvidenceItem, ReinstateTrace, Via};
    let storage = Arc::new(Storage::open_memory().unwrap());
    let mut index = SearchEngine::new(8);
    store_csr_text_chunk(
        &storage,
        &mut index,
        "csr-chunk",
        "conv-csr",
        CSR_RULE_TEXT,
        [1.0, 0.0, 0.0, 0.0],
    );
    let item = EvidenceItem {
        chunk_id: "csr-chunk".into(),
        conversation_id: "conv-csr".into(),
        score: 0.9,
        best_route: Via::Keyword,
        routes: [Via::Keyword].into_iter().collect(),
        route_scores: [(Via::Keyword, 0.9)].into_iter().collect(),
        timestamp: "2026-10-13T00:00:00Z".into(),
        excerpt: "A standing rule".into(),
        ratification: None,
        trust: crate::provenance::TrustTier::Unknown,
    };
    let labels = why_csr_text_labels(&storage, std::slice::from_ref(&item));
    let rendered = format_why_labeled(
        "q",
        &[item],
        &HashSet::new(),
        &ReinstateTrace::default(),
        &labels,
        &HashMap::new(),
    );
    assert!(rendered.contains("conv_conv-csr"), "kept: {rendered}");
    assert!(rendered.contains("[CSR text]"), "{rendered}");
}
