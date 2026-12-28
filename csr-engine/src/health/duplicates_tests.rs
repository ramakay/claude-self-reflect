use super::super::{health_tick, load_health, probe, run_health, Tick};
use super::*;
use crate::search::SearchEngine;
use std::sync::Arc;
use tokio::sync::{RwLock, Semaphore};

struct Silent;

#[async_trait::async_trait]
impl probe::ProbeBackend for Silent {
    async fn final_page(&self, _query: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
}

fn store(dir: &tempfile::TempDir, texts: &[&str]) -> Storage {
    let storage = Storage::open(&dir.path().join("csr-engine.db")).unwrap();
    for (n, text) in texts.iter().enumerate() {
        add(&storage, &format!("c{n}"), text);
    }
    storage
}

fn add(storage: &Storage, id: &str, text: &str) {
    let chunk = crate::import::ConversationChunk {
        id: id.into(),
        conversation_id: "v".into(),
        project_name: "p".into(),
        timestamp: "2026-12-25T00:00:00Z".into(),
        content: text.into(),
        message_count: 1,
        summary: None,
        author: crate::provenance::Speaker::User,
        seq: 0,
        is_sidechain: false,
    };
    storage.insert_chunk(&chunk, &[0.1; 4]).unwrap();
}

/// The daemon's health run at `now`, with no dream due.
async fn tick(storage: &Storage, now: DateTime<Utc>) -> Tick {
    let dreamt = crate::daemon::dream_cadence::META_LAST_RUN_AT;
    storage.set_meta(dreamt, &now.to_rfc3339()).unwrap();
    let search = Arc::new(RwLock::new(SearchEngine::new(8)));
    let (permit, going) = (Arc::new(Semaphore::new(1)), AtomicBool::new(false));
    health_tick(storage, &search, &Silent, &permit, &going, now, 0).await
}

fn counted(storage: &Storage) -> DuplicateReport {
    load_health(storage).unwrap().state.duplicates.unwrap()
}

fn block_on(test: impl std::future::Future<Output = ()>) {
    let _guard = crate::daemon::dream_cadence::env_test_guard();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(test);
}

#[test]
fn the_daemon_counts_once_a_week_and_the_figure_keeps_its_date() {
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let storage = store(&dir, &["same", "same", "other"]);
        let start = Utc::now();
        assert!(matches!(tick(&storage, start).await, Tick::Ran(_)));
        let first = counted(&storage);
        assert_eq!((first.total, first.distinct), (3, 2));
        assert_eq!(first.at, start.to_rfc3339());

        // A run that asked for the text of every chunk would count this one too.
        add(&storage, "more", "same");
        for hours in [6, 12, 7 * 24 - 1] {
            let now = start + Duration::hours(hours);
            assert!(matches!(tick(&storage, now).await, Tick::Ran(_)));
            assert_eq!(counted(&storage), first, "{hours} hours later");
            let runs = load_health(&storage).unwrap().runs;
            let run = runs.last().unwrap();
            assert_eq!((&run.at, run.duplicate_rate), (&now.to_rfc3339(), None));
        }
        let week = start + Duration::days(COUNTED_FOR_DAYS) + Duration::hours(6);
        assert!(matches!(tick(&storage, week).await, Tick::Ran(_)));
        let second = counted(&storage);
        assert_eq!((second.total, second.distinct), (4, 2));
        assert_eq!(second.at, week.to_rfc3339());
        let runs = load_health(&storage).unwrap().runs;
        assert_eq!(runs.last().unwrap().duplicate_rate, Some(0.5));
    });
}

#[test]
fn a_person_who_asks_gets_a_new_count() {
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let storage = store(&dir, &["same", "same"]);
        let search = Arc::new(RwLock::new(SearchEngine::new(8)));
        let going = AtomicBool::new(false);
        let now = Utc::now();
        for (minutes, total) in [(0, 2), (1, 3)] {
            if minutes > 0 {
                add(&storage, "more", "new");
            }
            let at = now + Duration::minutes(minutes);
            let run = run_health(&storage, &search, &Silent, false, at, &going).await;
            assert!(run.unwrap().is_some());
            assert_eq!(counted(&storage).total, total);
        }
    });
}

#[test]
fn a_count_that_fails_or_is_stopped_leaves_the_last_figure() {
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let storage = store(&dir, &["same", "same"]);
        let start = Utc::now();
        tick(&storage, start).await;
        let first = counted(&storage);
        let stop = AtomicBool::new(true);
        assert!(count(&storage, "x".into(), &stop).await.unwrap().is_none());
        // The next count is due and cannot read the table.
        let broken = "ALTER TABLE chunks RENAME COLUMN content TO words";
        let run = |conn: &Connection| Ok(conn.execute_batch(broken)?);
        storage.with_connection(run).unwrap();
        let going = AtomicBool::new(false);
        assert!(count(&storage, "x".into(), &going).await.is_err());
        tick(&storage, start + Duration::days(COUNTED_FOR_DAYS)).await;
        assert_eq!(counted(&storage), first);
    });
}

/// More chunks than one slice, on a file and in memory: the same figures as in one go.
#[test]
fn slices_give_the_count_of_all() {
    block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = store(&dir, &[]);
        let memory = Storage::open_memory().unwrap();
        for storage in [&file, &memory] {
            storage
                .with_connection(|conn| {
                    conn.execute(
                        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < ?1)
                         INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
                         SELECT 'c' || i, 'v', 'p', '2026-12-25T00:00:00Z', 'text ' || (i % 1500), 1 FROM n",
                        [SLICE * 2 + 10],
                    )?;
                    Ok(())
                })
                .unwrap();
            let going = AtomicBool::new(false);
            let report = count(storage, "at".into(), &going).await.unwrap().unwrap();
            let all = SLICE as u64 * 2 + 10;
            assert_eq!((report.total, report.distinct), (all, 1_500));
            assert_eq!(report.duplicate_rows, all - 1_500);
        }
    });
}
