//! Runs [`Pass`] in slices. A large store has hundreds of thousands of rows to
//! move after an upgrade, and imports, index builds and dreams wait for the same
//! work permit, so the pass gives it back after each slice.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Semaphore;

use crate::import::codex_rollout::project_repair::Pass;
use crate::storage::Storage;

const SLICE: Duration = Duration::from_secs(20);

/// File stored Codex and agy sessions under their project. With Codex import
/// off, no rollout is read and only agy sessions are filed. A failed pass is
/// logged and tried again on the caller's next tick.
pub(super) async fn file_stored_sessions(
    storage: &Arc<Storage>,
    heavy_work: &Arc<Semaphore>,
    shutdown: &Arc<AtomicBool>,
) {
    let mut pass = Pass::default();
    let moved = loop {
        let Some(permit) =
            super::acquire_heavy_work_unless_shutdown(heavy_work.clone(), shutdown).await
        else {
            break pass.stats.rows_moved;
        };
        let (store, stop) = (storage.clone(), shutdown.clone());
        let slice = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let end = Instant::now() + SLICE;
            let codex = !super::codex_import_disabled();
            let result = pass.run(&store, codex, &mut || {
                stop.load(Ordering::SeqCst) || Instant::now() >= end
            });
            (pass, result)
        })
        .await;
        match slice {
            Ok((unfinished, Ok(false))) if !shutdown.load(Ordering::SeqCst) => pass = unfinished,
            Ok((stopped, Ok(false))) => break stopped.stats.rows_moved,
            Ok((done, Ok(true))) => {
                if done.stats.rows_moved > 0 {
                    tracing::info!(
                        conversations_moved = done.stats.conversations_moved,
                        rows_moved = done.stats.rows_moved,
                        unknown_folder = done.stats.unknown_folder,
                        "stored sessions filed under their project"
                    );
                }
                break done.stats.rows_moved;
            }
            Ok((failed, Err(error))) => {
                tracing::warn!(%error, "filing stored sessions failed");
                break failed.stats.rows_moved;
            }
            Err(error) => {
                tracing::warn!(%error, "filing stored sessions panicked");
                return;
            }
        }
    };
    // The message index holds project names too: it looks for this.
    if moved > 0 {
        let at = chrono::Utc::now().to_rfc3339();
        if let Err(error) = storage.set_meta(crate::parts::follow::SESSIONS_FILED_AT, &at) {
            tracing::warn!(%error, "the message index was not told of the new names");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_daemon_files_a_stored_session_and_gives_its_permit_back() {
        let storage = Arc::new(Storage::open_memory().unwrap());
        let chunk = crate::import::ConversationChunk {
            id: "a".into(),
            conversation_id: "agy:a".into(),
            project_name: "sub".into(),
            timestamp: "2026-08-06T12:00:00Z".into(),
            content: "a stored passage".into(),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq: 0,
            is_sidechain: false,
        };
        storage
            .insert_chunk_with_source(&chunk, &[0.0; 384], "agy_conversation")
            .unwrap();
        storage
            .set_meta("agent_workspace:agy:a", "/Users/n/projects/repo/sub")
            .unwrap();
        let permits = Arc::new(Semaphore::new(1));
        let running = Arc::new(AtomicBool::new(false));
        let written = || storage.get_meta("sessions_filed_at").unwrap();
        file_stored_sessions(&storage, &permits, &running).await;
        let filed = storage.get_chunks_by_ids(&["a".to_string()]).unwrap();
        assert_eq!(filed[0].project_name, "repo");
        assert_eq!(permits.available_permits(), 1);
        // The message index is told that names changed, and only then.
        let at = written().expect("the time of the move");
        file_stored_sessions(&storage, &permits, &running).await;
        assert_eq!(written(), Some(at), "a pass that moved nothing");
    }

    #[tokio::test]
    async fn a_store_with_nothing_to_file_is_not_marked() {
        let storage = Arc::new(Storage::open_memory().unwrap());
        let permits = Arc::new(Semaphore::new(1));
        let running = Arc::new(AtomicBool::new(false));
        file_stored_sessions(&storage, &permits, &running).await;
        assert_eq!(storage.get_meta("sessions_filed_at").unwrap(), None);
    }
}
