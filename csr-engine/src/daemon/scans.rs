//! What the daemon works out about the whole store on a timer, for figures that `status` shows.
//!
//! Both read through a connection of their own, so that imports and hooks never wait for them. The
//! count of Self-Reflect's own text is a kept one (`storage/csr_text.rs`): only rows that changed
//! are read.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use anyhow::Result;

use crate::storage::Storage;

/// `work(store, reader)`, with a reader of its own when the store is a file.
fn apart<T>(storage: &Storage, work: impl FnOnce(&Storage, &Storage) -> Result<T>) -> Result<T> {
    let own = storage.open_read_lane()?;
    work(storage, own.as_ref().unwrap_or(storage))
}

/// The next conversations to extract, once those are set aside that never are.
pub(super) fn to_extract(storage: &Storage) -> Result<Vec<(String, String)>> {
    apart(storage, |store, reader| {
        let ask = format!("SELECT EXISTS (SELECT 1 {OTHERS_WAIT})");
        if reader.with_connection(|conn| Ok(conn.query_row(&ask, [], |r| r.get(0))?))? {
            let count = store.with_connection(|conn| Ok(conn.execute(&set_aside(), [])?))?;
            tracing::info!(count, "not Claude Code transcripts: not extracted");
        }
        reader.get_unenriched_conversations("extracted_v3", 5)
    })
}

/// The Codex and agy conversations in the extraction queue. The extraction reads Claude Code's
/// transcripts. It found no message in these and left them waiting, so the five newest were read
/// again every 30 seconds and the Claude conversations behind them never had their turn.
const OTHERS_WAIT: &str = "FROM import_state i
     LEFT JOIN enrichment_state e
         ON e.conversation_id = i.conversation_id AND e.enrichment_type = 'extracted_v3'
     WHERE (e.status IS NULL OR e.status IN ('failed', 'pending'))
       AND (i.conversation_id LIKE 'codex:%' OR i.conversation_id LIKE 'agy:%')
       AND EXISTS (SELECT 1 FROM chunks c WHERE c.conversation_id = i.conversation_id)";

/// Mark all of them at once. No transcript is opened and no chunk is read.
fn set_aside() -> String {
    format!(
        "INSERT INTO enrichment_state
             (conversation_id, enrichment_type, status, error_message, updated_at)
         SELECT DISTINCT i.conversation_id, 'extracted_v3', 'unavailable',
             'not a Claude Code transcript', datetime('now') {OTHERS_WAIT}
         ON CONFLICT(conversation_id, enrichment_type) DO UPDATE SET
             status = excluded.status, error_message = excluded.error_message,
             updated_at = excluded.updated_at"
    )
}

pub(super) fn provenance(storage: &Storage) {
    match provenance_with(storage, crate::status::refresh_provenance_cache) {
        Ok(true) => tracing::debug!("provenance coverage cache refreshed"),
        Ok(false) => {}
        Err(e) => tracing::warn!("provenance cache refresh failed: {e}"),
    }
}

fn provenance_with(
    storage: &Storage,
    measure: impl FnOnce(&Storage, &Storage) -> Result<()>,
) -> Result<bool> {
    if !crate::status::provenance::provenance_refresh_due(storage)? {
        return Ok(false);
    }
    apart(storage, measure)?;
    Ok(true)
}

pub(super) fn integrity(storage: &Storage) -> Result<bool> {
    storage.integrity_check_cached(168, true)
}

/// Share the permit with import-index installation. Ordinary imports may
/// continue during the read phase of the repair.
async fn integrity_with_permit(
    storage: Arc<Storage>,
    heavy: Arc<tokio::sync::Semaphore>,
    shutdown: &AtomicBool,
) -> Result<Option<bool>> {
    let Some(permit) = super::acquire_heavy_work_unless_shutdown(heavy, shutdown).await else {
        return Ok(None);
    };
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        integrity(&storage).map(Some)
    })
    .await?
}

pub(super) fn spawn_maintenance(
    storage: Arc<Storage>,
    heavy: Arc<tokio::sync::Semaphore>,
    shutdown: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            for _ in 0..360 {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(crate::runtime::loop_tick(10)).await;
            }
            match integrity_with_permit(storage.clone(), heavy.clone(), &shutdown).await {
                Ok(Some(ok)) => tracing::debug!(healthy = ok, "integrity verdict refreshed"),
                Ok(None) => return,
                Err(e) => tracing::warn!("integrity refresh failed: {e}"),
            }
            let s = storage.clone();
            let _ = tokio::task::spawn_blocking(move || match s.checkpoint_wal() {
                Ok(true) => tracing::debug!("WAL checkpoint+truncate succeeded"),
                Ok(false) => tracing::debug!("WAL checkpoint blocked by readers"),
                Err(e) => tracing::warn!("WAL checkpoint failed: {e}"),
            })
            .await;
        }
    })
}

pub(super) fn contamination(storage: &Storage, shutdown: &AtomicBool) {
    let go_on = || !shutdown.load(Ordering::SeqCst);
    match apart(storage, |store, reader| store.tally_csr_text(reader, go_on)) {
        Ok(Some(measurement)) => tracing::debug!(
            conversations = measurement.conversations,
            total_conversations = measurement.total_conversations,
            pct = measurement.pct,
            "contamination measurement refreshed"
        ),
        Ok(None) => {}
        Err(e) => tracing::warn!("contamination refresh failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer9_provenance_counts_only_when_due_and_retries_failure() {
        let store = Storage::open_memory().unwrap();
        let key = crate::status::PROVENANCE_CACHE_META_KEY;
        let calls = std::cell::Cell::new(0);
        let measure = |s: &Storage, r: &Storage| {
            calls.set(calls.get() + 1);
            crate::status::refresh_provenance_cache(s, r)
        };
        provenance_with(&store, measure).unwrap();
        provenance_with(&store, measure).unwrap();
        assert_eq!(calls.get(), 1, "fresh row on startup");
        let mut row: serde_json::Value =
            serde_json::from_str(&store.get_meta(key).unwrap().unwrap()).unwrap();
        row["measured_at"] =
            serde_json::json!((chrono::Utc::now() - chrono::Duration::hours(12)).to_rfc3339());
        store.set_meta(key, &row.to_string()).unwrap();
        assert!(provenance_with(&store, |_, _| anyhow::bail!("interrupted")).is_err());
        provenance_with(&store, measure).unwrap();
        assert_eq!(calls.get(), 2);
        for invalid in ["{broken".to_string(), {
            row["measured_at"] =
                serde_json::json!((chrono::Utc::now() + chrono::Duration::hours(1)).to_rfc3339());
            row.to_string()
        }] {
            store.set_meta(key, &invalid).unwrap();
            provenance_with(&store, measure).unwrap();
        }
        assert_eq!(calls.get(), 4);
    }
}
