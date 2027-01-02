//! The `vector_generation` block of `csr-engine status`: how chunk vectors are
//! served, the regeneration that keeps a generation's delta bounded, and what
//! the `index-v3` directory holds by purpose (`storage`).

use std::path::Path;

use serde::Serialize;

use crate::storage::Storage;

/// Chunk-vector serving: generation or hnsw_rs, and the regeneration that keeps
/// a generation's delta bounded. The regeneration fields come from the file the
/// daemon writes after every tick (`index-v3/regen-state.json`).
#[derive(Serialize, Debug, Default, PartialEq, Eq)]
pub struct VectorGenerationStatus {
    /// `generation`, `hnsw` (no watermark yet) or `off` (`CSR_NO_VECTOR_GEN=1`).
    pub mode: String,
    pub generation: Option<u64>,
    pub watermark_seq: Option<i64>,
    pub delta_rows: usize,
    pub pending_rows: usize,
    pub threshold: usize,
    pub last_regen_unix: i64,
    pub last_error: Option<String>,
    pub failures: u32,
    pub next_attempt_unix: i64,
    /// `index-v3` by purpose, one line each: total, the serving generation (or
    /// why none serves, and that chunk search is keyword-only meanwhile), the
    /// previous generation and when it goes, reflections, and dead files.
    /// Empty in the compact gather: the statusline prints none of it, and the
    /// lines read the directory and `manifest.json`.
    pub storage: Vec<String>,
}

impl VectorGenerationStatus {
    /// `with_storage` false skips the `storage` lines (the compact gather).
    pub fn read(storage: &Storage, index_dir: &Path, with_storage: bool) -> Self {
        let mut out = Self {
            mode: if crate::index_gen::regen::vector_gen_enabled() {
                "hnsw".into()
            } else {
                "off".into()
            },
            storage: if with_storage {
                crate::index_gen::retire::storage_lines(index_dir)
            } else {
                Vec::new()
            },
            ..Default::default()
        };
        if let Ok(Some(manifest)) = crate::index_gen::read_watermark(storage) {
            if out.mode != "off" {
                out.mode = "generation".into();
            }
            out.generation = Some(manifest.generation);
            out.watermark_seq = Some(manifest.seq);
        }
        if let Some(state) = crate::index_gen::regen::read_state(index_dir) {
            out.delta_rows = state.delta_rows;
            out.pending_rows = state.pending_rows;
            out.threshold = state.threshold;
            out.last_regen_unix = state.last_regen_unix;
            out.last_error = state.last_error;
            out.failures = state.failures;
            out.next_attempt_unix = state.next_attempt_unix;
        }
        out
    }
}
