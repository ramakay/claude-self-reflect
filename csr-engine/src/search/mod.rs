pub mod assertions_partition;
pub mod code_rank;
pub mod cross_encoder;
pub mod cross_project;
pub mod decay;
mod delta_scan;
pub mod echo;
pub mod episodes;
mod gen_exact;
pub mod hybrid;
pub mod identifiers;
mod mapped_files;
use mapped_files::{mapped_source, should_mmap_generation};
pub mod reinstatement;
pub mod rerank;
pub mod retire;
pub mod status_intent;
pub mod trained_rerank;
pub mod vector_ipc;

pub use retire::cleanup_stale_index_files;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use anyhow::{Context, Result};
use fs2::FileExt;
use hnsw_rs::api::AnnT;
use hnsw_rs::hnsw::Hnsw;
use hnsw_rs::hnswio::HnswIo;
use hnsw_rs::hnswio::ReloadOptions;
use hnsw_rs::prelude::DistCosine;
use hnsw_rs::prelude::Distance;
use serde::{Deserialize, Serialize};

/// A search result with score and ID.
#[derive(Debug, Clone)]
pub struct SearchResult {
    pub id: String,
    pub score: f32,
}

/// What [`SearchEngine::publish_to_disk`] published, for
/// [`SearchEngine::settle_publish`] to record on the same engine.
#[derive(Debug, Clone)]
#[must_use = "settle the publish, or the published sides stay dirty"]
pub struct Published {
    /// Which engine published (see `SearchEngine::generation`).
    generation: u64,
    chunk_changes: u64,
    reflection_changes: u64,
    stale_generation: bool,
    new_epoch: u64,
    /// The generation files the committed manifest names.
    basenames: (String, String),
}

/// HNSW-backed search engine for chunks and reflections.
///
/// Uses `hnsw_rs` with cosine distance. Scores are converted from
/// distance (1.0 - cosine_similarity) back to similarity (1.0 - distance).
pub struct SearchEngine {
    pub(crate) keepwarm: Option<crate::index_gen::keepwarm::Activity>,
    mapped_sources: Vec<crate::index_gen::keepwarm::Source>,
    allow_local_mutations: bool,
    chunk_index: Hnsw<'static, f32, DistCosine>,
    reflection_index: Hnsw<'static, f32, DistCosine>,
    chunk_id_map: Vec<String>,
    reflection_id_map: Vec<String>,
    chunk_positions: HashMap<String, usize>,
    chunk_hashes: Vec<blake3::Hash>,
    reflection_hashes: Vec<blake3::Hash>,
    reflection_positions: HashMap<String, usize>,
    /// Process-local identity, stable across mutations and distinct after index swaps.
    generation: u64,
    active_reflection_count: usize,
    /// Chunk index dirty since the last `dump_to_disk`. Split from a single
    /// `dirty` flag so a reflection-only mutation (e.g. `store_reflection`,
    /// the `stop` hook) dumps only `reflections.hnsw.*` and leaves the
    /// (usually far larger) `chunks.hnsw.*` files untouched — see
    /// `dump_to_disk`. `is_dirty()` still reports "either" for callers that
    /// only need a yes/no before bothering to call `dump_to_disk` at all.
    chunk_dirty: bool,
    /// Reflection index dirty since the last `dump_to_disk`. See `chunk_dirty`.
    reflection_dirty: bool,
    /// Count of chunk-side mutations (every time `chunk_dirty` is set). A
    /// dump published from a shared borrow ([`Self::publish_to_disk`]) records
    /// it, and [`Self::settle_publish`] clears `chunk_dirty` only if nothing
    /// changed in between, so a mutation that landed after the files were
    /// written is never marked as published.
    chunk_changes: u64,
    /// Reflection-side counterpart of `chunk_changes`.
    reflection_changes: u64,
    /// `chunk_changes`/`reflection_changes` as of the last settled publish
    /// (or load). Their difference from the live counters is how many
    /// mutations the on-disk generation is missing — the daemon's dump
    /// budget waits for enough of them before rewriting ~1.5 GB.
    settled_chunk_changes: u64,
    settled_reflection_changes: u64,
    /// Highest `embedding_changes.seq` whose effect this engine's chunk
    /// index is known to hold: loaded from the manifest, captured before a
    /// rebuild streams from SQLite, advanced by the daemon's index sync as
    /// it applies changes. The sync resumes after the lower of the two
    /// sides' cursors and skips a change its side already holds, instead of
    /// replaying the whole retained change log onto every loaded or
    /// swapped-in generation — that replay turned each updated id into a
    /// fresh tombstone on every daemon start and compaction swap (42k of
    /// them live), which kept the tombstone share over the compaction
    /// threshold forever. Per side, because a dump that rewrites one side
    /// carries the other forward at its older cursor.
    chunk_cursor: i64,
    /// Reflection-index counterpart of `chunk_cursor`.
    reflection_cursor: i64,
    /// Whether this engine's in-memory maps are currently known to
    /// correspond to the manifest that is (or, the instant this becomes
    /// true, was just made to be) on disk — i.e. an UNDIRTIED side's
    /// in-memory content can be trusted to describe real, already-written
    /// bytes on disk, not just this process's private state. Two things
    /// establish that: successfully loading a manifest (`load_from_disk`
    /// sets this `true` on construction), and successfully PUBLISHING one
    /// (`dump_to_disk` sets this `true` at the very end of its success
    /// path, after the manifest rename lands — never on an early `?`
    /// return, since a half-finished dump has established nothing). A
    /// freshly rebuilt engine (`SearchEngine::new`, populated from SQLite by
    /// the caller — `Engine::new`'s cache-miss/rebuild path is the real
    /// example) starts `false` and stays `false` until ITS first successful
    /// dump; before that point it is authoritative for both sides
    /// (including one that is legitimately empty) and must never carry
    /// anything forward — see `manifest_only_carries_forward_on_a_manifest_backed_engine`.
    /// After that first dump, it's exactly as trustworthy as a
    /// `load_from_disk` engine for future untouched-side carry-forward.
    ///
    /// `dump_to_disk` uses this to decide whether an UNDIRTIED side may
    /// carry its manifest fields forward from the pre-existing on-disk
    /// manifest (safe only when `manifest_backed`) or must describe that
    /// side from memory (required when not: carrying forward a stale
    /// on-disk count for a side with zero DB rows would publish a manifest
    /// permanently describing an empty side as non-empty, which
    /// `load_from_disk`'s negative-drift check would then always reject,
    /// forcing a full rebuild on every single startup). See `dump_to_disk`'s
    /// doc comment for the full reasoning.
    manifest_backed: bool,
    /// Compaction generation this engine last loaded (`load_from_disk`) or
    /// published (`dump_to_disk`) — mirrors `IndexManifest::epoch`.
    ///
    /// `manifest_backed` plus the per-side dirty flags stop a long-lived
    /// engine from republishing a side it never touched, but they say
    /// nothing about a side the engine DID genuinely touch (a real
    /// `insert_chunk`/`insert_reflection`, not just startup reconciliation)
    /// after loading — if a concurrent compaction (a different process's
    /// `rebuild_search_index`) replaced that exact side on disk with a
    /// smaller, tombstone-free generation in the meantime, dirty-flag logic
    /// alone still says "publish it, it's genuinely dirty", republishing
    /// this engine's larger, pre-compaction graph over the newer one.
    /// `epoch` closes that gap: `dump_to_disk` refuses to publish EITHER
    /// side from memory (dirty or not) when the on-disk manifest's epoch is
    /// newer than this value — see `dump_to_disk`'s stale-generation guard.
    epoch: u64,
    /// The `(chunk, reflection)` generation basenames of the manifest this
    /// engine last loaded or published with its own content. The daemon
    /// remaps from disk only when the manifest still names them.
    published_basenames: Option<(String, String)>,
    /// Whether the loaded vectors live in a memory map (see `is_mapped`).
    vectors_mapped: bool,
    /// Set on an MCP server's engine while the daemon is live: searches go
    /// to the daemon (falling back to keyword-only results), and
    /// this engine's own indexes stay empty and never dirty — see
    /// [`vector_ipc`].
    proxy: Option<std::sync::Arc<vector_ipc::VectorProxy>>,
    /// A proxied engine was handed chunks since its last
    /// [`Self::sync_pending_chunks`]: SQLite holds them, the daemon may not
    /// have applied them yet.
    chunks_unsynced: bool,
    /// The `HnswIo`s a loaded engine's indexes borrow from (their memory
    /// maps, when mapped). Declared after the indexes, so those drop first
    /// and the maps are released with the engine. They used to be leaked
    /// for the process lifetime, which kept every unlinked generation's
    /// ~1.2 GB on disk until the process exited and made a reload a leak.
    _mapped: Vec<MappedGeneration>,
    /// The maintenance generation a full rebuild read before it streamed the
    /// stored vectors ([`Self::mark_rebuilt_at`]). A rebuild that a maintenance
    /// pass overtook read rows the pass has since rewritten: its publish is
    /// refused ([`CrossedMaintenance`]) instead of restoring them (astra r2 #4).
    rebuilt_at_generation: Option<u64>,
    /// Set while chunk kNN is served from an activated USearch generation (the
    /// `vector_generation` watermark): the hnsw_rs chunk graph is then empty
    /// and unused, and the old `chunks.hnsw.*` files are never opened.
    chunk_gen: Option<GenServe>,
    /// No generation could be opened: chunk kNN is empty until one is built.
    chunks_awaiting_generation: bool,
}

/// An activated USearch generation plus an exact-scan delta for everything
/// that changed after the generation's watermark `seq`.
pub struct GenServe {
    pub gen: crate::index_gen::Generation,
    /// Ids of chunks upserted after the watermark; row `i` of `delta_vecs`.
    pub delta_ids: Vec<String>,
    /// Row-major `delta_ids.len() * DIMS` floats.
    pub delta_vecs: Vec<f32>,
    delta_norms: Vec<f64>,
    /// Ids upserted or deleted after the watermark: the generation's copy of
    /// each is stale and never served.
    pub shadow: HashSet<String>,
    delta_pos: HashMap<String, usize>,
    /// How many ids of `shadow` the generation holds.
    shadowed_in_gen: usize,
}

const GEN_DIMS: usize = crate::index_gen::DIMS;

/// Cap on one growth step of the generation overfetch.
const GEN_ESCALATION_FACTOR: usize = 8;

impl GenServe {
    fn new(
        gen: crate::index_gen::Generation,
        upserts: Vec<(String, Vec<f32>)>,
        deleted: HashSet<String>,
    ) -> Self {
        let mut serve = Self {
            gen,
            delta_ids: Vec::new(),
            delta_vecs: Vec::new(),
            delta_norms: Vec::new(),
            shadow: HashSet::new(),
            delta_pos: HashMap::new(),
            shadowed_in_gen: 0,
        };
        for id in &deleted {
            serve.shadow_id(id);
        }
        for (id, vector) in upserts {
            serve.shadow_id(&id);
            serve.put(id, &vector);
        }
        serve
    }

    fn in_gen(&self, id: &str) -> bool {
        self.gen.ids().row_of(id).is_some()
    }

    fn shadow_id(&mut self, id: &str) {
        if self.shadow.insert(id.to_string()) && self.in_gen(id) {
            self.shadowed_in_gen += 1;
        }
    }

    /// Write `vector` as the delta copy of `id` (replacing an earlier one).
    fn put(&mut self, id: String, vector: &[f32]) {
        if vector.len() != GEN_DIMS {
            return;
        }
        if let Some(&pos) = self.delta_pos.get(&id) {
            self.delta_vecs[pos * GEN_DIMS..(pos + 1) * GEN_DIMS].copy_from_slice(vector);
            self.delta_norms[pos] = delta_scan::norm_squared(vector);
            return;
        }
        self.delta_pos.insert(id.clone(), self.delta_ids.len());
        self.delta_ids.push(id);
        self.delta_vecs.extend_from_slice(vector);
        self.delta_norms.push(delta_scan::norm_squared(vector));
    }

    /// Drop the delta copy of `id`; `true` when there was one.
    fn take(&mut self, id: &str) -> bool {
        let Some(pos) = self.delta_pos.remove(id) else {
            return false;
        };
        let last = self.delta_ids.len() - 1;
        if pos != last {
            let (head, tail) = self.delta_vecs.split_at_mut(last * GEN_DIMS);
            head[pos * GEN_DIMS..(pos + 1) * GEN_DIMS].copy_from_slice(&tail[..GEN_DIMS]);
            self.delta_ids.swap(pos, last);
            self.delta_pos.insert(self.delta_ids[pos].clone(), pos);
        }
        self.delta_ids.pop();
        self.delta_norms.swap_remove(pos);
        self.delta_vecs.truncate(last * GEN_DIMS);
        true
    }

    fn has(&self, id: &str) -> bool {
        self.delta_pos.contains_key(id) || (self.in_gen(id) && !self.shadow.contains(id))
    }

    fn insert(&mut self, id: String, vector: &[f32]) {
        if vector.len() != GEN_DIMS || self.has(&id) {
            return;
        }
        self.shadow_id(&id);
        self.put(id, vector);
    }

    fn remove(&mut self, id: &str) {
        self.take(id);
        if self.in_gen(id) && !self.shadow.contains(id) {
            self.shadow_id(id);
        }
    }

    fn live_count(&self) -> usize {
        self.gen.len() - self.shadowed_in_gen + self.delta_ids.len()
    }

    /// Best `limit` live chunks by cosine: the generation (overfetched past
    /// the shadowed ids) merged with an exact scan of the delta.
    fn search(
        &self,
        query_vec: &[f32],
        limit: usize,
        min_score: f32,
        allowed: Option<&HashSet<String>>,
    ) -> Vec<SearchResult> {
        if limit == 0 || query_vec.len() != GEN_DIMS {
            return Vec::new();
        }
        let permitted = |id: &str| allowed.is_none_or(|ids| ids.contains(id));
        let total = self.gen.len();
        let mut results: Vec<SearchResult> = Vec::new();
        if let Some(found) = self.exact_allowed(query_vec, min_score, allowed) {
            results = found;
        } else if total > 0 {
            let base = if allowed.is_some() { limit * 5 } else { limit };
            let mut fetch = (base + self.shadowed_in_gen).clamp(1, total);
            loop {
                let hits = self.gen.search(query_vec, fetch);
                let returned = hits.len();
                let tail = hits.last().map(|hit| hit.1);
                let found: Vec<SearchResult> = hits
                    .into_iter()
                    .filter(|(id, score)| {
                        *score >= min_score && !self.shadow.contains(id) && permitted(id)
                    })
                    .map(|(id, score)| SearchResult { id, score })
                    .collect();
                // Hits are best first: once the weakest fetched score is below
                // the threshold, a deeper fetch adds nothing.
                if found.len() >= limit
                    || fetch >= total
                    || returned < fetch
                    || tail.is_none_or(|score| score < min_score)
                {
                    results = found;
                    break;
                }
                fetch = fetch.saturating_mul(GEN_ESCALATION_FACTOR).min(total);
            }
        }
        delta_scan::merge(self, query_vec, limit, min_score, allowed, results)
    }
}

/// Owns an `HnswIo` whose memory map a loaded `Hnsw` borrows. Never touched
/// after the load except to free it, after that `Hnsw` has been dropped.
struct MappedGeneration(NonNull<HnswIo>);

// SAFETY: the `HnswIo` is only dereferenced during the single-threaded load;
// afterwards this handle only frees it. Its mapping is read-only shared memory.
unsafe impl Send for MappedGeneration {}
// SAFETY: as above — no `&self` method dereferences the pointer.
unsafe impl Sync for MappedGeneration {}

impl Drop for MappedGeneration {
    fn drop(&mut self) {
        #[cfg(test)]
        LIVE_MAPPED_GENERATIONS.with(|live| live.set(live.get() - 1));
        // SAFETY: allocated by `Box::into_raw` in `PendingHnswIo::new` and
        // owned uniquely here; the borrowing `Hnsw` was dropped first.
        unsafe { drop(Box::from_raw(self.0.as_ptr())) }
    }
}

// `MappedGeneration`s created minus dropped on this test thread (each test
// runs on its own thread, so concurrent tests cannot disturb the count).
#[cfg(test)]
thread_local! {
    pub(crate) static HNSW_LOAD_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LIVE_MAPPED_GENERATIONS: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// A full rebuild tried to publish after a maintenance pass began: it read the
/// stored vectors before the pass rewrote them. Rebuild again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrossedMaintenance {
    pub rebuilt_at: u64,
    pub now: u64,
}

impl std::fmt::Display for CrossedMaintenance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "index rebuild read at maintenance generation {} but the index is now at {}: rebuild again",
            self.rebuilt_at, self.now
        )
    }
}

impl std::error::Error for CrossedMaintenance {}

/// True when `error` is (or wraps) a [`CrossedMaintenance`].
pub fn crossed_maintenance(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.downcast_ref::<CrossedMaintenance>().is_some())
}

// HNSW parameters
const MAX_NB_CONNECTION: usize = 16; // M
const EF_CONSTRUCTION: usize = 200;
const EF_SEARCH: usize = 100;
const MAX_LAYER: usize = 16;

// Below this many points, bypass HNSW and scan exactly. HNSW is approximate and
// has misbehaved on near-empty indexes (CI: 1-point search returned no neighbours);
// exact cosine over ≤256 384-dim vectors is well under a millisecond anyway.
const EXACT_SCAN_THRESHOLD: usize = 256;

/// Cap on how far `search_index` scales its overfetch request past `limit`
/// to survive tombstoned (blanked-orphan) slots. Bounds worst-case HNSW
/// query cost when the live share of the index is tiny.
const TOMBSTONE_OVERFETCH_CAP: usize = 20;

/// Multiplier `search_index` scales `fetch_limit` by each time it escalates
/// past tombstones, instead of jumping straight to the full index. Bounds
/// escalation to O(log) steps while keeping each step's HNSW query cheap.
const SEARCH_ESCALATION_FACTOR: usize = 4;

// Reviewer-found regression (WP-D low #4): a wall-clock ceiling alone does
// not guard the "no full-graph escalation on plain score exhaustion" fix —
// a 2,000-point full-graph scan is cheap enough that a stale, unguarded
// implementation can still pass a 200ms timing assertion. These
// `thread_local` counters let a test assert a structural signal instead:
// exactly how many times `index.search` was actually called, and the
// largest `fetch_limit` any of those calls requested. `thread_local` (not a
// shared global `static`) because cargo's default test harness runs each
// `#[test]` to completion on one thread before that thread picks up
// another — scoping per-thread means concurrent tests never see each
// other's counts, with no explicit synchronization needed.
#[cfg(test)]
thread_local! {
    static TEST_SEARCH_INDEX_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static TEST_SEARCH_INDEX_MAX_FETCH_LIMIT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Filename of the marker written under the index directory when a foreground
/// process (`Engine::new` in an MCP server, hook, or CLI query command) finds
/// the loaded HNSW cache materially tombstoned but defers the full rebuild
/// instead of blocking its own startup on it. The daemon's compaction loop,
/// or the explicit `rebuild-index` maintenance command, consumes and clears
/// this marker.
pub const NEEDS_COMPACTION_MARKER: &str = "needs_compaction";

/// Write the `needs_compaction` marker for the daemon (or an explicit
/// maintenance command) to pick up. Best-effort: a failure to write it only
/// costs a delayed compaction, never correctness, so it is logged and
/// swallowed rather than propagated.
pub fn mark_needs_compaction(index_dir: &Path) {
    if let Err(e) = std::fs::write(index_dir.join(NEEDS_COMPACTION_MARKER), b"") {
        tracing::warn!(error = %e, "failed to write needs_compaction marker (non-fatal)");
    }
}

/// Whether the `needs_compaction` marker is present.
pub fn needs_compaction(index_dir: &Path) -> bool {
    index_dir.join(NEEDS_COMPACTION_MARKER).exists()
}

/// Clear the `needs_compaction` marker after a rebuild has run. Best-effort.
pub fn clear_needs_compaction(index_dir: &Path) {
    match std::fs::remove_file(index_dir.join(NEEDS_COMPACTION_MARKER)) {
        Ok(()) | Err(_) => {}
    }
}

const MANIFEST_VERSION: u32 = 3;
static INDEX_GENERATION: AtomicU64 = AtomicU64::new(0);
static ENGINE_GENERATION: AtomicU64 = AtomicU64::new(1);

/// Publishes running in this process ([`SearchEngine::publish_to_disk`]).
/// Writers check it: a publish holds the index's read lock for seconds, and
/// tokio's `RwLock` queues every later reader behind a waiting writer, so a
/// writer that waits during a publish stalls every search with it.
static PUBLISHING: AtomicUsize = AtomicUsize::new(0);

/// Whether a publish is writing index files right now (see [`PUBLISHING`]).
pub(crate) fn publish_in_progress() -> bool {
    PUBLISHING.load(Ordering::SeqCst) > 0
}

struct PublishingGuard;

impl PublishingGuard {
    fn enter() -> Self {
        PUBLISHING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for PublishingGuard {
    fn drop(&mut self) {
        PUBLISHING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Metadata for validating a cached HNSW index.
/// The `_expected` counts are DB row counts passed in from storage,
/// used for staleness detection on reload.
#[derive(Debug, Serialize, Deserialize)]
struct IndexManifest {
    version: u32,
    files: HashMap<String, FileIntegrity>,
    created_at: String,
    /// Empty once a vector generation took over the chunk side; absent in a
    /// manifest an older reader never wrote, which reads as empty.
    #[serde(default)]
    chunk_id_map: Vec<String>,
    reflection_id_map: Vec<String>,
    chunk_embeddings_expected: usize,
    reflection_embeddings_expected: usize,
    active_reflection_count: usize,
    #[serde(default = "default_chunk_basename")]
    chunk_basename: String,
    #[serde(default = "default_reflection_basename")]
    reflection_basename: String,
    /// Compaction generation counter. Bumped by `dump_to_disk` every time an
    /// engine that was NOT `manifest_backed` at call time (i.e. built fresh
    /// from SQLite by `rebuild_search_index`/`rebuild_search_index_streaming`
    /// — a real compaction, not an incremental update) publishes. `#[serde(
    /// default)]` so a pre-epoch manifest on disk (written before this field
    /// existed) reads as generation 0, which is always `<=` any freshly
    /// bumped generation — so an old manifest never falsely looks newer than
    /// a process that has never seen an epoch field at all.
    ///
    /// See `dump_to_disk`'s stale-generation guard (WP-D medium: the
    /// dirty-flag-only ping-pong fix only covered reconciliation-only
    /// dirtiness; a long-lived engine's own genuine new content on the side
    /// that a concurrent compaction just replaced was still published from
    /// memory, silently reverting the compaction).
    #[serde(default)]
    epoch: u64,
    /// The change cursor each side's generation holds: the writer's cursor
    /// for a side it wrote, the previous manifest's for a side it carried
    /// forward. Absent in manifests written before they existed, which
    /// reads as 0: replay the whole change log, exactly as before.
    #[serde(default)]
    chunk_change_cursor: i64,
    #[serde(default)]
    reflection_change_cursor: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct FileIntegrity {
    bytes: u64,
    blake3: String,
}

fn file_integrity(path: &Path) -> Result<FileIntegrity> {
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("opening index file {}", path.display()))?;
    let bytes = file.metadata().context("reading index file length")?.len();
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher).context("hashing index file")?;
    Ok(FileIntegrity {
        bytes,
        blake3: hasher.finalize().to_hex().to_string(),
    })
}

fn verify_manifest_files(dir: &Path, manifest: &IndexManifest) -> Result<()> {
    for (basename, nonempty) in [
        (&manifest.chunk_basename, !manifest.chunk_id_map.is_empty()),
        (
            &manifest.reflection_basename,
            !manifest.reflection_id_map.is_empty(),
        ),
    ] {
        anyhow::ensure!(
            Path::new(basename).file_name().and_then(|s| s.to_str()) == Some(basename.as_str()),
            "invalid index basename"
        );
        if nonempty {
            for extension in ["hnsw.graph", "hnsw.data"] {
                let name = format!("{basename}.{extension}");
                anyhow::ensure!(
                    manifest.files.contains_key(&name),
                    "missing integrity metadata for {name}"
                );
            }
        }
    }
    for (name, expected) in &manifest.files {
        anyhow::ensure!(
            Path::new(name).file_name().and_then(|s| s.to_str()) == Some(name.as_str()),
            "invalid index filename"
        );
        let path = dir.join(name);
        let metadata = std::fs::symlink_metadata(&path)
            .with_context(|| format!("checking {}", path.display()))?;
        anyhow::ensure!(
            metadata.is_file() && metadata.len() == expected.bytes,
            "index file length or type mismatch: {name}"
        );
        anyhow::ensure!(
            file_integrity(&path)? == *expected,
            "index hash mismatch: {name}"
        );
    }
    Ok(())
}

fn default_chunk_basename() -> String {
    "chunks".to_string()
}

fn default_reflection_basename() -> String {
    "reflections".to_string()
}

impl SearchEngine {
    pub fn new(estimated_size: usize) -> Self {
        Self {
            allow_local_mutations: true,
            chunk_index: Hnsw::new(
                MAX_NB_CONNECTION,
                estimated_size,
                MAX_LAYER,
                EF_CONSTRUCTION,
                DistCosine {},
            ),
            reflection_index: Hnsw::new(
                MAX_NB_CONNECTION,
                estimated_size / 10,
                MAX_LAYER,
                EF_CONSTRUCTION,
                DistCosine {},
            ),
            chunk_id_map: Vec::new(),
            reflection_id_map: Vec::new(),
            chunk_positions: HashMap::new(),
            chunk_hashes: Vec::new(),
            reflection_hashes: Vec::new(),
            reflection_positions: HashMap::new(),
            generation: ENGINE_GENERATION.fetch_add(1, Ordering::Relaxed),
            active_reflection_count: 0,
            chunk_dirty: false,
            reflection_dirty: false,
            chunk_changes: 0,
            reflection_changes: 0,
            settled_chunk_changes: 0,
            settled_reflection_changes: 0,
            chunk_cursor: 0,
            reflection_cursor: 0,
            manifest_backed: false,
            epoch: 0,
            published_basenames: None,
            vectors_mapped: false,
            proxy: None,
            chunks_unsynced: false,
            _mapped: Vec::new(),
            keepwarm: None,
            mapped_sources: Vec::new(),
            rebuilt_at_generation: None,
            chunk_gen: None,
            chunks_awaiting_generation: false,
        }
    }

    /// Hook imports persist to SQLite without constructing or changing local graphs.
    pub(crate) fn for_hook(mut self) -> Self {
        self.allow_local_mutations = false;
        self
    }

    /// An engine that searches through `proxy` (see the `proxy` field).
    pub fn proxied(proxy: std::sync::Arc<vector_ipc::VectorProxy>) -> Self {
        let mut engine = Self::new(16);
        engine.proxy = Some(proxy);
        engine
    }

    /// The daemon proxy, when this engine has one.
    pub fn proxy(&self) -> Option<&std::sync::Arc<vector_ipc::VectorProxy>> {
        self.proxy.as_ref()
    }

    /// Whether an index reads its loaded vectors from a memory-mapped
    /// generation rather than heap copies.
    pub fn is_mapped(&self) -> bool {
        self.vectors_mapped
    }

    /// See the `published_basenames` field.
    pub(crate) fn published_basenames(&self) -> Option<&(String, String)> {
        self.published_basenames.as_ref()
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// Record the maintenance generation read before this engine was rebuilt
    /// from the stored vectors. Call it BEFORE the stream starts.
    pub fn mark_rebuilt_at(&mut self, maintenance_generation: u64) {
        self.rebuilt_at_generation = Some(maintenance_generation);
    }

    fn mark_chunk_dirty(&mut self) {
        self.chunk_dirty = true;
        self.chunk_changes += 1;
    }

    fn mark_reflection_dirty(&mut self) {
        self.reflection_dirty = true;
        self.reflection_changes += 1;
    }

    /// Mutations since the last settled publish (or load) — how far the
    /// on-disk generation is behind this engine.
    pub fn unpublished_changes(&self) -> u64 {
        self.chunk_changes
            .saturating_sub(self.settled_chunk_changes)
            + self
                .reflection_changes
                .saturating_sub(self.settled_reflection_changes)
    }

    /// Count `chunks`/`reflections` points this engine holds that the
    /// generation it loaded does not — the startup backfill — as
    /// unpublished, so the owner's next dump carries them. Only the daemon
    /// calls this: a foreground process's reconciliation must never be
    /// published (see [`Self::clear_reconciliation_dirty`]).
    pub fn note_unpublished(&mut self, chunks: usize, reflections: usize) {
        if chunks > 0 {
            self.chunk_dirty = true;
            self.chunk_changes += chunks as u64;
        }
        if reflections > 0 {
            self.reflection_dirty = true;
            self.reflection_changes += reflections as u64;
        }
    }

    /// Where the index sync resumes: the lower of the two sides' cursors
    /// (see the `chunk_cursor` field).
    pub fn change_cursor(&self) -> i64 {
        self.chunk_cursor.min(self.reflection_cursor)
    }

    /// The cursor of one side.
    pub fn side_cursor(&self, reflection: bool) -> i64 {
        if reflection {
            self.reflection_cursor
        } else {
            self.chunk_cursor
        }
    }

    /// Whether the index sync has already moved past `fence` on one side, so
    /// an importer's deferred index mutation must be left to it.
    ///
    /// `fence` is the journal sequence read BEFORE the importer's storage
    /// commits (`Storage::change_fence`); the mutation is applied later,
    /// under the write guard, without the guard having covered the commit. A
    /// cursor past the fence means the sync replayed journal rows after our
    /// commit point; it reads the vector SQLite holds now (or its absence, if
    /// another connection deleted the row) and orders our change with every
    /// later one, so replaying our stale in-memory copy over it could bring
    /// back a vector SQLite no longer has, for good. A cursor at or before
    /// the fence means the sync has not reached our change, and will replay it
    /// and any later delete in order after this mutation. A proxied engine
    /// only marks the chunks as pending, which is always safe.
    pub(crate) fn defers_to_sync(&self, reflection: bool, fence: i64) -> bool {
        self.proxy.is_none() && self.side_cursor(reflection) > fence
    }

    /// Record that both sides reflect every `embedding_changes` row up to
    /// `seq` (a rebuild that read SQLite after it).
    pub fn set_change_cursor(&mut self, seq: i64) {
        self.chunk_cursor = seq;
        self.reflection_cursor = seq;
    }

    /// The index sync processed every change up to `seq` in order, applying
    /// or skipping each: both sides now reflect everything up to it.
    pub fn advance_change_cursor(&mut self, seq: i64) {
        self.chunk_cursor = self.chunk_cursor.max(seq);
        self.reflection_cursor = self.reflection_cursor.max(seq);
    }

    /// Apply a stored vector only when it differs from the current vector.
    pub(crate) fn apply_vector(&mut self, id: String, vector: Option<Vec<f32>>, reflection: bool) {
        let (positions, hashes) = if reflection {
            (&self.reflection_positions, &self.reflection_hashes)
        } else {
            (&self.chunk_positions, &self.chunk_hashes)
        };
        if let (Some(position), Some(vector)) = (positions.get(&id), vector.as_ref()) {
            if hashes[*position] == vector_hash(vector) {
                return;
            }
        }
        if reflection {
            self.remove_reflection(&id);
            if let Some(vector) = vector {
                self.insert_reflection(id, vector);
            }
        } else {
            self.remove_chunk(&id);
            if let Some(vector) = vector {
                self.insert_chunk(id, vector);
            }
        }
    }

    pub fn insert_chunk(&mut self, id: String, embedding: Vec<f32>) {
        if self.proxy.is_some() {
            // SQLite holds the change. No round trip per chunk: the importer
            // calls `sync_pending_chunks` once, after the file's last chunk.
            self.chunks_unsynced = true;
            return;
        }
        if !self.allow_local_mutations || self.chunks_awaiting_generation {
            return;
        }
        if let Some(serve) = self.chunk_gen.as_mut() {
            // The generation is read-only: the change lives in the delta, which
            // SQLite recreates at the next load, so it is never "dirty".
            serve.insert(id, &embedding);
            return;
        }
        if self.chunk_positions.contains_key(&id) {
            return; // Already indexed — skip duplicate
        }
        let idx = self.chunk_id_map.len();
        self.chunk_positions.insert(id.clone(), idx);
        self.chunk_id_map.push(id);
        self.chunk_hashes.push(vector_hash(&embedding));
        self.chunk_index.insert((&embedding, idx));
        self.mark_chunk_dirty();
    }

    /// Ask the daemon, once, to apply every chunk handed to
    /// [`Self::insert_chunk`] since the last call, so a search right after an
    /// import finds them. Does nothing, and costs nothing, without a proxy or
    /// when no chunk was written. `true` when the daemon confirmed it applied
    /// them; a busy daemon answers `false` and is left alone for a while (see
    /// `VectorProxy::sync_chunks`), and its own poll applies the chunks.
    pub fn sync_pending_chunks(&mut self) -> bool {
        if !std::mem::take(&mut self.chunks_unsynced) {
            return false;
        }
        self.proxy.as_ref().is_some_and(|proxy| proxy.sync_chunks())
    }

    /// [`Self::insert_reflection`] for a caller that ignores the answer (the
    /// Stop hook's episode, the heuristic summary): through a proxy it makes
    /// no round trip and the daemon applies the row at its next poll, instead
    /// of the caller waiting for an acknowledgement it throws away.
    pub fn insert_reflection_unacked(&mut self, id: String, embedding: Vec<f32>) {
        if self.proxy.is_some() {
            return;
        }
        self.insert_reflection(id, embedding);
    }

    pub fn insert_reflection(&mut self, id: String, embedding: Vec<f32>) -> bool {
        if let Some(proxy) = &self.proxy {
            // SQLite holds the change; the daemon applies it before answering.
            return proxy.sync_committed();
        }
        if !self.allow_local_mutations {
            return false;
        }
        if self.reflection_positions.contains_key(&id) {
            return true; // Already indexed — skip duplicate
        }
        let idx = self.reflection_id_map.len();
        self.reflection_positions.insert(id.clone(), idx);
        self.reflection_id_map.push(id);
        self.reflection_hashes.push(vector_hash(&embedding));
        self.reflection_index.insert((&embedding, idx));
        self.active_reflection_count += 1;
        self.mark_reflection_dirty();
        true
    }

    /// Remove a reflection from search results.
    /// Note: HNSW doesn't support true deletion, but we remove the ID mapping
    /// so search results won't include this reflection. The vector stays in the
    /// index but maps to nothing.
    pub fn remove_reflection(&mut self, id: &str) {
        if let Some(proxy) = &self.proxy {
            // SQLite holds the change; the daemon applies it before answering.
            proxy.sync_committed();
            return;
        }
        if !self.allow_local_mutations {
            return;
        }
        if let Some(pos) = self.reflection_positions.remove(id) {
            self.reflection_id_map[pos].clear();
            self.active_reflection_count = self.active_reflection_count.saturating_sub(1);
            self.mark_reflection_dirty();
        }
    }

    /// Remove a chunk from search results — same blank-the-mapping mechanism as
    /// [`Self::remove_reflection`] (HNSW has no true deletion). Needed by plan
    /// reimport: deleting the SQLite rows alone left the old vectors live, and
    /// re-inserting a reused deterministic id was skipped as a duplicate (Codex
    /// HIGH), so stale plan content kept matching forever.
    pub fn remove_chunk(&mut self, id: &str) {
        if let Some(proxy) = &self.proxy {
            // SQLite holds the change; the daemon applies it before answering.
            proxy.sync_committed();
            return;
        }
        if !self.allow_local_mutations || self.chunks_awaiting_generation {
            return;
        }
        if let Some(serve) = self.chunk_gen.as_mut() {
            serve.remove(id);
            return;
        }
        if let Some(pos) = self.chunk_positions.remove(id) {
            self.chunk_id_map[pos].clear();
            self.mark_chunk_dirty();
        }
    }

    /// Check if a reflection ID exists in the index (non-blanked).
    pub fn has_reflection(&self, id: &str) -> bool {
        self.reflection_positions.contains_key(id)
    }

    /// Check if a chunk ID is already present in the index.
    pub fn has_chunk(&self, id: &str) -> bool {
        match &self.chunk_gen {
            Some(serve) => serve.has(id),
            None => self.chunk_positions.contains_key(id),
        }
    }

    /// Generation number chunk kNN is served from, when there is one.
    pub fn serving_generation(&self) -> Option<u64> {
        self.chunk_gen
            .as_ref()
            .map(|serve| serve.gen.manifest().generation)
    }

    /// `(delta rows, pending ids)` of a generation-served engine: rows held in
    /// the exact-scan delta, and every id changed since the watermark.
    pub fn delta_stats(&self) -> Option<(usize, usize)> {
        self.chunk_gen
            .as_ref()
            .map(|serve| (serve.delta_ids.len(), serve.shadow.len()))
    }

    /// Reflection mutations not yet written to disk. A replacement engine
    /// loads the reflection side from disk, so it must wait for this to be 0.
    pub(crate) fn unpublished_reflection_changes(&self) -> u64 {
        self.reflection_changes
            .saturating_sub(self.settled_reflection_changes)
    }

    /// Whether chunk kNN is served from a USearch generation.
    pub fn is_generation_served(&self) -> bool {
        self.chunk_gen.is_some()
    }

    /// The generation and delta serving chunks, when there is one.
    pub fn generation_serve(&self) -> Option<&GenServe> {
        self.chunk_gen.as_ref()
    }

    /// Blank reflection IDs in the map that are not present in the given DB ID set.
    /// Returns the number of entries blanked. Marks index dirty if any were removed.
    pub fn blank_orphan_reflections(&mut self, db_ids: &std::collections::HashSet<&str>) -> usize {
        let mut blanked = 0;
        for entry in &mut self.reflection_id_map {
            if !entry.is_empty() && !db_ids.contains(entry.as_str()) {
                self.reflection_positions.remove(entry.as_str());
                *entry = String::new();
                blanked += 1;
            }
        }
        if blanked > 0 {
            self.active_reflection_count = self.active_reflection_count.saturating_sub(blanked);
            self.mark_reflection_dirty();
        }
        blanked
    }

    /// Blank chunk IDs in the map that are not present in the given DB ID set:
    /// vectors whose rows were deleted after the process that dumped this cache
    /// loaded them. Returns the number blanked. Marks the index dirty if any were.
    pub fn blank_orphan_chunks(&mut self, db_ids: &std::collections::HashSet<&str>) -> usize {
        if let Some(serve) = self.chunk_gen.as_mut() {
            // The delta was read from SQLite at load, and deletes after it are
            // shadowed; only a delta row since removed from the DB is an orphan.
            let orphans: Vec<String> = serve
                .delta_ids
                .iter()
                .filter(|id| !db_ids.contains(id.as_str()))
                .cloned()
                .collect();
            for id in &orphans {
                serve.remove(id);
            }
            return orphans.len();
        }
        let mut blanked = 0;
        for entry in &mut self.chunk_id_map {
            if !entry.is_empty() && !db_ids.contains(entry.as_str()) {
                self.chunk_positions.remove(entry.as_str());
                *entry = String::new();
                blanked += 1;
            }
        }
        if blanked > 0 {
            self.mark_chunk_dirty();
        }
        blanked
    }

    /// Total chunk id-map slots (live + blanked/tombstoned). O(1).
    pub fn chunk_slot_count(&self) -> usize {
        match &self.chunk_gen {
            Some(serve) => serve.gen.len() + serve.delta_ids.len(),
            None => self.chunk_id_map.len(),
        }
    }

    /// Total reflection id-map slots (live + blanked/tombstoned). O(1).
    pub fn reflection_slot_count(&self) -> usize {
        self.reflection_id_map.len()
    }

    /// Cumulative count of blanked ("tombstoned") chunk slots — every id
    /// ever removed from the DB while still occupying a neighbour position
    /// in the HNSW graph (hnsw_rs cannot delete), not just the ones blanked
    /// during this process's most recent reconciliation pass. O(1): both
    /// `chunk_id_map` (every slot ever inserted) and `chunk_positions` (live
    /// ids only) are already maintained incrementally by `insert_chunk` /
    /// `remove_chunk` / `blank_orphan_chunks`, so this never rescans the map.
    pub fn chunk_tombstone_count(&self) -> usize {
        if let Some(serve) = &self.chunk_gen {
            return serve.shadowed_in_gen;
        }
        self.chunk_id_map
            .len()
            .saturating_sub(self.chunk_positions.len())
    }

    /// Reflection counterpart of [`Self::chunk_tombstone_count`].
    pub fn reflection_tombstone_count(&self) -> usize {
        self.reflection_id_map
            .len()
            .saturating_sub(self.reflection_positions.len())
    }

    /// Search chunk index. Returns results sorted by descending score.
    pub fn search_chunks(
        &self,
        query_vec: &[f32],
        limit: usize,
        min_score: f32,
    ) -> Vec<SearchResult> {
        if let Some(proxy) = &self.proxy {
            return proxy.search_chunks(query_vec, limit, min_score);
        }
        if let Some(serve) = &self.chunk_gen {
            return serve.search(query_vec, limit, min_score, None);
        }
        if self.chunk_id_map.is_empty() {
            return Vec::new();
        }
        self.search_index(
            &self.chunk_index,
            &self.chunk_id_map,
            self.chunk_positions.len(),
            query_vec,
            limit,
            min_score,
        )
    }

    /// Search reflection index. Returns results sorted by descending score.
    pub fn search_reflections(
        &self,
        query_vec: &[f32],
        limit: usize,
        min_score: f32,
    ) -> Vec<SearchResult> {
        if let Some(proxy) = &self.proxy {
            return proxy.search_reflections(query_vec, limit, min_score);
        }
        if self.reflection_id_map.is_empty() {
            return Vec::new();
        }
        self.search_index(
            &self.reflection_index,
            &self.reflection_id_map,
            self.reflection_positions.len(),
            query_vec,
            limit,
            min_score,
        )
    }

    fn search_index(
        &self,
        index: &Hnsw<'static, f32, DistCosine>,
        id_map: &[String],
        live_count: usize,
        query_vec: &[f32],
        limit: usize,
        min_score: f32,
    ) -> Vec<SearchResult> {
        if limit == 0 {
            return Vec::new();
        }
        if id_map.len() <= EXACT_SCAN_THRESHOLD {
            return Self::exact_scan(index, id_map, query_vec, limit, min_score, None);
        }

        // Tombstone-aware overfetch. `id_map` slots blanked by
        // `blank_orphan_chunks`/`blank_orphan_reflections` still occupy a
        // neighbour position in the HNSW graph (hnsw_rs cannot delete), so a
        // bare `index.search(query_vec, limit, ..)` can return fewer than
        // `limit` live results once tombstones are common (negative-drift
        // cache load, see `SearchEngine::load_from_disk`). Scale the request
        // by the live/total ratio, capped, and escalate if still short —
        // mirrors `search_chunks_filtered`'s adaptive overfetch. `live_count`
        // comes from the caller's id-set length (O(1)) rather than a rescan
        // of `id_map` here on every query.
        let max_elements = id_map.len();
        let live = live_count.max(1);
        let mut fetch_limit = if live < max_elements {
            let scale = (max_elements as f64 / live as f64).min(TOMBSTONE_OVERFETCH_CAP as f64);
            ((limit as f64 * scale).ceil() as usize)
                .max(limit)
                .min(max_elements)
        } else {
            limit.min(max_elements)
        };

        let mut results = loop {
            #[cfg(test)]
            {
                TEST_SEARCH_INDEX_CALLS.with(|c| c.set(c.get() + 1));
                TEST_SEARCH_INDEX_MAX_FETCH_LIMIT.with(|c| c.set(c.get().max(fetch_limit as u64)));
            }
            let neighbours = index.search(query_vec, fetch_limit, EF_SEARCH);

            // hnsw_rs returns neighbours sorted by ascending distance (best
            // match first), so scores are monotonically non-increasing across
            // this window. Track, over the whole fetched window, the lowest
            // score seen and whether any slot in it was a tombstone — both
            // needed below to decide whether a deeper fetch could possibly
            // help, instead of assuming it always might.
            let mut tail_score = f32::INFINITY;
            let mut saw_tombstone = false;
            let found: Vec<SearchResult> = neighbours
                .into_iter()
                .filter_map(|n| {
                    // hnsw_rs DistCosine returns distance = 1.0 - cosine_similarity
                    let score = 1.0 - n.distance;
                    tail_score = tail_score.min(score);
                    let is_tombstone = n.d_id < id_map.len() && id_map[n.d_id].is_empty();
                    saw_tombstone |= is_tombstone;
                    if score >= min_score && !is_tombstone && n.d_id < id_map.len() {
                        Some(SearchResult {
                            id: id_map[n.d_id].clone(),
                            score,
                        })
                    } else {
                        None
                    }
                })
                .collect();

            if found.len() >= limit || fetch_limit >= max_elements {
                break found;
            }
            // The window fell short of `limit`. A deeper fetch can only add
            // more above-threshold live hits if (a) the window's weakest
            // score has not yet dropped below `min_score` — since results
            // only get weaker from here, once it has, nothing further out
            // will qualify either — and (b) the shortfall could plausibly be
            // tombstones rather than genuine score exhaustion (no tombstones
            // in this window and still short means there just aren't enough
            // qualifying points, deepening will not manufacture more).
            if tail_score < min_score || !saw_tombstone {
                break found;
            }
            // Escalate geometrically rather than jumping straight to the
            // full index — bounds the cost of a fetch that only needed to
            // clear a handful more tombstones.
            fetch_limit = fetch_limit
                .saturating_mul(SEARCH_ESCALATION_FACTOR)
                .min(max_elements)
                .max(fetch_limit + 1);
        };

        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(limit);
        results
    }

    /// Exact cosine scan over every point in the index. Used below
    /// EXACT_SCAN_THRESHOLD where HNSW's approximation isn't worth its
    /// nondeterminism and an exhaustive pass is effectively free.
    fn exact_scan(
        index: &Hnsw<'static, f32, DistCosine>,
        id_map: &[String],
        query_vec: &[f32],
        limit: usize,
        min_score: f32,
        allowed_ids: Option<&HashSet<String>>,
    ) -> Vec<SearchResult> {
        let mut results: Vec<SearchResult> = index
            .get_point_indexation()
            .into_iter()
            .filter_map(|point| {
                let d_id = point.get_origin_id();
                if d_id >= id_map.len() || id_map[d_id].is_empty() {
                    return None;
                }
                if let Some(allowed) = allowed_ids {
                    if !allowed.contains(&id_map[d_id]) {
                        return None;
                    }
                }
                let score = 1.0 - DistCosine {}.eval(point.get_v(), query_vec);
                if score >= min_score {
                    Some(SearchResult {
                        id: id_map[d_id].clone(),
                        score,
                    })
                } else {
                    None
                }
            })
            .collect();
        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(limit);
        results
    }

    pub fn chunk_count(&self) -> usize {
        match &self.chunk_gen {
            Some(serve) => serve.live_count(),
            None => self.chunk_positions.len(),
        }
    }

    pub fn reflection_count(&self) -> usize {
        self.active_reflection_count
    }

    /// Whether either index has been modified since its last dump. Existing
    /// callers (daemon shutdown, watcher batch flush, MCP `flush_index`) use
    /// this as a cheap "is there anything to write at all" gate before
    /// calling `dump_to_disk`, which then only rewrites whichever side(s)
    /// are actually dirty — see `is_chunk_dirty`/`is_reflection_dirty` for
    /// callers that need to distinguish (e.g. the hook persistence gate).
    pub fn is_dirty(&self) -> bool {
        self.chunk_dirty || self.reflection_dirty
    }

    /// Whether the chunk index specifically needs a dump.
    pub fn is_chunk_dirty(&self) -> bool {
        self.chunk_dirty
    }

    /// Whether the reflection index specifically needs a dump.
    pub fn is_reflection_dirty(&self) -> bool {
        self.reflection_dirty
    }

    /// Clear both dirty flags without dumping. `Engine::new`'s cached-load
    /// path calls this after pure DB-mirroring reconciliation (orphan
    /// blanking, additive backfill against `load_all_chunk_ids`/
    /// `load_all_reflection_ids`) — work that only makes this engine's
    /// in-memory maps agree with what the DB already says, not new content
    /// this process is responsible for publishing.
    ///
    /// Reviewer-found ping-pong (WP-D medium #2): without this, a
    /// long-lived foreground engine (MCP server, hook) that loaded BEFORE
    /// the daemon's compaction swap keeps `chunk_dirty`/`reflection_dirty`
    /// set from its own startup blanking. Its next unrelated dump (e.g. a
    /// `store_reflection` flush, which only has new content on the
    /// reflection side) then takes `dump_to_disk`'s "this side is dirty, so
    /// publish it from memory" branch for the CHUNK side too — republishing
    /// this process's pre-compaction, orphan-laden generation over the
    /// generation the daemon just compacted. Last-writer-wins means the
    /// compaction's tombstones come back, `orphans_material` trips again on
    /// the next load, and the daemon runs another multi-minute rebuild for
    /// no reason.
    ///
    /// Clearing here instead makes a later dump from this process take the
    /// OTHER branch for an untouched, `manifest_backed` side: carry the
    /// generation forward from whatever manifest is on disk **at dump
    /// time** (re-read fresh, under `index.lock`, right before writing —
    /// see `dump_to_disk`), which by then is the daemon's newer, compact
    /// one. A genuine runtime content change (an actual `insert_chunk`/
    /// `insert_reflection` from an import or a stored reflection, which
    /// happen strictly after this call in `Engine::new`) still sets the
    /// flag itself and is never lost by this.
    pub fn clear_reconciliation_dirty(&mut self) {
        self.chunk_dirty = false;
        self.reflection_dirty = false;
        // Nor does it count toward a dump budget; an owner that does want
        // it published says so with `note_unpublished`.
        self.settled_chunk_changes = self.chunk_changes;
        self.settled_reflection_changes = self.reflection_changes;
    }

    /// Search chunk index but only return results whose IDs are in `allowed_ids`.
    /// Used for project-scoped and time-range-scoped searches.
    pub fn search_chunks_filtered(
        &self,
        query_vec: &[f32],
        limit: usize,
        min_score: f32,
        allowed_ids: &HashSet<String>,
    ) -> Vec<SearchResult> {
        if let Some(proxy) = &self.proxy {
            if allowed_ids.is_empty() || limit == 0 {
                return Vec::new();
            }
            return proxy.search_chunks_filtered(query_vec, limit, min_score, allowed_ids);
        }
        if let Some(serve) = &self.chunk_gen {
            if allowed_ids.is_empty() {
                return Vec::new();
            }
            return serve.search(query_vec, limit, min_score, Some(allowed_ids));
        }
        if self.chunk_id_map.is_empty() || allowed_ids.is_empty() || limit == 0 {
            return Vec::new();
        }
        if self.chunk_id_map.len() <= EXACT_SCAN_THRESHOLD {
            return Self::exact_scan(
                &self.chunk_index,
                &self.chunk_id_map,
                query_vec,
                limit,
                min_score,
                Some(allowed_ids),
            );
        }

        // Adaptive over-fetch: start at 5x, escalate to full index if sparse
        let max_elements = self.chunk_id_map.len();
        let mut fetch_limit = (limit * 5).min(max_elements);

        let mut results = loop {
            let neighbours = self.chunk_index.search(query_vec, fetch_limit, EF_SEARCH);

            let found: Vec<SearchResult> = neighbours
                .into_iter()
                .filter_map(|n| {
                    let score = 1.0 - n.distance;
                    if score >= min_score && n.d_id < self.chunk_id_map.len() {
                        let id = &self.chunk_id_map[n.d_id];
                        if allowed_ids.contains(id) {
                            Some(SearchResult {
                                id: id.clone(),
                                score,
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                })
                .collect();

            // If we got enough results or already searched the full index, stop
            if found.len() >= limit || fetch_limit >= max_elements {
                break found;
            }
            // Escalate: try full index
            fetch_limit = max_elements;
        };

        results.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        results.truncate(limit);
        results
    }

    // ─── Persistence ───

    /// Serialize both HNSW indices and ID maps to disk.
    /// Uses atomic write (tmp + rename) for the manifest to prevent corruption.
    /// Advisory file lock (fs2) prevents concurrent dump/load from multiple processes.
    ///
    /// `db_chunk_count` and `db_reflection_count` are the current DB row counts
    /// from `count_chunk_embeddings()` / `count_reflection_embeddings()`.
    /// These are stored in the manifest for staleness detection on reload.
    ///
    /// Only rewrites the HNSW graph/data files for whichever side(s) are
    /// actually dirty (`chunk_dirty` / `reflection_dirty`) — a reflection-only
    /// mutation (e.g. `store_reflection`, the `stop` hook) leaves
    /// `chunks.hnsw.*` byte-identical on disk instead of paying to rewrite a
    /// multi-hundred-MB file that didn't change.
    ///
    /// The manifest is still rewritten in full every call — it is one JSON
    /// file describing BOTH indices — but a side this call did NOT dump may
    /// be described from the manifest that was already on disk instead of
    /// from this process's in-memory copy. That carry-forward requires BOTH:
    /// (1) this call didn't just dump that side, AND (2) `self.manifest_backed`
    /// — this engine came from `load_from_disk`, so its in-memory knowledge
    /// of an undirtied side traces back to a manifest, not to an independent
    /// rebuild. Without condition (2), carrying forward is unsound: `csr-engine`
    /// is multi-process (daemon, MCP server, hook processes share one on-disk
    /// cache directory), and a long-lived manifest-backed process — the MCP
    /// server is the standing example — loads the cache once and, in
    /// production, may only ever mutate the reflection side
    /// (`store_reflection`). If the daemon later imports more chunks and
    /// dumps a bigger chunk graph, that process's in-memory `chunk_id_map` is
    /// now stale-but-smaller than what's actually on disk; publishing it from
    /// memory (paired with a freshly queried `db_chunk_count` reflecting the
    /// daemon's larger DB state) would pair a smaller id map with a bigger
    /// on-disk graph, and the next `Engine::new` load's backfill would insert
    /// at indices the real graph already has points at — `hnsw_rs` does not
    /// dedupe by the caller's origin id, so two distinct vectors collapse
    /// onto one `d_id` and search can silently return the wrong chunk with no
    /// error, no log line, nothing (see
    /// `dump_does_not_regress_an_untouched_sides_manifest_across_processes`).
    /// Carrying forward fixes that — but ONLY for a manifest-backed engine.
    /// An engine from `SearchEngine::new` (`Engine::new`'s cache-miss/rebuild
    /// path is the real example) is authoritative for BOTH sides after being
    /// populated from SQLite, including a side that is legitimately empty
    /// (e.g. zero reflections in the DB). If such an engine carried forward a
    /// stale non-empty on-disk `reflection_embeddings_expected` for that
    /// empty side instead of publishing the true (zero) count from memory,
    /// the manifest would permanently overstate that side; the next
    /// `load_from_disk` would then always see `expected_reflections (0) <
    /// manifest.reflection_embeddings_expected (stale, nonzero)`, take the
    /// negative-drift branch, return `None`, and force a full HNSW rebuild —
    /// on every single startup, forever. So a rebuilt (non-manifest-backed)
    /// engine always describes both sides from memory, dumped or not — see
    /// `manifest_only_carries_forward_on_a_manifest_backed_engine`.
    pub fn dump_to_disk(
        &mut self,
        dir: &Path,
        db_chunk_count: usize,
        db_reflection_count: usize,
    ) -> Result<()> {
        let operation = crate::maintenance::shared(dir.parent().unwrap_or(Path::new(".")))?;
        self.dump_to_disk_locked(dir, db_chunk_count, db_reflection_count, &operation)
    }

    /// The writing half of [`Self::dump_to_disk`], from a shared borrow: every
    /// file, the manifest and the cleanup, exactly as `dump_to_disk` writes
    /// them, but no change to `self`. A caller holding only a read lock can
    /// run it while searches continue (the chunk generation alone is ~1.5 GB
    /// to write), then take the write lock just for [`Self::settle_publish`].
    pub fn publish_to_disk(
        &self,
        dir: &Path,
        db_chunk_count: usize,
        db_reflection_count: usize,
    ) -> Result<Published> {
        let lock = crate::maintenance::shared(dir.parent().unwrap_or(Path::new(".")))?;
        self.publish_to_disk_locked(dir, db_chunk_count, db_reflection_count, &lock)
    }

    pub(crate) fn dump_to_disk_locked(
        &mut self,
        dir: &Path,
        db_chunk_count: usize,
        db_reflection_count: usize,
        lock: &crate::maintenance::SharedLock,
    ) -> Result<()> {
        let published =
            self.publish_to_disk_locked(dir, db_chunk_count, db_reflection_count, lock)?;
        self.settle_publish(published);
        Ok(())
    }

    pub(crate) fn publish_to_disk_locked(
        &self,
        dir: &Path,
        db_chunk_count: usize,
        db_reflection_count: usize,
        lock: &crate::maintenance::SharedLock,
    ) -> Result<Published> {
        lock.check_directory(dir.parent().unwrap_or(Path::new(".")))?;
        let _publishing = PublishingGuard::enter();
        std::fs::create_dir_all(dir)?;

        // Advisory lock prevents concurrent dump/load from separate processes (H-2)
        let lock_file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("index.lock"))?;
        lock_index(&lock_file, true, INDEX_LOCK_TIMEOUT)?;

        // Snapshot whatever manifest is on disk BEFORE this call writes
        // anything, while still holding the exclusive lock — no other
        // process's dump_to_disk can be mid-write concurrently, so this is a
        // consistent read of "whatever the last writer actually published".
        // `None` covers three cases uniformly: no `manifest.json` yet
        // (first-ever dump), a manifest that fails to parse, and a manifest
        // whose `version` doesn't match `MANIFEST_VERSION` (a format we
        // don't understand). These are NOT "nothing on disk to disagree
        // with" — an absent/corrupt/unreadable manifest says nothing about
        // whether the actual `chunks.hnsw.*`/`reflections.hnsw.*` files out
        // there are current, stale, or from some other process's newer
        // dump. `force_full` below turns `None` into "rewrite both sides
        // from memory now, so whatever this call publishes is guaranteed to
        // match what's actually on disk" rather than risking the same
        // id-map/graph mismatch this whole fix exists to prevent.
        // A manifest below the maintenance generation was published from a graph
        // loaded before the last maintenance pass (an older binary's): it is no
        // more trustworthy than none, and carrying its fields forward would
        // relabel it current (astra r2 #5).
        let floor = read_maintenance_generation(dir);
        let existing_manifest: Option<IndexManifest> =
            std::fs::read_to_string(dir.join("manifest.json"))
                .ok()
                .and_then(|raw| serde_json::from_str::<IndexManifest>(&raw).ok())
                .filter(|m| m.version == MANIFEST_VERSION && m.epoch >= floor);
        let force_full = existing_manifest.is_none();
        if let (false, Some(rebuilt_at)) = (self.manifest_backed, self.rebuilt_at_generation) {
            if floor > rebuilt_at {
                return Err(CrossedMaintenance {
                    rebuilt_at,
                    now: floor,
                }
                .into());
            }
        }

        // WP-D medium (compaction epoch guard): `manifest_backed` plus the
        // per-side dirty flags stop a long-lived engine from republishing a
        // side it never touched, but they don't cover a side the engine DID
        // genuinely touch (a real `insert_chunk`/`insert_reflection`, not
        // just startup reconciliation — see `clear_reconciliation_dirty`)
        // after loading, if a CONCURRENT compaction (a different process's
        // `rebuild_search_index`, which always starts from a non-manifest-
        // backed `SearchEngine::new` and so always bumps the epoch below)
        // replaced that exact side on disk with a newer, smaller,
        // tombstone-free generation in the meantime. Dirty-flag logic alone
        // still says "publish it, it's genuinely dirty" and republishes
        // this engine's larger, pre-compaction graph over the newer one —
        // reviving the tombstones the compaction just removed. `epoch`
        // closes that gap: read under the same `index.lock` this whole
        // function already holds, so this is a consistent comparison
        // against whatever the last writer actually published. Held ACROSS
        // both sides — a compaction is a single atomic swap of the whole
        // manifest, so a stale engine must not publish EITHER side from
        // memory, not just the one whose dirty flag happens to be set.
        // The maintenance generation counts too: a maintenance pass removes the
        // manifest but leaves the generation it raised, so an engine loaded
        // before the pass stays stale whether or not a manifest is on disk.
        let on_disk_epoch = existing_manifest
            .as_ref()
            .map(|m| m.epoch)
            .unwrap_or(0)
            .max(floor);
        let stale_generation = self.manifest_backed && on_disk_epoch > self.epoch;
        if stale_generation {
            tracing::warn!(
                on_disk_epoch,
                engine_epoch = self.epoch,
                "on-disk index generation is newer than this engine's — refusing to \
                 publish from memory this call; carrying the newer generation forward. \
                 Any genuine new content already in SQLite is picked up by the next load's \
                 additive backfill."
            );
        }

        // Stale, and no manifest to carry forward (a maintenance pass removed it
        // and has not published yet): there is nothing true this engine can
        // publish. Write nothing; the next load rebuilds or loads the pass's.
        if stale_generation && existing_manifest.is_none() {
            return Ok(Published {
                generation: self.generation,
                chunk_changes: self.chunk_changes,
                reflection_changes: self.reflection_changes,
                stale_generation,
                new_epoch: on_disk_epoch,
                // No new publication; settle_publish ignores these basenames
                // for a stale generation and keeps the mapped owner's names.
                basenames: self.published_basenames.clone().unwrap_or_default(),
            });
        }

        // Dump a side to a NEW generation only when it actually changed (skip empty
        // indices — the generation dump fails on empty; skip untouched indices —
        // nothing changed since the generation on disk was last written, so
        // re-dumping would just burn I/O to produce the same bytes), but NEVER skip a
        // side under `force_full` — see the comment on `existing_manifest` above.
        // Neither fresh nor mmap-backed indexes may overwrite files referenced by the
        // currently committed manifest, which is why each write goes to a new
        // generation rather than over the existing one.
        //
        // The basename must track the SAME source as the id map chosen below, or the
        // manifest would point at one generation while describing another. A side we
        // just wrote takes its fresh basename; a side we skipped keeps whatever
        // generation the previous manifest referenced, so `cleanup_stale_index_files`
        // still sees it as referenced and leaves it alone.
        //
        // `chunk_dirty && chunk_id_map.is_empty()` can't actually happen —
        // `insert_chunk` only sets `chunk_dirty` after a non-empty push, and
        // `remove_chunk` only sets it after finding an existing (so
        // already-non-empty) entry — but the empty check stays as a guard against
        // the generation dump's failure on an empty index, and `chunk_actually_dumped`
        // names the guarded condition once so the manifest logic below can ask "did we
        // really just write this side" without repeating it.
        let chunk_actually_dumped = !stale_generation
            && self.chunk_gen.is_none()
            && (self.chunk_dirty || force_full)
            && !self.chunk_id_map.is_empty();
        let chunk_basename = if chunk_actually_dumped {
            dump_hnsw_generation(&self.chunk_index, dir, "chunks")
                .map_err(|e| anyhow::anyhow!("chunk index dump failed: {}", e))?
        } else if self.manifest_backed {
            existing_manifest
                .as_ref()
                .map(|prev| prev.chunk_basename.clone())
                .unwrap_or_else(default_chunk_basename)
        } else {
            default_chunk_basename()
        };

        let reflection_actually_dumped = !stale_generation
            && (self.reflection_dirty || force_full)
            && !self.reflection_id_map.is_empty();
        let reflection_basename = if reflection_actually_dumped {
            dump_hnsw_generation(&self.reflection_index, dir, "reflections")
                .map_err(|e| anyhow::anyhow!("reflection index dump failed: {}", e))?
        } else if self.manifest_backed {
            existing_manifest
                .as_ref()
                .map(|prev| prev.reflection_basename.clone())
                .unwrap_or_else(default_reflection_basename)
        } else {
            default_reflection_basename()
        };

        // Compaction generation to publish. `!self.manifest_backed` means
        // this engine came from `SearchEngine::new` and was populated
        // directly from SQLite by `rebuild_search_index`/
        // `rebuild_search_index_streaming` (or `Engine::new`'s cache-miss
        // path) — a genuine compaction/full rebuild — so its first publish
        // always claims a strictly newer generation than whatever (if
        // anything) is on disk, guaranteeing any manifest-backed engine
        // still holding an older epoch loses the `stale_generation` race
        // above on ITS next dump. A `stale_generation` dump adopts the
        // newer on-disk epoch it just deferred to, rather than
        // republishing under its own stale one. Otherwise (a normal,
        // non-stale, manifest-backed update) nothing compacted
        // concurrently, so the epoch carries forward unchanged.
        let new_epoch = if !self.manifest_backed {
            on_disk_epoch.wrapping_add(1)
        } else if stale_generation {
            on_disk_epoch
        } else {
            on_disk_epoch.max(self.epoch)
        };

        // Chunk side of the manifest: from memory if we just dumped it (now
        // provably matching what's on disk), OR if this engine isn't
        // manifest-backed (a rebuild is authoritative for both sides —
        // carrying forward would be unsound, see the doc comment above).
        // Only a manifest-backed engine that did NOT dump this side carries
        // its fields forward from the pre-existing on-disk manifest. The
        // final `else let None` arm is reachable only when `chunk_id_map`
        // is genuinely empty — `force_full` already made `chunk_actually_dumped`
        // true for any non-empty map whenever `existing_manifest` was
        // untrustworthy, so there's no remaining path where we describe a
        // real (non-empty), unwritten side from an untrusted manifest.
        let (chunk_id_map, chunk_embeddings_expected) =
            if chunk_actually_dumped || !self.manifest_backed {
                (self.chunk_id_map.clone(), db_chunk_count)
            } else if let Some(prev) = &existing_manifest {
                (prev.chunk_id_map.clone(), prev.chunk_embeddings_expected)
            } else {
                (self.chunk_id_map.clone(), db_chunk_count)
            };

        // Same reasoning for the reflection side, including
        // `active_reflection_count` (also a description of on-disk state,
        // not a live counter — see its field doc).
        let (reflection_id_map, reflection_embeddings_expected, active_reflection_count) =
            if reflection_actually_dumped || !self.manifest_backed {
                (
                    self.reflection_id_map.clone(),
                    db_reflection_count,
                    self.active_reflection_count,
                )
            } else if let Some(prev) = &existing_manifest {
                (
                    prev.reflection_id_map.clone(),
                    prev.reflection_embeddings_expected,
                    prev.active_reflection_count,
                )
            } else {
                (
                    self.reflection_id_map.clone(),
                    db_reflection_count,
                    self.active_reflection_count,
                )
            };

        // Each side's cursor comes from the same source as its id map: this
        // engine for a side it wrote, the previous manifest for one it
        // carried forward.
        let chunk_change_cursor = match &existing_manifest {
            Some(prev) if !(chunk_actually_dumped || !self.manifest_backed) => {
                prev.chunk_change_cursor
            }
            _ => self.chunk_cursor,
        };
        let reflection_change_cursor = match &existing_manifest {
            Some(prev) if !(reflection_actually_dumped || !self.manifest_backed) => {
                prev.reflection_change_cursor
            }
            _ => self.reflection_cursor,
        };

        // Write manifest atomically (tmp + rename)
        let mut manifest = IndexManifest {
            version: MANIFEST_VERSION,
            files: HashMap::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            chunk_id_map,
            reflection_id_map,
            chunk_embeddings_expected,
            reflection_embeddings_expected,
            active_reflection_count,
            chunk_basename,
            reflection_basename,
            epoch: new_epoch,
            chunk_change_cursor,
            reflection_change_cursor,
        };

        for (basename, nonempty, written) in [
            (
                &manifest.chunk_basename,
                !manifest.chunk_id_map.is_empty(),
                chunk_actually_dumped,
            ),
            (
                &manifest.reflection_basename,
                !manifest.reflection_id_map.is_empty(),
                reflection_actually_dumped,
            ),
        ] {
            if nonempty {
                for extension in ["hnsw.graph", "hnsw.data"] {
                    let name = format!("{basename}.{extension}");
                    let integrity = if written {
                        file_integrity(&dir.join(&name))?
                    } else {
                        existing_manifest
                            .as_ref()
                            .and_then(|m| m.files.get(&name))
                            .cloned()
                            .with_context(|| format!("missing integrity metadata for {name}"))?
                    };
                    manifest.files.insert(name, integrity);
                }
            }
        }
        write_manifest_atomically(dir, &manifest)?;
        if !self.manifest_backed {
            // A full rebuild: keep the maintenance generation level with the
            // epoch it published, so it never depends on the manifest surviving.
            write_maintenance_generation(dir, new_epoch)?;
        }

        // Clean numbered generations not referenced by the newly committed manifest.
        cleanup_stale_index_files(dir);

        // Lock is released when lock_file is dropped
        Ok(Published {
            generation: self.generation,
            chunk_changes: self.chunk_changes,
            reflection_changes: self.reflection_changes,
            stale_generation,
            new_epoch,
            basenames: (manifest.chunk_basename, manifest.reflection_basename),
        })
    }

    /// The bookkeeping half of [`Self::dump_to_disk`]: record what
    /// [`Self::publish_to_disk`] published. A side's dirty flag clears only if
    /// that side has not changed since the files were written (a later insert
    /// stays dirty for the next dump); a `published` from a different engine
    /// (a compaction swapped the index in between) is ignored. Otherwise the
    /// same epoch and `manifest_backed` updates `dump_to_disk` always made.
    pub fn settle_publish(&mut self, published: Published) {
        if published.generation != self.generation {
            return;
        }
        if self.chunk_changes == published.chunk_changes {
            self.chunk_dirty = false;
        }
        if self.reflection_changes == published.reflection_changes {
            self.reflection_dirty = false;
        }
        if !published.stale_generation {
            self.settled_chunk_changes = published.chunk_changes;
            self.settled_reflection_changes = published.reflection_changes;
            self.published_basenames = Some(published.basenames.clone());
        }
        let stale_generation = published.stale_generation;
        let new_epoch = published.new_epoch;
        // WP-D medium (second review): do NOT adopt `new_epoch` when this
        // dump was stale. Adopting it (`self.epoch = on_disk_epoch`)
        // used to make `self.epoch == on_disk_epoch` again, so the very
        // NEXT flush would see `stale_generation == false` (the epochs
        // matched) and publish this engine's still-unreloaded,
        // pre-compaction graph/id-maps over the generation it just
        // deferred to — the same ping-pong one flush later. Leaving
        // `self.epoch` at its old (lower) value keeps `stale_generation`
        // true for every future dump from this engine, so it never
        // publishes from memory again until the process reloads a fresh
        // manifest (restart, or a future `Engine::new`). SQLite remains
        // the durable record; the next fresh load's additive backfill
        // recovers this engine's genuine new rows regardless of how many
        // times it deferred here.
        if !stale_generation {
            self.epoch = new_epoch;
        }
        // The manifest we just published (`std::fs::rename` above already
        // succeeded — this line only runs on that success path, never on an
        // early `?` return) now describes this engine's in-memory maps for
        // BOTH sides: the side(s) we actually dumped this call by
        // construction, and any side we carried forward we copied verbatim
        // from a manifest that WAS trustworthy (see `existing_manifest`/
        // `force_full` above) — so after this write, `self.chunk_id_map`/
        // `self.reflection_id_map` are exactly what the manifest on disk
        // says, regardless of whether this engine started out manifest-backed.
        // EXCEPT under `stale_generation`: there, the manifest we just wrote
        // describes the on-disk generation we deferred to, not this
        // engine's own in-memory maps, which still hold whatever this
        // process actually inserted/removed — deliberately left as-is (not
        // reset from the manifest) so this process keeps serving its own
        // superset of content until the epoch race resolves; SQLite is the
        // durable record, and the next fresh load reconciles everything.
        // A rebuilt (`SearchEngine::new`) engine that has never dumped is
        // NOT yet in this state — that's `manifest_only_carries_forward_on_a_manifest_backed_engine`
        // — but one that just published successfully is, from this point on,
        // exactly as trustworthy for a future untouched-side carry-forward as
        // one that loaded a manifest at construction. See the field doc.
        self.manifest_backed = true;
    }

    /// Load HNSW indices from a cached directory.
    /// Returns `Ok(None)` for an invalid cache so the caller can rebuild.
    ///
    /// Validates:
    /// - Manifest version matches
    /// - Chunk/reflection counts match current DB state (staleness detection)
    /// - All required files exist and load successfully
    ///
    /// On full success the engine owns the `HnswIo` objects whose maps its
    /// indexes borrow (see the `mapped` field) and frees them when dropped.
    /// Failed or partially failed loads reclaim them at once.
    /// A missing or invalid cache is `Ok(None)`; lock failures must reach the
    /// caller instead of starting a rebuild while a publisher holds the lock.
    pub fn load_from_disk(
        dir: &Path,
        expected_chunks: usize,
        expected_reflections: usize,
    ) -> Result<Option<Self>> {
        Self::load_from_disk_with_budget(
            dir,
            expected_chunks,
            expected_reflections,
            INDEX_LOCK_TIMEOUT,
        )
    }

    pub(crate) fn load_from_disk_with_budget(
        dir: &Path,
        expected_chunks: usize,
        expected_reflections: usize,
        budget: std::time::Duration,
    ) -> Result<Option<Self>> {
        #[cfg(test)]
        heavy_loads::note();
        let lock = match std::fs::File::open(dir.join("index.lock")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        lock_index(&lock, false, budget)?;
        Ok(Self::load_from_disk_locked(
            dir,
            expected_chunks,
            expected_reflections,
        ))
    }

    /// Serve chunk kNN from the activated USearch generation named by the
    /// `vector_generation` watermark, with everything that changed after the
    /// watermark `seq` held as an exact-scan delta (see [`GenServe`]).
    ///
    /// Loads the reflection hnsw files, the generation and the delta, and
    /// nothing else: the `chunks-*.hnsw.*` files are never opened, read or
    /// hashed, and are left exactly as they are. `Ok(None)` without a
    /// watermark. An `Err` (a generation or reflection file that fails its
    /// checks) leaves the caller to [`Self::load_after_failed_open`].
    pub fn load_with_generation(
        index_dir: &Path,
        storage: &crate::storage::Storage,
        expected_reflections: usize,
    ) -> Result<Option<Self>> {
        Self::load_with_generation_budget(
            index_dir,
            storage,
            expected_reflections,
            INDEX_LOCK_TIMEOUT,
        )
    }

    pub(crate) fn load_with_generation_budget(
        index_dir: &Path,
        storage: &crate::storage::Storage,
        expected_reflections: usize,
        budget: std::time::Duration,
    ) -> Result<Option<Self>> {
        #[cfg(test)]
        heavy_loads::note();
        let Some(watermark) = crate::index_gen::read_watermark(storage)? else {
            return Ok(None);
        };
        Self::load_generation(index_dir, storage, &watermark, expected_reflections, budget)
            .map(Some)
    }

    /// Load only the reflection side of the manifest in `dir`. A missing or
    /// unusable manifest leaves the reflection side empty (the caller's
    /// reconciliation backfills it from SQLite). Damaged reflection files are
    /// an error.
    fn load_reflection_side(
        &mut self,
        dir: &Path,
        expected_reflections: usize,
        lock_held: bool,
    ) -> Result<()> {
        let floor = read_maintenance_generation(dir);
        let manifest = std::fs::read_to_string(dir.join("manifest.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<IndexManifest>(&raw).ok())
            .filter(|manifest| manifest.version == MANIFEST_VERSION && manifest.epoch >= floor);
        let Some(manifest) = manifest else {
            tracing::info!("no usable index manifest: reflections start empty");
            return Ok(());
        };
        let basename = manifest.reflection_basename.as_str();
        anyhow::ensure!(
            Path::new(basename).file_name().and_then(|s| s.to_str()) == Some(basename),
            "invalid index basename"
        );
        let points = manifest.reflection_id_map.len();
        if points > 0 {
            for extension in ["hnsw.graph", "hnsw.data"] {
                let name = format!("{basename}.{extension}");
                let expected = manifest
                    .files
                    .get(&name)
                    .with_context(|| format!("missing integrity metadata for {name}"))?;
                let path = dir.join(&name);
                let metadata = std::fs::symlink_metadata(&path)
                    .with_context(|| format!("checking {}", path.display()))?;
                anyhow::ensure!(
                    metadata.is_file() && metadata.len() == expected.bytes,
                    "index file length or type mismatch: {name}"
                );
                anyhow::ensure!(
                    file_integrity(&path)? == *expected,
                    "index hash mismatch: {name}"
                );
            }
            check_generation_files(dir, basename, points).map_err(|problem| {
                anyhow::anyhow!("reflection generation {basename} damaged: {problem}")
            })?;
        }
        if expected_reflections != manifest.reflection_embeddings_expected {
            tracing::info!(
                cached_reflections = manifest.reflection_embeddings_expected,
                db_reflections = expected_reflections,
                "reflection cache differs from DB — loading + reconciling"
            );
        }
        let use_mmap =
            should_mmap_generation(dir, basename, &default_reflection_basename(), lock_held);
        let mut io = (points > 0).then(|| PendingHnswIo::new(dir, basename, use_mmap));
        let index = if let Some(io) = io.as_mut() {
            match io.load() {
                Ok(hnsw) => hnsw,
                Err(failure) => {
                    log_hnsw_load_failure("reflection", &failure);
                    anyhow::bail!("reflection index failed to load");
                }
            }
        } else {
            Hnsw::new(
                MAX_NB_CONNECTION,
                1_000,
                MAX_LAYER,
                EF_CONSTRUCTION,
                DistCosine {},
            )
        };
        self.vectors_mapped = io.is_some() && use_mmap;
        self.mapped_sources = mapped_source(dir, basename, self.vectors_mapped)
            .into_iter()
            .collect();
        self._mapped = io
            .take()
            .map(PendingHnswIo::into_mapped)
            .into_iter()
            .collect();
        self.reflection_positions = manifest
            .reflection_id_map
            .iter()
            .enumerate()
            .filter(|(_, id)| !id.is_empty())
            .map(|(position, id)| (id.clone(), position))
            .collect();
        self.active_reflection_count = self.reflection_positions.len();
        self.reflection_hashes = index_hashes(&index, points);
        self.reflection_index = index;
        self.reflection_id_map = manifest.reflection_id_map;
        self.reflection_cursor = manifest.reflection_change_cursor;
        self.epoch = manifest.epoch;
        self.manifest_backed = true;
        Ok(())
    }

    fn load_from_disk_locked(
        dir: &Path,
        expected_chunks: usize,
        expected_reflections: usize,
    ) -> Option<Self> {
        // Read and validate manifest
        let manifest_path = dir.join("manifest.json");
        let manifest_data = std::fs::read_to_string(&manifest_path).ok()?;
        let manifest: IndexManifest = serde_json::from_str(&manifest_data).ok()?;

        if manifest.version != MANIFEST_VERSION {
            tracing::info!(
                expected = MANIFEST_VERSION,
                found = manifest.version,
                "index cache version mismatch"
            );
            return None;
        }
        if let Err(error) = verify_manifest_files(dir, &manifest) {
            tracing::warn!(%error, "index integrity mismatch; rebuilding");
            return None;
        }
        // Published from a graph loaded before the last maintenance pass (an
        // older binary that does not read the generation): not to be trusted.
        let floor = read_maintenance_generation(dir);
        if manifest.epoch < floor {
            tracing::info!(
                manifest_epoch = manifest.epoch,
                maintenance_generation = floor,
                "index cache predates the last maintenance pass"
            );
            return None;
        }

        // Staleness in either direction is reconciled by the caller, not here.
        // Chunks and reflections normally only grow, so an ADDITIVE drift (db >
        // cached) is cheap: Engine::new loads this cache and incrementally
        // inserts the few new rows (~ms) instead of rebuilding the whole HNSW
        // (~tens of seconds). This avoids cache thrash when several csr-engine
        // processes import transcripts concurrently.
        //
        // A NEGATIVE drift (db < cached) means rows were deleted since the last
        // dump, so the cache holds orphan (tombstone) vectors. This used to force
        // a synchronous full rebuild here, which is the ~7 min cold-start stall a
        // fresh MCP/hook process cannot afford (Claude Code's CONNECT_TIMEOUT is
        // 30s). Instead: still return the loaded generation. `Engine::new`
        // already runs `blank_orphan_chunks`/`blank_orphan_reflections` against
        // the live DB ids on EVERY cache load (additive or negative) to reconcile
        // exactly this case, and `search_index`/`search_chunks_filtered` overfetch
        // past tombstoned slots so search still returns full pages. A full
        // rebuild only ever runs out-of-band now (daemon consuming the
        // `needs_compaction` marker, or the explicit `rebuild-index` command) —
        // see `Engine::new`'s `orphans_material` handling.
        if expected_chunks < manifest.chunk_embeddings_expected
            || expected_reflections < manifest.reflection_embeddings_expected
        {
            tracing::info!(
                cached_chunks = manifest.chunk_embeddings_expected,
                db_chunks = expected_chunks,
                cached_reflections = manifest.reflection_embeddings_expected,
                db_reflections = expected_reflections,
                "index cache ahead of DB (rows removed) — loading + reconciling tombstones"
            );
        } else if expected_chunks > manifest.chunk_embeddings_expected
            || expected_reflections > manifest.reflection_embeddings_expected
        {
            tracing::info!(
                cached_chunks = manifest.chunk_embeddings_expected,
                db_chunks = expected_chunks,
                cached_reflections = manifest.reflection_embeddings_expected,
                db_reflections = expected_reflections,
                "index cache behind DB — loading + incremental backfill"
            );
        }

        // Hnsw borrows its HnswIo mmap. Keep each allocation owned while loading so
        // failures can reclaim it; leak both only after both loads have succeeded.
        //
        // Gate the load on the SAME emptiness signal `dump_to_disk` used to decide
        // whether it wrote a generation: the persisted id map, NOT the DB row count.
        // `dump_to_disk` writes a generation pair iff `!chunk_id_map.is_empty()`, and
        // serializes that exact map here. `chunk_embeddings_expected` is a DB count
        // captured independently; under concurrent ingestion a dump can record a
        // positive count while its in-memory id map was still empty, so no generation
        // was written. Gating on the DB count would then load whatever legacy canonical
        // `chunks.hnsw.*` files a prior generation left behind and map fresh ids onto
        // those stale vectors. Gating on the id map treats that manifest as empty and
        // rebuilds from the DB instead.
        // This helper is only entered after the shared index lock succeeds.
        let lock_held = true;
        // hnsw_rs exits the process (`std::process::exit(1)`), rather than
        // returning an error, on several damaged-dump paths: a data record it
        // cannot read in heap mode, a pre-format-3 description, a file its
        // mmap path cannot open. Check what can be checked before handing
        // it the files; a damaged generation is rebuilt from SQLite instead.
        for (basename, points) in [
            (&manifest.chunk_basename, manifest.chunk_id_map.len()),
            (
                &manifest.reflection_basename,
                manifest.reflection_id_map.len(),
            ),
        ] {
            if points > 0 {
                if let Err(problem) = check_generation_files(dir, basename, points) {
                    tracing::warn!(basename, problem, "index generation damaged; rebuilding");
                    return None;
                }
            }
        }
        let chunk_use_mmap = should_mmap_generation(
            dir,
            &manifest.chunk_basename,
            &default_chunk_basename(),
            lock_held,
        );
        let mut chunk_io = (!manifest.chunk_id_map.is_empty())
            .then(|| PendingHnswIo::new(dir, &manifest.chunk_basename, chunk_use_mmap));
        let chunk_hnsw = if let Some(io) = chunk_io.as_mut() {
            match io.load() {
                Ok(hnsw) => hnsw,
                Err(failure) => {
                    log_hnsw_load_failure("chunk", &failure);
                    return None;
                }
            }
        } else {
            Hnsw::new(
                MAX_NB_CONNECTION,
                10_000,
                MAX_LAYER,
                EF_CONSTRUCTION,
                DistCosine {},
            )
        };

        // Same reasoning as the chunk index above: gate on the persisted id map, which
        // is what `dump_to_disk` keyed the generation write on, not the DB count.
        let refl_use_mmap = should_mmap_generation(
            dir,
            &manifest.reflection_basename,
            &default_reflection_basename(),
            lock_held,
        );
        let mut refl_io = (!manifest.reflection_id_map.is_empty())
            .then(|| PendingHnswIo::new(dir, &manifest.reflection_basename, refl_use_mmap));
        let refl_hnsw = if let Some(io) = refl_io.as_mut() {
            match io.load() {
                Ok(hnsw) => hnsw,
                Err(failure) => {
                    log_hnsw_load_failure("reflection", &failure);
                    return None;
                }
            }
        } else {
            Hnsw::new(
                MAX_NB_CONNECTION,
                1_000,
                MAX_LAYER,
                EF_CONSTRUCTION,
                DistCosine {},
            )
        };

        // These allocations own mmaps referenced by the returned Hnsw values:
        // the engine keeps them, after its indexes, until it is dropped.
        let vectors_mapped =
            chunk_io.is_some() && chunk_use_mmap || refl_io.is_some() && refl_use_mmap;
        let mapped_sources = [
            mapped_source(
                dir,
                &manifest.chunk_basename,
                chunk_io.is_some() && chunk_use_mmap,
            ),
            mapped_source(
                dir,
                &manifest.reflection_basename,
                refl_io.is_some() && refl_use_mmap,
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mapped: Vec<MappedGeneration> = [chunk_io.take(), refl_io.take()]
            .into_iter()
            .flatten()
            .map(PendingHnswIo::into_mapped)
            .collect();

        // Rebuild live reverse positions without changing the on-disk manifest layout.
        let chunk_positions: HashMap<String, usize> = manifest
            .chunk_id_map
            .iter()
            .enumerate()
            .filter(|(_, id)| !id.is_empty())
            .map(|(position, id)| (id.clone(), position))
            .collect();
        let reflection_positions: HashMap<String, usize> = manifest
            .reflection_id_map
            .iter()
            .enumerate()
            .filter(|(_, id)| !id.is_empty())
            .map(|(position, id)| (id.clone(), position))
            .collect();

        // Use non-blank map count — orphans will be blanked by Engine::new reconciliation
        let active_count = reflection_positions.len();

        let chunk_hashes = index_hashes(&chunk_hnsw, manifest.chunk_id_map.len());
        let reflection_hashes = index_hashes(&refl_hnsw, manifest.reflection_id_map.len());
        Some(Self {
            allow_local_mutations: true,
            chunk_hashes,
            reflection_hashes,
            chunk_index: chunk_hnsw,
            reflection_index: refl_hnsw,
            chunk_id_map: manifest.chunk_id_map,
            reflection_id_map: manifest.reflection_id_map,
            chunk_positions,
            reflection_positions,
            generation: ENGINE_GENERATION.fetch_add(1, Ordering::Relaxed),
            active_reflection_count: active_count,
            chunk_dirty: false,
            reflection_dirty: false,
            chunk_changes: 0,
            reflection_changes: 0,
            settled_chunk_changes: 0,
            settled_reflection_changes: 0,
            chunk_cursor: manifest.chunk_change_cursor,
            reflection_cursor: manifest.reflection_change_cursor,
            manifest_backed: true,
            epoch: manifest.epoch,
            published_basenames: Some((manifest.chunk_basename, manifest.reflection_basename)),
            vectors_mapped,
            proxy: None,
            chunks_unsynced: false,
            _mapped: mapped,
            keepwarm: None,
            mapped_sources,
            rebuilt_at_generation: None,
            chunk_gen: None,
            chunks_awaiting_generation: false,
        })
    }
}

fn vector_hash(vector: &[f32]) -> blake3::Hash {
    // SAFETY: f32 has no padding and the byte slice borrows only initialized vector storage.
    let bytes = unsafe {
        std::slice::from_raw_parts(vector.as_ptr().cast::<u8>(), std::mem::size_of_val(vector))
    };
    blake3::hash(bytes)
}

fn index_hashes(index: &Hnsw<'static, f32, DistCosine>, count: usize) -> Vec<blake3::Hash> {
    if count == 0 {
        return Vec::new();
    }
    let mut hashes = vec![blake3::hash(&[]); count];
    for point in index.get_point_indexation() {
        if let Some(hash) = hashes.get_mut(point.get_origin_id()) {
            *hash = vector_hash(point.get_v());
        }
    }
    hashes
}

/// Graph description magics hnsw_rs 0.3.5 loads without exiting (format 3
/// and 4; format 2 reaches a `process::exit`).
const LOADABLE_GRAPH_MAGICS: [u32; 2] = [0x002a_6771, 0x002a_6779];
/// The data file's leading magic.
const DATA_MAGIC: u32 = 0xa67f_0000;

/// Check a generation's files against what loading `points` points needs:
/// a loadable graph description magic, the data magic, and a data file of
/// exactly `12 + points * (20 + 4 * dimension)` bytes (header: magic +
/// dimension; record: magic, id, length, the f32 vector). `Err` names the
/// first problem.
fn check_generation_files(
    dir: &Path,
    basename: &str,
    points: usize,
) -> std::result::Result<(), String> {
    use std::io::Read;
    let read_head =
        |extension: &str, bytes: usize| -> std::result::Result<(Vec<u8>, u64), String> {
            let path = dir.join(format!("{basename}{extension}"));
            let mut file =
                std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let len = file.metadata().map_err(|e| e.to_string())?.len();
            let mut head = vec![0u8; bytes];
            file.read_exact(&mut head)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Ok((head, len))
        };
    let (graph, _) = read_head(".hnsw.graph", 4)?;
    let magic = u32::from_ne_bytes([graph[0], graph[1], graph[2], graph[3]]);
    if !LOADABLE_GRAPH_MAGICS.contains(&magic) {
        return Err(format!("graph magic {magic:#x} is not a loadable format"));
    }
    let (data, len) = read_head(".hnsw.data", 12)?;
    let magic = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]);
    if magic != DATA_MAGIC {
        return Err(format!("data magic {magic:#x}"));
    }
    let mut dimension = [0u8; 8];
    dimension.copy_from_slice(&data[4..12]);
    let dimension = u64::from_ne_bytes(dimension);
    let expected = dimension
        .checked_mul(4)
        .and_then(|bytes| bytes.checked_add(20))
        .and_then(|record| (points as u64).checked_mul(record))
        .and_then(|records| records.checked_add(12));
    if expected != Some(len) {
        return Err(format!(
            "data file is {len} bytes, {points} points of dimension {dimension} need {expected:?}"
        ));
    }
    Ok(())
}

fn next_generation_basename(dir: &Path, prefix: &str) -> String {
    loop {
        let generation = INDEX_GENERATION.fetch_add(1, Ordering::Relaxed);
        let basename = format!("{prefix}-{}-{generation}", std::process::id());
        let data_path = dir.join(format!("{basename}.hnsw.data"));
        let graph_path = dir.join(format!("{basename}.hnsw.graph"));
        if !data_path.exists() && !graph_path.exists() {
            return basename;
        }
    }
}

fn dump_hnsw_generation(
    index: &Hnsw<'static, f32, DistCosine>,
    dir: &Path,
    prefix: &str,
) -> Result<String> {
    let requested_basename = next_generation_basename(dir, prefix);
    let actual_basename = index.file_dump(dir, &requested_basename)?;
    sync_index_pair(dir, &actual_basename)?;
    Ok(actual_basename)
}

fn sync_index_pair(dir: &Path, basename: &str) -> Result<()> {
    for extension in [".hnsw.data", ".hnsw.graph"] {
        std::fs::File::open(dir.join(format!("{basename}{extension}")))?.sync_all()?;
    }
    Ok(())
}

/// Index-dir file holding the maintenance generation: a counter that only
/// grows and, unlike the manifest's `epoch`, survives manifest invalidation.
/// Every publisher reads it under `index.lock`; an engine whose epoch is below
/// it loaded its graph before a maintenance pass and must never publish from
/// memory again (astra #6: invalidation used to delete the only epoch record,
/// so the pass's rebuild republished epoch 1 and a pre-scrub engine still at 1
/// restored the old vectors).
const MAINTENANCE_GENERATION_FILE: &str = "generation";

/// The maintenance generation recorded in `dir`; 0 when none is.
pub fn read_maintenance_generation(dir: &Path) -> u64 {
    std::fs::read_to_string(dir.join(MAINTENANCE_GENERATION_FILE))
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(0)
}

fn write_maintenance_generation(dir: &Path, generation: u64) -> Result<()> {
    let tmp_path = dir.join(format!("{MAINTENANCE_GENERATION_FILE}.tmp"));
    let mut tmp_file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp_path)?;
    tmp_file.write_all(generation.to_string().as_bytes())?;
    tmp_file.sync_all()?;
    drop(tmp_file);
    std::fs::rename(&tmp_path, dir.join(MAINTENANCE_GENERATION_FILE))?;
    Ok(())
}

/// Before a maintenance pass mutates vectors: raise the maintenance generation
/// past every epoch published so far and remove the manifest, both under
/// `index.lock`, so no engine loaded before the pass can publish its graph
/// again, and an interrupted pass leaves no manifest to trust. Returns the new
/// generation. A timeout leaves the generation unchanged. If the lock file
/// cannot be opened, publishers cannot open it either, so invalidation proceeds.
pub fn invalidate_for_maintenance(dir: &Path) -> Result<u64> {
    let operation = crate::maintenance::shared(dir.parent().unwrap_or(Path::new(".")))?;
    invalidate_for_maintenance_locked(dir, &operation)
}

pub(crate) fn invalidate_for_maintenance_locked(
    dir: &Path,
    operation: &crate::maintenance::SharedLock,
) -> Result<u64> {
    operation.check_directory(dir.parent().unwrap_or(Path::new(".")))?;
    std::fs::create_dir_all(dir)?;
    let lock = match std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("index.lock"))
    {
        Ok(file) => {
            lock_index(&file, true, INDEX_LOCK_TIMEOUT)?;
            Some(file)
        }
        Err(error) => {
            // A publisher cannot open this lock either. Preserve the existing
            // invalidation fallback, but never continue after a lock timeout.
            tracing::warn!(%error, path = %dir.display(), "index lock unavailable; invalidating without it");
            None
        }
    };
    let published = std::fs::read_to_string(dir.join("manifest.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<IndexManifest>(&raw).ok())
        .map_or(0, |manifest| manifest.epoch);
    let generation = read_maintenance_generation(dir).max(published) + 1;
    write_maintenance_generation(dir, generation)?;
    match std::fs::remove_file(dir.join("manifest.json")) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    drop(lock);
    Ok(generation)
}

pub(crate) const INDEX_LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// No index lock may pin maintenance ownership beyond its caller's budget.
pub(crate) fn lock_index(
    file: &std::fs::File,
    exclusive: bool,
    budget: std::time::Duration,
) -> Result<()> {
    let deadline = std::time::Instant::now() + budget;
    loop {
        let result = if exclusive {
            FileExt::try_lock_exclusive(file)
        } else {
            FileExt::try_lock_shared(file)
        };
        match result {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                anyhow::ensure!(
                    !remaining.is_zero(),
                    "timed out acquiring index.lock after {:?}",
                    budget
                );
                std::thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn write_manifest_atomically(dir: &Path, manifest: &IndexManifest) -> Result<()> {
    let manifest_json = serde_json::to_vec_pretty(manifest)?;
    let tmp_path = dir.join("manifest.json.tmp");
    let final_path = dir.join("manifest.json");
    let mut tmp_file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp_path)?;
    tmp_file.write_all(&manifest_json)?;
    tmp_file.sync_all()?;
    drop(tmp_file);
    std::fs::rename(&tmp_path, &final_path)?;
    if let Err(error) = std::fs::File::open(dir).and_then(|directory| directory.sync_all()) {
        tracing::warn!(%error, path = %dir.display(), "failed to fsync index directory");
    }
    Ok(())
}

struct PendingHnswIo {
    io: NonNull<HnswIo>,
}

/// Test-only count of the heavy loads a cheap path must never start: opening
/// the vector index (`SearchEngine::load_from_disk*`, `load_with_generation*`)
/// and loading the embedding model (`EmbeddingEngine::ensure_loaded`). Per
/// thread, so parallel tests cannot see each other's loads. The statusline's
/// `status --compact` asserts it stays at zero.
#[cfg(test)]
pub(crate) mod heavy_loads {
    use std::cell::Cell;

    thread_local! {
        static LOADS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note() {
        LOADS.with(|loads| loads.set(loads.get() + 1));
    }
}

impl PendingHnswIo {
    /// `use_mmap` maps the `.hnsw.data` vectors instead of reading them into the
    /// heap. The returned `Hnsw` then borrows point slices from this `HnswIo`'s
    /// mapping, which is why a fully successful load leaks the `HnswIo` (see `leak`)
    /// so the mapping outlives the process's use of the index. It must only be set
    /// for a numbered generation the caller has already confirmed is mappable — see
    /// `should_mmap_generation`.
    fn new(dir: &Path, basename: &str, use_mmap: bool) -> Self {
        let options = ReloadOptions::new(use_mmap);
        let io = Box::new(HnswIo::new_with_options(dir, basename, options));
        Self {
            io: NonNull::new(Box::into_raw(io)).expect("Box::into_raw never returns null"),
        }
    }

    fn load(&mut self) -> std::result::Result<Hnsw<'static, f32, DistCosine>, HnswLoadFailure> {
        #[cfg(test)]
        HNSW_LOAD_CALLS.with(|calls| calls.set(calls.get() + 1));
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `self` uniquely owns this allocation until `leak`; the pointer
            // remains stable, and a failed/unwound call cannot return a borrowing Hnsw.
            unsafe { self.io.as_mut().load_hnsw::<f32, DistCosine>() }
        }))
        .map_err(HnswLoadFailure::Panic)?
        .map_err(HnswLoadFailure::Error)
    }

    /// Hand the allocation to the engine whose `Hnsw` borrows its map.
    fn into_mapped(self) -> MappedGeneration {
        let this = std::mem::ManuallyDrop::new(self);
        #[cfg(test)]
        LIVE_MAPPED_GENERATIONS.with(|live| live.set(live.get() + 1));
        MappedGeneration(this.io)
    }
}

impl Drop for PendingHnswIo {
    fn drop(&mut self) {
        // SAFETY: no Hnsw escaped when a load returned Err or unwound. At a partial
        // failure, Rust drops any previously loaded Hnsw before its PendingHnswIo.
        unsafe {
            drop(Box::from_raw(self.io.as_ptr()));
        }
    }
}

enum HnswLoadFailure {
    Error(anyhow::Error),
    Panic(Box<dyn std::any::Any + Send>),
}

fn log_hnsw_load_failure(kind: &str, failure: &HnswLoadFailure) {
    match failure {
        HnswLoadFailure::Error(error) => {
            tracing::warn!(%error, index = kind, "failed to load HNSW from cache");
        }
        HnswLoadFailure::Panic(payload) => {
            tracing::warn!(
                panic = panic_payload_message(payload.as_ref()),
                index = kind,
                "panic while loading HNSW from cache"
            );
        }
    }
}
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> &str {
    if let Some(message) = payload.downcast_ref::<&str>() {
        message
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.as_str()
    } else {
        "non-string panic payload"
    }
}
#[cfg(test)]
mod regen_benchmark;
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn test_file_identity(metadata: &std::fs::Metadata) -> u64 {
        use std::os::windows::fs::MetadataExt;
        metadata.creation_time()
    }

    #[test]
    fn reverse_positions_follow_reinsert_and_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut engine = SearchEngine::new(10);
        let original_generation = engine.generation();
        assert_ne!(original_generation, SearchEngine::new(10).generation());
        for _ in 0..2 {
            engine.insert_chunk("chunk".into(), vec![0.1; 384]);
            engine.insert_reflection("reflection".into(), vec![0.2; 384]);
        }
        assert_eq!(
            engine.chunk_slot_count(),
            1,
            "duplicate inserts are skipped"
        );
        assert_eq!(engine.reflection_slot_count(), 1);
        engine.remove_chunk("chunk");
        engine.remove_reflection("reflection");
        engine.insert_chunk("chunk".into(), vec![0.3; 384]);
        engine.insert_reflection("reflection".into(), vec![0.4; 384]);
        assert_eq!(engine.chunk_positions.get("chunk"), Some(&1));
        assert_eq!(engine.reflection_positions.get("reflection"), Some(&1));
        assert_eq!(engine.generation(), original_generation);
        engine.dump_to_disk(dir.path(), 1, 1).unwrap();
        let mut loaded = SearchEngine::load_from_disk(dir.path(), 1, 1)
            .unwrap()
            .unwrap();
        assert_ne!(loaded.generation(), original_generation);
        assert_eq!(loaded.chunk_positions.get("chunk"), Some(&1));
        assert_eq!(loaded.reflection_positions.get("reflection"), Some(&1));
        loaded.remove_chunk("chunk");
        loaded.remove_reflection("reflection");
        // A stale reverse position would blank the old tombstone and leave the
        // reinserted point searchable, even though the live count becomes zero.
        assert!(loaded.chunk_id_map.iter().all(String::is_empty));
        assert!(loaded.reflection_id_map.iter().all(String::is_empty));
        assert_eq!(loaded.chunk_tombstone_count(), 2);
        assert_eq!(loaded.reflection_tombstone_count(), 2);
        loaded.remove_chunk("chunk");
        loaded.remove_reflection("reflection");
        assert_eq!(loaded.chunk_tombstone_count(), 2);
        assert_eq!(loaded.reflection_tombstone_count(), 2);
        loaded.insert_chunk("chunk".into(), vec![0.5; 384]);
        loaded.insert_reflection("reflection".into(), vec![0.6; 384]);
        assert_eq!(loaded.blank_orphan_chunks(&HashSet::new()), 1);
        assert_eq!(loaded.blank_orphan_reflections(&HashSet::new()), 1);
        assert!(!loaded.has_chunk("chunk"));
        assert!(!loaded.has_reflection("reflection"));
        assert_eq!(loaded.chunk_tombstone_count(), 3);
        assert_eq!(loaded.reflection_tombstone_count(), 3);
    }

    // Build `n` deterministic 384-dim unit-ish vectors keyed by index.
    fn synthetic_vectors(n: usize) -> Vec<Vec<f32>> {
        // Well-separated deterministic vectors: a per-(i,j) hash decorrelates each
        // vector from every other one, so a query's exact self-match is an unambiguous
        // nearest neighbour. The earlier smooth-sinusoid scheme made consecutive
        // vectors near-collinear; approximate HNSW recall for a self-query then hinged
        // on float-summation order, which differs across platforms (top-1 self-match
        // held on macOS but not Linux CI). Values are zero-mean so the cosine
        // similarity between distinct vectors sits near 0.
        (0..n)
            .map(|i| {
                (0..384)
                    .map(|j| {
                        let h = ((i as f32 + 1.0) * 12.9898 + (j as f32 + 1.0) * 78.233).sin()
                            * 43758.547;
                        (h - h.floor()) - 0.5
                    })
                    .collect()
            })
            .collect()
    }

    /// Verify a self-query against an index built from `synthetic_vectors`, in two
    /// parts, for indexes large enough (> `EXACT_SCAN_THRESHOLD`) that `search_chunks`
    /// walks the approximate HNSW graph rather than exact-scanning:
    ///
    ///  1. A DETERMINISTIC structural check on the real `search_chunks` (approximate)
    ///     path: non-empty, every returned id was actually inserted (`has_chunk`), every
    ///     score is a plausible cosine similarity. This still walks the graph traversal
    ///     end to end — including through the mmap where applicable — so it keeps
    ///     catching what approximate search needs to protect against: a failed/empty
    ///     load, a torn or truncated read, a panic/abort on corrupt graph data, or
    ///     garbage ids leaking through.
    ///  2. The exact top-1 IDENTITY check via the private `exact_scan` helper (the same
    ///     one `search_chunks` itself falls back to for small/filtered corpora),
    ///     bypassing HNSW's approximate graph traversal entirely.
    ///
    /// Part 2 exists, and part 1 is not itself an identity check, because of a measured
    /// property of this corpus: `synthetic_vectors` (see its doc comment) produces
    /// near-orthogonal vectors — every pair of DISTINCT points sits around cosine
    /// 0.1-0.15 — so there is no "getting warmer" gradient for HNSW's greedy descent to
    /// follow toward a query's own point once the walk starts elsewhere. hnsw_rs also
    /// seeds its level-assignment RNG from OS entropy per process (`StdRng::from_os_rng`
    /// in `hnsw_rs::hnsw`), so the graph topology — and therefore which points a
    /// bounded-width beam search actually reaches — differs every run. Measured directly
    /// on this corpus (300 independent build+reload trials of a 500-point self-query):
    /// ~3% of runs missed the exact self-match via `search_chunks`, by a wide score
    /// margin every time (true cosine ~1.0 vs ~0.1-0.15 for the wrong top-1) — never a
    /// near-duplicate tie, never wrong/stale/corrupted data (the `has_chunk` check in
    /// part 1 and the exact scan in part 2 both confirm the id map and vector are
    /// correct). That is bounded, expected ANN behaviour on this intentionally
    /// unstructured corpus, not a defect in the code under test, so the strict identity
    /// assertion belongs on the exact scan, not on `search_chunks`'s approximate result.
    fn assert_self_query_correct(
        engine: &SearchEngine,
        query: &[f32],
        expected_id: &str,
        limit: usize,
        min_score: f32,
    ) {
        let approx = engine.search_chunks(query, limit, min_score);
        assert!(
            !approx.is_empty(),
            "approximate search_chunks returned no results querying {expected_id}'s own vector"
        );
        for r in &approx {
            assert!(
                engine.has_chunk(&r.id),
                "search_chunks returned an id that was never inserted (or was removed): {}",
                r.id
            );
            assert!(
                (-1.0001..=1.0001).contains(&r.score),
                "search_chunks returned an implausible cosine score {} for id {}",
                r.score,
                r.id
            );
        }

        let exact = SearchEngine::exact_scan(
            &engine.chunk_index,
            &engine.chunk_id_map,
            query,
            limit,
            min_score,
            None,
        );
        assert_eq!(
            exact.first().map(|r| r.id.as_str()),
            Some(expected_id),
            "exact scan must find {expected_id} as its own nearest neighbour"
        );
    }

    // The core PR2 safety property: a process holding an mmap-backed generation keeps
    // serving correct results after ANOTHER process publishes a new generation and
    // `cleanup_stale_index_files` unlinks the older one. On unix the inode and its
    // pages survive until the last mapping is dropped, so the mapped reads stay valid.
    // This is what makes turning mmap on safe under concurrent csr-engine processes.
    #[cfg(unix)]
    #[test]
    fn mmap_backed_index_survives_concurrent_generation_cleanup() {
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path();

        // Generation 1: 300 chunks (> EXACT_SCAN_THRESHOLD, so search walks the HNSW
        // graph and reads vectors through the mmap rather than exact-scanning).
        let vecs = synthetic_vectors(300);
        let mut writer = SearchEngine::new(400);
        for (i, v) in vecs.iter().enumerate() {
            writer.insert_chunk(format!("c{i}"), v.clone());
        }
        writer.dump_to_disk(dir, 300, 0).unwrap();

        // A reader loads generation 1 mmap-backed (leaks an HnswIo holding the map).
        let reader = SearchEngine::load_from_disk(dir, 300, 0)
            .unwrap()
            .expect("load generation 1");
        let gen1_data = {
            let manifest: IndexManifest =
                serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap();
            dir.join(format!("{}.hnsw.data", manifest.chunk_basename))
        };
        assert!(gen1_data.exists(), "generation 1 data file should exist");
        // The generation must be numbered so `should_mmap_generation` mapped it (a
        // canonical basename would be heap-loaded and this test would not exercise mmap).
        let gen1_basename = gen1_data
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
            .trim_end_matches(".hnsw.data")
            .to_string();
        assert!(
            gen1_basename.starts_with("chunks-"),
            "expected a numbered generation, got {gen1_basename}"
        );
        assert!(
            should_mmap_generation(dir, &gen1_basename, &default_chunk_basename(), true),
            "generation 1 should be mmap-backed"
        );

        // Sanity: the mmap-backed reader returns the self-match with a near-1.0 score.
        assert_self_query_correct(&reader, &vecs[142], "c142", 5, 0.1);

        // Another process publishes generation 2 (500 chunks). dump_to_disk commits the
        // new manifest and runs cleanup, which unlinks generation 1's numbered files.
        let vecs2 = synthetic_vectors(500);
        let mut publisher = SearchEngine::new(600);
        for (i, v) in vecs2.iter().enumerate() {
            publisher.insert_chunk(format!("c{i}"), v.clone());
        }
        publisher.dump_to_disk(dir, 500, 0).unwrap();
        assert!(
            !gen1_data.exists(),
            "cleanup should have unlinked generation 1's data file"
        );

        // The still-mapped reader must keep returning correct results after the unlink.
        assert_self_query_correct(&reader, &vecs[142], "c142", 5, 0.1);
        // A vector that only differs slightly should still resolve to its own id.
        assert_self_query_correct(&reader, &vecs[7], "c7", 3, 0.1);

        // And a fresh load now picks up generation 2, including the newer ids.
        let reloaded = SearchEngine::load_from_disk(dir, 500, 0)
            .unwrap()
            .expect("load generation 2");
        assert!(reloaded.has_chunk("c499"));
        assert!(reloaded.has_chunk("c142"));
        // c499 is the boundary point most exposed to approximate-search recall variance
        // (see `assert_self_query_correct`'s doc comment for why and the measured rate).
        assert_self_query_correct(&reloaded, &vecs2[499], "c499", 3, 0.1);
    }
}
