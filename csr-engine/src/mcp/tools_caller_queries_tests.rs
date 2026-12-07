use super::*;
use crate::import::ConversationChunk;
use crate::provenance::Speaker;
use crate::search::vector_ipc::{ProxyTimings, VectorClient, VectorProxy};
use rmcp::handler::server::wrapper::Parameters;
use std::time::Duration;

const QUERY: &str = "lattice rewrite";
const EXTRA: &str = "quartz resolver";
const PROJECT: &str = "armq-home";
const CALLER: &str = "caller-session";
const QUERY_VECTOR: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

fn chunk(id: &str, session: &str, project: &str, content: &str, seq: usize) -> ConversationChunk {
    ConversationChunk {
        id: id.into(),
        conversation_id: session.into(),
        project_name: project.into(),
        timestamp: "2099-01-01T00:00:00Z".into(),
        content: content.into(),
        message_count: 1,
        summary: None,
        author: Speaker::Assistant,
        seq,
        is_sidechain: false,
    }
}

fn seeded_rows() -> (Arc<Storage>, Arc<RwLock<SearchEngine>>) {
    let storage = Arc::new(Storage::open_memory().unwrap());
    let mut search = SearchEngine::new(8);
    let rows = [
        (
            "main-head",
            "main-session",
            PROJECT,
            "The lattice rewrite fixed the dependency cycle by interning each label.",
            QUERY_VECTOR,
        ),
        (
            "extra-answer",
            "extra-session",
            PROJECT,
            "The quartz resolver walked import aliases before applying the write transaction.",
            [0.0, 1.0, 0.0, 0.0],
        ),
        (
            "caller-extra",
            CALLER,
            PROJECT,
            "The quartz resolver used a separate map for its generated token receipts.",
            [0.0, 1.0, 0.0, 0.0],
        ),
        (
            "caller-main",
            CALLER,
            PROJECT,
            "The lattice rewrite used a second pass to confirm missing dependencies.",
            [0.8, 0.6, 0.0, 0.0],
        ),
        (
            "extra-short",
            "short-session",
            PROJECT,
            "quartz resolver",
            [0.0, 1.0, 0.0, 0.0],
        ),
        (
            "other-project",
            "other-session",
            "armq-away",
            "The quartz resolver travelled through the external service on every call.",
            [0.0, 1.0, 0.0, 0.0],
        ),
    ];
    for (seq, (id, session, project, text, vector)) in rows.into_iter().enumerate() {
        let chunk = chunk(id, session, project, text, seq);
        storage.insert_chunk(&chunk, &vector).unwrap();
        search.insert_chunk(chunk.id, vector.to_vec());
    }
    (storage, Arc::new(RwLock::new(search)))
}

fn keyword_server(storage: Arc<Storage>, dir: &Path) -> CsrServer {
    let proxy = Arc::new(VectorProxy::new(
        VectorClient::for_database(&dir.join("csr-engine.db")).unwrap(),
        storage.clone(),
    ));
    proxy.set_timings(ProxyTimings {
        backoff_first: Duration::from_millis(1),
        backoff_total: Duration::from_millis(2),
        down_window: Duration::from_secs(30),
    });
    CsrServer::new(
        storage,
        Arc::new(EmbeddingEngine::disabled()),
        Arc::new(RwLock::new(SearchEngine::proxied(proxy))),
        dir.join("projects"),
        dir.join("index-v3"),
        None,
        None,
    )
}

fn params(query: &str, extras: Option<&[&str]>, project: &str) -> ReflectOnPastParams {
    ReflectOnPastParams {
        query: query.into(),
        queries: extras.map(|extras| extras.iter().map(|extra| (*extra).into()).collect()),
        limit: Some(5),
        min_score: Some(0.5),
        project: Some(project.into()),
    }
}

fn answer(result: rmcp::model::CallToolResult) -> String {
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.content[0].as_text().unwrap().text.clone()
}

fn ids(xml: &str) -> Vec<&str> {
    xml.split("<id>")
        .skip(1)
        .map(|rest| rest.split_once("</id>").unwrap().0)
        .collect()
}

fn without_timings(page: &str) -> String {
    regex::Regex::new(r"(<(?:ttl|emb|srch)>)\d+|⚡ PERFORMANCE: \d+ms")
        .unwrap()
        .replace_all(page, "${1}0")
        .into_owned()
}

#[tokio::test]
async fn exact_handle_keeps_all_rows_in_order_with_caller_queries() {
    const HANDLE: &str = "conv_0b68eace-3e21-4841-9567-58d038cd89d7";
    let dir = tempfile::tempdir().unwrap();
    let (storage, search) = seeded_rows();
    for (i, id) in ["episode", "story", "narrative"].into_iter().enumerate() {
        storage
            .insert_reflection(
                id,
                &format!("Stored details from the conversation's {id}."),
                &[HANDLE.into(), format!("project_{PROJECT}")],
                &QUERY_VECTOR,
            )
            .unwrap();
        storage
            .with_connection(|conn| {
                conn.execute(
                    "UPDATE reflections SET timestamp = ?1 WHERE id = ?2",
                    rusqlite::params![format!("2026-10-0{}T00:00:00Z", i + 1), id],
                )?;
                Ok(())
            })
            .unwrap();
    }
    let server = CsrServer::new(
        storage,
        Arc::new(EmbeddingEngine::disabled()),
        search,
        dir.path().join("projects"),
        dir.path().join("index-v3"),
        None,
        None,
    );
    for queries in [None, Some(&[EXTRA][..])] {
        let mut request = params(HANDLE, queries, PROJECT);
        request.limit = Some(1);
        let out = answer(server.reflect_on_past(Parameters(request)).await.unwrap());
        assert_eq!(ids(&out), ["narrative", "story", "episode"], "{out}");
        assert!(!out.contains("<extra-queries>"), "{out}");
    }
}

#[tokio::test]
async fn absent_null_empty_and_cleaned_empty_match_legacy_hybrid_output() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(Storage::open_memory().unwrap());
    let embeddings = Arc::new(EmbeddingEngine::new().unwrap());
    let query_vec = embed_query(&embeddings, QUERY).await.unwrap();
    let opposite: Vec<f32> = query_vec.iter().map(|component| -component).collect();
    let mut search = SearchEngine::new(8);
    for (seq, (id, text, vector)) in [
        (
            "semantic-only",
            "The scheduler batches its retry attempts with a shared deadline.",
            &query_vec,
        ),
        (
            "lexical-only",
            "The lattice rewrite made each identifier stable between passes.",
            &opposite,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let row = chunk(id, id, PROJECT, text, seq);
        storage.insert_chunk(&row, vector).unwrap();
        search.insert_chunk(row.id, vector.clone());
    }
    let server = CsrServer::new(
        storage,
        embeddings,
        Arc::new(RwLock::new(search)),
        dir.path().join("projects"),
        dir.path().join("index-v3"),
        None,
        None,
    );
    let filters = RecallFilters::runtime();
    let intent = resolve_rerank_intent(&server.embeddings, &query_vec).await;
    let legacy = reflect_on_past_with_vec_mode(
        &server.storage,
        &server.search,
        &query_vec,
        QUERY,
        5,
        0.5,
        Some(PROJECT),
        0,
        filters.partition,
        filters.consumption,
        filters.forgetting,
        intent,
        SearchMode::Hybrid,
        RecallRerankMode::Runtime,
        true,
    )
    .await
    .unwrap();
    assert!(ids(&legacy).contains(&"semantic-only"), "{legacy}");
    assert!(ids(&legacy).contains(&"lexical-only"), "{legacy}");
    let legacy = without_timings(&legacy);
    let arguments = serde_json::json!({
        "query": QUERY, "limit": 5, "min_score": 0.5, "project": PROJECT,
    });
    for queries in [
        None,
        Some(serde_json::Value::Null),
        Some(serde_json::json!([])),
        Some(serde_json::json!([" ", format!(" {QUERY} ")])),
    ] {
        let mut arguments = arguments.clone();
        if let Some(queries) = queries {
            arguments["queries"] = queries;
        }
        let request = serde_json::from_value(arguments.clone()).unwrap();
        let out = answer(server.reflect_on_past(Parameters(request)).await.unwrap());
        assert_eq!(without_timings(&out), legacy, "arguments: {arguments}");
    }
    let arm = answer(
        server
            .reflect_on_past(Parameters(params(QUERY, Some(&[EXTRA]), PROJECT)))
            .await
            .unwrap(),
    );
    assert!(arm.contains("<extra-queries>1</extra-queries>"), "{arm}");
    assert_ne!(without_timings(&arm), legacy);
}

#[tokio::test]
async fn caller_queries_hold_the_plain_hybrid_head_across_fts_depths() {
    let storage = Arc::new(Storage::open_memory().unwrap());
    let query = "quartzwave";
    let limit = 1;
    let mut search = SearchEngine::new(8);
    for (id, text, vector) in [
        (
            "plain-first",
            "The scheduler batches its retry attempts with a shared deadline.",
            QUERY_VECTOR,
        ),
        (
            "deep-fts",
            "The quartzwave resolver walked import aliases before applying a write transaction.",
            [0.8, 0.6, 0.0, 0.0],
        ),
    ] {
        let row = chunk(id, id, PROJECT, text, 0);
        storage.insert_chunk(&row, &vector).unwrap();
        search.insert_chunk(row.id, vector.to_vec());
    }
    for i in 0..recall_pool(limit) {
        let id = format!("stub-{i}");
        let text = format!("{query} {i:03}");
        let row = chunk(&id, &id, PROJECT, &text, i);
        storage.insert_chunk(&row, &QUERY_VECTOR).unwrap();
    }
    // This row is vector rank 2 and picks up a second vote only in the wider FTS window.
    let lexical = storage
        .fts5_search(query, recall_pool(limit) + 1, Some(PROJECT))
        .unwrap();
    assert_eq!(lexical[recall_pool(limit)].0.id, "deep-fts");

    let search = Arc::new(RwLock::new(search));
    let filters = RecallFilters {
        partition: false,
        consumption: ConsumptionMode::Off,
        forgetting: false,
    };
    let arm = CallerQueries {
        queries: vec!["unmatched keyword wording".into()],
        filter: ExtraFilter { caller: None },
    };
    let run = |extras| {
        recall_page::reflect_main_query(
            &storage,
            &search,
            &QUERY_VECTOR,
            query,
            limit,
            0.5,
            Some(PROJECT),
            0,
            filters,
            "other",
            SearchMode::Hybrid,
            extras,
        )
    };
    let plain = run(None).await.unwrap();
    assert_eq!(ids(&plain), ["plain-first"], "{plain}");
    let expanded = run(Some(&arm)).await.unwrap();
    assert_eq!(ids(&expanded), ids(&plain), "{expanded}");
}

#[tokio::test]
async fn absent_empty_and_cleaned_empty_match_the_legacy_fixture() {
    let dir = tempfile::tempdir().unwrap();
    let (db, _) = crate::search::vector_ipc::test_support::seed(dir.path());
    let storage = Arc::new(Storage::open(&db).unwrap());
    let server = keyword_server(storage, dir.path());
    let query = "socket handshake";
    let legacy = reflect_keyword_only(&server.storage, &server.search, query, 5, Some("all"))
        .await
        .unwrap();
    assert!(!ids(&legacy).is_empty());
    for extras in [
        None,
        Some(&[][..]),
        Some(&[" \n ", " socket handshake "][..]),
    ] {
        let out = answer(
            server
                .reflect_on_past(Parameters(params(query, extras, "all")))
                .await
                .unwrap(),
        );
        let (note, xml) = out.split_once("\n\n").unwrap();
        assert!(note.contains("daemon"), "{out}");
        assert_eq!(without_timings(xml), without_timings(&legacy));
    }
}

#[tokio::test]
async fn disabled_switch_ignores_queries_in_the_tool_handler() {
    let dir = tempfile::tempdir().unwrap();
    let (storage, _) = seeded_rows();
    let server = keyword_server(storage, dir.path());
    let disabled = answer(
        reflect_with_switch(&server, params(QUERY, Some(&[EXTRA]), PROJECT), true)
            .await
            .unwrap(),
    );
    let absent = answer(
        reflect_with_switch(&server, params(QUERY, None, PROJECT), false)
            .await
            .unwrap(),
    );
    let enabled = answer(
        reflect_with_switch(&server, params(QUERY, Some(&[EXTRA]), PROJECT), false)
            .await
            .unwrap(),
    );
    assert_eq!(without_timings(&disabled), without_timings(&absent));
    assert!(ids(&enabled).contains(&"extra-answer"), "{enabled}");
}

#[tokio::test]
async fn recall_keeps_the_main_head_and_promotes_an_extra_only_result() {
    let (storage, search) = seeded_rows();
    for i in 0..6 {
        let id = format!("main-alternative-{i}");
        let text = format!("Dependency pattern {i} helped confirm the migration order.");
        let vector = [0.8, 0.6, 0.0, 0.0];
        let alternative = chunk(&id, &id, PROJECT, &text, i);
        storage.insert_chunk(&alternative, &vector).unwrap();
        search.write().await.insert_chunk(id, vector.to_vec());
    }
    let scope = resolve_search_scope(&storage, Some(PROJECT)).unwrap();
    let baseline = reflect_on_past_with_vec_mode(
        &storage,
        &search,
        &QUERY_VECTOR,
        QUERY,
        SESSION_WINDOW,
        0.5,
        Some(PROJECT),
        0,
        false,
        ConsumptionMode::Off,
        false,
        "other",
        SearchMode::Vector,
        RecallRerankMode::Baseline,
        false,
    )
    .await
    .unwrap();
    assert!(ids(&baseline).len() > 5, "{baseline}");
    assert!(!ids(&baseline).contains(&"extra-answer"), "{baseline}");
    let arm = CallerQueries {
        queries: vec![EXTRA.into(), "quartz aliases".into()],
        filter: ExtraFilter { caller: None },
    };
    let out = arm
        .search(
            &storage,
            &search,
            &QUERY_VECTOR,
            QUERY,
            5,
            0.5,
            &scope,
            0,
            RecallFilters {
                partition: false,
                consumption: ConsumptionMode::Off,
                forgetting: false,
            },
            "other",
            SearchMode::Vector,
            RecallRerankMode::Baseline,
        )
        .await
        .unwrap();
    assert_eq!(ids(&out).first(), ids(&baseline).first(), "{out}");
    assert!(ids(&out).contains(&"extra-answer"), "{out}");
    assert!(out.contains("<relevance>keyword</relevance>"), "{out}");
    assert!(out.contains("<extra-queries>2</extra-queries>"), "{out}");
}

#[tokio::test]
async fn bound_caller_is_excluded_from_extras_and_kept_in_main() {
    use crate::bridge::{
        item::{Origin, Provider},
        scope, store,
    };

    let dir = tempfile::tempdir().unwrap();
    let (storage, _) = seeded_rows();
    let proc = scope::ProcInfo {
        pid: 74123,
        ppid: 1,
        started_at_us: 76212,
        comm: "claude".into(),
    };
    let server = keyword_server(storage, dir.path()).with_bridge_chain_for_test(vec![proc.clone()]);
    let keep = server.bridge_keep_dir();
    scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    assert!(server.recall_caller_session().is_none());
    let bridge = store::BridgeStore::open(&store::default_path(&keep)).unwrap();
    store::explicit_join(
        &bridge,
        "armq-room",
        &Origin {
            provider: Provider::Claude,
            session: CALLER.into(),
            worktree: dir.path().display().to_string(),
        },
        Some((proc.pid, proc.started_at_us)),
        store::now_secs(),
    )
    .unwrap();
    assert_eq!(server.recall_caller_session().as_deref(), Some(CALLER));
    let out = answer(
        server
            .reflect_on_past(Parameters(params(QUERY, Some(&[EXTRA]), PROJECT)))
            .await
            .unwrap(),
    );
    assert!(ids(&out).contains(&"caller-main"), "{out}");
    assert!(!ids(&out).contains(&"caller-extra"), "{out}");
    // With no matching main session, the caller's extra hit cannot appear at any rank.
    let out = answer(
        server
            .reflect_on_past(Parameters(params("zznonmatching", Some(&[EXTRA]), PROJECT)))
            .await
            .unwrap(),
    );
    assert_eq!(ids(&out), ["extra-answer"], "{out}");
}

#[test]
fn rank_one_keeps_the_plain_head_even_when_it_is_the_caller() {
    let storage = Storage::open_memory().unwrap();
    let row = |id: &str| EnrichedResult {
        chunk: chunk(id, id, PROJECT, "a fixture row in a ranked list", 0),
        score: 0.5,
        resolution: None,
        trust: crate::provenance::TrustTier::Unknown,
        validity_demoted: false,
    };
    let out = fuse(
        &storage,
        vec![row(CALLER), row("a"), row("b")],
        vec![vec![row("c")], vec![row("c")]],
        4,
    );
    assert_eq!(out[0].chunk.id, CALLER);
    assert_eq!(out[1].chunk.id, "c");
}

#[tokio::test]
async fn prepared_keyword_passes_match_individual_rankings() {
    let (storage, search) = seeded_rows();
    for seq in 0..6 {
        let id = format!("batch-eval-{seq}");
        let row = chunk(
            &id,
            "batch-eval-session",
            PROJECT,
            &format!("Quartz resolver aliases in /tmp/.testbed/probe produced report {seq}."),
            seq,
        );
        storage.insert_chunk(&row, &QUERY_VECTOR).unwrap();
    }
    let scope = resolve_search_scope(&storage, Some(PROJECT)).unwrap();
    let queries = vec![EXTRA.into(), "quartz aliases".into()];
    let filter = ExtraFilter { caller: None };
    let filters = RecallFilters {
        partition: true,
        consumption: ConsumptionMode::Full,
        forgetting: true,
    };
    let legs = prepare_keyword_passes(&storage, &scope, &queries, &filter)
        .await
        .unwrap();
    assert!(legs.iter().all(|pass| pass
        .keyword
        .hits
        .iter()
        .any(|(row, _, _)| row.id == "batch-eval-0")));
    let batch = ExtraCandidateBatch::load(&storage, &legs, filters);
    for (wording, legs) in queries.iter().zip(legs) {
        let run = |prepared| {
            settled_pool(
                &storage,
                &search,
                &[],
                wording,
                SESSION_WINDOW,
                0.0,
                &scope,
                filters.partition,
                filters.consumption,
                filters.forgetting,
                "other",
                SearchMode::Fts,
                RecallRerankMode::Baseline,
                Some(&filter),
                prepared,
            )
        };
        let individual = run(None).await.unwrap();
        let shared = run(Some(PreparedKeywordPass {
            legs,
            batch: &batch,
        }))
        .await
        .unwrap();
        let row_ids = |pool: SettledPool| {
            pool.enriched
                .into_iter()
                .map(|row| row.chunk.id)
                .collect::<Vec<_>>()
        };
        let shared_ids = row_ids(shared);
        assert!(shared_ids.iter().any(|id| id == "extra-answer"));
        assert!(shared_ids.iter().all(|id| !id.starts_with("batch-eval-")));
        assert_eq!(shared_ids, row_ids(individual));
    }
}

#[tokio::test]
async fn interrupted_extra_keyword_lane_aborts_preparation() {
    let (storage, _) = seeded_rows();
    let scope = resolve_search_scope(&storage, Some(PROJECT)).unwrap();
    let queries = [QUERY.to_owned(), EXTRA.to_owned()];
    let result = prepare_keyword_passes_with(
        &storage,
        &scope,
        &queries,
        &ExtraFilter { caller: None },
        |query, _| {
            (query == EXTRA).then(|| {
                tokio::spawn(async {
                    let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_INTERRUPT);
                    Err(rusqlite::Error::SqliteFailure(code, None).into())
                })
            })
        },
    )
    .await;
    let err = result.err().expect("second query must abort the batch");
    assert!(crate::storage::chunk_keyword::is_interrupt(&err));
}

#[tokio::test]
async fn extras_keep_project_scope_and_drop_short_rows_before_the_cut() {
    let dir = tempfile::tempdir().unwrap();
    let (storage, _) = seeded_rows();
    for i in 0..100 {
        let id = format!("tool-stub-{i}");
        let text = format!("quartz resolver {i:03}");
        storage
            .insert_chunk(&chunk(&id, &id, PROJECT, &text, i), &QUERY_VECTOR)
            .unwrap();
    }
    let server = keyword_server(storage, dir.path());
    // Without the extra-list filter, distinct stubs fill even the whole first FTS window.
    let first_window = recall_pool(SESSION_WINDOW);
    let raw = server
        .storage
        .fts5_search(EXTRA, first_window, Some(PROJECT))
        .unwrap();
    assert_eq!(raw.len(), first_window);
    assert!(raw
        .iter()
        .all(|(chunk, _, _)| { chunk.id == "extra-short" || chunk.id.starts_with("tool-stub-") }));
    let unfiltered = reflect_keyword_only(
        &server.storage,
        &server.search,
        EXTRA,
        SESSION_WINDOW,
        Some(PROJECT),
    )
    .await
    .unwrap();
    let unfiltered_ids = ids(&unfiltered);
    assert_eq!(unfiltered_ids.len(), SESSION_WINDOW, "{unfiltered}");
    assert!(
        unfiltered_ids
            .iter()
            .all(|id| *id == "extra-short" || id.starts_with("tool-stub-")),
        "{unfiltered}"
    );
    server
        .storage
        .insert_reflection(
            "external-memory",
            "Quartz resolver came from another project and should stay in that project.",
            &["project_armq-away".into()],
            &QUERY_VECTOR,
        )
        .unwrap();
    let out = answer(
        server
            .reflect_on_past(Parameters(params("zznonmatching", Some(&[EXTRA]), PROJECT)))
            .await
            .unwrap(),
    );
    let found = ids(&out);
    assert!(found.contains(&"extra-answer"), "{out}");
    assert!(found.contains(&"caller-extra"), "{out}");
    assert!(!found.contains(&"other-project"), "{out}");
    assert!(!found.contains(&"external-memory"), "{out}");
    assert!(!found.contains(&"extra-short"), "{out}");
    assert!(
        !found.iter().any(|id| id.starts_with("tool-stub-")),
        "{out}"
    );
}

#[tokio::test]
async fn hostile_extra_query_text_returns_a_normal_recall_page() {
    let dir = tempfile::tempdir().unwrap();
    let (storage, _) = seeded_rows();
    let server = keyword_server(storage, dir.path());
    let long = "é".repeat(300);
    let extras = [
        "\"quartz\"*",
        "title:quartz -resolver",
        "NEAR(quartz resolver) AND (alias)",
        "((\"*:-\"))",
        &long,
    ];
    let out = answer(
        server
            .reflect_on_past(Parameters(params(QUERY, Some(&extras), PROJECT)))
            .await
            .unwrap(),
    );
    assert!(ids(&out).contains(&"main-head"), "{out}");
    assert!(ids(&out).contains(&"extra-answer"), "{out}");
    assert!(out.contains("<extra-queries>5</extra-queries>"), "{out}");
}

#[test]
fn cleanup_trims_deduplicates_and_caps_by_unicode_character() {
    let long = "ç".repeat(MAX_QUERY_CHARS);
    assert_eq!(
        clean_queries(
            QUERY,
            vec![
                " \t ".into(),
                format!(" {QUERY}\n"),
                " quartz ".into(),
                "quartz".into(),
                format!(" {long}a "),
                format!("{long}b")
            ],
            false
        ),
        vec!["quartz".to_string(), long],
    );
}

#[test]
fn cleanup_uses_only_the_first_eight_distinct_queries() {
    let extras = (0..12)
        .flat_map(|i| [format!(" word {i} "), format!("word {i}")])
        .collect();
    assert_eq!(
        clean_queries(QUERY, extras, false),
        (0..8).map(|i| format!("word {i}")).collect::<Vec<_>>()
    );
}

#[test]
fn reflect_tool_schema_exposes_optional_string_array() {
    let tool = CsrServer::find_tool("csr_reflect_on_past").unwrap();
    let properties = &tool.input_schema["properties"];
    let choices = properties["queries"]["type"].as_array().unwrap();
    assert!(choices.iter().any(|kind| kind == "array"), "{properties}");
    assert_eq!(properties["queries"]["items"]["type"], "string");
    assert!(!tool.input_schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|name| name == "queries"));
    let description = tool.description.as_deref().unwrap();
    for phrase in [
        "natural question",
        "4 to 8",
        "2 to 6",
        "synonyms",
        "older names",
    ] {
        assert!(description.contains(phrase));
    }
}

#[tokio::test]
#[ignore = "manual warm latency measurement on a synthetic test database"]
async fn eight_extra_queries_latency() {
    let dir = tempfile::tempdir().unwrap();
    let (db, projects) = crate::search::vector_ipc::test_support::seed(dir.path());
    let engine = crate::engine::Engine::new(&db, &projects).unwrap();
    let mut query_vec = [0.0; 384];
    query_vec[0] = 1.0;
    let wordings = [
        "daemon lock",
        "vector index",
        "sqlite cache",
        "watcher transcript",
        "rerank stage",
        "socket handshake",
        "project filter",
        "pending reflection",
    ];
    let arm = CallerQueries {
        queries: wordings.into_iter().map(String::from).collect(),
        filter: ExtraFilter { caller: None },
    };
    let mut differences = Vec::new();
    for round in 0..31 {
        let mut elapsed = [0.0; 2];
        for i in [round % 2, 1 - round % 2] {
            let extra = (i == 1).then_some(&arm);
            let started = Instant::now();
            let out = recall_page::reflect_main_query(
                engine.storage(),
                engine.search(),
                &query_vec,
                "daemon availability",
                5,
                0.3,
                Some("all"),
                0,
                RecallFilters::runtime(),
                "other",
                SearchMode::Hybrid,
                extra,
            )
            .await
            .unwrap();
            elapsed[i] = started.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(out.contains("<extra-queries>8</extra-queries>"), i == 1);
        }
        if round > 0 {
            differences.push(elapsed[1] - elapsed[0]);
        }
    }
    differences.sort_by(f64::total_cmp);
    println!("8 extra queries, warm hybrid recall with a fixed vector, 30 alternating pairs, 600 chunks / 40 reflections: median {:+.2} ms, p95 {:+.2} ms",
        (differences[14] + differences[15]) / 2.0, differences[28]);
}
