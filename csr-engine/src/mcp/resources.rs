//! MCP Resource endpoints for system health and status information.

use std::sync::Arc;
use std::time::Instant;

use serde_json::json;
use tokio::sync::RwLock;

use crate::search::SearchEngine;
use crate::storage::Storage;

/// Build system health JSON from storage and search state.
pub async fn system_health(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    db_path: &str,
    index_dir: &str,
) -> String {
    let t0 = Instant::now();

    // Keep one operation over the snapshot, so maintenance cannot split it.
    let counts = (|| -> anyhow::Result<_> {
        let operation = storage.operation_lock()?;
        Ok((
            operation,
            storage.count_chunk_embeddings()?,
            storage.count_reflection_embeddings()?,
        ))
    })();
    let (_operation, chunks_indexed, reflections_indexed) = match counts {
        Ok(counts) => counts,
        Err(error) => {
            return json!({
                "chunks_indexed": null,
                "reflections_indexed": null,
                "cache_status": "unavailable",
                "error": error.to_string(),
                "db_path": db_path,
                "index_dir": index_dir,
                "binary_version": env!("CARGO_PKG_VERSION"),
            })
            .to_string()
        }
    };

    let idx = search.read().await;
    let cache_status = if idx.is_dirty() { "dirty" } else { "clean" };

    let health = json!({
        "chunks_indexed": chunks_indexed,
        "reflections_indexed": reflections_indexed,
        "cache_status": cache_status,
        "query_ms": t0.elapsed().as_secs_f64() * 1000.0,
        "db_path": db_path,
        "index_dir": index_dir,
        "binary_version": env!("CARGO_PKG_VERSION"),
    });

    serde_json::to_string_pretty(&health).unwrap_or_else(|_| health.to_string())
}
