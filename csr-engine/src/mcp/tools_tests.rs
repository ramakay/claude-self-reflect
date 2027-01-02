use super::*;
// Pure parsing seam — tests drive it by parameter instead of mutating
// the process env, so the non-test build has no use for it.
use crate::storage::recap_feeds::{dream_consumption_mode_from, ConsumptionMode};

fn unscoped_search_scope() -> SearchProjectScope {
    SearchProjectScope {
        effective_project: None,
        scope_label: "all".into(),
        current_project_for_all_scope: None,
        family_anchor: None,
        family_projects: HashSet::new(),
        projects_root_override: None,
    }
}

// --- v10 dream-verdict validity partition ---

fn enriched_result_conv(id: &str, conv: &str, score: f32, seq: usize) -> EnrichedResult {
    EnrichedResult {
        score,
        chunk: crate::import::ConversationChunk {
            id: id.into(),
            conversation_id: conv.into(),
            project_name: "test".into(),
            timestamp: "2026-01-15T10:00:00Z".into(),
            content: format!("{id} claim"),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::ToolResult,
            seq,
            is_sidechain: false,
        },
        resolution: None,
        trust: crate::provenance::TrustTier::Unknown,
        validity_demoted: false,
    }
}

// --- live-session sink: the caller's own chat never tops its own search ---

const LIVE: &str = "6ca2a4d5-5785-4952-90ed-a5c245cbdfee";

fn row_ids(rows: &[EnrichedResult]) -> Vec<&str> {
    rows.iter().map(|e| e.chunk.id.as_str()).collect()
}

/// Runs `body` with `LIVE` as this thread's live session id.
fn with_live_session<T>(live: Option<&str>, body: impl FnOnce() -> T) -> T {
    LIVE_SESSION_OVERRIDE.with(|cell| *cell.borrow_mut() = live.map(str::to_string));
    let out = body();
    LIVE_SESSION_OVERRIDE.with(|cell| *cell.borrow_mut() = None);
    out
}

fn live_mix() -> Vec<EnrichedResult> {
    vec![
        enriched_result_conv("self-1", LIVE, 0.95, 0),
        enriched_result_conv("other-1", "conv-other-1", 0.90, 1),
        enriched_result_conv("self-2", LIVE, 0.85, 2),
        enriched_result_conv("other-2", "conv-other-2", 0.80, 3),
    ]
}

const CSR_RULE_TEXT: &str = "A standing rule from 10-12: “Keep receipts”\nsee libfile in the tree";

/// A stored user chunk holding CSR text (and its true author in
/// chunk_provenance), with a vector for the search index.
fn store_csr_text_chunk(
    storage: &Arc<Storage>,
    search: &mut SearchEngine,
    id: &str,
    conversation: &str,
    content: &str,
    vector: [f32; 4],
) {
    let chunk = crate::import::ConversationChunk {
        id: id.into(),
        conversation_id: conversation.into(),
        project_name: "test".into(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        content: content.into(),
        message_count: 1,
        summary: None,
        author: crate::provenance::Speaker::User,
        seq: 0,
        is_sidechain: false,
    };
    storage.insert_chunk(&chunk, &vector).unwrap();
    storage
        .insert_chunk_provenance(
            id,
            &crate::provenance::ChunkProvenance {
                author: crate::provenance::Speaker::User,
                source_conv_id: conversation.into(),
                supersedes: None,
            },
        )
        .unwrap();
    search.insert_chunk(id.to_string(), vector.to_vec());
}

/// Shared synthetic-DB builder for the dream-consumption tests below: ONE
/// Demote-channel conversation (`conv-demoted`, `AnchorObsolete` — no ledger
/// row at the observed HEAD oid, so the symbol is "truly gone"; same shape
/// as `synthetic_db_demoted_symbol_partitions_end_to_end`'s fixture above,
/// inlined here so this fixture is self-contained), ONE Annotate-channel
/// conversation (`conv-annotated`, `SupersededBy` A->B evolution — same
/// shape as `chunk_binding::a_b_evolution_yields_annotate_not_demote`, so
/// the symbol IS intact at HEAD), and a release-ancestry cache row for a
/// THIRD, otherwise-untouched conversation (`conv-ancestry`) proving
/// ancestry loads independently of whichever verdict channel is present.
/// `synthetic_db_demoted_symbol_partitions_end_to_end` above is left
/// untouched on purpose (predates `CSR_DREAM_CONSUMPTION`, drives
/// `resolve_validity_with` directly by parameter, bypasses the new gate
/// entirely — zero edits needed, must keep passing byte-for-byte).
fn dream_consumption_fixture() -> (Arc<Storage>, Vec<EnrichedResult>) {
    use crate::storage::codegraph::{upsert_node, NodeRow};
    use crate::storage::witness_ledger::{self, WitnessLedgerRow};
    use crate::storage::witness_verdicts::{self, VerdictKind, WitnessVerdictRow};

    let storage = Arc::new(Storage::open_memory().unwrap());
    storage
        .with_connection(|conn| {
            // conv-demoted / old_fn: single ledger row, no HEAD-oid row —
            // Demote channel.
            upsert_node(
                conn,
                &NodeRow {
                    id: crate::extraction::codegraph::node_id(
                        "proj",
                        "/repo/src/lib.rs",
                        "function",
                        "old_fn",
                    ),
                    repo: "proj".into(),
                    project: "proj".into(),
                    file: "/repo/src/lib.rs".into(),
                    lang: "rust".into(),
                    kind: "function".into(),
                    name: "old_fn".into(),
                    fqname: String::new(),
                    body_hash: String::new(),
                    span_start: 1,
                    span_end: 3,
                    first_conv_id: "conv-demoted".into(),
                    last_conv_id: "conv-demoted".into(),
                    last_session_id: "sess".into(),
                    repo_root: None,
                    name_only: false,
                    attribution: String::new(),
                },
            )?;
            witness_ledger::insert_witness(
                conn,
                &WitnessLedgerRow {
                    id: 0,
                    project: "proj".into(),
                    file: "/repo/src/lib.rs".into(),
                    symbol: Some("old_fn".into()),
                    span_start: Some(1),
                    span_end: Some(3),
                    stamp: "b3:1".into(),
                    tier: "committed".into(),
                    at_oid: Some("aaa".into()),
                    source_kind: "backfill".into(),
                    source_id: Some("aaa".into()),
                },
            )?;
            let old_wid = witness_ledger::latest_witness_for_symbol(
                conn,
                "proj",
                "/repo/src/lib.rs",
                Some("old_fn"),
            )?
            .unwrap()
            .id;
            witness_verdicts::insert_verdict_if_changed(
                conn,
                &WitnessVerdictRow {
                    witness_id: old_wid,
                    verdict: VerdictKind::AnchorObsolete,
                    successor_witness_id: None,
                    receipt_oid: Some("deadbeef00".into()),
                    observed_head_oid: "deadbeef00".into(),
                },
            )?;

            // conv-annotated / evolved_fn: two ledger rows (aaa2 -> bbb),
            // the second AT the observed HEAD oid — Annotate channel.
            upsert_node(
                conn,
                &NodeRow {
                    id: crate::extraction::codegraph::node_id(
                        "proj",
                        "/repo/src/evolved.rs",
                        "function",
                        "evolved_fn",
                    ),
                    repo: "proj".into(),
                    project: "proj".into(),
                    file: "/repo/src/evolved.rs".into(),
                    lang: "rust".into(),
                    kind: "function".into(),
                    name: "evolved_fn".into(),
                    fqname: String::new(),
                    body_hash: String::new(),
                    span_start: 1,
                    span_end: 3,
                    first_conv_id: "conv-annotated".into(),
                    last_conv_id: "conv-annotated".into(),
                    last_session_id: "sess".into(),
                    repo_root: None,
                    name_only: false,
                    attribution: String::new(),
                },
            )?;
            witness_ledger::insert_witness(
                conn,
                &WitnessLedgerRow {
                    id: 0,
                    project: "proj".into(),
                    file: "/repo/src/evolved.rs".into(),
                    symbol: Some("evolved_fn".into()),
                    span_start: Some(1),
                    span_end: Some(3),
                    stamp: "b3:A".into(),
                    tier: "committed".into(),
                    at_oid: Some("aaa2".into()),
                    source_kind: "backfill".into(),
                    source_id: Some("aaa2".into()),
                },
            )?;
            witness_ledger::insert_witness(
                conn,
                &WitnessLedgerRow {
                    id: 0,
                    project: "proj".into(),
                    file: "/repo/src/evolved.rs".into(),
                    symbol: Some("evolved_fn".into()),
                    span_start: Some(1),
                    span_end: Some(3),
                    stamp: "b3:B".into(),
                    tier: "committed".into(),
                    at_oid: Some("bbb".into()),
                    source_kind: "backfill".into(),
                    source_id: Some("bbb".into()),
                },
            )?;
            let a_wid: i64 = conn.query_row(
                "SELECT id FROM witness_ledger WHERE at_oid = 'aaa2'",
                [],
                |r| r.get(0),
            )?;
            let b_wid: i64 = conn.query_row(
                "SELECT id FROM witness_ledger WHERE at_oid = 'bbb'",
                [],
                |r| r.get(0),
            )?;
            witness_verdicts::insert_verdict_if_changed(
                conn,
                &WitnessVerdictRow {
                    witness_id: a_wid,
                    verdict: VerdictKind::SupersededBy,
                    successor_witness_id: Some(b_wid),
                    receipt_oid: Some("bbb".into()),
                    observed_head_oid: "bbb".into(),
                },
            )?;

            // conv-ancestry: an independent release-ancestry cache row
            // with NO witness verdict at all — proves ancestry loads
            // regardless of dream-consumption state.
            let refreshed_at = chrono::Utc::now().to_rfc3339();
            conn.execute(
                "INSERT INTO conversation_ancestry_cache
                     (conversation_id, state, release_tag, releases_behind, repository, refreshed_at)
                     VALUES ('conv-ancestry', 'shipped', 'v1.0.0', 3, '/repo', ?1)",
                [&refreshed_at],
            )?;
            Ok(())
        })
        .unwrap();

    let enriched = vec![
        enriched_result_conv("stale", "conv-demoted", 0.95, 0),
        enriched_result_conv("evolved", "conv-annotated", 0.92, 1),
        enriched_result_conv("valid-1", "conv-clean-1", 0.90, 2),
        enriched_result_conv("valid-2", "conv-clean-2", 0.80, 3),
    ];
    for result in &enriched {
        storage.insert_chunk(&result.chunk, &[1.0, 0.0]).unwrap();
    }
    (storage, enriched)
}

// --- end-to-end: real tool path through retrieval → FTS-append →
// validity → rerank → truncate → format ---

/// Synthetic DB + HNSW index exercised through the ACTUAL
/// `reflect_on_past_with_vec` / `get_more_results_with_vec` seams (the
/// full handler minus only the FastEmbed query embedding): chunks,
/// code_nodes, witness_ledger, witness_verdicts, and an FTS row, with a
/// genuine Demote-channel verdict against `conv-demoted`.
/// code_nodes + witness_ledger + witness_verdicts rows producing a
/// genuine Demote-channel verdict for `conv-demoted` (symbol `old_fn`,
/// receipt `deadbeef00`) — shared by every DB-backed e2e fixture.
fn install_demote_verdict(storage: &Arc<Storage>) {
    install_demote_verdict_for(
        storage,
        "/repo/src/lib.rs",
        "old_fn",
        "conv-demoted",
        "conv-demoted-new",
    );
}

fn install_demote_verdict_for(
    storage: &Arc<Storage>,
    file: &str,
    symbol: &str,
    first_conv_id: &str,
    last_conv_id: &str,
) -> i64 {
    use crate::storage::codegraph::{upsert_node, NodeRow};
    use crate::storage::witness_ledger::{self, WitnessLedgerRow};
    use crate::storage::witness_verdicts::{self, VerdictKind, WitnessVerdictRow};

    storage
        .with_connection(|conn| {
            upsert_node(
                conn,
                &NodeRow {
                    id: crate::extraction::codegraph::node_id("proj", file, "function", symbol),
                    repo: "proj".into(),
                    project: "proj".into(),
                    file: file.into(),
                    lang: "rust".into(),
                    kind: "function".into(),
                    name: symbol.into(),
                    fqname: String::new(),
                    body_hash: String::new(),
                    span_start: 1,
                    span_end: 3,
                    first_conv_id: first_conv_id.into(),
                    last_conv_id: last_conv_id.into(),
                    last_session_id: "sess".into(),
                    repo_root: None,
                    name_only: false,
                    attribution: String::new(),
                },
            )?;
            witness_ledger::insert_witness(
                conn,
                &WitnessLedgerRow {
                    id: 0,
                    project: "proj".into(),
                    file: file.into(),
                    symbol: Some(symbol.into()),
                    span_start: Some(1),
                    span_end: Some(3),
                    stamp: "b3:1".into(),
                    tier: "committed".into(),
                    at_oid: Some("aaa".into()),
                    source_kind: "backfill".into(),
                    source_id: Some(format!("aaa:{symbol}")),
                },
            )?;
            let wid = witness_ledger::latest_witness_for_symbol(conn, "proj", file, Some(symbol))?
                .unwrap()
                .id;
            witness_verdicts::insert_verdict_if_changed(
                conn,
                &WitnessVerdictRow {
                    witness_id: wid,
                    verdict: VerdictKind::AnchorObsolete,
                    successor_witness_id: None,
                    receipt_oid: Some("deadbeef00".into()),
                    observed_head_oid: "deadbeef00".into(),
                },
            )?;
            Ok(wid)
        })
        .unwrap()
}

/// Rank of `needle` within `haystack` (byte offset), panicking loudly if
/// absent — used to assert result ORDER in rendered XML.
fn pos_of(haystack: &str, needle: &str) -> usize {
    haystack
        .find(needle)
        .unwrap_or_else(|| panic!("expected '{needle}' in output:\n{haystack}"))
}

fn active_forgetting_e2e_fixture() -> (Arc<Storage>, Arc<RwLock<SearchEngine>>) {
    let storage = Arc::new(Storage::open_memory().unwrap());
    install_demote_verdict(&storage);

    let mk = |id: &str,
              conv: &str,
              timestamp: &str,
              content: &str,
              seq: usize|
     -> crate::import::ConversationChunk {
        crate::import::ConversationChunk {
            id: id.into(),
            conversation_id: conv.into(),
            project_name: "testproj".into(),
            timestamp: timestamp.into(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq,
            is_sidechain: false,
        }
    };
    // Timestamps are relative to the real clock the production scoring
    // path reads (`Utc::now()`): a fixed calendar date here would let the
    // old/new decay curves cross over as wall time advances and silently
    // flip the ordering assertions below.
    let fmt_days_ago = |days: i64| {
        (chrono::Utc::now() - chrono::Duration::days(days))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string()
    };
    let old_ts = fmt_days_ago(600);
    let new_ts = fmt_days_ago(5);
    let rows = [
        (
            mk(
                "chunk-demoted-old",
                "conv-demoted",
                &old_ts,
                "old stale old_fn claim",
                0,
            ),
            vec![0.55, 0.835_164_67, 0.0, 0.0],
        ),
        (
            mk(
                "chunk-demoted-new",
                "conv-demoted-new",
                &new_ts,
                "recent stale old_fn claim",
                1,
            ),
            vec![0.50, 0.866_025_4, 0.0, 0.0],
        ),
        (
            mk(
                "chunk-valid-a",
                "conv-valid-a",
                "2099-01-01T00:00:00Z",
                "valid alpha claim",
                2,
            ),
            vec![0.49, 0.871_722_43, 0.0, 0.0],
        ),
        (
            mk(
                "chunk-valid-b",
                "conv-valid-b",
                "2099-01-01T00:00:00Z",
                "valid beta claim",
                3,
            ),
            vec![0.48, 0.877_268_5, 0.0, 0.0],
        ),
        (
            mk(
                "chunk-fts-valid",
                "conv-fts-valid",
                "2099-01-01T00:00:00Z",
                "zebraquark fallback-only valid claim",
                4,
            ),
            vec![0.0, 0.0, 1.0, 0.0],
        ),
    ];

    let mut engine = SearchEngine::new(16);
    for (chunk, vector) in &rows {
        storage.insert_chunk(chunk, vector).unwrap();
        engine.insert_chunk(chunk.id.clone(), vector.clone());
    }
    (storage, Arc::new(RwLock::new(engine)))
}

// --- csr_why recency tie-break (D2) ---

fn why_item(
    chunk_id: &str,
    conv_id: &str,
    score: f32,
    timestamp: &str,
) -> crate::search::reinstatement::EvidenceItem {
    crate::search::reinstatement::EvidenceItem {
        chunk_id: chunk_id.into(),
        conversation_id: conv_id.into(),
        score,
        best_route: crate::search::reinstatement::Via::Seed,
        routes: std::collections::BTreeSet::from([crate::search::reinstatement::Via::Seed]),
        route_scores: std::collections::BTreeMap::from([(
            crate::search::reinstatement::Via::Seed,
            score,
        )]),
        timestamp: timestamp.into(),
        excerpt: "excerpt".into(),
        ratification: None,
        trust: crate::provenance::TrustTier::Unknown,
    }
}

// ---- S2: cross-encoder stage, pure pieces -------------------------------

fn ids(items: &[&str]) -> Vec<String> {
    items.iter().map(|id| id.to_string()).collect()
}

fn keys(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(id, session)| (id.to_string(), session.to_string()))
        .collect()
}

// ---- S8: assertions partition, tools-level --------------------------------

fn assertion_decision() -> crate::storage::assertions::UserDecision {
    crate::storage::assertions::UserDecision {
        key: "merge-mode".into(),
        subject_terms: vec!["admin".into(), "merge".into()],
        superseded_phrases: vec!["carrier branch".into()],
        current_phrases: vec!["--squash works".into()],
        current_claim: "ANSWER-TEXT-THAT-MUST-NOT-APPEAR".into(),
        decided_at: "2026-08-09".into(),
        receipt: "rcpt-decision".into(),
    }
}

fn assertion_row(id: &str, conv: &str, content: &str) -> EnrichedResult {
    let mut row = enriched_result_conv(id, conv, 0.5, 0);
    row.chunk.content = content.into();
    row
}

#[path = "tools_tests/explicit_tests.rs"]
mod explicit_tests;

#[path = "tools_tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "tools_tests/f1b_status_tests.rs"]
mod f1b_status_tests;

#[path = "tools_tests/active_chunk_tests.rs"]
mod active_chunk_tests;

#[path = "tools_tests/e2e_receipt_tests.rs"]
mod e2e_receipt_tests;

#[path = "tools_tests/why_recency_tests.rs"]
mod why_recency_tests;
