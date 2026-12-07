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
        for (limit, term) in [(3, " third"), (5, " fifth"), (15, " fifteenth")] {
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
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(|event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(stmt, _) = event {
                if stmt.sql().contains("ORDER BY fts.rank") {
                    if let Some(sql) = stmt.expanded_sql() {
                        EXECUTED.with_borrow_mut(|seen| seen.push(sql));
                    }
                }
            }
        }),
    )
    .unwrap();
    conn
}

fn run(conn: &Connection, query: &str, expected: &str) -> Vec<(String, f64)> {
    EXECUTED.with_borrow_mut(Vec::clear);
    let hits = fts5_search(conn, query, 50, None).unwrap();
    EXECUTED.with_borrow(|seen| {
        assert_eq!(seen.len(), 1);
        assert!(
            seen[0].contains(&format!("WHERE chunks_fts MATCH '{expected}'\n")),
            "{seen:?}"
        );
    });
    hits.into_iter()
        .map(|(c, _, score)| (c.id, score))
        .collect()
}

#[test]
fn drops_common_word_and_keeps_bm25_order_at_five_percent() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    let baseline = run(&conn, "needle", r#""needle""#);
    assert_eq!(baseline.len(), 2);
    let original = queries::fts5_match_expr("common needle").unwrap();
    let ranked = queries::fts5_search_expr(&conn, &original, 40, None).unwrap();
    let rare_ids: Vec<_> = ranked
        .into_iter()
        .filter(|(chunk, _, _)| chunk.content.contains("needle"))
        .map(|(chunk, _, _)| chunk.id)
        .collect();
    let filtered = run(&conn, "common needle", r#""needle""#);
    assert_eq!(filtered, baseline);
    assert!(filtered.iter().map(|(id, _)| id).eq(&rare_ids));
}

#[test]
fn all_common_retains_two_rarest_distinct_terms() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    run(
        &conn,
        "common fifth fifteenth third THIRD",
        r#""third" OR "fifth""#,
    );
}

#[test]
fn small_store_executes_original_expression_byte_for_byte() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 41);
    let query = "ComMon! x need_le ComMon!";
    run(&conn, query, &queries::fts5_match_expr(query).unwrap());
    FLOOR.set(Some(40));
    run(&conn, query, r#""need_le""#);
}

#[test]
fn environment_switch_executes_original_above_floor() {
    // A child process exercises the real switch without changing sibling tests.
    if std::env::var_os("CSR_KEYWORD_ALL_TERMS").as_deref() != Some("1".as_ref()) {
        let conn = fixture(Connection::open_in_memory().unwrap(), 40);
        run(&conn, "ComMon! x needle ComMon!", r#""needle""#);
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("CSR_KEYWORD_ALL_TERMS", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    let query = "ComMon! x needle ComMon!";
    run(&conn, query, &queries::fts5_match_expr(query).unwrap());
}

#[test]
fn counts_multi_token_term_as_exact_stemmed_phrase() {
    let conn = fixture(Connection::open_in_memory().unwrap(), 40);
    let hits = run(&conn, "common red-foxes", r#""red-foxes""#);
    assert_eq!(hits.len(), 2);
}

#[test]
fn cache_refreshes_after_content_change_with_same_chunk_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let conn = fixture(Connection::open(&path).unwrap(), 40);
    let storage = Storage::open(&path).unwrap();
    assert_eq!(
        storage.fts5_search("third needle", 40, None).unwrap().len(),
        2
    );
    conn.execute("UPDATE chunks SET content = 'third' WHERE id = '39'", [])
        .unwrap();
    conn.execute(
        "UPDATE chunks SET content = 'common' WHERE id IN ('0', '1', '2')",
        [],
    )
    .unwrap();
    let lane = storage.open_keyword_lane().unwrap().unwrap();
    let hits = lane
        .fts5_search_projects("third common", 40, &["project"])
        .unwrap();
    assert_eq!(hits[0].len(), 1);
    assert_eq!(hits[0][0].0.id, "39");
}

#[test]
fn counts_follow_local_chunk_edits_and_commits_after_a_lane_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    fixture(Connection::open(&path).unwrap(), 40);
    let store = Storage::open(&path).unwrap();
    assert_eq!(
        store.fts5_search("third needle", 40, None).unwrap().len(),
        2
    );
    let stale_lane = store.open_keyword_lane().unwrap().unwrap();
    store
        .with_connection(|conn| {
            conn.execute(
                "UPDATE chunks SET content = 'common' WHERE id IN ('0', '1')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    for reader in [&store, &stale_lane] {
        let hits = reader.fts5_search("third common", 40, None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.id, "2");
    }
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
             'family' || (n%13) || ' topic' || (n%17) || ' bucket' || (n%2000) FROM seq;
         INSERT INTO chunks_fts(chunks_fts) VALUES ('rebuild');",
    )
    .unwrap();
    let cache = KeywordCache::default();
    let measure = |owner: &mut Connection, query: &str| {
        let start = Instant::now();
        let mut lane =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let lane_cache = cache.read_lane(owner, &lane);
        let expr = lane_cache.match_expr(&mut lane, query).unwrap();
        (start.elapsed().as_micros(), expr)
    };
    let (cold, expr) = measure(&mut conn, "common always frequent third bucket0");
    assert_eq!(expr, r#""bucket0""#);
    let (miss, expr) = measure(&mut conn, "common boundary");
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
