use super::*;

/// A 10.1.5 store turned back to what several upgrades start from: events with the older identity,
/// reflections without a keyword index, a keyword index with the text inside it.
fn older(db: &Path) {
    let conn = Connection::open(db).unwrap();
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))
        .unwrap();
    conn.execute_batch(include_str!("../../tests/fixtures/store-10.1.5.sql"))
        .unwrap();
    conn.execute_batch(
        "BEGIN; DROP TABLE intent_events;
         CREATE TABLE intent_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, project TEXT NOT NULL,
            turn INTEGER NOT NULL, kind TEXT NOT NULL, quote TEXT NOT NULL,
            transcript_path TEXT NOT NULL, byte_start INTEGER NOT NULL, byte_end INTEGER NOT NULL,
            prior_claim TEXT NOT NULL DEFAULT '', symbol TEXT, file TEXT,
            classifier_hash TEXT NOT NULL, ts TEXT NOT NULL,
            created_at TEXT NOT NULL DEFAULT (datetime('now')),
            UNIQUE(session_id, turn, kind, byte_start));
         INSERT INTO intent_events (session_id, project, turn, kind, quote, transcript_path,
            byte_start, byte_end, classifier_hash, ts)
         VALUES ('s', 'p', 1, 'correction', 'one', 't', 0, 1, 'h', 'x'),
                ('s', 'p', 2, 'redirect', 'two', 't', 1, 2, 'h', 'x');
         DROP TRIGGER reflections_fts_ai; DROP TRIGGER reflections_fts_ad;
         DROP TRIGGER reflections_fts_au; DROP TABLE reflections_fts;
         DELETE FROM meta WHERE key IN ('reflections_fts_v1', 'chunks_fts_external_content_v1');
         INSERT INTO reflections (id, content, timestamp) VALUES ('a', 'alpha', 'x'), ('b', 'alpha', 'x');
         DROP TRIGGER chunks_fts_ai; DROP TRIGGER chunks_fts_ad; DROP TRIGGER chunks_fts_au;
         DROP TABLE chunks_fts; CREATE VIRTUAL TABLE chunks_fts USING fts5(content);
         INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
         VALUES ('c', 'c', 'p', 'x', 'alpha', 1), ('d', 'c', 'p', 'x', 'alpha', 1);
         INSERT INTO chunks_fts(rowid, content) SELECT rowid, content FROM chunks; COMMIT",
    )
    .unwrap();
}

#[test]
fn upgraded_1015_totals_and_service_indexes_match_fresh_search() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("old.db");
    let backup = dir.path().join("backup.db");
    let seed = |conn: &Connection| {
        for (id, content) in [
            ("a", "alpha beta gamma"),
            ("b", "alpha alpha"),
            ("c", "beta"),
            ("d", "delta epsilon"),
        ] {
            conn.execute("INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count) VALUES(?1,'fixture','p','x',?2,1)", rusqlite::params![id,content]).unwrap();
        }
    };
    let old = Connection::open(&db).unwrap();
    old.execute_batch(include_str!("../../tests/fixtures/store-10.1.5.sql"))
        .unwrap();
    seed(&old);
    old.execute("INSERT INTO chunks_fts(rowid,content) SELECT rowid,content FROM chunks WHERE id IN ('a','b')", []).unwrap();
    let check = |conn: &Connection| {
        conn.execute(
            "INSERT INTO chunks_fts(chunks_fts,rank) VALUES('integrity-check',1)",
            [],
        )
    };
    assert!(check(&old).is_err());
    drop(old);
    let storage = crate::storage::Storage::open(&db).unwrap();
    let fresh = crate::storage::Storage::open_memory().unwrap();
    fresh
        .with_connection(|conn| {
            seed(conn);
            Ok(())
        })
        .unwrap();
    let scores = |conn: &Connection| -> anyhow::Result<Vec<(String, f64)>> {
        let mut query = conn.prepare("SELECT c.id,bm25(chunks_fts) FROM chunks_fts JOIN chunks c ON c.rowid=chunks_fts.rowid WHERE chunks_fts MATCH 'alpha OR beta' ORDER BY 2,1")?;
        let rows = query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    };
    let expected = fresh.with_connection(scores).unwrap();
    assert_ne!(
        storage.with_connection(scores).unwrap(),
        expected,
        "upgrade must preserve the corrupt totals for the repair to exercise"
    );
    let now = chrono::Utc::now().timestamp();
    assert!(!storage.service_step(now, true).unwrap());
    assert!(storage.integrity_check_cached(168, true).unwrap());
    assert!(storage
        .get_meta("integrity_fts_totals_last_good")
        .unwrap()
        .is_some());
    let mut done = false;
    for step in 1..=12 {
        if storage.service_step(now + step * 60, true).unwrap() {
            done = true;
            break;
        }
    }
    assert!(done);
    storage
        .with_connection(|conn| {
            check(conn)?;
            assert_eq!(scores(conn)?, expected);
            assert_eq!(
                crate::storage::queries::get_meta(conn, "relink_delta_v1")?.as_deref(),
                Some("1")
            );
            Ok(())
        })
        .unwrap();
    drop(storage);
    let defensive = |path: &Path| {
        let conn = Connection::open(path).unwrap();
        conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
            .unwrap();
        assert_eq!(scores(&conn).unwrap(), expected);
        let shadows:i64 = conn.query_row("SELECT count(*) FROM sqlite_schema WHERE type IN ('trigger','index') AND (tbl_name GLOB 'chunks_fts_*' OR tbl_name GLOB 'reflections_fts_*')",[],|r|r.get(0)).unwrap();
        assert_eq!(shadows, 0);
        conn
    };
    defensive(&db)
        .execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
        .unwrap();
    drop(defensive(&backup));
}

/// The schema's names, and what `older` had put in, found where it belongs.
fn content(conn: &Connection) -> String {
    conn.query_row(
        "SELECT (SELECT group_concat(name) FROM (SELECT name FROM sqlite_schema ORDER BY name))
             || ' events ' || (SELECT count(*) || '-' || count(DISTINCT quote) FROM intent_events)
             || ' reflections ' || (SELECT count(*) FROM reflections_fts WHERE reflections_fts MATCH 'alpha')
             || ' chunks ' || (SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'alpha')
             || (SELECT group_concat(value) FROM meta WHERE key LIKE '%fts%')",
        [],
        |row| row.get(0),
    )
    .unwrap()
}

/// A program can end between any two commits of the setup. Here the commits fail from the n-th on,
/// for each n there is; the next opening then finishes the work, with everything there once.
#[test]
fn a_setup_that_ends_before_any_of_its_commits_is_finished_by_the_next_opening() {
    use std::sync::Arc;
    for from in [None, Some(older as fn(&Path))] {
        let dir = tempfile::tempdir().unwrap();
        let store = |name: &str| {
            let db = dir.path().join(name);
            if let Some(from) = from {
                from(&db);
            }
            db
        };
        let expected = content(&open(&store("whole.db")).unwrap());
        assert!(expected.contains(match from {
            None => "events 0-0 reflections 0 chunks 0",
            Some(_) => "events 2-2 reflections 2 chunks 2",
        }));
        let mut ended = 0;
        loop {
            let db = store(&format!("{ended}.db"));
            let mut conn = crate::private_files::open_db(&db).unwrap();
            let commits = Arc::new(AtomicUsize::new(0));
            let count = commits.clone();
            let ends = move || count.fetch_add(1, Ordering::SeqCst) >= ended;
            conn.commit_hook(Some(ends)).unwrap();
            let _ = set_up(&conn);
            leave_transaction(&conn);
            conn.commit_hook(None::<fn() -> bool>).unwrap();
            drop(conn);
            let opened = open(&db).unwrap_or_else(|e| panic!("ended before {ended}: {e:#}"));
            assert_eq!(content(&opened), expected, "ended before {ended}");
            if commits.load(Ordering::SeqCst) <= ended {
                break;
            }
            ended += 1;
        }
        assert!(ended > 10, "{ended} commits");
    }
}
