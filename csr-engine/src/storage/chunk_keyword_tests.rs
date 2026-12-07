use super::*;
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::cell::{Cell, RefCell};

thread_local! {
    pub(super) static FLOOR: Cell<Option<usize>> = const { Cell::new(None) };
    static EXECUTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

fn fixture(mut conn: Connection, floor: usize) -> Connection {
    FLOOR.set(Some(floor));
    crate::storage::migrations::run(&conn).unwrap();
    for i in 0..40 {
        let mut content = if i < 2 {
            [
                "common red fox needle needle",
                "common red fox needle extra words",
            ][i]
                .to_string()
        } else {
            "common red distant fox".to_string()
        };
        for (limit, term) in [(3, " third"), (4, " fifth"), (15, " fifteenth")] {
            if i < limit {
                content.push_str(term);
            }
        }
        conn.execute(
            "INSERT INTO chunks(id, conversation_id, project_name, timestamp, content, message_count)
             VALUES (?1, 'session', 'project', '', ?2, 1)",
            rusqlite::params![i.to_string(), content],
        )
        .unwrap();
    }
    trace(&mut conn);
    conn
}

fn trace(conn: &mut Connection) {
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(stmt, sql) = event {
                if !sql.starts_with("--") {
                    if let Some(sql) = stmt.expanded_sql() {
                        EXECUTED.with_borrow_mut(|seen| seen.push(sql));
                    }
                }
            }
        }),
    )
    .unwrap();
}

fn test_reader(conn: Connection) -> Storage {
    Storage {
        conn: super::super::GuardedConnection {
            inner: Mutex::new(conn),
            data_dir: None,
            maintenance: None,
        },
        keyword_cache: KeywordCache {
            clock: Clock::Uncached,
            ..Default::default()
        },
        common_terms: Default::default(),
        vocabulary_writes: false,
    }
}

fn run(conn: &Storage, query: &str, expected: &str) -> Vec<(String, f64)> {
    EXECUTED.with_borrow_mut(Vec::clear);
    let hits = conn.recall_fts_window(query, 2, None, None).unwrap();
    EXECUTED.with_borrow(|seen| {
        let ranked: Vec<_> = seen
            .iter()
            .filter(|s| s.contains("ORDER BY fts.rank"))
            .collect();
        assert_eq!(ranked.len(), 1, "{ranked:?}");
        assert!(
            ranked[0].contains(&format!("WHERE chunks_fts MATCH '{expected}'\n")),
            "{ranked:?}"
        );
    });
    hits.into_iter()
        .map(|(c, _, score)| (c.id, score))
        .collect()
}

fn run_combined(reader: &Storage, query: &str, kept: &str) -> Vec<(String, f64)> {
    let full = queries::fts5_match_expr(query).unwrap();
    run(reader, query, &format!("({kept}) AND ({full})"))
}

#[test]
fn full_question_ranks_the_same_eligible_rows() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    conn.execute(
        "UPDATE chunks SET content='common shared ordinary background'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE chunks SET content='needle padding filler text' WHERE id='0'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE chunks SET content='needle common shared ordinary' WHERE id='1'",
        [],
    )
    .unwrap();
    let reader = test_reader(conn);
    let query = "needle common shared ordinary";
    let eligible = reader.fts5_search("needle", 40, None).unwrap();
    assert_eq!(eligible[0].0.id, "0");
    let all_word_ranking = reader.fts5_search(query, 40, None).unwrap();
    assert_eq!(all_word_ranking[0].0.id, "1");
    for limit in [0, 1, 2, 3, 40, 60] {
        let rows = reader.recall_fts_window(query, limit, None, None).unwrap();
        let baseline = if limit > eligible.len() {
            &all_word_ranking
        } else {
            &eligible
        };
        assert_eq!(rows.len(), limit.min(baseline.len()));
        if limit == 1 {
            assert_eq!(rows[0].0.id, "1");
        }
        if limit == eligible.len() {
            let ids = |rows: &[Hit]| rows.iter().map(|r| r.0.id.clone()).collect::<HashSet<_>>();
            assert_eq!(ids(&rows), ids(&eligible));
        }
    }
}

#[test]
fn density_boundary_counts_distinct_postings_and_preserves_full_or_above_it() {
    let db = fixture(Connection::open_in_memory().unwrap(), 40);
    db.execute_batch(
        "UPDATE chunks SET content=content || CASE id
        WHEN '0' THEN ' amber' WHEN '1' THEN ' amber'
        WHEN '2' THEN ' umber' WHEN '3' THEN ' umber'
        WHEN '4' THEN ' ochre' WHEN '5' THEN ' ochre'
        WHEN '6' THEN ' jade' ELSE '' END",
    )
    .unwrap();
    let reader = test_reader(db);
    // Five postings fit below both 6 (T) and 5.25 (two dropped probes).
    run_combined(
        &reader,
        "common red amber umber jade",
        r#""amber" OR "umber" OR "jade""#,
    );
    let at = "common red fox amber umber ochre AMBER";
    run_combined(&reader, at, r#""amber" OR "umber" OR "ochre" OR "AMBER""#);
    let above = format!("{at} jade --");
    run(&reader, &above, &queries::fts5_match_expr(&above).unwrap());
    let above_dropped = "common amber umber --";
    run(
        &reader,
        above_dropped,
        &queries::fts5_match_expr(above_dropped).unwrap(),
    );
}

#[test]
fn a_cached_dropped_count_cannot_raise_the_first_pass_bound() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    let mut counts = Counts::default();
    counts.frequency(&conn, "common", 50).unwrap();
    let words = queries::fts5_query_words("needle red-foxes common");
    // Four kept postings exceed 7/8 of pass one's three, even though the cache knows 40.
    assert!(counts.select(&conn, &words, 40).unwrap().is_none());
}

#[test]
fn capped_kept_count_sends_the_original_expression() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    let query = "needle common --";
    let full = queries::fts5_match_expr(query).unwrap();
    let counts = Counts {
        terms: HashMap::from([("needle".into(), (1, 1)), ("common".into(), (3, 3))]),
        ..Default::default()
    };
    let selected = counts.ranked_cut(&["needle".into()], &["needle".into(), "common".into()], 40);
    let expr = selected.map_or_else(|| full.clone(), |s| s.ranked(&full));
    EXECUTED.with_borrow_mut(Vec::clear);
    queries::fts5_search_expr(&conn, &expr, 2, None).unwrap();
    EXECUTED.with_borrow(|seen| {
        assert!(seen
            .iter()
            .any(|sql| sql.contains(&format!("WHERE chunks_fts MATCH '{full}'\n"))));
    });
}

#[test]
fn drops_common_word_and_keeps_bm25_order_at_five_percent() {
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    let baseline = run(&conn, "needle", r#""needle""#);
    assert_eq!(baseline.len(), 2);
    let query = "common red fox needle";
    let original = queries::fts5_match_expr(query).unwrap();
    let ranked =
        queries::fts5_search_expr(&conn.conn.lock().unwrap(), &original, 40, None).unwrap();
    let rare_ids: Vec<_> = ranked
        .into_iter()
        .filter(|(chunk, _, _)| chunk.content.contains("needle"))
        .map(|(chunk, _, _)| chunk.id)
        .collect();
    let filtered = run_combined(&conn, query, r#""needle""#);
    assert_eq!(filtered.len(), baseline.len());
    assert_ne!(filtered[0].1, baseline[0].1);
    assert!(filtered.iter().map(|(id, _)| id).eq(&rare_ids));
}

#[test]
fn all_common_retains_two_rarest_distinct_terms() {
    let db = fixture(Connection::open_in_memory().unwrap(), 40);
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(40) UNION ALL SELECT i+1 FROM n WHERE i<49)
        INSERT INTO chunks(id, conversation_id, project_name, timestamp, content, message_count)
        SELECT CAST(i AS TEXT),'session','project','','common red',1 FROM n",
    )
    .unwrap();
    let conn = test_reader(db);
    run_combined(
        &conn,
        "common red fifth fifteenth third THIRD",
        r#""third" OR "fifth""#,
    );
}

#[test]
fn equivalent_common_stems_cannot_take_both_slots() {
    let c = fixture(Connection::open_in_memory().unwrap(), 40);
    c.execute("UPDATE chunks SET content='common'", []).unwrap();
    c.execute(
        "UPDATE chunks SET content='common running Übung' WHERE CAST(id AS INTEGER)<3",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE chunks SET content=content || ' medium' WHERE CAST(id AS INTEGER)<6",
        [],
    )
    .unwrap();
    let reader = test_reader(c);
    for query in ["running runs medium common", "Übung übung medium common"] {
        run(&reader, query, &queries::fts5_match_expr(query).unwrap());
    }
}

#[test]
fn tied_runner_up_preserves_positive_terms_and_baseline_order() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    conn.execute(
        "UPDATE chunks SET content=content || ' extra' WHERE id IN ('12','15','38')",
        [],
    )
    .unwrap();
    // third appears three times. fifth and extra appear four times each.
    let reader = test_reader(conn);
    let query = "fifth -- third extra common FIFTH";
    let positive = r#""fifth" OR "third" OR "extra" OR "common" OR "FIFTH""#;
    assert_eq!(chosen(&reader, query), positive);
    let full = reader.fts5_search(query, 40, None).unwrap();
    let ranked = reader.recall_fts_window(query, 40, None, None).unwrap();
    assert_eq!(ranked.len(), 40);
    assert!(ranked
        .iter()
        .map(|r| &r.0.id)
        .eq(full.iter().map(|r| &r.0.id)));
}

#[test]
fn small_store_executes_original_expression_byte_for_byte() {
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 41));
    let query = "ComMon! x red fox needle ComMon!";
    run(&conn, query, &queries::fts5_match_expr(query).unwrap());
    FLOOR.set(Some(40));
    run_combined(&conn, query, r#""needle""#);
}

#[test]
fn environment_switch_executes_original_above_floor() {
    // A child process exercises the real switch without changing sibling tests.
    if std::env::var_os("CSR_KEYWORD_ALL_TERMS").as_deref() != Some("1".as_ref()) {
        let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
        run_combined(&conn, "ComMon! x red fox needle ComMon!", r#""needle""#);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::chunk_keyword::tests::environment_switch_executes_original_above_floor",
                "--test-threads=1",
            ])
            .env("CSR_KEYWORD_ALL_TERMS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
        return;
    }
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    let query = "ComMon! x red fox needle ComMon!";
    run(&conn, query, &queries::fts5_match_expr(query).unwrap());
}

#[test]
fn counts_multi_token_term_as_exact_stemmed_phrase() {
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    let hits = run_combined(&conn, "common red fox red-foxes", r#""red-foxes""#);
    assert_eq!(hits.len(), 2);
}

// Exercise the hook, plan importer and spawned recall worker at the production floor.
fn add_large_corpus(conn: &Connection, documents: &[&str]) {
    conn.execute(
        "WITH RECURSIVE seq(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM seq WHERE n+1 < ?1)
         INSERT INTO chunks(id, conversation_id, project_name, timestamp, content, message_count)
         SELECT 'pad-'||n, 'padding-session', 'other', '', json_extract(?2, '$['||(n % ?3)||']'), 1
         FROM seq",
        rusqlite::params![
            LARGE_CORPUS as i64,
            serde_json::to_string(documents).unwrap(),
            documents.len() as i64
        ],
    )
    .unwrap();
}

#[test]
fn hook_prompt_keeps_both_sides_of_the_full_or() {
    use crate::hooks::{prompt_fallback::render_with, HookInput};
    use std::time::{Duration, Instant};
    let _guard = crate::daemon::dream_cadence::env_test_guard();
    let _gate = crate::injection::send_gate::Switch::off();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let c = fixture(Connection::open(&path).unwrap(), LARGE_CORPUS);
    add_large_corpus(&c, &["common discussion about ordinary revisions"]);
    c.execute("UPDATE chunks SET conversation_id='common-session', content='common discussion about ordinary revisions' WHERE project_name='project'", []).unwrap();
    c.execute("UPDATE chunks SET conversation_id='needle-session', content='needle discussion about special revisions' WHERE id='0'", []).unwrap();
    let model = crate::embeddings::static_model::tests::fixture(dir.path());
    let input = HookInput {
        prompt: Some("common needle".into()),
        ..Default::default()
    };
    let text = render_with(
        &path,
        &input,
        Instant::now() + Duration::from_secs(3),
        Some(&model),
    )
    .unwrap();
    assert!(
        text.contains("ordinary revisions") && text.contains("special revisions"),
        "{text}"
    );
}

#[test]
fn plan_correlation_sends_all_twelve_common_tokens_and_finds_eight() {
    use crate::import::plans::{correlate_project, PlanDoc};
    let mut c = fixture(Connection::open_in_memory().unwrap(), LARGE_CORPUS);
    let words: Vec<_> = (0..12).map(|i| format!("lexeme{i:02}")).collect();
    add_large_corpus(&c, &words.iter().map(String::as_str).collect::<Vec<_>>());
    for i in 0..40 {
        let content = match i {
            0 => words[..8].join(" "),
            1..=27 => words[(i - 1) % 8].clone(),
            _ => words[8 + (i - 28) % 4].clone(),
        };
        c.execute(
            "UPDATE chunks SET content=?1 WHERE id=?2",
            [content, i.to_string()],
        )
        .unwrap();
    }
    trace(&mut c);
    let store = test_reader(c);
    EXECUTED.with_borrow_mut(Vec::clear);
    let plan = PlanDoc {
        slug: "fixture".into(),
        mtime: "2026-12-07T12:00:00Z".into(),
        path: "fixture.md".into(),
        content: words.join(" "),
    };
    assert_eq!(
        correlate_project(&plan, &store),
        Some(("project".into(), Some("session".into())))
    );
    EXECUTED.with_borrow(|seen| {
        assert!(seen
            .iter()
            .any(|sql| sql.contains("ORDER BY fts.rank")
                && sql.contains(&queries::fts5_or_expr(&words))))
    });
}

fn chosen(store: &Storage, query: &str) -> String {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().unwrap();
    store
        .keyword_cache
        .select(&tx, query)
        .unwrap()
        .map(Selection::kept)
        .unwrap_or_else(|| queries::fts5_match_expr(query).unwrap())
}

#[test]
fn cache_refreshes_after_content_change_with_same_chunk_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let conn = fixture(Connection::open(&path).unwrap(), 40);
    let store = Storage::open(&path).unwrap();
    let open = || store.open_keyword_lane().unwrap().unwrap();
    assert_eq!(chosen(&open(), "third common needle"), r#""needle""#);
    conn.execute(
        "UPDATE chunks SET content='common' WHERE id IN ('0','1')",
        [],
    )
    .unwrap();
    assert_eq!(chosen(&open(), "third common"), r#""third""#);
}

#[test]
fn counts_follow_local_chunk_edits_and_commits_after_a_lane_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    fixture(Connection::open(&path).unwrap(), 40);
    let store = Storage::open(&path).unwrap();
    let open = || store.open_keyword_lane().unwrap().unwrap();
    let stale = open();
    assert_eq!(chosen(&stale, "third common needle"), r#""needle""#);
    store
        .with_connection(|c| {
            c.execute(
                "UPDATE chunks SET content='common' WHERE id IN ('0','1')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    // This must go first while G1's counts are still cached.
    assert_eq!(chosen(&stale, "third common"), r#""third""#);
    assert_eq!(chosen(&open(), "third common"), r#""third""#);
}

#[test]
fn inline_recall_sees_the_owners_uncommitted_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    fixture(Connection::open(&path).unwrap(), 40);
    let owner = Storage::open(&path).unwrap();
    owner
        .with_connection(|c| {
            c.execute_batch("BEGIN; UPDATE chunks SET content='uncommitted' WHERE id='39';")?;
            Ok(())
        })
        .unwrap();
    let rows = owner
        .recall_fts_window("uncommitted absent", 5, None, None)
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0.id, "39");
    owner
        .with_connection(|c| Ok(c.execute_batch("ROLLBACK")?))
        .unwrap();
}

#[test]
fn lagging_snapshot_cannot_rewind_shared_counts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    fixture(Connection::open(&path).unwrap(), 40);
    let store = Storage::open(&path).unwrap();
    let old = store.open_keyword_lane().unwrap().unwrap();
    let mut c = old.conn.lock().unwrap();
    let tx = c.transaction().unwrap();
    let old_generation = old.keyword_cache.generation(&tx).unwrap().unwrap();
    store
        .with_connection(|c| {
            c.execute(
                "UPDATE chunks SET content='common' WHERE id IN ('0','1')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let new = store.open_keyword_lane().unwrap().unwrap();
    assert_eq!(chosen(&new, "third common"), r#""third""#);
    let current = new.keyword_cache.counts.lock().unwrap().generation;
    assert!(Some(old_generation) < current);
    assert_eq!(
        old.keyword_cache.generation(&tx).unwrap(),
        Some(old_generation)
    );
    old.keyword_cache.select(&tx, "needle fifth").unwrap();
    assert_eq!(old.keyword_cache.counts.lock().unwrap().generation, current);
}

#[test]
fn zero_postings_do_not_displace_common_words() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    conn.execute("UPDATE chunks SET content='git diff main'", [])
        .unwrap();
    let reader = test_reader(conn);
    for query in ["git diff -- main", "git typo diff main", "__ git diff main"] {
        assert_eq!(run(&reader, query, r#""git" OR "diff" OR "main""#).len(), 2);
    }
    assert!(run(&reader, "-- typo", r#""--" OR "typo""#).is_empty());
}

#[test]
fn underfilled_project_and_date_windows_return_the_original_rows() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    conn.execute("UPDATE chunks SET timestamp='2026-12-01', project_name=CASE WHEN CAST(id AS INTEGER)%2=0 THEN 'alpha' ELSE 'beta' END", []).unwrap();
    conn.execute(
        "UPDATE chunks SET content=content || ' sparse' WHERE id IN ('0','1','2')",
        [],
    )
    .unwrap();
    // At 60 rows the three postings are exactly 5%.
    for i in 40..60 {
        conn.execute("INSERT INTO chunks(id, conversation_id, project_name, timestamp, content, message_count) VALUES (?1,'extra','alpha','2026-12-02','common red fox fifteenth',1)", [i.to_string()]).unwrap();
    }
    let store = test_reader(conn);
    let query = "sparse common red fox fifteenth";
    for limit in [0, 1, 3, 4, 10, 100] {
        for project in [None, Some("alpha")] {
            let window = Some(("2026-12-01", "2026-12-01"));
            let baseline = store
                .with_connection(|c| {
                    queries::fts5_search_matched(
                        c,
                        &queries::fts5_match_expr(query).unwrap(),
                        limit,
                        project,
                        window,
                    )
                })
                .unwrap();
            let rows = store
                .recall_fts_window(query, limit, project, window)
                .unwrap();
            assert_eq!(rows.len(), baseline.len());
            if limit > 3 {
                assert!(rows
                    .iter()
                    .map(|r| &r.0.id)
                    .eq(baseline.iter().map(|r| &r.0.id)));
            }
        }
        let projects = ["alpha", "beta"];
        let baseline = store
            .with_connection(|c| {
                queries::search_projects_matched(
                    c,
                    queries::fts5_match_expr(query),
                    limit,
                    &projects,
                )
            })
            .unwrap();
        let rows = store.recall_fts_projects(query, limit, &projects).unwrap();
        assert!(rows.iter().map(Vec::len).eq(baseline.iter().map(Vec::len)));
    }
}

#[tokio::test]
async fn keyword_only_recall_fills_the_requested_page() {
    use crate::{mcp::tools::reflect_keyword_only, search::SearchEngine};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let c = fixture(Connection::open(&path).unwrap(), LARGE_CORPUS);
    c.execute("UPDATE chunks SET conversation_id='session-'||id, timestamp='2026-12-01T00:00:00Z', content=content||' investigation number '||id", []).unwrap();
    add_large_corpus(&c, &["common red fox"]);
    let owner = Arc::new(Storage::open(&path).unwrap());
    let search = Arc::new(tokio::sync::RwLock::new(SearchEngine::new(8)));
    let text = reflect_keyword_only(
        &owner,
        &search,
        "needle common red fox",
        10,
        Some("project"),
    )
    .await
    .unwrap();
    assert!(text.contains("<count>10</count>"), "{text}");
    if !all_terms() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::chunk_keyword::tests::keyword_only_recall_fills_the_requested_page",
                "--test-threads=1",
            ])
            .env("CSR_KEYWORD_ALL_TERMS", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{output:?}"
        );
    }
}

#[test]
fn cold_common_statement_budget_and_probe_caps() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    let words: Vec<_> = (0..60).map(|i| format!("word{i}")).collect();
    conn.execute("UPDATE chunks SET content=?1", [words.join(" ")])
        .unwrap();
    let store = test_reader(conn);
    for width in [60, TERM_BUDGET] {
        EXECUTED.with_borrow_mut(Vec::clear);
        let hits = store
            .recall_fts_projects(&words[..width].join(" "), 10, &["project"])
            .unwrap();
        assert_eq!(hits[0].len(), 10);
        EXECUTED.with_borrow(|seen| {
            assert!(seen.len() <= MAX_KEYWORD_STATEMENTS, "{seen:?}");
            let full = queries::fts5_or_expr(&words[..width]);
            assert!(seen.iter().any(|sql| sql.contains(&full)));
            let probes: Vec<_> = seen
                .iter()
                .filter(|s| s.starts_with("SELECT count(*)"))
                .collect();
            assert_eq!(
                probes.len(),
                if width > TERM_BUDGET { 0 } else { width * 2 }
            );
            assert!(probes
                .iter()
                .all(|s| s.ends_with(" LIMIT 3)") || s.ends_with(" LIMIT 5)")));
        });
    }
}

#[test]
fn interrupt_during_count_reaches_recall_without_ranking() {
    let mut conn = fixture(Connection::open_in_memory().unwrap(), 40);
    thread_local! { static PROBE: Cell<bool> = const { Cell::new(false) }; }
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(_, sql) = event {
                if sql.starts_with("SELECT count(*)") {
                    PROBE.set(true);
                }
                if sql.contains("ORDER BY fts.rank") {
                    EXECUTED.with_borrow_mut(|v| v.push(sql.to_string()));
                }
            }
        }),
    )
    .unwrap();
    conn.progress_handler(1, Some(|| PROBE.replace(false)))
        .unwrap();
    let reader = test_reader(conn);
    EXECUTED.with_borrow_mut(Vec::clear);
    let result = crate::search::hybrid::keyword_chunk_hits(
        &reader,
        "common third",
        10,
        Some(vec!["project"]),
    );
    assert!(is_interrupt(
        &result.err().expect("interrupt must reach caller")
    ));
    EXECUTED.with_borrow(|s| assert!(s.is_empty(), "{s:?}"));
}

#[test]
fn cold_probe_does_not_block_warm_reader_or_owner() {
    use std::sync::mpsc;
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    fixture(Connection::open(&path).unwrap(), 40);
    let owner = Arc::new(Storage::open(&path).unwrap());
    let cold = owner.open_keyword_lane().unwrap().unwrap();
    let warm = owner.open_keyword_lane().unwrap().unwrap();
    assert_eq!(chosen(&warm, "common red fox needle"), r#""needle""#);
    let (started, start) = mpsc::channel();
    let (release, resume) = mpsc::channel();
    let (answer, done) = mpsc::channel();
    let slow = std::thread::spawn(move || {
        FLOOR.set(Some(40));
        thread_local! { static PAUSE: Cell<bool> = const { Cell::new(false) }; }
        let mut c = cold.conn.lock().unwrap();
        c.trace_v2(
            TraceEventCodes::SQLITE_TRACE_STMT,
            Some(|event: TraceEvent<'_>| {
                if let TraceEvent::Stmt(_, sql) = event {
                    if sql.starts_with("SELECT count(*)") {
                        PAUSE.set(true);
                    }
                }
            }),
        )
        .unwrap();
        let mut once = Some((started, resume));
        c.progress_handler(
            1,
            Some(move || {
                if PAUSE.replace(false) {
                    if let Some((started, resume)) = once.take() {
                        started.send(()).unwrap();
                        resume.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                }
                false
            }),
        )
        .unwrap();
        drop(c);
        chosen(&cold, "third fifth fifteenth common")
    });
    start.recv_timeout(Duration::from_secs(5)).unwrap();
    let fast = std::thread::spawn(move || {
        FLOOR.set(Some(40));
        owner
            .with_connection(|c| Ok(c.query_row("SELECT 1", [], |r| r.get::<_, i64>(0))?))
            .unwrap();
        let hits = warm
            .recall_fts_window("common red fox needle", 2, None, None)
            .unwrap();
        answer.send(hits.len()).unwrap();
    });
    let result = done.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    slow.join().unwrap();
    fast.join().unwrap();
    assert_eq!(result.unwrap(), 2);
}

#[test]
#[ignore = "Studio latency measurement on a generated 1,384,376-row corpus"]
fn synthetic_frequency_latency() {
    use std::time::Instant;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("synthetic.db");
    let mut conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE chunks(content TEXT);
         CREATE VIRTUAL TABLE chunks_fts USING fts5(content, content='chunks', tokenize='porter unicode61');
         CREATE TABLE retrieval_fixture(n INTEGER);
         WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<1384376)
         INSERT INTO chunks SELECT 'common always frequent ' ||
             CASE WHEN n%3=0 THEN 'third ' ELSE '' END ||
             CASE WHEN n%20=0 THEN 'boundary ' ELSE '' END ||
             CASE WHEN n <= 3 THEN 'lonely ' ELSE '' END ||
             'family' || (n%13) || ' topic' || (n%17) || ' bucket' || (n%2000) FROM seq;
         INSERT INTO chunks_fts(chunks_fts) VALUES ('rebuild');",
    )
    .unwrap();
    let cache = KeywordCache::default();
    let measure = |owner: &mut Connection, query: &str| {
        let start = Instant::now();
        let mut lane =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let lane_cache = cache.fork(owner, data_version(&lane).unwrap()).unwrap();
        let tx = lane.transaction().unwrap();
        let expr = lane_cache
            .select(&tx, query)
            .unwrap()
            .map(Selection::kept)
            .unwrap_or_else(|| queries::fts5_match_expr(query).unwrap());
        tx.commit().unwrap();
        (start.elapsed().as_micros(), expr)
    };
    // Cold DF cache, independent SQLite reader. Every term in the first
    // pass reaches the cutoff, including the last (exactly 5%, rounded down).
    let mut common: Vec<String> = ["common", "always", "frequent", "third"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    common.extend((0..13).map(|i| format!("family{i}")));
    common.extend((0..17).map(|i| format!("topic{i}")));
    let mut largest = 0;
    for width in (2..=32).rev() {
        let query = format!("{} boundary", common[..width - 1].join(" "));
        let mut lane =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let start = Instant::now();
        let tx = lane.transaction().unwrap();
        let mut counts = Counts::default();
        let expr = counts
            .select(&tx, &queries::fts5_query_words(&query), LARGE_CORPUS)
            .unwrap();
        assert_eq!(expr.map(Selection::kept).as_deref(), Some(r#""boundary""#));
        tx.commit().unwrap();
        let ms = start.elapsed().as_secs_f64() * 1000.;
        println!("cold first pass {width} terms: {ms:.2} ms");
        if ms <= 150. {
            largest = width;
            break;
        }
    }
    println!("Largest measured budget under 150ms: {largest}");
    // Measure cardinality on the generated postings at the normal top-60
    // window. The three edge cases are deliberately part of this workload.
    let mut over = 0;
    let mut unproved = 0;
    let mut short = 0;
    let mut workload: Vec<_> = (1..=200)
        .map(|i| format!("common always third bucket{i}"))
        .collect();
    workload.extend([
        common.join(" "),
        "common always third".into(),
        "common lonely".into(),
    ]);
    for query in &workload {
        let (_, selected) = measure(&mut conn, query);
        let full = queries::fts5_match_expr(query).unwrap();
        if selected == full {
            if queries::fts5_query_words(query).len() > TERM_BUDGET {
                over += 1;
            } else {
                unproved += 1;
            }
        } else {
            let n: i64 = conn.query_row("SELECT count(*) FROM (SELECT rowid FROM chunks_fts WHERE chunks_fts MATCH ?1 LIMIT 60)", [&selected], |r|r.get(0)).unwrap();
            if n < 60 {
                short += 1;
            }
        }
    }
    println!("Generated top-60 windows: total={} over_budget={over} unproved={unproved} underfilled={short}", workload.len());
    cache.counts.lock().unwrap().terms.clear();
    let (cold, expr) = measure(&mut conn, "common always frequent third bucket0");
    assert_eq!(expr, r#""bucket0""#);
    let (miss, expr) = measure(&mut conn, "common always third frequent boundary");
    assert_eq!(expr, r#""boundary""#);
    // Each call introduces a rare bucket. The first 17 also introduce common
    // terms at about 6% and 8% prevalence.
    let mut times: Vec<_> = (1..=200)
        .map(|i| {
            let (elapsed, expr) = measure(
                &mut conn,
                &format!(
                    "common always frequent third family{} topic{} bucket{i}",
                    i % 13,
                    i % 17
                ),
            );
            assert_eq!(expr, format!(r#""bucket{i}""#));
            elapsed
        })
        .collect();
    times.sort_unstable();
    println!(
        "DF selection us: cold={cold}, at-threshold miss={miss}, warm p50={}, p95={} (200 calls)",
        times[99], times[189]
    );

    let mut after_write = Vec::new();
    for i in 1..=40 {
        conn.execute("INSERT INTO retrieval_fixture VALUES (?1)", [i])
            .unwrap();
        after_write.push(
            measure(
                &mut conn,
                &format!(
                    "common always frequent third family{} topic{} bucket{i}",
                    i % 13,
                    i % 17
                ),
            )
            .0,
        );
    }
    after_write.sort_unstable();
    println!(
        "DF selection us after unrelated commit, p95={} (40 calls)",
        after_write[37]
    );
}
