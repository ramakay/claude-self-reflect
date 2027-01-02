//! Integration tests for the CSR engine pipeline.
//!
//! These tests cover: JSONL parsing → storage → search → formatting.
//! Embedding tests are behind the `embedding` feature flag since they require
//! downloading the ONNX model (~30MB) on first run.

use std::path::PathBuf;

use csr_engine::format::{self, EnrichedResult};
use csr_engine::import::ConversationChunk;
use csr_engine::search::SearchEngine;
use csr_engine::storage::Storage;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

// ─── Trained re-ranker persistence ───

#[test]
fn trained_rerank_persistence_is_auditable_and_batched() {
    use csr_engine::storage::trained_rerank::{
        ExposureImpression, ExposureItem, GateClusterReceipt, ModelAttempt, ReactionLabel,
    };

    let storage = Storage::open_memory().unwrap();
    storage
        .record_rerank_exposure(&ExposureImpression {
            impression_id: "imp-1".into(),
            session_id: "session-1".into(),
            project: "project-1".into(),
            surface: "prompt_submit".into(),
            query_hash: Some("query-hash".into()),
            query_embedding: Some(vec![1.0, 0.0]),
            intent: "explore".into(),
            shown_at: "2026-08-01T10:00:00Z".into(),
            feature_schema: csr_engine::search::trained_rerank::FEATURE_SCHEMA,
            legacy: false,
            items: vec![ExposureItem {
                rank: 0,
                memory_id: "memory-1".into(),
                conversation_id: Some("source-1".into()),
                source_type: "chunk".into(),
                baseline_score: Some(0.8),
                cosine: Some(0.7),
                recency: Some(0.6),
                graph_proximity: Some(0.0),
                author: Some("user".into()),
                is_scaffold: false,
                is_mechanic: false,
                supersedes: false,
            }],
        })
        .unwrap();

    storage
        .upsert_rerank_reaction_label(&ReactionLabel {
            session_id: "session-1".into(),
            assistant_turn: 2,
            next_user_turn: 3,
            assistant_ts: Some("2026-08-01T10:00:01Z".into()),
            next_user_ts: Some("2026-08-01T10:00:02Z".into()),
            reaction: "acceptance".into(),
            proposed_reaction: Some("acceptance".into()),
            confidence: 0.91,
            runner_up_score: 0.20,
            margin: 0.71,
            pickup_similarity: Some(0.30),
            next_user_text: "Yes, that is exactly right.".into(),
            near_miss: false,
            classifier_hash: "classifier-1".into(),
            transcript_mtime: 42,
            harvested_at: "2026-08-01T11:00:00Z".into(),
        })
        .unwrap();
    storage
        .upsert_rerank_reaction_label(&ReactionLabel {
            session_id: "session-2".into(),
            assistant_turn: 4,
            next_user_turn: 5,
            assistant_ts: Some("2026-08-02T10:00:01Z".into()),
            next_user_ts: Some("2026-08-02T10:00:02Z".into()),
            reaction: "abstain".into(),
            proposed_reaction: Some("correction".into()),
            confidence: 0.69,
            runner_up_score: 0.64,
            margin: 0.05,
            pickup_similarity: Some(0.40),
            next_user_text: "Maybe, but let us inspect one more file.".into(),
            near_miss: true,
            classifier_hash: "classifier-1".into(),
            transcript_mtime: 43,
            harvested_at: "2026-08-02T11:00:00Z".into(),
        })
        .unwrap();

    let counts = storage
        .rerank_reaction_label_counts("classifier-1")
        .unwrap();
    assert_eq!(counts.acceptance, 1);
    assert_eq!(counts.abstain, 1);
    assert_eq!(counts.near_miss, 1);

    let audit = storage
        .audit_rerank_reaction_labels("classifier-1", 1, 1)
        .unwrap();
    assert_eq!(audit.len(), 2);
    assert!(audit
        .iter()
        .any(|row| row.next_user_text == "Yes, that is exactly right."));
    assert!(audit.iter().any(|row| row.near_miss));

    let stats = storage
        .get_rerank_reaction_stats_batch("classifier-1", &["memory-1", "missing"])
        .unwrap();
    assert_eq!(stats.get("memory-1").unwrap().acceptance, 1);
    assert!(!stats.contains_key("missing"));
    let labeled = storage
        .load_labeled_rerank_exposures("classifier-1")
        .unwrap();
    assert_eq!(labeled.len(), 1);
    assert_eq!(labeled[0].items.len(), 1);
    assert_eq!(labeled[0].reaction, "acceptance");

    let attempt = ModelAttempt {
        model_id: "model-1".into(),
        feature_schema: csr_engine::search::trained_rerank::FEATURE_SCHEMA,
        classifier_hash: "classifier-1".into(),
        seed: 7,
        cutoff_ts: Some("2026-08-02T00:00:00Z".into()),
        train_start_ts: Some("2026-08-01T00:00:00Z".into()),
        train_end_ts: Some("2026-08-01T23:59:59Z".into()),
        eval_start_ts: Some("2026-08-02T00:00:00Z".into()),
        eval_end_ts: Some("2026-08-03T00:00:00Z".into()),
        train_impressions: 200,
        train_rows: 500,
        eval_impressions: 50,
        eval_rows: 120,
        eval_clusters: 3,
        cluster_wins: 2,
        cluster_losses: 1,
        cluster_ties: 0,
        excluded_contaminated: 58,
        abstained_reactions: 10,
        acceptance_labels: 100,
        correction_labels: 20,
        reask_labels: 15,
        redirect_labels: 5,
        near_miss_labels: 4,
        baseline_ndcg5: Some(0.40),
        trained_ndcg5: Some(0.45),
        baseline_mrr: Some(0.50),
        trained_mrr: Some(0.55),
        curated_baseline_score: Some(0.60),
        curated_trained_score: Some(0.61),
        curated_case_count: 5,
        curated_veto_epsilon: 1e-9,
        gate_status: "passed".into(),
        gate_reason: "strict mean and cluster win".into(),
        weights_json: Some("[0.1]".into()),
        normalization_json: Some("{\"means\":[0.0],\"scales\":[1.0]}".into()),
        trained_at: "2026-08-03T01:00:00Z".into(),
    };
    storage
        .insert_rerank_model_attempt(
            &attempt,
            &[GateClusterReceipt {
                model_id: "model-1".into(),
                cluster_id: "cluster-1".into(),
                impression_count: 4,
                distinct_session_count: 3,
                candidate_count: 7,
                baseline_ndcg5: 0.40,
                trained_ndcg5: 0.50,
                outcome: "win".into(),
            }],
        )
        .unwrap();

    let latest = storage.latest_rerank_model_attempt().unwrap().unwrap();
    assert_eq!(latest.model_id, "model-1");
    assert_eq!(latest.cluster_wins, 2);
    assert_eq!(latest.curated_baseline_score, Some(0.60));
    assert_eq!(latest.curated_trained_score, Some(0.61));
    assert_eq!(latest.curated_case_count, 5);
    assert_eq!(latest.curated_veto_epsilon, 1e-9);
    let receipts = storage.rerank_gate_clusters("model-1").unwrap();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].distinct_session_count, 3);
    assert_eq!(receipts[0].trained_ndcg5, 0.50);
    let eval = csr_engine::eval::trained_rerank::latest_gate_result(&storage);
    assert!(!eval.passed);
    assert!(eval.detail.contains("model load failed"));
    assert!(eval.detail.contains("curated_baseline=0.6000"));
    assert!(eval.detail.contains("curated_trained=0.6100"));
    assert!(eval.detail.contains("curated_epsilon=0.000000001"));
}

// ─── WP-B: weak-band label contract (burst-study regression fixture) ───

/// One row of `tests/fixtures/recall_bursts.json` — numeric/structural fields
/// only, mechanically extracted from real burst-study captures on
/// 2026-09-22 (`/tmp/csr_bursts.json`). No prompts, previews, session ids or
/// project names: this is a public repo. `rank_used` is a best-effort
/// substring-overlap heuristic against the session's own next turn (see the
/// extraction note below), not a hand-labelled ground truth, so tests only
/// lean on it where it says rank 1 was used — a false negative there just
/// means the row is skipped, not misread.
///
/// `label` is the band of the PAGE's max raw score (what the original burst
/// capture recorded as the search summary's `relevance` attribute), not
/// necessarily rank 1's own band — rank 1 is chosen by rerank, which can
/// promote a lower-raw-score result above a higher-raw-score one elsewhere
/// on the page (row with `top=0.596, runner_up=0.722` labels `"partial"`
/// because 0.722 is the page max, even though rank 1 itself is `"weak"`).
/// `rank1_band` is `relevance_label(top)` computed at fixture-build time —
/// use it, not `label`, whenever a test needs rank 1's actual band.
///
/// The 8 `fabricated: true` rows are real measurements (not the earlier
/// lone-candidate synthesis): `examples/quick_check_floor_margin.rs` run
/// read-only against the live DB (552,314 chunk vectors) on 2026-09-22,
/// using the same 8 fabricated-probe texts as `examples/quick_check_floor.rs`
/// (2026-08-03 baseline) — `top`/`runner_up` are that probe's real top-1 and
/// top-2 exact-cosine scores, so `top - runner_up` is a genuine margin, not
/// a synthesized one.
///
/// `runner_up_synthetic` (review finding [medium] #3): true exactly for the
/// one row (top=0.563, runner_up=0.450) whose `runner_up` is
/// `score_fts_candidate`'s synthetic `[keyword] ` FTS-fallback floor, not a
/// cosine measurement — the live burst confirmed this row's real rank-2 by
/// score is 0.583, not 0.450. Absent/false for every other row, where
/// `runner_up` is a genuine cosine measurement.
#[derive(serde::Deserialize)]
struct BurstFixtureRow {
    top: f32,
    runner_up: Option<f32>,
    #[allow(dead_code)]
    list_len: usize,
    #[allow(dead_code)]
    label: String,
    rank1_band: String,
    #[allow(dead_code)]
    requeried: Option<bool>,
    fabricated: bool,
}

fn load_burst_fixture() -> Vec<BurstFixtureRow> {
    let path = fixtures_dir().join("recall_bursts.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    serde_json::from_str(&raw).unwrap()
}

fn fixture_chunk(id: &str, score: f32) -> EnrichedResult {
    EnrichedResult {
        score,
        chunk: ConversationChunk {
            id: id.into(),
            conversation_id: format!("conv-{id}"),
            project_name: "fixture-project".into(),
            timestamp: "2026-09-22T10:00:00Z".into(),
            content: format!("fixture content for {id}"),
            message_count: 1,
            summary: None,
            author: csr_engine::provenance::Speaker::ToolResult,
            seq: 0,
            is_sidechain: false,
        },
        resolution: None,
        trust: csr_engine::provenance::TrustTier::Unknown,
        validity_demoted: false,
    }
}

#[test]
fn weak_band_fabricated_probes_still_carry_a_caveat() {
    // Contract: fabricated-probe scores that are still in the WEAK band must
    // still carry SOME caveat even though the literal wording changed.
    //
    // Review finding [medium]: testing fabricated probes as a lone candidate
    // (no runner-up) is not what `quick_check` does once 2+ results exist —
    // it always fetches a runner-up, so a fabricated probe with a real
    // runner-up margin >= WEAK_BAND_DECISIVE_MARGIN would take the decisive
    // branch. This fixture's fabricated rows now carry REAL runner-up scores
    // (`examples/quick_check_floor_margin.rs`, read-only against the live DB,
    // 2026-09-22, same 8 probe texts as `examples/quick_check_floor.rs`), so
    // this test exercises the real margin, not a synthesized absence of one.
    //
    // Re-measuring surfaced a finding beyond what the review asked for: one
    // of the 8 probes ("the team decision to rewrite anukriti in Elixir
    // Phoenix LiveView") now scores 0.629 — that is corpus growth pushing a
    // fabricated topic's nearest neighbour PAST WEAK_BAND_TOP (0.62)
    // entirely, into the "partial" band, which carries no caveat at all by
    // design. `WEAK_BAND_TOP` (0.62) is a fixed constant measured 2026-08-03
    // against a smaller corpus; it is not recomputed as the corpus grows.
    // That staleness is a real, live gap in the abstention system, but
    // redefining the band constants is a different, larger work item than
    // this wording-only fix (spec: "Bands are unchanged") — flagged here as
    // a printed receipt (review finding [low]: NOT a hard assertion, since
    // asserting the drift would turn a known gap into a required invariant
    // that a future abstention fix would have to break to pass).
    //
    // The 0.606 probe (still weak-band, one thousandth above the OLD 0.605
    // `FABRICATED_PROBE_CEILING` constant) is exactly why that constant and
    // its decisive branch were removed from `relevance_assessment` (review
    // finding [high] #1): under the old logic this probe would have rendered
    // "clears the highest fabricated-probe score measured on this corpus"
    // for a fabricated topic. The loop below asserts directly that no
    // still-weak-band fabricated probe ever renders that claim, or a "leads"
    // claim — not just that a caveat of some kind exists.
    let fixture = load_burst_fixture();
    let fabricated: Vec<_> = fixture.iter().filter(|r| r.fabricated).collect();
    assert_eq!(
        fabricated.len(),
        8,
        "expected the 8 known fabricated probes"
    );

    let still_weak: Vec<_> = fabricated
        .iter()
        .filter(|r| r.rank1_band == "weak")
        .collect();
    let drifted_out_of_weak: Vec<_> = fabricated
        .iter()
        .filter(|r| r.rank1_band != "weak")
        .collect();

    let mut caveated = 0;
    let mut max_margin = f32::MIN;
    for row in &still_weak {
        let runner_up = row.runner_up.unwrap_or_else(|| {
            panic!(
                "fabricated probe top={} has no runner-up in fixture",
                row.top
            )
        });
        max_margin = max_margin.max(row.top - runner_up);

        let mut results = vec![fixture_chunk("only", row.top)];
        if let Some(second) = row.runner_up {
            results.push(fixture_chunk("second", second));
        }
        let xml = format::format_quick_check(&results, "fabricated probe");
        assert!(
            xml.contains("<warning>"),
            "fabricated probe top={}: expected a caveat, got: {xml}",
            row.top
        );
        assert!(
            xml.contains("weakly calibrated"),
            "fabricated probe top={}: got: {xml}",
            row.top
        );
        // Review finding [high] #1's literal ask: a fabricated probe's
        // output must never contain the decisive-wording phrases, not just
        // "some caveat" — checking only for "weakly calibrated" was not
        // enough, because the (now-removed) ceiling-decisive branch's text
        // also contained that phrase.
        assert!(
            !xml.contains("clears the highest") && !xml.contains("leads"),
            "fabricated probe top={}: must never read as decisive: {xml}",
            row.top
        );
        caveated += 1;
    }

    // The margin half of the review finding, checked directly: every real
    // fabricated-probe runner-up margin measured against the live corpus is
    // below WEAK_BAND_DECISIVE_MARGIN, so none of the still-weak-band probes
    // takes the decisive "leads the field" branch on margin alone.
    assert!(
        max_margin < format::WEAK_BAND_DECISIVE_MARGIN,
        "a fabricated probe's real runner-up margin ({max_margin:.3}) reached \
         WEAK_BAND_DECISIVE_MARGIN ({}) — it would now read as decisive",
        format::WEAK_BAND_DECISIVE_MARGIN
    );

    // Review finding [low]: this used to be a hard `assert!(!xml.contains(
    // "<warning>"))`, which turns a known abstention gap (a fabricated probe
    // that drifted into "partial" gets zero caveat) into a passing invariant
    // — a later fix that adds a caveat here would then fail THIS test. Print
    // the receipt instead of asserting the defective behaviour, so the gap
    // stays visible without blocking a fix for it.
    for row in &drifted_out_of_weak {
        let results = vec![fixture_chunk("only", row.top)];
        let xml = format::format_quick_check(&results, "fabricated probe");
        println!(
            "WP-B known gap (not asserted): fabricated probe top={} drifted to band={} \
             (corpus growth past WEAK_BAND_TOP), carries a caveat = {}",
            row.top,
            row.rank1_band,
            xml.contains("<warning>")
        );
    }

    println!(
        "WP-B receipt: fabricated probes still caveated = {caveated}/{} (still weak-band), \
         max real runner-up margin = {max_margin:.3} (threshold {}), \
         drifted out of weak band with zero caveat = {}/8 (corpus-growth staleness, not this fix)",
        still_weak.len(),
        format::WEAK_BAND_DECISIVE_MARGIN,
        drifted_out_of_weak.len()
    );
}

// ─── Test 25: HNSW persistence round-trip ───

#[test]
fn test_hnsw_persistence_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let index_dir = dir.path().join("index-v3");

    // Build index with 50 chunks + 5 reflections
    let mut engine = SearchEngine::new(100);
    for i in 0..50 {
        let mut emb = vec![0.0f32; 384];
        emb[i % 384] = 1.0;
        engine.insert_chunk(format!("chunk-{}", i), emb);
    }
    for i in 0..5 {
        let mut emb = vec![0.0f32; 384];
        emb[(i + 50) % 384] = 1.0;
        engine.insert_reflection(format!("refl-{}", i), emb);
    }

    assert!(engine.is_dirty());
    engine.dump_to_disk(&index_dir, 50, 5).unwrap();
    assert!(!engine.is_dirty());

    // Search before dump
    let mut query = vec![0.0f32; 384];
    query[0] = 1.0;
    let results_before = engine.search_chunks(&query, 3, 0.0);

    // Load from disk
    let loaded = SearchEngine::load_from_disk(&index_dir, 50, 5)
        .unwrap()
        .unwrap();
    assert_eq!(loaded.chunk_count(), 50);
    assert_eq!(loaded.reflection_count(), 5);

    // Search after load — same results
    let results_after = loaded.search_chunks(&query, 3, 0.0);
    assert_eq!(results_before.len(), results_after.len());
    assert_eq!(results_before[0].id, results_after[0].id);
    assert!((results_before[0].score - results_after[0].score).abs() < 0.01);
}

// ─── v9.4 code property graph: LIVE round-trip (gate) ───

mod codegraph_roundtrip {
    use csr_engine::extraction::codegraph as cg;
    use csr_engine::storage::Storage;

    const PROJECT: &str = "proj";
    const REPO: &str = "proj";
    const FILE: &str = "src/demo.rs";

    /// Mirror the post_tool_use liveness path: extract → upsert → replace edges →
    /// resolve → rank. Also record a code_evolution row so the ledger timeline
    /// reflects the edit (as the real hook does).
    fn simulate_edit(storage: &Storage, source: &str, conv_id: &str, session_id: &str) {
        let frag =
            cg::extract_graph_fragment_for_file(source, FILE, REPO, PROJECT, conv_id, session_id);
        for node in &frag.nodes {
            storage.upsert_code_node(node).unwrap();
        }
        storage
            .replace_code_file_edges(PROJECT, FILE, &frag.edges)
            .unwrap();
        storage
            .insert_code_evolution(
                session_id,
                PROJECT,
                FILE,
                "rust",
                "Edit",
                "[\"foo\"]",
                "[]",
                "[]",
                "[]",
                "[]",
                "[]",
                None,
            )
            .unwrap();
        storage.resolve_code_edges(PROJECT).unwrap();
        storage.compute_code_rank(PROJECT).unwrap();
    }

    #[test]
    fn live_roundtrip_holds_history_across_edits() {
        let storage = Storage::open_memory().unwrap();

        // (b) First edit: foo calls bar; both defined in the file.
        let v1 = "fn foo() {\n    bar();\n}\nfn bar() {}\n";
        simulate_edit(&storage, v1, "conv_1", "sess_1");

        // (d) foo and bar appear as nodes.
        let foo_id = cg::node_id(REPO, FILE, "function", "foo");
        let bar_id = cg::node_id(REPO, FILE, "function", "bar");
        let ledger = storage.code_file_ledger(PROJECT, FILE).unwrap();
        let names: Vec<&str> = ledger.symbols.iter().map(|s| s.name.as_str()).collect();
        assert!(names.contains(&"foo"), "foo node present: {names:?}");
        assert!(names.contains(&"bar"), "bar node present: {names:?}");

        // calls edge foo -> bar exists (resolved).
        let callees = storage.code_query_callees(&foo_id, 10).unwrap();
        assert!(
            callees.iter().any(|c| c.id == bar_id),
            "calls edge foo -> bar must exist: {:?}",
            callees.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        let callers = storage.code_query_callers("bar", PROJECT, 10).unwrap();
        assert!(
            callers.iter().any(|c| c.name == "foo"),
            "bar's callers must include foo"
        );

        // file_ledger holds the conv_1 provenance.
        let foo_sym = ledger.symbols.iter().find(|s| s.name == "foo").unwrap();
        assert_eq!(foo_sym.first_conv_id, "conv_1", "history held: first conv");
        assert_eq!(foo_sym.last_conv_id, "conv_1");
        let h1 = foo_sym.body_hash.clone();

        // (e) Second edit changes foo's BODY (still calls bar) under conv_2.
        let v2 = "fn foo() {\n    let x = 42;\n    bar();\n}\nfn bar() {}\n";
        simulate_edit(&storage, v2, "conv_2", "sess_2");

        let ledger2 = storage.code_file_ledger(PROJECT, FILE).unwrap();
        let foo2 = ledger2.symbols.iter().find(|s| s.name == "foo").unwrap();

        // New state: body hash changed, last conv advanced to conv_2.
        assert_ne!(foo2.body_hash, h1, "new body recorded");
        assert_eq!(foo2.last_conv_id, "conv_2", "new state: last conv");
        // Prior conv still in history: first_conv_id immutable across edits.
        assert_eq!(
            foo2.first_conv_id, "conv_1",
            "immutable history holds across edits"
        );
        // Timeline shows BOTH edits.
        assert_eq!(ledger2.timeline.len(), 2, "both edits in timeline");

        // The graph still resolves foo -> bar after the second edit (liveness).
        let callees2 = storage.code_query_callees(&foo_id, 10).unwrap();
        assert!(
            callees2.iter().any(|c| c.id == bar_id),
            "foo -> bar still live"
        );

        // Print the load-bearing assertions proving history is held.
        println!(
            "ROUNDTRIP PROOF: foo first_conv={} last_conv={} body_changed={} timeline_entries={} foo->bar_resolved={}",
            foo2.first_conv_id,
            foo2.last_conv_id,
            foo2.body_hash != h1,
            ledger2.timeline.len(),
            callees2.iter().any(|c| c.id == bar_id),
        );
    }
}
