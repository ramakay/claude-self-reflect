use super::*;
use crate::import::ConversationChunk;
use crate::provenance::{ChunkProvenance, Speaker};

const QUERY: &str = "varnishstone fluxbridge latchwork";
const VECTOR: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

fn settled_row(id: &str) -> EnrichedResult {
    EnrichedResult {
        chunk: ConversationChunk {
            id: id.into(),
            conversation_id: id.into(),
            project_name: "hold-fixture".into(),
            timestamp: "2026-11-20T12:00:00Z".into(),
            content: format!("This settled row represents session {id}."),
            message_count: 1,
            summary: None,
            author: Speaker::Assistant,
            seq: 0,
            is_sidechain: false,
        },
        score: 0.5,
        resolution: None,
        trust: crate::provenance::TrustTier::Unknown,
        validity_demoted: false,
    }
}

struct Fixture {
    storage: Arc<Storage>,
    index: SearchEngine,
}

impl Fixture {
    fn new() -> Self {
        Self {
            storage: Arc::new(Storage::open_memory().unwrap()),
            index: SearchEngine::new(8),
        }
    }

    fn add(&mut self, id: &str, session: &str, text: &str, cosine: Option<f32>, author: Speaker) {
        let row = ConversationChunk {
            id: id.into(),
            conversation_id: session.into(),
            project_name: "hold-fixture".into(),
            timestamp: "2026-11-20T12:00:00Z".into(),
            content: text.into(),
            message_count: 1,
            summary: None,
            author,
            seq: 0,
            is_sidechain: false,
        };
        let vector = cosine.map_or(vec![0.0; 4], |cos| {
            vec![cos, (1.0 - cos * cos).sqrt(), 0.0, 0.0]
        });
        self.storage.insert_chunk(&row, &vector).unwrap();
        self.storage
            .insert_chunk_provenance(
                id,
                &ChunkProvenance {
                    author,
                    source_conv_id: session.into(),
                    supersedes: None,
                },
            )
            .unwrap();
        if cosine.is_some() {
            self.index.insert_chunk(id.into(), vector);
        }
    }

    fn finish(self) -> (Arc<Storage>, Arc<RwLock<SearchEngine>>, SearchProjectScope) {
        let scope =
            SearchProjectScope::resolve_with(&self.storage, Some("all"), None, None, None).unwrap();
        (self.storage, Arc::new(RwLock::new(self.index)), scope)
    }
}

async fn render(
    store: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    scope: &SearchProjectScope,
    mode: SearchMode,
    limit: usize,
) -> String {
    reflect_on_past_with_vec_in_scope_mode(
        store,
        search,
        &VECTOR,
        QUERY,
        limit,
        0.3,
        scope,
        0,
        validity_partition_enabled(),
        consumption_mode_for_partition(validity_partition_enabled()),
        false,
        "other",
        mode,
        RecallRerankMode::Runtime,
        true,
    )
    .await
    .unwrap()
}

async fn more(
    store: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    scope: &SearchProjectScope,
    offset: usize,
    limit: usize,
) -> String {
    get_more_results_in_scope(
        store,
        search,
        &VECTOR,
        QUERY,
        offset,
        limit,
        0.3,
        scope,
        consumption_mode_for_partition(validity_partition_enabled()),
        false,
    )
    .await
    .unwrap()
}

fn ids(xml: &str) -> Vec<&str> {
    xml.split("<id>")
        .skip(1)
        .map(|part| part.split_once("</id>").unwrap().0)
        .collect()
}

/// Wall-clock durations vary even between two calls to the same build.
fn without_time(xml: &str) -> Vec<&str> {
    xml.lines()
        .filter(|line| {
            let line = line.trim_start();
            !line.starts_with("⚡ PERFORMANCE:")
                && !line.starts_with("<ttl>")
                && !line.starts_with("<srch>")
        })
        .collect()
}

const EXACT: &str = "brass-latch";

fn promotion_fixture() -> Fixture {
    let mut fixture = Fixture::new();
    // Each distractor is strong in both lanes. The exact hit wins BM25
    // outright but has no vector and loses to them in session fusion.
    for i in 0..40 {
        let id = format!("relay-{i:02}");
        fixture.add(
            &id,
            &id,
            &format!("Row {id} records a varnishstone relay repair."),
            Some(0.99 - 0.008 * i as f32),
            Speaker::Assistant,
        );
    }
    fixture.add(
        EXACT,
        EXACT,
        &format!("Row {EXACT} fixes {QUERY} with a brass latch."),
        None,
        Speaker::Assistant,
    );
    fixture
}

fn preview_ids(xml: &str) -> Vec<&str> {
    xml.split("<preview>")
        .skip(1)
        .map(|block| {
            block
                .split_once("Row ")
                .unwrap()
                .1
                .split_whitespace()
                .next()
                .unwrap()
        })
        .collect()
}

#[tokio::test]
async fn exact_hold_rendered_modes_prefix_probe_and_switch() {
    let (store, search, scope) = promotion_fixture().finish();
    let run = |enabled, mode, limit| {
        TEST_SWITCH.scope(enabled, render(&store, &search, &scope, mode, limit))
    };
    let baseline = run(false, SearchMode::Hybrid, 5).await;
    assert!(!ids(&baseline).contains(&EXACT));
    let keywords = run(false, SearchMode::Fts, 5).await;
    assert_eq!(ids(&keywords)[0], EXACT);
    let promoted = run(true, SearchMode::Hybrid, 5).await;
    assert_eq!(ids(&promoted)[4], EXACT);
    let prefix = |xml: &str| {
        xml.split("    <r rank=")
            .skip(1)
            .take(4)
            .map(|block| block.split_once("    </r>").unwrap().0.to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(prefix(&promoted), prefix(&baseline));
    for mode in [SearchMode::Fts, SearchMode::Vector] {
        assert_eq!(
            without_time(&run(true, mode, 5).await),
            without_time(&run(false, mode, 5).await)
        );
    }
    assert_eq!(
        without_time(&run(true, SearchMode::Hybrid, 1).await),
        without_time(&run(false, SearchMode::Hybrid, 1).await)
    );
    let probe = TEST_SWITCH
        .scope(
            true,
            reflect_for_health_probe_with_vec(&store, &search, &VECTOR, QUERY, "other"),
        )
        .await
        .unwrap();
    assert_eq!(probe, ids(&promoted));
    assert_eq!(
        without_time(&run(false, SearchMode::Hybrid, 5).await),
        without_time(&baseline)
    );
}

async fn check_pagination(first: usize, next: usize) {
    let (store, search, scope) = promotion_fixture().finish();
    let full = TEST_SWITCH
        .scope(
            false,
            render(&store, &search, &scope, SearchMode::Hybrid, 41),
        )
        .await;
    let mut expected = ids(&full);
    if first == 10 {
        // A barrier at five makes a cold rebuild with the wrong (current)
        // page size observably different even though five is below offset.
        store
            .insert_resolutions(
                &[expected[4].to_string()],
                "still_open",
                "fixture",
                None,
                "user_confirmed",
            )
            .unwrap();
    }
    let from = expected.iter().position(|id| *id == EXACT).unwrap();
    assert!(from >= 10);
    expected[first - 1..=from].rotate_right(1);
    TEST_SWITCH
        .scope(true, async {
            let page = render(&store, &search, &scope, SearchMode::Hybrid, first).await;
            assert_eq!(ids(&page), expected[..first]);
            let warm = more(&store, &search, &scope, first, next).await;
            assert_eq!(preview_ids(&warm), expected[first..first + next]);
            clear_pool_cache(&store);
            let cold = more(&store, &search, &scope, first, next).await;
            assert_eq!(cold, warm);
            let tail = more(&store, &search, &scope, first + next, 41 - first - next).await;
            let all: Vec<_> = ids(&page)
                .into_iter()
                .chain(preview_ids(&cold))
                .chain(preview_ids(&tail))
                .collect();
            assert_eq!(all, expected);
            assert_eq!(all.iter().collect::<HashSet<_>>().len(), 41);
        })
        .await;
}

#[tokio::test]
async fn exact_hold_cold_offset_five_limit_ten() {
    check_pagination(5, 10).await;
}

#[tokio::test]
async fn exact_hold_cold_offset_ten_limit_five() {
    check_pagination(10, 5).await;
}

fn window(order: &[&str]) -> KeywordWindow {
    KeywordWindow::capture(
        &order.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>(),
        HashSet::new(),
    )
}

fn page(rows: &[EnrichedResult]) -> String {
    format::format_search_results(rows, QUERY, "all", 0, 0)
}

fn row_ids(rows: &[EnrichedResult]) -> Vec<&str> {
    rows.iter().map(|row| row.chunk.id.as_str()).collect()
}

#[test]
fn exact_hold_only_best_eligible_can_move() {
    let baseline: Vec<_> = ["pin", "slot", "next", "best"].map(settled_row).into();
    for order in [&["pin", "best"][..], &["slot", "best"], &[]] {
        let mut rows = baseline.clone();
        assert!(!window(order).apply(&mut rows, 2, QUERY));
        assert_eq!(page(&rows), page(&baseline));
    }
    let mut rows = baseline;
    assert!(window(&["best"]).apply(&mut rows, 2, QUERY));
    assert_eq!(row_ids(&rows), ["pin", "best", "slot", "next"]);
}

fn assert_barrier(index: usize) {
    let mut rows = ["pin", "slot", "middle", "best"].map(settled_row);
    let mut w = window(&["best", "middle"]);
    w.held.insert(rows[index].chunk.id.clone());
    let off = page(&rows);
    assert!(!w.apply(&mut rows, 2, QUERY));
    assert_eq!(page(&rows), off);
    w.held.clear();
    assert!(w.apply(&mut rows, 2, QUERY));
    assert_eq!(row_ids(&rows), ["pin", "best", "slot", "middle"]);
}

#[test]
fn exact_hold_held_last_slot_stays_put() {
    assert_barrier(1);
}
#[test]
fn exact_hold_cannot_cross_a_held_row() {
    assert_barrier(2);
}

#[test]
fn exact_hold_keeps_prefix_tier_bytes() {
    let mut rows = ["pin", "weak", "slot", "best"].map(settled_row);
    for row in &mut rows[..3] {
        row.chunk.content.insert_str(0, "[keyword] ");
    }
    let w = window(&["best"]);
    let off = page(&rows[..3]);
    assert!(!w.apply(&mut rows, 3, QUERY));
    assert_eq!(page(&rows[..3]), off);
    rows[3].chunk.content.insert_str(0, "[keyword] ");
    assert!(w.apply(&mut rows, 3, QUERY));
    assert_eq!(row_ids(&rows), ["pin", "weak", "best", "slot"]);
}

fn held_fixture() -> (Vec<EnrichedResult>, KeywordWindow) {
    let rows = ["pin", "slot", "boost", "held"].map(settled_row).into();
    (rows, window(&["held", "boost"]))
}

fn check_held(mut rows: Vec<EnrichedResult>, w: KeywordWindow) {
    let held_before = page(&rows[3..4]);
    assert!(w.apply(&mut rows, 2, QUERY));
    assert_eq!(row_ids(&rows), ["pin", "boost", "slot", "held"]);
    assert_eq!(page(&rows[3..4]), held_before);
}

fn check_non_answer(text: String, class: u8) {
    let (mut rows, _) = held_fixture();
    rows[3].chunk.content = text;
    let classes = sink_non_answers(&mut rows, QUERY);
    assert_eq!(classes["held"], class);
    let w = KeywordWindow::from_hybrid(
        &["held".into(), "boost".into()],
        &HashSet::new(),
        &[],
        &classes,
        &rows,
    );
    check_held(rows, w);
}
#[test]
fn exact_hold_question_restatement() {
    check_non_answer(format!("{QUERY}?"), 1);
}
#[test]
fn exact_hold_csr_payload() {
    check_non_answer(page(&[settled_row("inner")]).trim().into(), 2);
}
#[test]
fn exact_hold_terminal_replay() {
    check_non_answer(format!("❯ {QUERY}\n").repeat(8), 2);
}

#[test]
fn exact_hold_reflection_prefix() {
    let (rows, _) = held_fixture();
    let w = KeywordWindow::from_hybrid(
        &["held".into(), "boost".into()],
        &HashSet::new(),
        &["held".into()],
        &HashMap::new(),
        &rows,
    );
    check_held(rows, w);
}

#[test]
fn exact_hold_live_session() {
    let store = Storage::open_memory().unwrap();
    let (mut rows, mut w) = held_fixture();
    rows[3].chunk.conversation_id = "extracted_v3_held".into();
    let count = sink_session_hits(&mut rows, &store, Some("held"), QUERY);
    assert_eq!(count, 1);
    w.hold_tail(&rows, count);
    check_held(rows, w);
}

#[test]
fn exact_hold_out_of_family() {
    let store = Storage::open_memory().unwrap();
    let scope =
        SearchProjectScope::resolve_with(&store, Some("hold-fixture"), None, None, None).unwrap();
    let (mut rows, mut w) = held_fixture();
    rows[3].chunk.project_name = "unrelated".into();
    let n = sink_out_of_family_under_explicit_scope(
        &mut rows,
        &scope,
        &HashMap::new(),
        &HashMap::new(),
        &HashSet::new(),
    );
    assert_eq!(n, 1);
    w.hold_tail(&rows, n);
    check_held(rows, w);
}

#[test]
fn exact_hold_rig_quote() {
    let mut fixture = Fixture::new();
    for i in 0..42 {
        let text = match i {
            0 => "[Bash: csr-engine bench --probe --db-path /x/db]",
            1 => "[Bash: python3 s3/probe_ab.py compare a b]",
            _ => "[Bash: ls]",
        };
        fixture.add(&format!("rig-{i}"), "rig", text, None, Speaker::Assistant);
    }
    let (mut rows, mut w) = held_fixture();
    let query = "why do hooks use catch-all wrappers";
    rows[3].chunk.conversation_id = "rig".into();
    rows[3].chunk.content = format!("{query} so they never block the caller?");
    w.held.extend(sink_rig_rows(
        &fixture.storage,
        &mut rows,
        &HashMap::new(),
        query,
    ));
    assert!(w.held.contains("held"));
    check_held(rows, w);
}

#[test]
fn exact_hold_marked_rig_output() {
    let mut fixture = Fixture::new();
    let session = "marked-rig-fixture";
    for i in 0..6 {
        fixture.add(
            &format!("call-{i}"),
            session,
            "[Bash: csr-engine bench --probe --db-path /x/db]",
            None,
            Speaker::Assistant,
        );
    }
    let body = "varnishstone output from /tmp/.testbed/fixture";
    fixture.add("held", session, body, None, Speaker::ToolResult);
    let (mut rows, mut w) = held_fixture();
    rows[3].chunk.conversation_id = session.into();
    rows[3].chunk.author = Speaker::ToolResult;
    rows[3].chunk.content = body.into();
    assert!(!crate::search::echo::quotes_query(body, QUERY));
    w.held.extend(sink_rig_rows(
        &fixture.storage,
        &mut rows,
        &HashMap::new(),
        QUERY,
    ));
    assert!(w.held.contains("held"));
    check_held(rows, w);
}

fn check_validity(demote: bool, csr_only_demote: bool) {
    let (mut rows, w) = held_fixture();
    let validity = HashMap::from([(
        "held".into(),
        ConvValidity {
            demote,
            csr_only_demote,
            note: "[stale anchor] synthetic receipt".into(),
        },
    )]);
    apply_validity_partition(&mut rows, &validity, false);
    check_held(rows, w);
}
#[test]
fn exact_hold_dream_demoted() {
    check_validity(true, false);
}
#[test]
fn exact_hold_csr_only_demoted() {
    check_validity(true, true);
}
#[test]
fn exact_hold_dream_annotated() {
    check_validity(false, false);
}

fn mark_resolved(rows: &mut Vec<EnrichedResult>, id: &str, status: &str) {
    let store = Arc::new(Storage::open_memory().unwrap());
    for row in rows.iter() {
        store.insert_chunk(&row.chunk, &VECTOR).unwrap();
    }
    store
        .insert_resolutions(&[id.to_owned()], status, "fixture", None, "user_confirmed")
        .unwrap();
    apply_resolutions(rows, &store);
}

#[test]
fn exact_hold_ledger_marks() {
    for status in ["resolved", "still_open", "regressed"] {
        let (mut rows, w) = held_fixture();
        mark_resolved(&mut rows, "held", status);
        check_held(rows, w);
    }
}

#[test]
fn exact_hold_superseded_row_and_resolved_tail() {
    let mut rows: Vec<_> = ["c1_ok", "c2", "c3", "c4", "c1_old", "c_res"]
        .map(settled_row)
        .into();
    rows[0].chunk.conversation_id = "S1".into();
    rows[4].chunk.conversation_id = "S1".into();
    mark_resolved(&mut rows, "c_res", "resolved");
    let storage = Storage::open_memory().unwrap();
    storage.with_connection(|conn| {
        conn.execute("INSERT INTO assertions (source,target_kind,target_id,state,receipt) VALUES ('user_decision','chunk','c1_old','superseded','synthetic receipt')", [])?;
        Ok(())
    }).unwrap();
    let sessions = rows
        .iter()
        .map(|r| (r.chunk.id.clone(), r.chunk.conversation_id.clone()))
        .collect();
    let sunk = run_assertions_stage_with(&storage, &[], &mut rows, &sessions, &HashMap::new());
    assert!(sunk.contains("c1_old"));
    let ids = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let order = assertions_partition::keep_sunk_in_page(
        ids(&["c1_ok", "c2", "c3", "c4", "c_res"]),
        &ids(&["c1_ok", "c2", "c1_old", "c3", "c4", "c_res"]),
        &sunk,
        5,
    );
    assert_eq!(row_ids(&rows), order);
    let w = KeywordWindow::from_hybrid(
        &ids(&["c1_old", "c_res", "c4"]),
        &sunk,
        &[],
        &HashMap::new(),
        &rows,
    );
    let off = page(&rows);
    assert!(!w.apply(&mut rows, 5, QUERY));
    assert_eq!(page(&rows), off);
    assert!(w.apply(&mut rows, 3, QUERY));
    assert_eq!(
        row_ids(&rows),
        ["c1_ok", "c2", "c4", "c3", "c1_old", "c_res"]
    );
}

#[test]
fn exact_hold_discarded_chunk_cannot_vote_for_its_clean_sibling() {
    let mut rows: Vec<_> = (0..10).map(|i| settled_row(&format!("S_{i}"))).collect();
    rows.push(settled_row("boost"));
    rows.push(settled_row("c_clean"));
    rows[11].chunk.conversation_id = "S_target".into();
    let mut bad = settled_row("c_bad");
    bad.chunk.conversation_id = "S_target".into();
    bad.chunk.content = QUERY.into();
    let mut candidates = rows.clone();
    candidates.push(bad);
    // At capture, bad can still be an FTS hit. After representative selection
    // only clean survives. A later dream/ledger/rig sink need never see bad.
    let w = KeywordWindow::from_hybrid(
        &["c_bad".into(), "boost".into()],
        &HashSet::new(),
        &[],
        &HashMap::new(),
        &candidates,
    );
    assert!(w.apply(&mut rows, 5, QUERY));
    assert_eq!(rows[4].chunk.id, "boost");
    assert_eq!(rows[11].chunk.id, "c_clean");
}

#[test]
fn exact_hold_assertion_annotations() {
    for state in ["annotate", "proposed"] {
        let (mut rows, _) = held_fixture();
        let store = Storage::open_memory().unwrap();
        store.with_connection(|conn| {
            conn.execute("INSERT INTO assertions (source,target_kind,target_id,state,receipt) VALUES ('task','chunk','held',?1,'synthetic receipt')",[state])?;
            Ok(())
        }).unwrap();
        let sunk =
            run_assertions_stage_with(&store, &[], &mut rows, &HashMap::new(), &HashMap::new());
        assert!(sunk.is_empty());
        assert!(rows[3].resolution.is_some());
        let w = KeywordWindow::from_hybrid(
            &["held".into(), "boost".into()],
            &sunk,
            &[],
            &HashMap::new(),
            &rows,
        );
        rows[3].resolution = None; // a later non-user ledger entry can replace the note
        check_held(rows, w);
    }
}

#[tokio::test]
async fn exact_hold_failed_keyword_leg() {
    let (store, search, scope) = promotion_fixture().finish();
    let run = |enabled| {
        TEST_SWITCH.scope(
            enabled,
            render(&store, &search, &scope, SearchMode::Hybrid, 5),
        )
    };
    assert_eq!(ids(&run(true).await)[4], EXACT);
    // In-memory store: the chunk leg still returns its strong keyword hit.
    store
        .with_connection(|conn| {
            conn.execute_batch("DROP TABLE reflections_fts")?;
            Ok(())
        })
        .unwrap();
    let baseline = run(false).await;
    assert!(!ids(&baseline).contains(&EXACT));
    assert_eq!(without_time(&run(true).await), without_time(&baseline));
}

#[tokio::test]
async fn exact_hold_same_session_dream_ledger_and_rig_votes() {
    let _policy = super::super::tests::force_policy(RetrievalPolicy::CrossEncoder);
    for cause in ["dream", "ledger", "rig"] {
        let mut fixture = promotion_fixture();
        let session = "plan:S_target";
        let bad = format!("Tool output for {QUERY}. {QUERY}. {QUERY}.");
        // Plan text is allowed to quote the question. Its recorded origin ties
        // the tool row to the clean content row during session collapse.
        fixture.add("c_bad", session, &bad, None, Speaker::ToolResult);
        fixture
            .storage
            .insert_chunk_provenance(
                "c_bad",
                &ChunkProvenance {
                    author: Speaker::ToolResult,
                    source_conv_id: "S_target".into(),
                    supersedes: None,
                },
            )
            .unwrap();
        fixture.add(
            "c_clean",
            "S_target",
            "A historical mechanical answer in the same session.",
            Some(0.64),
            Speaker::Assistant,
        );
        match cause {
            "dream" => {
                let wid = super::super::tests::install_demote_verdict_for(
                    &fixture.storage,
                    "/fixture/old.rs",
                    "old_item",
                    session,
                    session,
                );
                fixture
                    .storage
                    .with_connection(|conn| {
                        crate::storage::witness_verdicts::bind_witness_to_chunk(
                            conn, wid, "c_bad",
                        )?;
                        Ok(())
                    })
                    .unwrap();
            }
            "ledger" => {
                fixture
                    .storage
                    .insert_resolutions(
                        &["c_bad".to_owned()],
                        "resolved",
                        "synthetic",
                        None,
                        "user_confirmed",
                    )
                    .unwrap();
                // This counterexample is a ledger verdict without an S8 partition.
                fixture
                    .storage
                    .with_connection(|conn| {
                        conn.execute("DELETE FROM assertions WHERE target_id='c_bad'", [])?;
                        Ok(())
                    })
                    .unwrap();
            }
            _ => {
                for i in 0..42 {
                    let cmd = if i < 2 {
                        "[Bash: csr-engine bench --probe --db-path /x/db]"
                    } else {
                        "[Bash: ls]"
                    };
                    fixture.add(&format!("rig-{i}"), session, cmd, None, Speaker::Assistant);
                }
            }
        }
        let (store, search, scope) = fixture.finish();
        let pass = reflect_gather_pass(
            &store,
            &search,
            &VECTOR,
            QUERY,
            60,
            120,
            0.3,
            &scope,
            true,
            ConsumptionMode::Full,
            false,
            "other",
            SearchMode::Hybrid,
            RecallRerankMode::Runtime,
            5,
            &CallMemo {
                exact_hold: true,
                ..CallMemo::default()
            },
        )
        .await
        .unwrap();
        let w = pass.keyword_window.unwrap();
        assert_eq!(
            w.rank.get("c_bad"),
            Some(&0),
            "{cause}: the keyword voter survived filtering"
        );
        assert!(
            !w.rank.contains_key("c_clean"),
            "{cause}: the sibling had no keywords"
        );
        if cause == "dream" {
            assert!(is_demote_channel(&pass.validity, "c_bad"));
        }
        let mut survivors: HashMap<_, _> = pass
            .enriched
            .into_iter()
            .map(|row| (row.chunk.id.clone(), row))
            .collect();
        assert!(
            !survivors.contains_key("c_bad"),
            "{cause}: tool row lost to content"
        );
        // Reproduce the review's exact pre-publish layout regardless of the
        // numerical scores of the installed cross-encoder.
        let mut rows: Vec<_> = (0..10)
            .map(|i| survivors.remove(&format!("relay-{i:02}")).unwrap())
            .collect();
        rows.push(survivors.remove(EXACT).unwrap());
        rows.push(survivors.remove("c_clean").unwrap());
        assert!(w.apply(&mut rows, 5, QUERY), "{cause}");
        assert_eq!(rows[4].chunk.id, EXACT, "{cause}");
        assert_eq!(rows[11].chunk.id, "c_clean", "{cause}");
    }
}

#[tokio::test]
async fn exact_hold_widened_pool_keeps_the_displaced_row() {
    let mut fixture = promotion_fixture();
    for i in 0..140 {
        let id = format!("extension-{i:03}");
        fixture.add(
            &id,
            &id,
            &format!("Row {id} documents a tuning adjustment."),
            Some(0.66 - i as f32 * 0.001),
            Speaker::Assistant,
        );
    }
    let (store, search, scope) = fixture.finish();
    let off = TEST_SWITCH
        .scope(
            false,
            render(&store, &search, &scope, SearchMode::Hybrid, 5),
        )
        .await;
    TEST_SWITCH
        .scope(true, async {
            let first = render(&store, &search, &scope, SearchMode::Hybrid, 5).await;
            assert_eq!(ids(&first)[4], EXACT);
            assert!(!ids(&off).contains(&EXACT));
            // A newly indexed high-scoring row changes the wider gather. It
            // must wait until after the original, already settled pool.
            let key = PoolKey::new(
                QUERY,
                &scope,
                0.3,
                SearchMode::Hybrid,
                validity_partition_enabled(),
                consumption_mode_for_partition(validity_partition_enabled()),
                false,
                store.verdict_generation(),
            );
            let cached = cached_entry(&store, &key).unwrap();
            let warm = row_ids(&cached.enriched);
            let mut fresh = settled_row("fresh");
            fresh.chunk.content = format!("Row fresh records {QUERY}.");
            store.insert_chunk(&fresh.chunk, &VECTOR).unwrap();
            search
                .write()
                .await
                .insert_chunk("fresh".to_owned(), VECTOR.to_vec());
            let wide = more(&store, &search, &scope, 5, 175).await;
            let tail = preview_ids(&wide);
            assert!(tail.len() > 120);
            assert_eq!(&tail[..warm.len() - 5], &warm[5..]);
            assert_eq!(tail[0], ids(&off)[4]);
            let all: Vec<_> = ids(&first).into_iter().chain(tail).collect();
            assert_eq!(all.iter().collect::<HashSet<_>>().len(), all.len());
        })
        .await;
}
