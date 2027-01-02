use super::super::{health_tick, load_health, probe, Tick};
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
