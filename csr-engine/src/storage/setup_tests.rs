use super::*;

fn made() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csr-engine.db");
    drop(open(&db).unwrap());
    (dir, db)
}

fn has(conn: &Connection, name: &str) -> bool {
    let find = "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = ?1)";
    conn.query_row(find, [name], |row| row.get(0)).unwrap()
}

#[test]
fn a_current_store_does_not_touch_the_lock_file_and_can_be_written_to() {
    let (dir, db) = made();
    let lock = dir.path().join(LOCK_FILE);
    assert!(lock.exists());
    std::fs::remove_file(&lock).unwrap();
    let conn = open(&db).unwrap();
    assert!(!lock.exists());
    conn.execute_batch("INSERT INTO meta(key, value) VALUES ('a', 'b')")
        .unwrap();
    for (pragma, expected) in [
        ("journal_mode", "wal"),
        ("synchronous", "1"),
        ("foreign_keys", "1"),
        ("recursive_triggers", "1"),
        ("query_only", "0"),
        ("busy_timeout", "5000"),
    ] {
        let ask = format!("SELECT CAST({pragma} AS TEXT) FROM pragma_{pragma}");
        let ask = ask.replace("CAST(busy_timeout", "CAST(timeout");
        let found: String = conn.query_row(&ask, [], |row| row.get(0)).unwrap();
        assert_eq!(found, expected, "{pragma}");
    }
}

/// What a migration passes over in silence is still seen as something to be done.
#[test]
fn a_missing_optional_index_and_a_compaction_to_do_are_not_current() {
    let (_dir, db) = made();
    let conn = Connection::open(&db).unwrap();
    for index in [
        "idx_code_edges_file",
        "idx_code_nodes_repo_root",
        "idx_code_evolution_repo_root",
        "idx_code_graph_file_state_ast_status",
        "idx_code_graph_file_state_pending",
        "idx_code_evolution_project",
    ] {
        conn.execute_batch(&format!("DROP INDEX {index}")).unwrap();
        assert!(has(&open(&db).unwrap(), index), "{index}");
    }
    let state = "SELECT value FROM meta WHERE key = 'chunks_fts_external_content_v1'";
    conn.execute_batch(
        "UPDATE meta SET value = 'pending_vacuum' WHERE key = 'chunks_fts_external_content_v1'",
    )
    .unwrap();
    let opened = open(&db).unwrap();
    let state: String = opened.query_row(state, [], |row| row.get(0)).unwrap();
    assert_eq!(state, "complete");
}

/// The error is SQLite's own kind, which hooks and the watcher already know, and it comes in time.
#[test]
fn a_setup_that_another_program_holds_is_a_busy_store() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csr-engine.db");
    let held = lock(dir.path(), Instant::now(), LONG).unwrap();
    let began = Instant::now();
    let error = open_within(&db, Duration::from_millis(300)).unwrap_err();
    assert!(is_busy(&error), "{error:#}");
    assert!(began.elapsed() >= Duration::from_millis(300));
    assert!(began.elapsed() < Duration::from_secs(4));
    drop(held);
    open_within(&db, Duration::from_secs(5)).unwrap();
}

/// A reader is in the way of the switch to WAL, and SQLite does not wait for it.
#[test]
fn the_switch_to_wal_waits_for_a_reader() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("csr-engine.db");
    let reader = Connection::open(&db).unwrap();
    reader
        .execute_batch("CREATE TABLE older(x); BEGIN; SELECT * FROM older")
        .unwrap();
    let ends = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(reader);
    });
    open_within(&db, Duration::from_secs(20)).unwrap();
    ends.join().unwrap();
}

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

fn defensive_store_and_backup(upgrade: bool) {
    use rusqlite::config::DbConfig;

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let backup = dir.path().join("backup.db");
    if upgrade {
        older(&db);
    }
    let storage = crate::storage::Storage::open(&db).unwrap();
    storage
        .with_connection(|conn| {
            conn.execute("INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count) VALUES ('defensive', 'c', 'p', 'x', 'defensive probe', 1)", [])?;
            Ok(())
        })
        .unwrap();
    assert!(storage.integrity_check_cached(168, true).unwrap());
    drop(storage);

    let open_plain = |path: &Path| {
        let conn = Connection::open(path).unwrap();
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
            .unwrap();
        let schema_count: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .unwrap();
        assert!(schema_count > 0);
        let chunks: i64 = conn
            .query_row("SELECT count(*) FROM chunks", [], |r| r.get(0))
            .unwrap();
        assert_eq!(chunks, if upgrade { 3 } else { 1 });
        let matches: i64 = conn
            .query_row(
                "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'defensive'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(matches, 1);
        conn
    };
    let conn = open_plain(&db);
    let generation: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key='integrity_fts_totals_generation'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(generation, if upgrade { "2" } else { "1" });
    conn.execute("VACUUM INTO ?1", [backup.to_str().unwrap()])
        .unwrap();
    drop(open_plain(&backup));
    drop(conn);
    // The optional destination keeps the verified synthetic backup for the
    // same checks using the system SQLite clients outside this test runner.
    if let Some(destination) = std::env::var_os("CSR_DEFENSIVE_TEST_BACKUPS") {
        let name = if upgrade { "upgraded.db" } else { "fresh.db" };
        std::fs::copy(&backup, Path::new(&destination).join(name)).unwrap();
    }
}

#[test]
fn defensive_clients_can_read_and_back_up_a_fresh_store() {
    defensive_store_and_backup(false);
}

#[test]
fn defensive_clients_can_read_and_back_up_an_upgraded_store() {
    defensive_store_and_backup(true);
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

#[test]
fn setup_removes_the_unreleased_shadow_table_trigger() {
    let (_dir, db) = made();
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER csr_fts_totals_rebuilt AFTER INSERT ON chunks_fts_config
         BEGIN SELECT 1; END;",
    )
    .unwrap();
    drop(conn);
    let conn = open(&db).unwrap();
    assert!(!has(&conn, "csr_fts_totals_rebuilt"));
    drop(conn);
    let plain = Connection::open(&db).unwrap();
    plain
        .set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .unwrap();
    assert!(has(&plain, "chunks_fts"));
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

/// What 10.1.5 left behind when it ended in the middle: it could not be opened again, or it opened
/// and the events were missing.
#[test]
fn a_store_that_an_earlier_version_left_half_done_is_repaired() {
    for steps in [0, 1, 2, 3] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        older(&db);
        let conn = Connection::open(&db).unwrap();
        if steps == 0 {
            conn.execute_batch("CREATE INDEX idx_intent_events_project_ts ON intent_events(ts)")
                .unwrap();
        }
        conn.execute_batch("ALTER TABLE intent_events RENAME TO intent_events_v1_old")
            .unwrap();
        if steps > 1 {
            // The new table is there; since then an event was written, with a number of the old ones.
            conn.execute_batch(
                "CREATE TABLE intent_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
                    project TEXT NOT NULL, turn INTEGER NOT NULL, kind TEXT NOT NULL,
                    quote TEXT NOT NULL, transcript_path TEXT NOT NULL, byte_start INTEGER NOT NULL,
                    byte_end INTEGER NOT NULL, prior_claim TEXT NOT NULL DEFAULT '', symbol TEXT,
                    file TEXT, classifier_hash TEXT NOT NULL, ts TEXT NOT NULL,
                    created_at TEXT NOT NULL DEFAULT (datetime('now')),
                    UNIQUE(session_id, transcript_path, turn, kind, byte_start))",
            )
            .unwrap();
        }
        if steps == 2 {
            conn.execute_batch(
                "INSERT INTO intent_events (session_id, project, turn, kind, quote, transcript_path,
                     byte_start, byte_end, classifier_hash, ts)
                 VALUES ('s', 'p', 9, 'redirect', 'new', 't', 5, 6, 'h', 'x')",
            )
            .unwrap();
        }
        if steps == 3 {
            conn.execute_batch("INSERT INTO intent_events SELECT * FROM intent_events_v1_old")
                .unwrap();
        }
        drop(conn);
        let conn = open(&db).unwrap();
        let events = ["events 2-2", "events 3-3"][usize::from(steps == 2)];
        assert!(content(&conn).contains(events), "{}", content(&conn));
        assert!(!has(&conn, "intent_events_v1_old"));
    }
}

#[test]
fn a_write_that_is_refused_outside_the_look_is_passed_over_as_before() {
    let refused = || {
        let code = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_READONLY);
        Err(rusqlite::Error::SqliteFailure(code, None))
    };
    assert!(optional(refused()).is_ok());
    LOOKING.set(true);
    let looked = optional(refused());
    LOOKING.set(false);
    assert!(looked.is_err());
}
