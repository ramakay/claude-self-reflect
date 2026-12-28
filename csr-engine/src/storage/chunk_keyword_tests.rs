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
        cache_identity: super::super::next_cache_identity(),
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
        assert_eq!(ranked.len(), 1);
        assert!(ranked[0].contains(&format!("WHERE chunks_fts MATCH '{expected}'\n")));
    });
    hits.into_iter()
        .map(|(c, _, score)| (c.id, score))
        .collect()
}
#[test]
fn drops_common_word_and_keeps_bm25_order_at_five_percent() {
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    let baseline = run(&conn, "needle", r#""needle""#);
    assert_eq!(baseline.len(), 2);
    let original = queries::fts5_match_expr("common needle").unwrap();
    let ranked =
        queries::fts5_search_expr(&conn.conn.lock().unwrap(), &original, 40, None).unwrap();
    let rare_ids: Vec<_> = ranked
        .into_iter()
        .filter(|(chunk, _, _)| chunk.content.contains("needle"))
        .map(|(chunk, _, _)| chunk.id)
        .collect();
    let filtered = run(&conn, "common needle", r#""needle""#);
    assert!(filtered == baseline, "recall keyword selection");
    assert!(filtered.iter().map(|(id, _)| id).eq(&rare_ids));
}

#[test]
fn all_common_retains_two_rarest_distinct_terms() {
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    run(
        &conn,
        "common fifth fifteenth third THIRD",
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
    assert!(
        chosen(&reader, query) == positive,
        "recall keyword selection"
    );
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
    let query = "ComMon! x needle ComMon!";
    run(&conn, query, &queries::fts5_match_expr(query).unwrap());
    FLOOR.set(Some(40));
    run(&conn, query, r#""needle""#);
}

#[test]
fn environment_switch_executes_original_above_floor() {
    // A child process exercises the real switch without changing sibling tests.
    if std::env::var_os("CSR_KEYWORD_ALL_TERMS").as_deref() != Some("1".as_ref()) {
        let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
        run(&conn, "ComMon! x needle ComMon!", r#""needle""#);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::chunk_keyword::tests::environment_switch_executes_original_above_floor",
                "--test-threads=1",
            ])
            .env("CSR_KEYWORD_ALL_TERMS", "1")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    let query = "ComMon! x needle ComMon!";
    run(&conn, query, &queries::fts5_match_expr(query).unwrap());
}

#[test]
fn counts_multi_token_term_as_exact_stemmed_phrase() {
    let conn = test_reader(fixture(Connection::open_in_memory().unwrap(), 40));
    let hits = run(&conn, "common red-foxes", r#""red-foxes""#);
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
fn a_small_project_ranks_the_same_without_reading_every_match() {
    let c = fixture(Connection::open_in_memory().unwrap(), LARGE_CORPUS);
    add_large_corpus(
        &c,
        &["common red fox", "common fox and a needle", "nothing"],
    );
    let query = "\"needle\" OR \"common\" OR \"third\"";
    for (projects, few) in [
        (vec!["project"], true),
        (vec!["absent", "project"], true),
        (vec!["other", "project"], false),
    ] {
        let wanted = serde_json::to_string(&projects).unwrap();
        let rows = few_rows(&c, &wanted, &projects).unwrap();
        assert_eq!(rows.is_some(), few, "{projects:?}");
        for limit in [1, 25, 500] {
            let joined = rank_joined(&c, query, limit, &projects, &wanted).unwrap();
            assert!(!joined.last().unwrap().is_empty());
            assert_eq!(rank_projects(&c, query, limit, &projects).unwrap(), joined);
            if let Some(rows) = &rows {
                let direct = rank_few(&c, query, limit, projects.len(), rows).unwrap();
                assert_eq!(direct, joined);
            }
        }
    }
}

#[test]
fn small_aliases_beside_a_large_project_stay_out_of_the_join() {
    let c = fixture(Connection::open_in_memory().unwrap(), LARGE_CORPUS);
    add_large_corpus(
        &c,
        &["common red fox", "common fox and a needle", "nothing"],
    );
    let query = "\"needle\" OR \"common\" OR \"third\"";
    for projects in [
        vec!["project", "other", "absent"],
        vec!["other", "project", "other"],
    ] {
        let wanted = serde_json::to_string(&projects).unwrap();
        for limit in [1, 25, 500] {
            let joined = rank_joined(&c, query, limit, &projects, &wanted).unwrap();
            EXECUTED.with_borrow_mut(Vec::clear);
            assert_eq!(rank_projects(&c, query, limit, &projects).unwrap(), joined);
            EXECUTED.with_borrow(|seen| {
                let joins: Vec<_> = seen
                    .iter()
                    .filter(|sql| sql.contains("ORDER BY fts.rank"))
                    .collect();
                assert_eq!(joins.len(), 1);
                assert!(
                    joins[0].contains(r#"json_each('["other"]')"#),
                    "{}",
                    joins[0]
                );
            });
        }
    }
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
    assert!(text.contains("ordinary revisions") && text.contains("special revisions"));
}

#[test]
fn plan_correlation_ranks_all_twelve_tokens_without_count_probes() {
    use crate::import::plans::{correlate_project, PlanDoc};
    let mut c = fixture(Connection::open_in_memory().unwrap(), LARGE_CORPUS);
    let words: Vec<_> = (0..12).map(|i| format!("lexeme{i:02}")).collect();
    // Only the first two words are below the cutoff. Their five matching
    // chunks fill the cut's ranking window without a full-OR retry.
    add_large_corpus(
        &c,
        &words[2..].iter().map(String::as_str).collect::<Vec<_>>(),
    );
    for i in 0..40 {
        let content = match i {
            0 => words[..8].join(" "),
            1 => words[0].clone(),
            2..=4 => words[1].clone(),
            _ => words[2 + (i - 5) % 10].clone(),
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
    assert!(
        correlate_project(&plan, &store) == Some(("project".into(), Some("session".into()))),
        "recall keyword selection"
    );
    EXECUTED.with_borrow(|seen| {
        let full_match = format!("WHERE chunks_fts MATCH '{}'", queries::fts5_or_expr(&words));
        let ranked_with_all_tokens = seen
            .iter()
            .any(|sql| sql.contains("ORDER BY fts.rank") && sql.contains(&full_match));
        let count_probes = seen
            .iter()
            .filter(|sql| sql.starts_with("SELECT count(*) FROM (SELECT 1 FROM chunks_fts "))
            .count();
        assert_eq!(
            (ranked_with_all_tokens, count_probes),
            (true, 0),
            "expected full-OR ranking and zero posting-count probes"
        );
    });
}

fn chosen(store: &Storage, query: &str) -> String {
    let mut conn = store.conn.lock().unwrap();
    let tx = conn.transaction().unwrap();
    store
        .keyword_cache
        .select(&tx, query)
        .unwrap()
        .unwrap_or_else(|| queries::fts5_match_expr(query).unwrap())
}

#[test]
fn cache_refreshes_after_content_change_with_same_chunk_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let conn = fixture(Connection::open(&path).unwrap(), 40);
    let store = Storage::open(&path).unwrap();
    let open = || store.open_keyword_lane().unwrap().unwrap();
    assert!(
        chosen(&open(), "third common needle") == r#""needle""#,
        "recall keyword selection"
    );
    conn.execute(
        "UPDATE chunks SET content='common' WHERE id IN ('0','1')",
        [],
    )
    .unwrap();
    assert!(
        chosen(&open(), "third common") == r#""third""#,
        "recall keyword selection"
    );
}

#[test]
fn counts_follow_local_chunk_edits_and_commits_after_a_lane_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    fixture(Connection::open(&path).unwrap(), 40);
    let store = Storage::open(&path).unwrap();
    let open = || store.open_keyword_lane().unwrap().unwrap();
    let stale = open();
    assert!(
        chosen(&stale, "third common needle") == r#""needle""#,
        "recall keyword selection"
    );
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
    assert!(
        chosen(&stale, "third common") == r#""third""#,
        "recall keyword selection"
    );
    assert!(
        chosen(&open(), "third common") == r#""third""#,
        "recall keyword selection"
    );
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
    assert!(rows[0].0.id == "39", "recall keyword selection");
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
    assert!(
        chosen(&new, "third common") == r#""third""#,
        "recall keyword selection"
    );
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
        // The two projects are one search: three rows hold the rare word.
        let rows = store.recall_fts_projects(query, limit, &projects).unwrap();
        let deep = store
            .recall_fts_deep(query, limit, 200, Some(&projects))
            .unwrap();
        let count = |windows: &[Vec<Hit>]| windows.iter().map(Vec::len).sum::<usize>();
        if limit > 3 {
            assert!(rows.iter().map(Vec::len).eq(baseline.iter().map(Vec::len)));
            assert_eq!(count(&deep), 60);
        } else {
            assert!(count(&rows) >= limit.min(3));
            assert_eq!(count(&deep), 3);
        }
    }
}

#[test]
fn a_short_alias_does_not_start_the_read_of_every_common_word() {
    let c = fixture(Connection::open_in_memory().unwrap(), 40);
    c.execute(
        "UPDATE chunks SET project_name='alias' WHERE id IN ('0','39')",
        [],
    )
    .unwrap();
    let store = test_reader(c);
    let projects = ["alias", "project"];
    for (limit, passes) in [(2, 1), (3, 2)] {
        EXECUTED.with_borrow_mut(Vec::clear);
        let rows = store
            .recall_fts_projects("common needle", limit, &projects)
            .unwrap();
        assert_eq!(rows[0].len(), passes);
        EXECUTED.with_borrow(|seen| {
            let ranked = seen.iter().filter(|sql| sql.contains("bm25(chunks_fts)"));
            assert_eq!(ranked.count(), passes, "limit {limit}");
        });
    }
    // Each project holds one row of the rare word. A page that needs more rows
    // must learn that a wider read finds them.
    use crate::search::hybrid::{keyword_chunk_hits, keyword_chunk_hits_deep};
    let hits = keyword_chunk_hits(&store, "common needle", 2, Some(projects.to_vec())).unwrap();
    assert_eq!((hits.hits.len(), hits.window_full), (2, true));
    let (hits, _) = keyword_chunk_hits_deep(&store, "common needle", 2, 9, Some(&projects))
        .unwrap()
        .unwrap();
    assert_eq!((hits.hits.len(), hits.window_full), (2, true));
}

#[test]
fn copies_of_one_text_do_not_count_as_a_full_page() {
    let c = fixture(Connection::open_in_memory().unwrap(), 40);
    // Six copies of the rare text over two names, and 394 rows of the common word.
    c.execute_batch(
        "INSERT INTO chunks(id, conversation_id, project_name, timestamp, content, message_count)
         WITH RECURSIVE n(i) AS (SELECT 40 UNION ALL SELECT i+1 FROM n WHERE i < 399)
         SELECT i, 'session', 'project', '', '', 1 FROM n;
         UPDATE chunks SET content='common distant fox '||id;
         UPDATE chunks SET content='the needle is in the archive' WHERE CAST(id AS INT) < 6;
         UPDATE chunks SET project_name='alias' WHERE CAST(id AS INT) % 2 = 0;",
    )
    .unwrap();
    let store = test_reader(c);
    let projects = ["alias", "project"];
    let texts = |windows: Vec<Vec<Hit>>| {
        let rows = windows.into_iter().flatten().map(|(chunk, _, _)| chunk);
        rows.map(|c| c.content).collect::<HashSet<_>>().len()
    };
    // Four rows make a page of one, five a page of two.
    for (limit, others) in [(4, false), (5, true)] {
        let rows = store
            .recall_fts_projects("common needle", limit, &projects)
            .unwrap();
        assert_eq!(texts(rows) > 1, others, "limit {limit}");
        let deep = store
            .recall_fts_deep("common needle", limit, 9, Some(&projects))
            .unwrap();
        assert_eq!(texts(deep) > 1, others, "deep, limit {limit}");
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
    assert!(text.contains("<count>10</count>"));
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
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed")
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
            assert!(seen.len() <= MAX_KEYWORD_STATEMENTS);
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
    EXECUTED.with_borrow(|s| assert!(s.is_empty()));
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
    assert!(
        chosen(&warm, "common needle") == r#""needle""#,
        "recall keyword selection"
    );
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
            .recall_fts_window("common needle", 2, None, None)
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
        assert!(
            expr.as_deref() == Some(r#""boundary""#),
            "recall keyword selection"
        );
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
    assert!(expr == r#""bucket0""#, "recall keyword selection");
    let (miss, expr) = measure(&mut conn, "common boundary");
    assert!(expr == r#""boundary""#, "recall keyword selection");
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
            assert!(
                expr == format!(r#""bucket{i}""#),
                "recall keyword selection"
            );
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
