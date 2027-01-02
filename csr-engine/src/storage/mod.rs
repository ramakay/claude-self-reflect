pub mod ancestry;
pub mod artifact_backfill;
pub mod artifact_provenance;
pub mod assertions;
pub mod chunk_binding;
pub(crate) mod chunk_keyword;
pub mod codegraph;
mod csr_text;
pub mod dream_attribution;
pub mod dream_backfill;
pub mod dream_clusters;
pub mod dream_delivery;
pub mod dream_items;
pub mod dream_report;
pub(crate) mod echo_sources;
pub(crate) mod embedding_changes;
pub mod handoff_marker;
pub mod identifier_postings;
pub mod integrity;
pub mod intent_events;
pub mod learnt_feeds;
pub mod legacy_frontier;
pub mod migrations;
pub mod queries;
pub mod queued_prompts;
mod read_cache;
pub mod recap_feeds;
pub(crate) mod role_lookup8;
pub mod setup;
pub mod sidechain_provenance;
pub mod status_pool;
pub mod trained_rerank;
pub mod transcript_mirror;
pub mod usage_reservation;
pub mod vocabulary;
pub mod witness_ledger;
pub mod witness_verdicts;

pub use queries::{
    NarrativeUsageRow, NarrativeUsageSummary, RatificationScoreRow, ResolutionEntry,
};
use read_cache::read_path_pragmas;
pub use read_cache::{set_read_cache_kib, DEFAULT_READ_CACHE_KIB, MCP_READ_CACHE_KIB};

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::import::{ConversationChunk, CsrSuppressionStats};

/// How long a storage connection waits for another writer before SQLITE_BUSY.
pub(crate) const DEFAULT_BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// SQLite storage with FTS5 for full-text search.
/// Thread-safe via Mutex around the Connection.
pub struct Storage {
    conn: GuardedConnection,
    /// Process-unique identity of this open store and its explicitly derived
    /// reader lanes. Addresses can be reused immediately after a store closes.
    cache_identity: u64,
    keyword_cache: chunk_keyword::KeywordCache,
    /// Frame terms measured over this store's reflections (see
    /// `injection::specificity`), with when they were measured.
    common_terms: std::sync::Arc<vocabulary::CommonTermsCache>,
    /// Whether a measurement made here is written to meta for other
    /// processes. The prompt lane never writes: a write waits behind the
    /// daemon's transactions, and the lane's mutex is the render's.
    vocabulary_writes: bool,
}

fn next_cache_identity() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// v3: the count means CSR text labeled by the grammar detector, not text
/// removed or proven (v2); an older measurement is never read as this one.
const CONTAMINATION_META_KEY: &str = "contamination_measurement_v3";

/// CSR text the detector labels, in conversations and in chunks. Nothing is
/// removed or rewritten for being counted here.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct ContaminationMeasurement {
    /// Conversations holding at least one labeled chunk.
    pub conversations: usize,
    /// Chunks the detector labels `[CSR text]`.
    pub chunks: usize,
    pub total_conversations: usize,
    /// `conversations` as a share of `total_conversations`.
    pub pct: f64,
    pub last_measured: String,
}

/// The conversations behind a [`ContaminationMeasurement`], each with the first
/// reason it was labeled for.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ContaminationCensus {
    pub conversations: Vec<(String, String)>,
    pub chunks: usize,
    pub total_conversations: usize,
}

/// All access to a writable connection participates in maintenance exclusion.
/// Read-only and in-memory stores need no file lock.
struct GuardedConnection {
    inner: Mutex<Connection>,
    data_dir: Option<PathBuf>,
    maintenance: Option<crate::maintenance::MaintenanceLock>,
}

impl GuardedConnection {
    // Outer None is contention; inner None means this store needs no lock.
    fn try_operation_lock(&self) -> Result<Option<Option<crate::maintenance::SharedLock>>> {
        match self.data_dir.as_deref() {
            None => Ok(Some(None)),
            Some(dir) => match &self.maintenance {
                Some(owner) => Ok(Some(Some(owner.operation(dir)?))),
                None => Ok(crate::maintenance::try_shared(dir)?.map(Some)),
            },
        }
    }

    fn operation_lock(&self) -> Result<Option<crate::maintenance::SharedLock>> {
        self.try_operation_lock()?
            .context("maintenance in progress, retry when it ends")
    }

    fn lock(&self) -> Result<LockedConnection<'_>> {
        #[cfg(test)]
        lock_probe::fire();
        let operation = self.operation_lock()?;
        let conn = self
            .inner
            .lock()
            .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        Ok(LockedConnection {
            conn,
            _operation: operation,
        })
    }
}

/// Test seam: run a closure each time this thread asks for the connection, so a
/// test can see what else the thread holds at that moment (an index write guard).
#[cfg(test)]
pub(crate) mod lock_probe {
    use std::cell::RefCell;

    thread_local! {
        static PROBE: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    }

    type ApplyHook = Box<dyn FnMut(&[String])>;

    thread_local! {
        static BEFORE_INDEX_APPLY: RefCell<Option<ApplyHook>> =
            const { RefCell::new(None) };
    }

    thread_local! {
        static FENCE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static BEFORE_REFLECTION_APPLY: RefCell<Option<ApplyHook>> =
            const { RefCell::new(None) };
    }

    pub(super) fn fence_read_fails() -> bool {
        FENCE_FAILS.with(|f| f.get())
    }

    pub(crate) fn before_reflection_apply(id: &str) {
        let hook = BEFORE_REFLECTION_APPLY.with(|slot| slot.borrow_mut().take());
        if let Some(mut hook) = hook {
            hook(&[id.to_string()]);
            BEFORE_REFLECTION_APPLY.with(|slot| *slot.borrow_mut() = Some(hook));
        }
    }

    pub(crate) fn before_index_apply(ids: &[String]) {
        // Taken out while it runs: the hook itself calls storage.
        let hook = BEFORE_INDEX_APPLY.with(|slot| slot.borrow_mut().take());
        if let Some(mut hook) = hook {
            hook(ids);
            BEFORE_INDEX_APPLY.with(|slot| *slot.borrow_mut() = Some(hook));
        }
    }

    pub(super) fn fire() {
        PROBE.with(|slot| {
            if let Some(probe) = slot.borrow().as_ref() {
                probe();
            }
        });
    }
}

/// A database operation retains its file lock until the connection is released.
struct LockedConnection<'a> {
    conn: std::sync::MutexGuard<'a, Connection>,
    _operation: Option<crate::maintenance::SharedLock>,
}

impl std::ops::Deref for LockedConnection<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl std::ops::DerefMut for LockedConnection<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

impl Storage {
    pub(crate) fn cache_identity(&self) -> u64 {
        self.cache_identity
    }

    pub(crate) fn try_operation_lock(
        &self,
    ) -> Result<Option<Option<crate::maintenance::SharedLock>>> {
        self.conn.try_operation_lock()
    }

    /// Hold shared exclusion for an entire operation, including its index updates.
    pub(crate) fn operation_lock(&self) -> Result<Option<crate::maintenance::SharedLock>> {
        self.conn.operation_lock()
    }

    /// Use this store's explicit maintenance ownership when publishing its index.
    pub(crate) fn publication_lock(
        &self,
        index_dir: &Path,
    ) -> Result<crate::maintenance::SharedLock> {
        let dir = index_dir.parent().unwrap_or(Path::new("."));
        match &self.conn.maintenance {
            Some(owner) => owner.operation(dir),
            None => crate::maintenance::shared(dir),
        }
    }

    pub fn insert_resolutions_with_confirmation(
        &self,
        chunk_ids: &[String],
        status: &str,
        evidence: &str,
        claim: Option<&str>,
        confirmation: Option<&crate::provenance::ResolutionConfirmation>,
    ) -> Result<(usize, &'static str)> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            let result = queries::append_resolutions_with_confirmation(
                &tx,
                chunk_ids,
                status,
                evidence,
                claim,
                confirmation,
            )?;
            assertions::upsert_resolution_assertions(&tx, chunk_ids)?;
            tx.commit()?;
            Ok(result)
        })
    }
    /// Run an internal read or write operation while holding the SQLite mutex.
    ///
    /// Kept crate-private so diagnostics can take consistent multi-table
    /// snapshots without exposing the raw connection as part of the public API.
    pub(crate) fn with_connection<T>(
        &self,
        operation: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        operation(&conn)
    }

    /// Open (or create) the database at the given path.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_maintenance(path, None)
    }

    pub(crate) fn open_with_maintenance(
        path: &Path,
        maintenance: Option<&crate::maintenance::MaintenanceLock>,
    ) -> Result<Self> {
        let data_dir = path.parent().unwrap_or(Path::new("."));
        let _operation = match maintenance {
            Some(lock) => lock.operation(data_dir)?,
            None => crate::maintenance::shared(data_dir)?,
        };
        // Its pragmas, and the migrations by one program at a time.
        let conn = setup::open(path)?;
        Ok(Self {
            cache_identity: next_cache_identity(),
            conn: GuardedConnection {
                inner: Mutex::new(conn),
                data_dir: Some(data_dir.to_path_buf()),
                maintenance: maintenance.cloned(),
            },
            keyword_cache: Default::default(),
            common_terms: Default::default(),
            vocabulary_writes: true,
        })
    }

    /// How long the prompt lane waits for another writer. It is the lane's
    /// busy timeout for good, not only while a render is built: the lane's
    /// mutex belongs to the next render, so nothing may hold it for the
    /// 5 s other connections wait (`DEFAULT_BUSY_TIMEOUT`). A write that cannot
    /// start in this time is skipped. The writes that must not be lost, the
    /// receipts after delivery and the release of a dream claim, go through
    /// the daemon's connection instead (see `prompt_transport`).
    pub(crate) const PROMPT_LANE_BUSY_TIMEOUT: std::time::Duration =
        std::time::Duration::from_millis(250);

    /// A second connection to this database for the prompt render path.
    ///
    /// Every method on a `Storage` takes one `Mutex<Connection>`, and the
    /// daemon's background loops hold it across whole statements: a pass of
    /// `get_unenriched_conversations` or the graph drain's `rank_rows` runs for
    /// seconds on a multi-GB file. A prompt render queued on that mutex until
    /// the 800 ms request budget expired and the hook injected nothing (a
    /// `sample` of the daemon during three consecutive capped prompts showed the
    /// render thread parked in `GuardedConnection::lock` for all of the
    /// window). WAL readers never wait for a writer, so a render on its own
    /// connection only ever waits for other renders, which are single-flight.
    ///
    /// No migrations run here: the connection opened from `self` already did.
    /// `None` for an in-memory store, which has no file to open a second time.
    pub(crate) fn open_prompt_lane(&self) -> Result<Option<Self>> {
        self.open_lane(OpenFlags::SQLITE_OPEN_READ_WRITE, false)
    }

    /// [`Self::open_prompt_lane`] for a reader that never writes: the recall
    /// lanes (keyword legs, verdict reads, the synthetic-content scan). Opened
    /// `SQLITE_OPEN_READ_ONLY`, so a stray write fails instead of queueing
    /// behind the daemon; the WAL file is read the same way.
    pub(crate) fn open_read_lane(&self) -> Result<Option<Self>> {
        self.open_lane(OpenFlags::SQLITE_OPEN_READ_ONLY, false)
    }

    fn open_lane(&self, access: OpenFlags, share_keywords: bool) -> Result<Option<Self>> {
        let data_dir = self.conn.data_dir.clone();
        if data_dir.is_none() && !share_keywords {
            return Ok(None);
        }
        let path = {
            let owner = self
                .conn
                .inner
                .lock()
                .map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            match owner.path() {
                Some(path) if !path.is_empty() => PathBuf::from(path),
                _ => return Ok(None),
            }
        };
        let conn = Connection::open_with_flags(
            path,
            access | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(Self::PROMPT_LANE_BUSY_TIMEOUT)?;
        let Some(keyword_cache) = self.lane_keyword_cache(&conn, share_keywords)? else {
            return Ok(None);
        };
        conn.execute_batch(
            "PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;",
        )?;
        conn.execute_batch(&read_path_pragmas())?;
        Ok(Some(Self {
            cache_identity: self.cache_identity,
            conn: GuardedConnection {
                inner: Mutex::new(conn),
                data_dir,
                maintenance: self.conn.maintenance.clone(),
            },
            keyword_cache,
            // One cache for both connections: the daemon's refresh publishes
            // here and a render only ever reads it.
            common_terms: self.common_terms.clone(),
            vocabulary_writes: false,
        }))
    }

    /// Open an existing database without running migrations or permitting writes.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(DEFAULT_BUSY_TIMEOUT)?;
        Ok(Self {
            cache_identity: next_cache_identity(),
            conn: GuardedConnection {
                inner: Mutex::new(conn),
                data_dir: None,
                maintenance: None,
            },
            keyword_cache: Default::default(),
            common_terms: Default::default(),
            vocabulary_writes: true,
        })
    }

    /// Open an in-memory database (for tests).
    pub fn open_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA recursive_triggers=ON;")?;
        migrations::run(&conn)?;
        Ok(Self {
            cache_identity: next_cache_identity(),
            conn: GuardedConnection {
                inner: Mutex::new(conn),
                data_dir: None,
                maintenance: None,
            },
            keyword_cache: Default::default(),
            common_terms: Default::default(),
            vocabulary_writes: true,
        })
    }

    pub fn insert_intent_events(
        &self,
        events: &[crate::transcript::intent_events::IntentEvent],
    ) -> Result<usize> {
        let inputs = artifact_backfill::prepare_intent_inputs(self, events);
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let savepoint = conn.unchecked_transaction()?;
        let count = intent_events::insert_with_inputs(&savepoint, events, &inputs)?;
        savepoint.commit()?;
        Ok(count)
    }

    pub fn list_intent_events(
        &self,
        project: Option<&str>,
        since: Option<&str>,
    ) -> Result<Vec<crate::transcript::intent_events::IntentEvent>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        intent_events::list(&conn, project, since)
    }

    pub fn count_intent_events(&self, project: Option<&str>, since: Option<&str>) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        intent_events::count(&conn, project, since)
    }

    pub fn count_correction_redirect_events_since(&self, since: &str) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM intent_events
             WHERE kind IN ('correction', 'redirect')
               AND julianday(ts) >= julianday(?1)",
            [since],
            |row| row.get(0),
        )?)
    }

    pub fn dream_counts_by_category(&self) -> Result<(i64, i64, i64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.query_row(
            "SELECT
                COALESCE(SUM(CASE WHEN category = 'unfinished' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN category = 'strategy' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN category = 'supersession' THEN 1 ELSE 0 END), 0)
             FROM dreams_v1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(Into::into)
    }

    /// `dreams_v1` rows created at or after `since` (`YYYY-MM-DD HH:MM:SS`
    /// UTC, the form `created_at` is stored in).
    pub fn count_dreams_since(&self, since: &str) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.query_row(
            "SELECT COUNT(*) FROM dreams_v1 WHERE created_at >= ?1",
            [since],
            |row| row.get(0),
        )
        .map_err(Into::into)
    }

    pub fn count_session_intent_events(
        &self,
        session_id: &str,
        kind: crate::transcript::intent_events::IntentEventKind,
    ) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        intent_events::count_session_kind(&conn, session_id, kind)
    }

    // ─── Chunk operations ───

    pub fn insert_chunk(&self, chunk: &ConversationChunk, embedding: &[f32]) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::insert_chunk(&conn, chunk, embedding)
    }

    pub fn load_all_chunk_vectors(&self) -> Result<Vec<(String, Vec<f32>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::load_all_chunk_vectors(&conn)
    }

    /// Upsert provenance (author, source conv, supersession) for a chunk.
    pub fn insert_chunk_provenance(
        &self,
        chunk_id: &str,
        prov: &crate::provenance::ChunkProvenance,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::insert_chunk_provenance(&conn, chunk_id, prov)
    }

    pub fn replace_chunk_evidence(
        &self,
        evidence: &crate::provenance::ChunkEvidence,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::replace_chunk_evidence(&conn, evidence)
    }

    pub fn replace_chunk_evidence_batch(
        &self,
        evidence: &[crate::provenance::ChunkEvidence],
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::replace_chunk_evidence_batch(&conn, evidence)
    }

    pub fn insert_provenance_event(
        &self,
        event: &crate::provenance::ProvenanceEvent,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::insert_provenance_event(&conn, event)
    }

    pub(crate) fn parent_provenance_context(
        &self,
        conversation_id: &str,
        message_key: Option<&str>,
    ) -> Result<crate::import::ParentContext> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::parent_provenance_context(&conn, conversation_id, message_key)
    }

    /// The cached floor and tool-result share of many chunks in one query.
    /// Cached columns only: retrieval must never join the event tables.
    pub fn chunk_trust_and_tool_share(
        &self,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, (crate::provenance::TrustTier, Option<f64>)>>
    {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::chunk_trust_and_tool_share(&conn, ids)
    }

    /// Read only the cached chunk floor. Retrieval must never join the event
    /// tables on its hot path.
    pub fn get_chunk_min_trust(&self, chunk_id: &str) -> Result<crate::provenance::TrustTier> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_min_trust(&conn, chunk_id)
    }

    pub fn list_chunks_missing_spans(
        &self,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<queries::ProvenanceBackfillRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_chunks_missing_spans(&conn, after_id, limit)
    }

    pub fn provenance_coverage(&self) -> Result<(i64, i64, i64, Option<f64>)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::provenance_coverage(&conn)
    }

    pub(crate) fn list_provenance_backfill_candidates(
        &self,
        after: Option<(&str, &str)>,
        limit: usize,
        retry: bool,
    ) -> Result<Vec<queries::ProvenanceBackfillRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_provenance_backfill_candidates(&conn, after, limit, retry)
    }

    pub fn provenance_tier_histogram(&self) -> Result<Vec<(crate::provenance::TrustTier, i64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::provenance_tier_histogram(&conn)
    }

    pub fn provenance_failure_counts(&self) -> Result<[i64; 3]> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::provenance_failure_counts(&conn)
    }

    /// Fetch provenance for a chunk, if recorded.
    pub fn get_chunk_provenance(
        &self,
        chunk_id: &str,
    ) -> Result<Option<crate::provenance::ChunkProvenance>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_provenance(&conn, chunk_id)
    }

    /// Provenance for many chunks in one statement. A missing id has no key; a
    /// batch error is an empty map (the caller reads each id as `None`).
    pub fn get_chunk_provenance_many(
        &self,
        ids: &[&str],
    ) -> Result<std::collections::HashMap<String, crate::provenance::ChunkProvenance>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_provenance_many(&conn, ids)
    }

    /// The session that ran conversation `conversation_id` (a subagent's
    /// parent), if provenance records one.
    pub fn parent_session_of_conversation(&self, conversation_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::parent_session_of_conversation(&conn, conversation_id)
    }

    /// Upsert a derivation-ledger entry (Pillar 1).
    pub fn upsert_ledger_entry(&self, entry: &crate::ledger::LedgerEntry) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::upsert_ledger_entry(&conn, entry)
    }

    /// Fetch ledger entries for an exact {repo, branch, user} scope.
    pub fn get_ledger_entries(
        &self,
        scope: &crate::ledger::Scope,
        limit: usize,
    ) -> Result<Vec<crate::ledger::LedgerEntry>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_ledger_entries(&conn, scope, limit as i64)
    }

    /// Increment a ledger entry's reuse counter (governor signal, Pillar 4).
    pub fn increment_ledger_reuse(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::increment_ledger_reuse(&conn, id)
    }

    pub fn get_chunks_by_ids(&self, ids: &[String]) -> Result<Vec<ConversationChunk>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunks_by_ids(&conn, ids)
    }

    /// Like [`Self::get_chunks_by_ids`], but resolves each chunk's true author
    /// via a `LEFT JOIN` on `chunk_provenance` instead of defaulting to
    /// `Speaker::ToolResult`. Needed by callers that filter on
    /// `ConversationChunk::author` — e.g. ratification's `build_digest`, which
    /// prioritizes `Speaker::User` turns and silently degraded to head/tail
    /// sampling in production without this (author lives outside `chunks`).
    pub fn get_chunks_by_ids_with_provenance(
        &self,
        ids: &[String],
    ) -> Result<Vec<ConversationChunk>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunks_by_ids_with_provenance(&conn, ids)
    }

    /// The chunks, among `chunks`, whose text a CSR formatter's grammar matches
    /// and that can carry CSR text at all: the one question search, hooks and
    /// status ask. A chunk read from the chunks table carries the default
    /// author, so the true author is read from `chunk_provenance` here (one
    /// batched query). Read-only; nothing stored changes.
    pub fn csr_text_hits(
        &self,
        chunks: &[ConversationChunk],
    ) -> std::collections::HashMap<String, crate::import::contamination::Hit> {
        use crate::provenance::Speaker;
        let unresolved: Vec<String> = chunks
            .iter()
            .filter(|chunk| chunk.author == Speaker::ToolResult)
            .map(|chunk| chunk.id.clone())
            .collect();
        let authors = if unresolved.is_empty() {
            std::collections::HashMap::new()
        } else {
            self.conn
                .lock()
                .ok()
                .and_then(|conn| queries::chunk_authors(&conn, &unresolved).ok())
                .unwrap_or_default()
        };
        chunks
            .iter()
            .filter_map(|chunk| {
                // A chunk that carries its own author keeps it; one read from the
                // chunks table carries the default, so its author is the
                // provenance row's, or unknown when it has none (a legacy chunk).
                let author = if chunk.author == Speaker::ToolResult {
                    authors.get(&chunk.id).copied()
                } else {
                    Some(chunk.author)
                };
                crate::import::contamination::text_hit(
                    &chunk.conversation_id,
                    author,
                    &chunk.content,
                )
                .map(|hit| (chunk.id.clone(), hit))
            })
            .collect()
    }

    // ─── Reflection operations ───

    pub fn insert_reflection(
        &self,
        id: &str,
        content: &str,
        tags: &[String],
        embedding: &[f32],
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.unchecked_transaction()?;
        queries::insert_reflection(&tx, id, content, tags, embedding)?;
        // A replaced body invalidates every snapshot of this row; a fresh id
        // has no dependents and this is a single indexed lookup.
        artifact_provenance::lower_from(&tx, &[("reflection", id)], &[])?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_all_chunk_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::load_all_chunk_ids(&conn)
    }

    pub fn load_all_reflection_ids(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::load_all_reflection_ids(&conn)
    }

    pub fn load_all_reflection_vectors(&self) -> Result<Vec<(String, Vec<f32>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::load_all_reflection_vectors(&conn)
    }

    /// Many reflections in one statement; a missing or ledger id has no key.
    pub fn get_reflections_by_ids(
        &self,
        ids: &[&str],
    ) -> Result<std::collections::HashMap<String, queries::ReflectionBody>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_reflections_by_ids(&conn, ids)
    }

    pub fn get_reflection_by_id(&self, id: &str) -> Result<Option<(String, Vec<String>, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_reflection_by_id(&conn, id)
    }

    // ─── Project filtering ───

    pub fn get_chunk_ids_for_project(&self, project: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_ids_for_project(&conn, project)
    }

    pub fn get_chunks_by_project(
        &self,
        project: &str,
        limit: usize,
    ) -> Result<Vec<ConversationChunk>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunks_by_project(&conn, project, limit)
    }

    // ─── Temporal queries ───

    pub fn get_recent_chunks(
        &self,
        limit: usize,
        project: Option<&str>,
    ) -> Result<Vec<ConversationChunk>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_recent_chunks(&conn, limit, project)
    }

    pub fn get_recent_sessions(
        &self,
        limit: usize,
        project: Option<&str>,
    ) -> Result<Vec<queries::SessionInfo>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_recent_sessions(&conn, limit, project)
    }

    /// See `queries::get_most_recent_interactive_session`.
    pub fn get_most_recent_interactive_session(
        &self,
        project: &str,
    ) -> Result<Option<queries::SessionInfo>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_most_recent_interactive_session(&conn, project)
    }

    pub fn get_most_recent_session(&self, project: &str) -> Result<Option<queries::SessionInfo>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_most_recent_session(&conn, project)
    }

    /// The newest chunk's conversation and timestamp for `project` (see
    /// [`queries::latest_chunk_in_project`]).
    pub fn latest_chunk_in_project(&self, project: &str) -> Result<Option<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::latest_chunk_in_project(&conn, project)
    }

    pub fn get_chunks_in_timerange(
        &self,
        start: &str,
        end: &str,
        project: Option<&str>,
    ) -> Result<Vec<ConversationChunk>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunks_in_timerange(&conn, start, end, project)
    }

    pub fn get_chunk_ids_in_timerange(
        &self,
        start: &str,
        end: &str,
        project: Option<&str>,
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_ids_in_timerange(&conn, start, end, project)
    }

    /// The newest row ids of the two verdict tables, `(resolution_ledger,
    /// witness_verdicts)`: both are append-only, so the pair changes when a
    /// verdict is recorded, by this process or another. Two cheap index reads.
    /// If they cannot be read the pair is never the same twice, so nothing
    /// keyed on it is reused.
    pub fn verdict_generation(&self) -> (i64, i64) {
        let read = || -> Result<(i64, i64)> {
            let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            Ok(conn.query_row(
                "SELECT (SELECT COALESCE(MAX(id), 0) FROM resolution_ledger),
                        (SELECT COALESCE(MAX(id), 0) FROM witness_verdicts)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        };
        read().unwrap_or_else(|_| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos() as i64);
            (-nanos.max(1), 0)
        })
    }

    /// [`Self::fts5_search`] for a ready-made FTS5 match expression.
    pub fn fts5_search_expr(
        &self,
        fts_query: &str,
        limit: usize,
        project: Option<&str>,
    ) -> Result<Vec<(ConversationChunk, usize, f64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::fts5_search_expr(&conn, fts_query, limit, project)
    }

    /// Chunks containing `word`, counted up to `cap` (see
    /// `queries::fts5_chunk_doc_count`).
    pub fn fts5_chunk_doc_count(&self, word: &str, cap: usize) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::fts5_chunk_doc_count(&conn, word, cap)
    }

    /// Keyword hits over reflections, `(id, ordinal, bm25)` in bm25 order.
    pub fn fts5_search_reflections(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, usize, f64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::fts5_search_reflections(&conn, query, limit)
    }

    /// See `queries::fts5_reflection_prefix_matches`.
    pub fn fts5_reflection_prefix_matches(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::fts5_reflection_prefix_matches(&conn, query, limit)
    }

    // ─── Reflection tag queries ───

    /// See [`queries::recent_episode_rows`]: one project's newest episodes, by
    /// exact tag.
    pub fn recent_episode_rows(
        &self,
        project: &str,
        limit: usize,
    ) -> Result<Vec<queries::ReflectionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::recent_episode_rows(&conn, project, limit)
    }

    pub fn get_reflections_by_tag(
        &self,
        tag: &str,
        limit: usize,
    ) -> Result<Vec<queries::ReflectionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_reflections_by_tag(&conn, tag, limit)
    }

    /// Unfiltered tag lookup that includes `narrative_shift` ledger rows (for
    /// Shift Ledger dedupe and internal ledger tests).
    pub fn get_ledger_reflections_by_tag(
        &self,
        tag: &str,
        limit: usize,
    ) -> Result<Vec<queries::ReflectionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_ledger_reflections_by_tag(&conn, tag, limit)
    }

    /// The `session_episode` rows behind each conversation's `conv_<id>` tag
    /// (see [`queries::episode_rows_by_conversation`]).
    pub fn episode_rows_by_conversation(
        &self,
        conv_ids: &[&str],
        window: usize,
    ) -> Result<std::collections::HashMap<String, Vec<(String, String)>>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::episode_rows_by_conversation(&conn, conv_ids, window)
    }

    pub fn get_reflections_by_two_tags(
        &self,
        tag_a: &str,
        tag_b: &str,
        limit: usize,
    ) -> Result<Vec<queries::ReflectionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_reflections_by_two_tags(&conn, tag_a, tag_b, limit)
    }

    pub fn conversation_message_count(&self, conversation_id: &str) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::conversation_message_count(&conn, conversation_id)
    }

    // ─── Enrichment state ───

    pub fn is_conversation_enriched(
        &self,
        conversation_id: &str,
        enrichment_type: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::is_conversation_enriched(&conn, conversation_id, enrichment_type)
    }

    pub fn mark_enrichment_completed(
        &self,
        conversation_id: &str,
        enrichment_type: &str,
        reflection_id: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_enrichment_completed(&conn, conversation_id, enrichment_type, reflection_id)
    }

    pub fn story_messages_covered(&self, conversation_id: &str) -> Result<Option<usize>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::story_messages_covered(&conn, conversation_id)
    }

    /// The newest transcript line the conversation's story was generated from, as RFC 3339.
    pub fn story_told_through(&self, conversation_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::story_told_through(&conn, conversation_id)
    }

    pub fn mark_story_written(
        &self,
        conversation_id: &str,
        reflection_id: &str,
        messages: usize,
        told_through: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_story_written(
            &conn,
            conversation_id,
            reflection_id,
            messages,
            told_through,
        )
    }

    pub fn mark_enrichment_failed(
        &self,
        conversation_id: &str,
        enrichment_type: &str,
        error: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_enrichment_failed(&conn, conversation_id, enrichment_type, error)
    }

    pub fn mark_enrichment_unavailable(
        &self,
        conversation_id: &str,
        enrichment_type: &str,
        reason: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_enrichment_unavailable(&conn, conversation_id, enrichment_type, reason)
    }

    pub fn reset_enrichment(&self, conversation_id: &str, enrichment_type: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::reset_enrichment(&conn, conversation_id, enrichment_type)
    }

    pub fn get_unenriched_conversations(
        &self,
        enrichment_type: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_unenriched_conversations(&conn, enrichment_type, limit)
    }

    pub fn set_batch_id(
        &self,
        conversation_id: &str,
        batch_id: &str,
        prompt_hash: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::set_batch_id(&conn, conversation_id, batch_id, prompt_hash)
    }

    /// Recover interrupted narrative work before submitting any new batches.
    /// Rows with an id still belong to the remote batch; only id-less rows may
    /// be submitted again. This transaction is deferred during maintenance.
    pub(crate) fn recover_narrative_batches(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<(String, String)>>> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "UPDATE enrichment_state SET status = 'pending', updated_at = datetime('now')
                 WHERE enrichment_type = 'ai_narrative' AND status = 'processing'
                   AND (batch_id IS NULL OR batch_id = '')",
                [],
            )?;
            let mut batches = std::collections::BTreeMap::<String, Vec<(String, String)>>::new();
            {
                let mut stmt = tx.prepare(
                    "SELECT e.batch_id, e.conversation_id, COALESCE(MIN(i.file_path), e.file_path, '')
                     FROM enrichment_state e LEFT JOIN import_state i
                       ON i.conversation_id = e.conversation_id
                     WHERE e.enrichment_type = 'ai_narrative' AND e.status = 'processing'
                       AND e.batch_id IS NOT NULL AND e.batch_id != ''
                     GROUP BY e.batch_id, e.conversation_id",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
                })?;
                for row in rows {
                    let (batch, conv, file) = row?;
                    batches.entry(batch).or_default().push((conv, file));
                }
            }
            tx.commit()?;
            Ok(batches)
        })
    }

    /// Bound provider failures across daemon restarts. The budget belongs to a
    /// submitted batch, so persisting the same id again must not reset it.
    pub(crate) fn record_narrative_batch_transient_failure(&self, batch_id: &str) -> Result<bool> {
        self.with_connection(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "UPDATE enrichment_state SET batch_transient_failures = batch_transient_failures + 1
                 WHERE enrichment_type = 'ai_narrative' AND status = 'processing' AND batch_id = ?1",
                [batch_id],
            )?;
            let exhausted = tx.query_row(
                "SELECT COALESCE(MAX(batch_transient_failures), 0) >= 20 FROM enrichment_state
                 WHERE enrichment_type = 'ai_narrative' AND status = 'processing' AND batch_id = ?1",
                [batch_id], |row| row.get(0),
            )?;
            tx.commit()?;
            Ok(exhausted)
        })
    }

    /// Settle an unfinished item after its batch ended or became unavailable.
    /// Three failed batches exhaust the retry budget. The batch/status guard
    /// makes repeated polls and restarts idempotent, including partial writes.
    pub(crate) fn retry_narrative_batch_item(
        &self,
        conversation_id: &str,
        batch_id: &str,
        reason: &str,
    ) -> Result<()> {
        self.with_connection(|conn| {
            conn.execute(
                "UPDATE enrichment_state SET
                   status = CASE
                     WHEN EXISTS (SELECT 1 FROM reflections WHERE id = 'ai_narrative_' || ?1)
                       THEN 'completed'
                     WHEN batch_failures + 1 >= 3 THEN 'failed' ELSE 'pending' END,
                   reflection_id = CASE
                     WHEN EXISTS (SELECT 1 FROM reflections WHERE id = 'ai_narrative_' || ?1)
                       THEN 'ai_narrative_' || ?1 ELSE reflection_id END,
                   batch_failures = batch_failures + CASE
                     WHEN EXISTS (SELECT 1 FROM reflections WHERE id = 'ai_narrative_' || ?1)
                       THEN 0 ELSE 1 END,
                   batch_id = NULL, error_message = ?3, updated_at = datetime('now')
                 WHERE conversation_id = ?1 AND enrichment_type = 'ai_narrative'
                   AND batch_id = ?2 AND status = 'processing'",
                rusqlite::params![conversation_id, batch_id, reason],
            )?;
            Ok(())
        })
    }

    pub fn get_conversations_by_batch(&self, batch_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_conversations_by_batch(&conn, batch_id)
    }

    pub fn delete_reflection(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.unchecked_transaction()?;
        queries::delete_reflection(&tx, id)?;
        artifact_provenance::lower_from(&tx, &[("reflection", id)], &[])?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_enrichment_reflection_id(
        &self,
        conversation_id: &str,
        enrichment_type: &str,
    ) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_enrichment_reflection_id(&conn, conversation_id, enrichment_type)
    }

    // ─── Consolidation queries (v9 Dreamer) ───

    pub fn get_unconsolidated_conversations(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_unconsolidated_conversations(&conn, limit)
    }

    pub fn mark_consolidated(&self, conversation_id: &str, reflection_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_consolidated(&conn, conversation_id, reflection_id)
    }

    pub fn mark_consolidated_skipped(&self, conversation_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_consolidated_skipped(&conn, conversation_id)
    }

    pub fn search_consolidated_facts(
        &self,
        project_name: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::search_consolidated_facts(&conn, project_name, limit)
    }

    // ─── Story backfill queries ───

    pub fn get_conversations_missing_stories(
        &self,
        min_messages: usize,
    ) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_conversations_missing_stories(&conn, min_messages)
    }

    pub fn get_project_for_conversation(&self, conversation_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_project_for_conversation(&conn, conversation_id)
    }

    // ─── Backfill queries ───

    pub fn get_conversations_missing_import_state(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_conversations_missing_import_state(&conn)
    }

    pub fn get_conversations_needing_heuristic(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_conversations_needing_heuristic(&conn)
    }

    // ─── Status queries ───

    /// Is there any chunk or reflection in the database at all?
    pub fn has_any_history(&self) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::has_any_history(&conn)
    }

    pub fn count_conversations(&self) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::count_conversations(&conn)
    }

    pub fn count_projects(&self) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::count_projects(&conn)
    }

    pub fn count_imported_files(&self) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::count_imported_files(&conn)
    }

    pub fn get_enrichment_breakdown(&self) -> Result<Vec<(String, String, usize)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_enrichment_breakdown(&conn)
    }

    pub fn get_newest_chunk_timestamp(&self) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_newest_chunk_timestamp(&conn)
    }

    pub fn get_db_size(&self) -> Result<u64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_db_size(&conn)
    }

    // ─── Incremental import queries ───

    pub fn get_imported_chunk_count(&self, path: &Path) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_imported_chunk_count(&conn, path)
    }

    pub fn get_chunk_content(&self, id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_content(&conn, id)
    }

    // ─── Count queries (for HNSW cache staleness) ───

    pub fn count_chunk_embeddings(&self) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::count_chunk_embeddings(&conn)
    }

    pub fn count_reflection_embeddings(&self) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::count_reflection_embeddings(&conn)
    }

    /// See [`embedding_changes::latest_seq`].
    pub fn latest_embedding_change_seq(&self) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        embedding_changes::latest_seq(&conn)
    }

    /// The journal sequence an importer reads before its storage commits and
    /// hands to [`crate::search::SearchEngine::defers_to_sync`] after them.
    /// A failed read is an error the caller returns BEFORE it commits: any
    /// stand-in fence is wrong for some process (-1 would make a foreground
    /// engine with no sync loop skip every insert for good, a high value
    /// would apply over a delete the sync already replayed).
    pub fn change_fence(&self) -> Result<i64> {
        #[cfg(test)]
        if lock_probe::fence_read_fails() {
            anyhow::bail!("journal read failed (test)");
        }
        self.latest_embedding_change_seq()
    }

    /// See [`embedding_changes::count_after`].
    pub fn count_embedding_changes_after(&self, reflection: bool, after: i64) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        embedding_changes::count_after(&conn, reflection, after)
    }

    /// Chunks matching a query's identifier terms, best first
    /// (see `identifier_postings::search_postings`). Empty when the table is absent.
    pub fn search_postings(
        &self,
        idents: &[crate::search::identifiers::QueryIdent],
        fetch: usize,
        family: Option<&[&str]>,
    ) -> Result<Vec<(String, f64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        identifier_postings::search_postings(&conn, idents, fetch, family)
    }

    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_meta(&conn, key)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::set_meta(&conn, key, value)
    }

    /// Increment the schema-miss counter for an aux corpus source (tasks/plans/history…).
    /// Silence was the failure mode that let the TodoWrite→TaskCreate rename rot episode
    /// extraction for weeks — every aux adapter counts what it fails to parse.
    pub fn bump_aux_counter(&self, source: &str) -> Result<()> {
        self.bump_aux_counter_by(source, 1)
    }

    /// Increment an aux schema-miss counter by the number of quarantined raw lines.
    pub fn bump_aux_counter_by(&self, source: &str, count: usize) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let key = format!("aux_schema_miss:{source}");
        let current: i64 = queries::get_meta(&conn, &key)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        queries::set_meta(&conn, &key, &(current + count as i64).to_string())
    }

    /// All aux schema-miss counters as (source, count), for status surfacing.
    pub fn get_aux_counters(&self) -> Result<Vec<(String, i64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let mut stmt =
            conn.prepare("SELECT key, value FROM meta WHERE key LIKE 'aux_schema_miss:%'")?;
        let rows = stmt.query_map([], |row| {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            Ok((key, value))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (key, value) = row?;
            let source = key.trim_start_matches("aux_schema_miss:").to_string();
            out.push((source, value.parse().unwrap_or(0)));
        }
        Ok(out)
    }

    /// Read an arbitrary meta-stored counter, or `None` when the key was
    /// never written. Unlike `get_csr_tool_blocks_suppressed`'s `.unwrap_or(0)`
    /// convention, callers that must distinguish "never ran" from "ran and
    /// found zero" (e.g. `csr-engine status`'s watcher/catch-up counters)
    /// need the absence signal preserved, not collapsed into a real zero.
    pub fn get_meta_counter(&self, key: &str) -> Result<Option<i64>> {
        Ok(self.get_meta(key)?.and_then(|v| v.parse::<i64>().ok()))
    }

    /// Increment an arbitrary meta-stored counter by `count`, holding the
    /// connection lock across the read-modify-write so two same-process
    /// callers can never race the meta table (mirrors `bump_aux_counter_by`).
    pub fn bump_meta_counter_by(&self, key: &str, count: u64) -> Result<()> {
        if count == 0 {
            return Ok(());
        }
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let current: i64 = queries::get_meta(&conn, key)?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        queries::set_meta(&conn, key, &(current + count as i64).to_string())
    }

    pub fn get_csr_tool_blocks_suppressed(&self) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let split_value = queries::get_meta(&conn, "csr_tool_blocks_suppressed")?;
        let value = match split_value {
            Some(value) => Some(value),
            None => queries::get_meta(&conn, "csr_self_suppressed")?,
        };
        Ok(value.and_then(|value| value.parse().ok()).unwrap_or(0))
    }

    pub fn get_csr_hook_wrappers_scrubbed(&self) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        Ok(queries::get_meta(&conn, "csr_hook_wrappers_scrubbed")?
            .and_then(|value| value.parse().ok())
            .unwrap_or(0))
    }

    /// Backward-compatible aggregate surfaced by status: tool blocks + wrappers.
    pub fn get_csr_self_suppressed(&self) -> Result<i64> {
        Ok(self.get_csr_tool_blocks_suppressed()? + self.get_csr_hook_wrappers_scrubbed()?)
    }

    pub fn insert_chunk_with_source(
        &self,
        chunk: &ConversationChunk,
        embedding: &[f32],
        source: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::insert_chunk_with_source(&conn, chunk, embedding, source)
    }

    pub(crate) fn mark_file_imported_with_suppression_at(
        &self,
        path: &Path,
        chunks: usize,
        suppression: CsrSuppressionStats,
        mtime: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_file_imported_with_suppression_at(&mut conn, path, chunks, suppression, mtime)
    }

    /// Atomically remove one conversation that should never have been corpus.
    /// See `queries::purge_conversation`. Returns the number of chunks removed.
    ///
    /// IMMEDIATE, not deferred: the purge reads before it writes, and a deferred
    /// transaction whose snapshot goes stale between the two (a hook in a live
    /// session commits) fails at once with SQLITE_BUSY, which no busy timeout
    /// covers. Taking the write lock first makes contention a wait instead.
    pub fn purge_conversation(&self, conversation_id: &str) -> Result<usize> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let chunks = queries::purge_conversation(&tx, conversation_id)?;
        tx.commit()?;
        Ok(chunks)
    }

    /// Run `apply` in one `BEGIN IMMEDIATE` transaction: the write lock is taken
    /// before the first read, so what `apply` reads cannot change before it
    /// writes. Commits when `apply` returns `Ok`; any error rolls everything back.
    pub fn with_immediate_transaction<T>(
        &self,
        apply: impl FnOnce(&rusqlite::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let value = apply(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// How long this connection waits for another writer before SQLITE_BUSY.
    /// Maintenance commands raise it: they share the database with live hooks.
    pub fn set_busy_timeout(&self, timeout: std::time::Duration) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.busy_timeout(timeout)?;
        Ok(())
    }

    /// See `queries::enrichment_reflection_refs`.
    pub fn enrichment_reflection_refs(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::enrichment_reflection_refs(&conn)
    }

    /// See `queries::reflection_conversation_tags`.
    pub fn reflection_conversation_tags(&self) -> Result<Vec<(String, Vec<String>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::reflection_conversation_tags(&conn)
    }

    /// Atomically delete a batch of reflections. See `queries::purge_reflections`.
    pub fn purge_reflections(&self, ids: &[String]) -> Result<usize> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let deleted = queries::purge_reflections(&tx, ids)?;
        tx.commit()?;
        Ok(deleted)
    }

    /// Record a task-derived resolution proposal. Proposals are NOT verdicts:
    /// they live in their own table, invisible to search annotation, until a
    /// human promotes one via csr_resolve (Codex adversarial review — automatic
    /// ledger rows would be indistinguishable from human verdicts at read time).
    /// Idempotent per (chunk_id, session_id).
    pub fn insert_resolution_proposal(
        &self,
        chunk_id: &str,
        claim: Option<&str>,
        evidence: &str,
        session_id: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.execute(
            "INSERT OR IGNORE INTO resolution_proposals (chunk_id, claim, evidence, session_id)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![chunk_id, claim, evidence, session_id],
        )?;
        Ok(())
    }

    pub fn count_resolution_proposals(&self) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        Ok(
            conn.query_row("SELECT COUNT(*) FROM resolution_proposals", [], |r| {
                r.get(0)
            })?,
        )
    }

    pub fn count_resolution_verdicts(&self) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        Ok(conn.query_row("SELECT COUNT(*) FROM resolution_ledger", [], |r| r.get(0))?)
    }

    /// Resolution-ledger row counts as `(agent, user_confirmed)`.
    pub fn count_resolution_verdicts_by_source(&self) -> Result<(i64, i64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.query_row(
            "SELECT
                COALESCE(SUM(source = 'agent'), 0),
                COALESCE(SUM(source = 'user_confirmed'), 0)
             FROM resolution_ledger",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(Into::into)
    }

    /// Plan-corpus counts: (docs, chunks, unscoped_docs). Plan chunks are
    /// identified by their `plan:` conversation-id prefix, not `chunks.source`,
    /// matching how every reader distinguishes them.
    pub fn plan_source_counts(&self) -> Result<(i64, i64, i64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.query_row(
            "SELECT COUNT(DISTINCT conversation_id), COUNT(*),
                    COUNT(DISTINCT CASE WHEN project_name = '_unscoped'
                          THEN conversation_id END)
             FROM chunks WHERE conversation_id LIKE 'plan:%'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(Into::into)
    }

    /// Read back a chunk's storage-level `source` attribute (see
    /// `insert_chunk_with_source`) — used by aux-source adapter tests.
    pub fn get_chunk_source(&self, id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_source(&conn, id)
    }

    /// See `queries::set_conversation_entrypoint`.
    pub fn set_conversation_entrypoint(
        &self,
        conversation_id: &str,
        entrypoint: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::set_conversation_entrypoint(&conn, conversation_id, entrypoint)
    }

    /// See `queries::headless_conversation_ids`.
    pub fn headless_conversation_ids(
        &self,
        candidates: &[String],
    ) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::headless_conversation_ids(&conn, candidates)
    }

    /// The recorded `conversation_entrypoint` value for one conversation, or
    /// `None` when never recorded — test/inspection helper; the hot filter
    /// path uses the batched `queries::conversation_entrypoints` instead.
    pub fn get_conversation_entrypoint(&self, conversation_id: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_conversation_entrypoint(&conn, conversation_id)
    }

    /// See `queries::pending_entrypoint_backfill_batch`.
    pub fn pending_entrypoint_backfill_batch(
        &self,
        after_file_path: &str,
        limit: usize,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::pending_entrypoint_backfill_batch(&conn, after_file_path, limit)
    }

    pub fn rescope_sidechain_conversation(
        &self,
        conversation_id: &str,
        project_name: &str,
        parent_conversation_id: &str,
    ) -> Result<()> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::rescope_sidechain_conversation(
            &mut conn,
            conversation_id,
            project_name,
            parent_conversation_id,
        )
    }

    /// See `queries::repair_reflection_project_tag`.
    pub fn repair_reflection_project_tag(
        &self,
        conversation_id: &str,
        old_project: &str,
        new_project: &str,
    ) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::repair_reflection_project_tag(&conn, conversation_id, old_project, new_project)
    }

    /// Meta key gating [`Storage::repair_sidechain_project_misattribution`].
    const SIDECHAIN_MISATTRIBUTION_REPAIR_KEY: &'static str =
        "sidechain_project_misattribution_repair_v1";

    /// One-shot repair for the bug where a sidechain conversation's chunk row
    /// — and every reflection derived from it (`extracted_v3_*`/`v3_cache_*`/
    /// `story_*`) — stayed permanently tagged with the daemon-side rescope
    /// target `project_subagents` because its source transcript disappeared
    /// before `rescope_sidechain_conversation` ever ran (that only fires when
    /// the file is (re)discovered — see `daemon::process_v3_extraction`'s doc
    /// comment for the live count: 592 conversations, 2026-09-22). The real
    /// project is still recoverable for every one of these from
    /// `import_state.file_path`, using the exact attribution the importer
    /// applies to a live file (`import::derive_conversation_attribution`).
    ///
    /// Gated by [`Self::SIDECHAIN_MISATTRIBUTION_REPAIR_KEY`] so the scan
    /// runs once, not on every call. A conversation with no recorded (or
    /// ambiguous) `import_state` path, or one whose path does not resolve
    /// away from `subagents`/`unknown`, is simply skipped — safe to call
    /// again (e.g. after clearing the meta row) without double-repairing
    /// anything `rescope_sidechain_conversation` already fixed.
    pub fn repair_sidechain_project_misattribution(&self, projects_dir: &Path) -> Result<usize> {
        if self
            .get_meta(Self::SIDECHAIN_MISATTRIBUTION_REPAIR_KEY)?
            .is_some()
        {
            return Ok(0);
        }
        let broken_ids: Vec<String> = {
            let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            let mut stmt = conn.prepare(
                "SELECT DISTINCT conversation_id FROM chunks WHERE project_name = 'subagents'",
            )?;
            let ids = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ids
        };
        let mut repaired = 0usize;
        for conv_id in &broken_ids {
            let paths = self.import_paths_for_conversations(std::slice::from_ref(conv_id), 1)?;
            let Some(path) = paths.get(conv_id).and_then(|p| p.first()) else {
                continue; // no unambiguous recorded path — leave for a later pass
            };
            let attribution =
                crate::import::derive_conversation_attribution(projects_dir, Path::new(path));
            if attribution.project_name == "subagents" || attribution.project_name == "unknown" {
                continue; // did not actually resolve to anything better
            }
            let Some(parent) = attribution.parent_conversation_id.as_deref() else {
                continue; // not shaped like a sidechain path after all
            };
            self.rescope_sidechain_conversation(conv_id, &attribution.project_name, parent)?;
            self.repair_reflection_project_tag(conv_id, "subagents", &attribution.project_name)?;
            repaired += 1;
        }
        self.set_meta(
            Self::SIDECHAIN_MISATTRIBUTION_REPAIR_KEY,
            &repaired.to_string(),
        )?;
        Ok(repaired)
    }

    /// Wipe a conversation's chunks + embeddings + FTS rows + provenance edges, so an
    /// aux-source adapter can rebuild it from scratch on reimport (idempotent even when
    /// the source document shrinks). See `queries::delete_chunks_for_conversation`.
    pub fn delete_chunks_for_conversation(&self, conversation_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::delete_chunks_for_conversation(&conn, conversation_id)
    }

    pub fn delete_chunk(&self, chunk_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::delete_chunk(&conn, chunk_id)
    }

    pub fn record_narrative_usage(&self, row: &NarrativeUsageRow) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::record_narrative_usage(&conn, row)
    }

    /// Record usage tagged with the convergence hash that caused it — the
    /// evidence a per-dream spend figure is summed from (Journal v4 P4).
    pub fn record_narrative_usage_for(
        &self,
        row: &NarrativeUsageRow,
        ref_id: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::record_narrative_usage_for(&conn, row, ref_id)
    }

    pub fn narrative_usage_summary(&self) -> Result<NarrativeUsageSummary> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::narrative_usage_summary(&conn)
    }

    pub fn upsert_ratification_score(&self, row: &RatificationScoreRow) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::upsert_ratification_score(&conn, row)
    }

    pub fn get_ratification_score(&self, conversation_id: &str) -> Result<Option<f32>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_ratification_score(&conn, conversation_id)
    }

    pub fn get_ratification_scores(
        &self,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, f32>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_ratification_scores(&conn, ids)
    }

    pub fn ratification_summary(&self) -> Result<(i64, f64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::ratification_summary(&conn)
    }

    /// Attempt a WAL checkpoint+truncate. Long-lived MCP readers can hold the
    /// WAL open indefinitely, letting it grow to hundreds of MB; a periodic
    /// TRUNCATE attempt from the daemon reclaims it whenever readers allow.
    /// Best-effort: returns Ok(false) when readers blocked the truncate.
    pub fn checkpoint_wal(&self) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let (busy, _log, _ckpt): (i64, i64, i64) =
            conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
        Ok(busy == 0)
    }

    // ─── Import state ───

    pub fn is_file_imported(&self, path: &Path) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::is_file_imported(&conn, path)
    }

    pub fn mark_file_imported(&self, path: &Path, chunks: usize) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_file_imported(&conn, path, chunks)
    }

    #[cfg(test)]
    pub(crate) fn mark_file_imported_with_suppression(
        &self,
        path: &Path,
        chunks: usize,
        suppression: CsrSuppressionStats,
    ) -> Result<()> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_file_imported_with_suppression(&mut conn, path, chunks, suppression)
    }

    /// Record credential redactions for an aux-adapter `import_state` row.
    pub(crate) fn record_secrets_redacted(
        &self,
        file_key: &str,
        counts: &crate::redact::SecretCounts,
    ) -> Result<()> {
        let mut conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::record_secrets_redacted(&mut conn, file_key, counts)
    }

    /// Total credentials redacted from imported text, and the split per kind
    /// (non-zero kinds only). Counts, never values.
    pub fn get_secrets_redacted(&self) -> Result<(i64, Vec<(String, i64)>)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let read = |key: &str| -> Result<i64> {
            Ok(queries::get_meta(&conn, key)?
                .and_then(|value| value.parse().ok())
                .unwrap_or(0))
        };
        let total = read(queries::SECRETS_REDACTED_KEY)?;
        let mut by_kind = Vec::new();
        for kind in crate::redact::KINDS {
            let count = read(&format!("{}:{kind}", queries::SECRETS_REDACTED_KEY))?;
            if count > 0 {
                by_kind.push((kind.to_string(), count));
            }
        }
        Ok((total, by_kind))
    }

    /// Transcript files recorded per conversation id. See
    /// `queries::import_paths_for_conversations`.
    pub fn import_paths_for_conversations(
        &self,
        conversation_ids: &[String],
        max_paths_per_id: usize,
    ) -> Result<std::collections::HashMap<String, Vec<String>>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::import_paths_for_conversations(&conn, conversation_ids, max_paths_per_id)
    }

    /// Read an import_state mtime keyed by a synthetic (non-filesystem) `file_path`,
    /// for aux-source adapters. See `queries::get_import_state_mtime`.
    pub fn get_import_state_mtime(&self, file_path: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_import_state_mtime(&conn, file_path)
    }

    /// Upsert an import_state row with an explicit mtime, for aux-source adapters. See
    /// `queries::upsert_import_state_explicit`.
    pub fn upsert_import_state_explicit(
        &self,
        file_path: &str,
        conversation_id: &str,
        chunks: usize,
        mtime: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::upsert_import_state_explicit(&conn, file_path, conversation_id, chunks, mtime)
    }

    /// Distinct `(conversation_id, summary)` pairs for every `codex_rollout`
    /// conversation. See `queries::codex_conversation_summaries`.
    pub fn codex_conversation_summaries(&self) -> Result<Vec<(String, Option<String>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::codex_conversation_summaries(&conn)
    }

    /// Distinct `codex_rollout` conversation ids with a harness-marker chunk
    /// anywhere, not just in `summary`. See
    /// `queries::codex_conversations_with_harness_content`.
    pub fn codex_conversations_with_harness_content(
        &self,
        markers: &[&str],
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::codex_conversations_with_harness_content(&conn, markers)
    }

    /// Clear a stored import_state mtime so the row is picked up on the next
    /// discovery pass. See `queries::invalidate_import_state_mtime`.
    pub fn invalidate_import_state_mtime(&self, file_path: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::invalidate_import_state_mtime(&conn, file_path)
    }

    /// Flip every stored chunk of `conversation_id` to `is_sidechain = 1`.
    /// See `queries::mark_conversation_chunks_sidechain`.
    pub fn mark_conversation_chunks_sidechain(&self, conversation_id: &str) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::mark_conversation_chunks_sidechain(&conn, conversation_id)
    }

    // ─── Session registry queries (multi-source corpus, v9.4) ───

    /// (first_ts, last_ts) for one session, if registered. See
    /// `queries::get_session_registry_window`.
    pub fn get_session_registry_window(
        &self,
        session_id: &str,
    ) -> Result<Option<(Option<String>, Option<String>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_session_registry_window(&conn, session_id)
    }

    /// All (project, first_ts, last_ts) rows. See
    /// `queries::list_session_registry_windows`.
    pub fn list_session_registry_windows(&self) -> Result<Vec<queries::SessionWindowRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_session_registry_windows(&conn)
    }

    // ─── TAD: Retrieval Events ───

    pub fn log_retrieval_event(
        &self,
        memory_id: &str,
        memory_type: &str,
        hook_phase: &str,
        session_id: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::log_retrieval_event(&conn, memory_id, memory_type, hook_phase, session_id)
    }

    pub fn update_session_outcome(&self, session_id: &str, outcome: &str) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::update_session_outcome(&conn, session_id, outcome)
    }

    pub fn get_retrieval_events_for_memory(
        &self,
        memory_id: &str,
    ) -> Result<Vec<(String, String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_retrieval_events_for_memory(&conn, memory_id)
    }

    pub fn get_retrieval_events_batch(
        &self,
        memory_ids: &[&str],
    ) -> Result<std::collections::HashMap<String, Vec<crate::search::decay::RetrievalEvent>>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_retrieval_events_batch(&conn, memory_ids)
    }

    // ─── Outcome scoring: retrieval stats ───

    pub fn update_retrieval_stats_for_session(&self, session_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::update_retrieval_stats_for_session(&conn, session_id)
    }

    pub fn get_outcome_stats_batch(
        &self,
        memory_ids: &[&str],
    ) -> Result<std::collections::HashMap<String, (i64, i64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_outcome_stats_batch(&conn, memory_ids)
    }

    // ─── Completion queries (v8.3.0) ───

    pub fn list_project_names(&self, prefix: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_project_names(&conn, prefix, limit)
    }

    pub fn list_file_paths(&self, prefix: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_file_paths(&conn, prefix, limit)
    }

    pub fn list_session_ids(&self, prefix: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_session_ids(&conn, prefix, limit)
    }

    // ─── Code evolution queries (v9) ───

    #[allow(clippy::too_many_arguments)]
    pub fn insert_code_evolution(
        &self,
        session_id: &str,
        project_name: &str,
        file_path: &str,
        language: &str,
        tool_name: &str,
        functions_added: &str,
        functions_removed: &str,
        types_added: &str,
        types_removed: &str,
        imports_added: &str,
        imports_removed: &str,
        repo_root: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::insert_code_evolution(
            &conn,
            session_id,
            project_name,
            file_path,
            language,
            tool_name,
            functions_added,
            functions_removed,
            types_added,
            types_removed,
            imports_added,
            imports_removed,
            repo_root,
        )
    }

    /// Insert a backfilled code-evolution row (`csr-engine backfill-coedit`).
    /// Idempotent (`INSERT OR IGNORE` on the `id` PRIMARY KEY). Returns `true`
    /// if a new row was written, `false` if `id` already existed.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_code_evolution_backfill(
        &self,
        id: &str,
        session_id: &str,
        project_name: &str,
        file_path: &str,
        language: &str,
        tool_name: &str,
        timestamp: &str,
        repo_root: Option<&str>,
    ) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::insert_code_evolution_backfill(
            &conn,
            id,
            session_id,
            project_name,
            file_path,
            language,
            tool_name,
            timestamp,
            repo_root,
        )
    }

    /// True if a `code_evolution` row with this `id` already exists.
    pub fn code_evolution_id_exists(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::code_evolution_id_exists(&conn, id)
    }

    /// `(session_id, file_path, tool_name)` of every row the live hook wrote.
    pub fn code_evolution_live_triples(
        &self,
    ) -> Result<std::collections::HashSet<(String, String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::code_evolution_live_triples(&conn)
    }

    pub fn get_recent_code_evolution(
        &self,
        file_path: &str,
        project_name: &str,
        limit: usize,
    ) -> Result<Vec<queries::CodeEvolutionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_recent_code_evolution(&conn, file_path, project_name, limit)
    }

    pub fn get_session_code_evolution(
        &self,
        session_id: &str,
    ) -> Result<Vec<queries::SessionCodeEvolutionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_session_code_evolution(&conn, session_id)
    }

    // ─── Saga Phase 1 (WS1) ───

    pub fn get_chunk_ids_for_conversation(&self, conversation_id: &str) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_ids_for_conversation(&conn, conversation_id)
    }

    /// First stored chunk (lowest `seq`) of each conversation, cut to
    /// `prefix_chars` characters. One batched query; see
    /// [`queries::first_chunk_prefixes`].
    pub fn first_chunk_prefixes(
        &self,
        conversation_ids: &[String],
        prefix_chars: usize,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::first_chunk_prefixes(&conn, conversation_ids, prefix_chars)
    }

    pub fn get_chunk_vectors_by_ids(&self, ids: &[String]) -> Result<Vec<(String, Vec<f32>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_chunk_vectors_by_ids(&conn, ids)
    }

    pub fn get_reflection_vectors_by_ids(&self, ids: &[String]) -> Result<Vec<(String, Vec<f32>)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_reflection_vectors_by_ids(&conn, ids)
    }

    pub fn files_for_session(&self, session_id: &str, limit: usize) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::files_for_session(&conn, session_id, limit)
    }

    pub fn sessions_for_file(
        &self,
        file_path: &str,
        exclude_session: &str,
        project: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::sessions_for_file(&conn, file_path, exclude_session, project, limit)
    }

    pub fn set_chunk_saga_columns(
        &self,
        chunk_id: &str,
        seq: usize,
        is_sidechain: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::set_chunk_saga_columns(&conn, chunk_id, seq, is_sidechain)
    }

    /// `(file_path, conversation_id)` pairs from `import_state` whose
    /// `conversation_id` starts with `prefix`.
    pub fn import_state_rows_for_conversation_prefix(
        &self,
        prefix: &str,
    ) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::import_state_rows_for_conversation_prefix(&conn, prefix)
    }

    /// Re-stamp one chunk's `timestamp` in place, gated on id + conversation_id
    /// + content still matching. See `queries::restamp_chunk_timestamp_if_content_matches`.
    pub fn restamp_chunk_timestamp_if_content_matches(
        &self,
        chunk_id: &str,
        conversation_id: &str,
        content: &str,
        new_timestamp: &str,
    ) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::restamp_chunk_timestamp_if_content_matches(
            &conn,
            chunk_id,
            conversation_id,
            content,
            new_timestamp,
        )
    }

    /// Batched form of [`Storage::restamp_chunk_timestamp_if_content_matches`]:
    /// runs every `(chunk_id, conversation_id, content, new_timestamp)` row in
    /// one transaction. See `queries::restamp_chunk_timestamps_batch`.
    pub fn restamp_chunk_timestamps_batch(
        &self,
        updates: &[(String, String, String, String)],
    ) -> Result<(usize, usize)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::restamp_chunk_timestamps_batch(&conn, updates)
    }

    pub fn list_all_import_state_file_paths(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_all_import_state_file_paths(&conn)
    }

    /// `(file_path, file_mtime)` for every `import_state` row with a recorded
    /// mtime. See `queries::list_import_state_entries`.
    pub fn list_import_state_entries(&self) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::list_import_state_entries(&conn)
    }

    pub fn ground_truth_sessions_for_target(
        &self,
        target: &str,
    ) -> Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::ground_truth_sessions_for_target(&conn, target)
    }

    // ─── Episode anchors (v9.3) ───

    /// Replace all anchors for a session (delete-then-insert upsert).
    pub fn replace_session_anchors(
        &self,
        session_id: &str,
        project: &str,
        anchors: &[crate::extraction::anchors::FunctionAnchor],
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::replace_session_anchors(&conn, session_id, project, anchors)
    }

    /// Most-recent-first anchors for a project: `(session_id, anchor)`.
    pub fn get_project_anchors(
        &self,
        project: &str,
        limit: usize,
    ) -> Result<Vec<(String, crate::extraction::anchors::FunctionAnchor)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_project_anchors(&conn, project, limit as i64)
    }

    // ─── Code property graph (v9.4) ───

    pub fn upsert_code_node(&self, node: &codegraph::NodeRow) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::upsert_node(&conn, node)
    }

    pub fn set_code_node_last_chunk(&self, node_id: &str, chunk_id: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::set_last_chunk_id(&conn, node_id, chunk_id)
    }

    pub fn latest_chunk_id_for_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        conn.query_row(
            "SELECT id FROM chunks WHERE conversation_id = ?1
             ORDER BY COALESCE(seq, -1) DESC, rowid DESC LIMIT 1",
            rusqlite::params![conversation_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn replace_code_file_edges(
        &self,
        project: &str,
        src_file: &str,
        edges: &[codegraph::EdgeRow],
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::replace_file_edges(&conn, project, src_file, edges)
    }

    /// Retire `code_nodes` rows for `(project, file)` absent from `seen_ids`
    /// after a fresh extraction (D6 — per-file extraction has REPLACE
    /// semantics, a symbol renamed/deleted/re-kinded must not survive as a
    /// stale row with a stale span).
    pub fn retire_missing_code_nodes(
        &self,
        project: &str,
        file: &str,
        seen_ids: &[String],
    ) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::retire_missing_nodes(&conn, project, file, seen_ids)
    }

    /// Count `code_nodes` rows for a file, across every project. Used by the
    /// retirement-safety tests to assert that a destructive path did not fire.
    pub fn count_code_nodes_for_file(&self, file: &str) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let n: i64 = conn.query_row(
            "SELECT COUNT(*) FROM code_nodes WHERE file = ?1",
            rusqlite::params![file],
            |r| r.get(0),
        )?;
        Ok(n)
    }

    /// Fetch a single `code_nodes` row by id (thin wrapper for tests / tools).
    pub fn get_code_node(&self, id: &str) -> Result<Option<codegraph::NodeRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::get_node(&conn, id)
    }

    /// Distinct `code_nodes.file` values still missing `repo_root` (WP2 Stage 1 backfill).
    pub fn code_node_files_missing_repo_root(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::code_node_files_missing_repo_root(&conn)
    }

    /// Set `repo_root` on every `code_nodes` row matching `file` currently NULL.
    pub fn set_repo_root_for_file(&self, file: &str, repo_root: &str) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::set_repo_root_for_file(&conn, file, repo_root)
    }

    /// The `code_nodes`-stored `repo_root` for `file`, if any resolved node
    /// exists for it. `None` does not mean unresolvable — callers typically
    /// fall back to `extraction::repo_root::repo_root_for_file` (a live git
    /// walk) when this returns `None`, same as `dream`'s own join.
    pub fn stored_repo_root_for_file(&self, file: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::stored_repo_root_for_file(&conn, file)
    }

    /// Distinct `code_evolution.file_path` values still missing `repo_root` (WP2 Stage 1 backfill).
    pub fn code_evolution_files_missing_repo_root(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::code_evolution_files_missing_repo_root(&conn)
    }

    /// Set `repo_root` on every `code_evolution` row matching `file_path` currently NULL.
    pub fn set_repo_root_for_evolution_file(
        &self,
        file_path: &str,
        repo_root: &str,
    ) -> Result<usize> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::set_repo_root_for_evolution_file(&conn, file_path, repo_root)
    }

    /// Replace-per-file upsert of repo_defs (name, kind, lang) for `(project, file)`.
    pub fn upsert_repo_defs(
        &self,
        project: &str,
        file: &str,
        defs: &[(String, String, String)],
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::upsert_repo_defs(&conn, project, file, defs)
    }

    /// Definition sites for `name` within `project`: `(file, kind)`.
    pub fn lookup_repo_defs(&self, project: &str, name: &str) -> Result<Vec<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::lookup_repo_defs(&conn, project, name)
    }

    pub fn upsert_code_file_state(
        &self,
        project: &str,
        file: &str,
        content_hash: &str,
        dirty: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::upsert_file_state(&conn, project, file, content_hash, dirty)
    }

    /// `upsert_code_file_state(.., false)` that also queues the file for the
    /// project-wide resolve (`graph_gen` + 1). See `extraction::graph_drain`.
    pub fn upsert_code_file_state_pending(
        &self,
        project: &str,
        file: &str,
        content_hash: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::upsert_file_state_pending(&conn, project, file, content_hash)
    }

    /// Store one file's extraction atomically. See `codegraph::store_extraction`.
    pub fn store_code_extraction(&self, x: &codegraph::Extraction<'_>) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::store_extraction(&conn, x)
    }

    /// Whether a hook left any edit snapshot for the drain to extract.
    pub fn has_queued_code_snapshots(&self) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::has_queued_snapshots(&conn)
    }

    /// Whether a hook snapshotted `file` since `since_ns`. See `codegraph::live_since`.
    pub fn code_file_live_since(&self, project: &str, file: &str, since_ns: i64) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::live_since(&conn, project, file, since_ns)
    }

    /// Projects whose resolve inputs changed since a pass last covered them
    /// (see `codegraph::dirty_projects`).
    pub fn dirty_graph_projects(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::dirty_projects(&conn, codegraph::now_secs())
    }

    /// Files an extraction changed that no resolve has covered yet.
    pub fn pending_resolve_files(&self) -> Result<Vec<(String, String, i64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::pending_resolve_files(&conn)
    }

    pub fn mark_code_file_dirty(&self, project: &str, file: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::mark_file_dirty(&conn, project, file)
    }

    /// Record that `file` was seen by an extraction write path but its
    /// extension is outside the six AST-supported languages (WP2 Stage 3,
    /// H8 innovation — receipt R4). See `codegraph::mark_file_unsupported`.
    pub fn mark_code_file_unsupported(&self, project: &str, file: &str) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::mark_file_unsupported(&conn, project, file)
    }

    /// Re-resolve placeholder edges for a project (two-pass name resolution).
    /// Uses a direct-stat default for the WCR Phase 6 TASK C stale-file
    /// check (`canonical_repo_path(file).is_file()`), suitable for hooks and
    /// backfill callers that resolve a handful of files at a time. Callers
    /// that will check many distinct files in one pass (e.g. the live eval
    /// gate, scanning the whole corpus) should precompute an existence set
    /// once and call `resolve_code_edges_with_fs_check` instead — see that
    /// method's doc comment.
    pub fn resolve_code_edges(
        &self,
        project: &str,
    ) -> Result<crate::extraction::resolver::ResolveStats> {
        self.resolve_code_edges_with_fs_check(project, &|file: &str| {
            crate::extraction::repo_path::canonical_repo_path(std::path::Path::new(file)).is_file()
        })
    }

    /// Same as `resolve_code_edges`, but with the WCR Phase 6 TASK C
    /// stale-file existence check supplied by the caller instead of
    /// defaulted. `file_exists` receives a `Pending::src_file` as stored
    /// (raw, not canonicalized) and must apply `canonical_repo_path` itself
    /// before checking — see `extraction::resolver::resolve_edges`'s doc
    /// comment. Exists so a caller resolving many projects/files in one pass
    /// (the live eval gate) can precompute a canonicalized existence set
    /// once up front and close over it, rather than re-stat'ing the
    /// filesystem per pending edge.
    pub fn resolve_code_edges_with_fs_check(
        &self,
        project: &str,
        file_exists: &dyn Fn(&str) -> bool,
    ) -> Result<crate::extraction::resolver::ResolveStats> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        crate::extraction::resolver::resolve_edges(&conn, project, file_exists)
    }

    /// Recompute degree ranks for a project.
    pub fn compute_code_rank(&self, project: &str) -> Result<crate::search::code_rank::RankStats> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        crate::search::code_rank::compute_code_rank(&conn, project)
    }

    pub fn code_file_ledger(&self, project: &str, file: &str) -> Result<codegraph::FileLedger> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::file_ledger(&conn, project, file)
    }

    pub fn code_query_callers(
        &self,
        name_or_id: &str,
        project: &str,
        limit: usize,
    ) -> Result<Vec<codegraph::NodeRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::query_callers(&conn, name_or_id, project, limit)
    }

    pub fn code_query_callees(
        &self,
        node_id: &str,
        limit: usize,
    ) -> Result<Vec<codegraph::NodeRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::query_callees(&conn, node_id, limit)
    }

    pub fn code_query_neighbors(
        &self,
        node_id: &str,
        kind_filter: Option<&str>,
        limit: usize,
    ) -> Result<Vec<codegraph::NeighborEdge>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::query_neighbors(&conn, node_id, kind_filter, limit)
    }

    pub fn code_nodes_by_name(
        &self,
        name: &str,
        project: &str,
        limit: usize,
    ) -> Result<Vec<codegraph::NodeRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::nodes_by_name(&conn, name, project, limit)
    }

    pub fn code_get_node_rank(&self, id: &str) -> Result<Option<(f64, i64, i64)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::get_node_rank(&conn, id)
    }

    /// All `code_nodes` rows (WP2 Stage 2 attribution backfill).
    pub fn all_code_nodes(&self) -> Result<Vec<codegraph::NodeRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::all_nodes(&conn)
    }

    /// Every `code_evolution` event, oldest-first (WP2 Stage 2 transcript-channel backfill).
    pub fn all_code_evolution_events_ordered(&self) -> Result<Vec<queries::CodeEvolutionEventRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::all_code_evolution_events_ordered(&conn)
    }

    /// Upsert one attribution channel row (WP2 Stage 2).
    pub fn upsert_code_attribution(&self, row: &codegraph::AttributionRow) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::upsert_attribution(&conn, row)
    }

    /// Raw attribution rows for a node (0-2 rows, one per channel).
    pub fn code_attribution_rows(&self, node_id: &str) -> Result<Vec<codegraph::AttributionRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::get_attribution(&conn, node_id)
    }

    /// Rendered attribution summary for a node — what `csr_code_graph` /
    /// `csr_search_by_file` display. Never falls back to `first_conv_id`.
    pub fn code_attribution_for_node(&self, node_id: &str) -> Result<String> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        codegraph::attribution_for_node(&conn, node_id)
    }

    // ─── Resolution ledger ───

    /// Append resolution verdicts for one or more chunk ids.
    pub fn insert_resolutions(
        &self,
        chunk_ids: &[String],
        status: &str,
        evidence: &str,
        claim: Option<&str>,
        source: &str,
    ) -> Result<usize> {
        if chunk_ids.is_empty() {
            return Ok(0);
        }
        if !matches!(
            source,
            queries::RESOLUTION_SOURCE_AGENT | queries::RESOLUTION_SOURCE_USER_CONFIRMED
        ) {
            anyhow::bail!(
                "invalid resolution source '{}': must be agent or user_confirmed",
                source
            );
        }
        // Ledger rows and their assertion rows commit together, so the append
        // is done here in one transaction rather than via queries::insert_resolutions
        // (which opens its own and cannot nest).
        self.with_connection(|conn| {
            let now = chrono::Utc::now().to_rfc3339();
            let tx = conn.unchecked_transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO resolution_ledger (chunk_id, status, evidence, claim, source, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?;
                for chunk_id in chunk_ids {
                    stmt.execute(rusqlite::params![chunk_id, status, evidence, claim, source, now])?;
                }
            }
            assertions::upsert_resolution_assertions(&tx, chunk_ids)?;
            tx.commit()?;
            Ok(chunk_ids.len())
        })
    }

    /// Batch-fetch latest user-confirmed resolution entries keyed by chunk id.
    pub fn get_resolutions_batch(
        &self,
        chunk_ids: &[String],
    ) -> Result<std::collections::HashMap<String, queries::ResolutionEntry>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_resolutions_batch(&conn, chunk_ids)
    }

    /// Chunks of `project` whose latest user-confirmed verdict is `still_open`
    /// (newest verdict first, at most `limit`).
    pub fn get_still_open_chunks(
        &self,
        project: &str,
        limit: usize,
    ) -> Result<Vec<ConversationChunk>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::get_still_open_chunks(&conn, project, limit)
    }

    // ─── Dream verdicts (v10) ───

    /// Batch-resolve dream-verdict hits for a set of conversation ids — see
    /// `chunk_binding::witness_verdict_for_chunks`'s two-channel contract.
    /// Consumed by the search validity partition (`mcp::tools`) to
    /// demote/annotate chunks whose underlying code claim the `dream` cycle
    /// has determined is stale (`Demote`) or has evolved (`Annotate`). One
    /// batched query per call — zero git access, purely a read over
    /// precomputed `witness_verdicts` events.
    pub fn witness_verdicts_for_conversations(
        &self,
        conversation_ids: &[String],
    ) -> Result<std::collections::BTreeMap<String, Vec<chunk_binding::ChunkWitnessVerdict>>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        chunk_binding::witness_verdict_for_chunks(&conn, conversation_ids)
    }

    /// Resolve verdict hits to stable chunk ids before returning them to a
    /// ranking consumer. Exact chunk ids pass through unchanged. Legacy
    /// conversation-keyed hits are rebound only when the supplied batch has
    /// exactly one chunk for that conversation; ambiguous bindings abstain.
    pub fn witness_verdicts_for_chunks(
        &self,
        chunks: &[(String, String)],
    ) -> Result<std::collections::BTreeMap<String, Vec<chunk_binding::ChunkWitnessVerdict>>> {
        use std::collections::{HashMap, HashSet};

        let mut conversation_ids: Vec<String> = chunks
            .iter()
            .map(|(_, conversation_id)| conversation_id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        conversation_ids.sort();
        let w_start = std::time::Instant::now();
        let grouped = self.witness_verdicts_for_conversations(&conversation_ids)?;
        crate::mcp::stage_timing::stage("s_w_grouped", w_start);
        let candidate_owners: HashMap<&str, &str> = chunks
            .iter()
            .map(|(chunk_id, conversation_id)| (chunk_id.as_str(), conversation_id.as_str()))
            .collect();
        let mut persisted_by_conversation: HashMap<String, Vec<String>> = HashMap::new();
        // The persisted chunk ids of a conversation are read only to bind a legacy
        // conversation-keyed Demote hit (see `rebind_verdict_hits`). Almost every
        // batch has no such hit, and listing every chunk of every candidate
        // conversation is the expensive part, so only the conversations that
        // carry one are listed.
        let needs_persisted: Vec<String> = conversation_ids
            .iter()
            .filter(|conversation_id| {
                grouped.get(conversation_id.as_str()).is_some_and(|hits| {
                    hits.iter().any(|hit| {
                        hit.chunk_id.is_empty()
                            && hit.channel == witness_verdicts::VerdictChannel::Demote
                    })
                })
            })
            .cloned()
            .collect();
        if !needs_persisted.is_empty() {
            let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
            const BATCH: usize = 400;
            for batch in needs_persisted.chunks(BATCH) {
                let placeholders: Vec<String> =
                    (1..=batch.len()).map(|i| format!("?{i}")).collect();
                let sql = format!(
                    "SELECT id, conversation_id FROM chunks
                     WHERE conversation_id IN ({}) ORDER BY conversation_id, id",
                    placeholders.join(", ")
                );
                let mut stmt = conn.prepare(&sql)?;
                let rows = stmt.query_map(rusqlite::params_from_iter(batch.iter()), |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (chunk_id, conversation_id) = row?;
                    persisted_by_conversation
                        .entry(conversation_id)
                        .or_default()
                        .push(chunk_id);
                }
            }
        }

        Ok(Self::rebind_verdict_hits(
            grouped,
            chunks,
            &candidate_owners,
            &persisted_by_conversation,
        ))
    }

    /// Pure rebinding step of [`Self::witness_verdicts_for_chunks`], split
    /// out so the drop/attach rules are directly testable. Exact chunk ids
    /// pass through. Conversation-keyed hits (empty `chunk_id`): an
    /// annotation is conversation-level truth ("code discussed here later
    /// evolved") and attaches to EVERY candidate chunk of that conversation
    /// — without this, any multi-chunk conversation silently dropped the
    /// hit (measured live: all 545 legacy verdicts user-invisible, DoD
    /// review blocker 1, 2026-08-09). Demote changes ranking, so it keeps
    /// the strict rule: bind only when the conversation has exactly one
    /// persisted chunk; ambiguous bindings abstain.
    fn rebind_verdict_hits(
        grouped: std::collections::BTreeMap<String, Vec<chunk_binding::ChunkWitnessVerdict>>,
        chunks: &[(String, String)],
        candidate_owners: &std::collections::HashMap<&str, &str>,
        persisted_by_conversation: &std::collections::HashMap<String, Vec<String>>,
    ) -> std::collections::BTreeMap<String, Vec<chunk_binding::ChunkWitnessVerdict>> {
        let mut by_chunk = std::collections::BTreeMap::new();
        for (conversation_id, hits) in grouped {
            for hit in hits {
                let bound_chunk_ids: Vec<String> = if candidate_owners.get(hit.chunk_id.as_str())
                    == Some(&conversation_id.as_str())
                {
                    vec![hit.chunk_id.clone()]
                } else if hit.chunk_id.is_empty() {
                    match hit.channel {
                        witness_verdicts::VerdictChannel::Annotate => chunks
                            .iter()
                            .filter(|(_, conv)| conv == &conversation_id)
                            .map(|(chunk_id, _)| chunk_id.clone())
                            .collect(),
                        witness_verdicts::VerdictChannel::Demote => persisted_by_conversation
                            .get(&conversation_id)
                            .and_then(|ids| (ids.len() == 1).then(|| ids[0].clone()))
                            .filter(|id| {
                                candidate_owners.get(id.as_str()) == Some(&conversation_id.as_str())
                            })
                            .into_iter()
                            .collect(),
                    }
                } else {
                    Vec::new()
                };
                for bound_chunk_id in bound_chunk_ids {
                    let mut bound_hit = hit.clone();
                    bound_hit.chunk_id = bound_chunk_id.clone();
                    by_chunk
                        .entry(bound_chunk_id)
                        .or_insert_with(Vec::new)
                        .push(bound_hit);
                }
            }
        }
        by_chunk
    }

    // ─── Session registry / aux coverage ───

    /// Runs `f` with the raw connection inside a single SQLite transaction.
    /// Used by registry ingest to make "upsert rows" + "advance checkpoint"
    /// atomic — a crash between the two is otherwise how a batch could be
    /// replayed or silently dropped. Enforced via this single
    /// `with_transaction` call wrapping both the row upserts and the meta
    /// checkpoint writes in `import::registry::ingest_history`.
    pub fn with_transaction<T>(
        &self,
        f: impl FnOnce(&rusqlite::Transaction) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        let tx = conn.unchecked_transaction()?;
        let result = f(&tx)?;
        tx.commit()?;
        Ok(result)
    }

    /// (sessions_seen, sessions_imported, gap) from session_registry vs chunks.
    pub fn coverage_stats(&self) -> anyhow::Result<(i64, i64, i64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::coverage_stats(&conn)
    }

    /// Subset of candidate session ids present in session_registry or chunks.
    pub fn known_session_ids(
        &self,
        candidates: &[String],
    ) -> anyhow::Result<std::collections::HashSet<String>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        queries::known_session_ids(&conn, candidates)
    }

    // ─── Witness ledger (v10 "dreaming" substrate) ───
    //
    // APPEND-ONLY: insert + query only, no update/delete — see
    // `witness_ledger`'s module doc for the full invariant.

    /// Append one witness row. Duplicates (symbol-level AND whole-file
    /// NULL-key rows alike) are a silent no-op: `INSERT OR IGNORE` against
    /// the COALESCE-based `idx_witness_ledger_identity` UNIQUE index.
    pub fn insert_witness(&self, row: &witness_ledger::WitnessLedgerRow) -> Result<()> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_ledger::insert_witness(&conn, row)
    }

    /// Full append-only history of witnesses for `(project, file)`, oldest-first.
    pub fn witnesses_for_file(
        &self,
        project: &str,
        file: &str,
    ) -> Result<Vec<witness_ledger::WitnessLedgerRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_ledger::witnesses_for_file(&conn, project, file)
    }

    /// Most recently inserted witness for `(project, file, symbol)`;
    /// `symbol = None` selects the whole-file witness.
    pub fn latest_witness_for_symbol(
        &self,
        project: &str,
        file: &str,
        symbol: Option<&str>,
    ) -> Result<Option<witness_ledger::WitnessLedgerRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_ledger::latest_witness_for_symbol(&conn, project, file, symbol)
    }

    /// Count of ledger rows for `(project, file)` (idempotency checks).
    pub fn count_witnesses_for_file(&self, project: &str, file: &str) -> Result<i64> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_ledger::count_witnesses_for_file(&conn, project, file)
    }

    /// Every `tier = 'committed'` witness row, grouped by `(project, file,
    /// symbol)`. Feeds `dream`'s successor join.
    pub fn all_committed_witnesses(&self) -> Result<Vec<witness_ledger::WitnessLedgerRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_ledger::all_committed_witnesses(&conn)
    }

    /// A single witness row by its primary key.
    pub fn witness_by_id(&self, id: i64) -> Result<Option<witness_ledger::WitnessLedgerRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_ledger::witness_by_id(&conn, id)
    }

    // ─── Witness verdicts (v10 "dreaming" — see `crate::dream`) ───
    //
    // APPEND-ONLY: insert + query only, no update/delete — see
    // `witness_verdicts`'s module doc for the full invariant.

    /// The latest recorded verdict event for a specific `witness_ledger.id`.
    pub fn latest_witness_verdict(
        &self,
        witness_id: i64,
    ) -> Result<Option<witness_verdicts::WitnessVerdictRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::latest_event(&conn, witness_id)
    }

    /// Insert a verdict event unless it is identical to the latest recorded
    /// event for that witness (see `witness_verdicts::is_new_event`).
    /// Returns whether a new row was actually written.
    pub fn insert_witness_verdict(
        &self,
        row: &witness_verdicts::WitnessVerdictRow,
    ) -> Result<bool> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::insert_verdict_if_changed(&conn, row)
    }

    /// Order-independent symbol-level current state: the resolved
    /// `Demote`/`Annotate` channel plus representative negative event iff
    /// the `(project, file, symbol)` anchor carries an uncancelled negative
    /// verdict — see `witness_verdicts`'s "Symbol-level current state"
    /// module doc for the two-channel rule chunk binding relies on.
    pub fn symbol_verdict_state(
        &self,
        project: &str,
        file: &str,
        symbol: Option<&str>,
    ) -> Result<Option<witness_verdicts::SymbolVerdictState>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::symbol_verdict_state(&conn, project, file, symbol)
    }

    /// Every `witness_verdicts` event ever recorded, newest-first, joined to
    /// its witness's anchor identity — the dream report's timeline. See
    /// `witness_verdicts::all_events_with_anchor`.
    pub fn all_dream_events(&self) -> Result<Vec<witness_verdicts::DreamEventRow>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::all_events_with_anchor(&conn)
    }

    /// The most recent dream cycle observed anywhere in the ledger:
    /// `(observed_head_oid, created_at)` of the globally newest event.
    /// `None` if `dream` has never written an event.
    pub fn last_dream_run(&self) -> Result<Option<(String, String)>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::last_dream_run(&conn)
    }

    /// Totals `(obsolete, superseded, reinstated)` across every event ever
    /// recorded — feeds `status`'s `dream.by_verdict` and the report header.
    pub fn dream_event_totals(&self) -> Result<(i64, i64, i64)> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::event_totals_by_verdict(&conn)
    }

    /// Every `(project, file, symbol)` anchor currently on the `Demote`
    /// channel — "what CSR forgot". See `witness_verdicts::all_demoted_symbols`.
    pub fn all_demoted_symbols(&self) -> Result<Vec<witness_verdicts::DemotedSymbol>> {
        let conn = self.conn.lock().map_err(|e| anyhow::anyhow!("lock: {e}"))?;
        witness_verdicts::all_demoted_symbols(&conn)
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    fn seed_chunk(
        storage: &Storage,
        id: &str,
        conversation_id: &str,
        source: &str,
        author: Option<&str>,
        content: &str,
    ) {
        storage
            .with_connection(|conn| {
                conn.execute(
                    "INSERT INTO chunks
                     (id, conversation_id, project_name, timestamp, content, message_count, source)
                     VALUES (?1, ?2, 'project', '2026-09-01T00:00:00Z', ?3, 1, ?4)",
                    rusqlite::params![id, conversation_id, content, source],
                )?;
                if let Some(author) = author {
                    conn.execute(
                        "INSERT INTO chunk_provenance (chunk_id, author, source_conv_id) VALUES (?1, ?2, ?3)",
                        rusqlite::params![id, author, conversation_id],
                    )?;
                }
                Ok(())
            })
            .unwrap();
    }

    const DEGRADED: &str = "CSR engine ready (degraded mode).";

    /// The census counts the chunks and conversations the detector labels, over
    /// one population. Plans, Codex rollouts, pure tool output and mentions are
    /// never labeled; nothing is written for being counted.
    #[test]
    fn the_census_counts_labeled_chunks_and_conversations_and_touches_nothing() {
        let storage = Storage::open_memory().unwrap();
        let recap = "recap [2m ago]: Fixed it. [[CSR:RECAP]]";
        seed_chunk(
            &storage,
            "a1",
            "labeled",
            "conversation",
            Some("user"),
            DEGRADED,
        );
        seed_chunk(
            &storage,
            "a2",
            "labeled",
            "conversation",
            Some("assistant"),
            recap,
        );
        seed_chunk(&storage, "b1", "side", "sidechain", None, DEGRADED);
        seed_chunk(
            &storage,
            "t1",
            "tool",
            "conversation",
            Some("tool_result"),
            recap,
        );
        seed_chunk(&storage, "p1", "plan:x", "plan", None, DEGRADED);
        seed_chunk(
            &storage,
            "x1",
            "codex:y",
            "codex_rollout",
            Some("user"),
            DEGRADED,
        );
        seed_chunk(
            &storage,
            "c1",
            "clean",
            "conversation",
            Some("user"),
            "ordinary work",
        );
        seed_chunk(
            &storage,
            "m1",
            "mention",
            "conversation",
            Some("user"),
            "Why does [[CSR:RECAP]] exist? See `CSR engine ready (degraded mode).`",
        );
        let before: Vec<String> = storage
            .with_connection(|conn| {
                let mut statement = conn.prepare("SELECT content FROM chunks ORDER BY id")?;
                let rows = statement
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();

        assert!(storage.cached_contamination().unwrap().is_none());
        let census = storage.contamination_census().unwrap();
        assert_eq!(
            census.conversations,
            vec![
                ("labeled".to_string(), "degraded_status".to_string()),
                ("side".to_string(), "degraded_status".to_string()),
            ]
        );
        assert_eq!(census.chunks, 3);
        assert_eq!(census.total_conversations, 7);
        // scrub's plan and the status badge read the same census
        assert_eq!(
            storage.contaminated_conversations().unwrap(),
            census.conversations
        );

        let measured = storage.refresh_contamination_cache().unwrap();
        assert_eq!((measured.conversations, measured.chunks), (2, 3));
        assert_eq!(measured.total_conversations, 7);
        assert!((measured.pct - 200.0 / 7.0).abs() < 0.001);
        assert!(!measured.last_measured.is_empty());
        assert_eq!(storage.cached_contamination().unwrap(), Some(measured));

        let after: Vec<String> = storage
            .with_connection(|conn| {
                let mut statement = conn.prepare("SELECT content FROM chunks ORDER BY id")?;
                let rows = statement
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();
        assert_eq!(after, before, "counting labels nothing into the record");
    }
}
