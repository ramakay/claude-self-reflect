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
