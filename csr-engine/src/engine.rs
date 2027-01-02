use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::sync::RwLock;

use crate::embeddings::EmbeddingEngine;
use crate::import;
use crate::import::watcher::FileWatcher;
use crate::mcp::CsrServer;
use crate::search::SearchEngine;
use crate::storage::Storage;

/// Append a timing line to ~/.claude-self-reflect/hook-timing.log.
fn log_timing(line: &str) {
    crate::telemetry::append_timing_line(line);
}

/// Initial HNSW capacity for an import-only engine's empty in-memory index.
/// Only a construction hint — hnsw_rs grows as needed — sized to comfortably
/// hold one session's worth of new chunks without reallocation.
const IMPORT_ONLY_INDEX_CAPACITY: usize = 4096;

/// Orchestrates all subsystems: storage, embeddings, search, import, and MCP.
#[derive(Clone)]
pub struct Engine {
    storage: Arc<Storage>,
    embeddings: Arc<EmbeddingEngine>,
    search: Arc<RwLock<SearchEngine>>,
    projects_dir: PathBuf,
    index_dir: PathBuf,
    /// When true, the engine never loads the on-disk HNSW cache at construction
    /// and `flush_index` is a no-op. Used by write-only hooks (precompact,
    /// session-end) that import a transcript but never search: they pay neither
    /// the ~O(corpus) `HnswIo::load_hnsw` at startup nor a full re-dump. New
    /// embeddings still land in SQLite; the next search-constructing process
    /// reconciles them via the additive-backfill path in `Engine::new`.
    ///
    /// The flush guard is the critical invariant: without it, dispatch_hook's
    /// unconditional `flush_index` would dump the near-empty in-memory index
    /// with a manifest count equal to the FULL DB count, which the next
    /// `load_from_disk` accepts as current — replacing the real many-node graph
    /// with a handful of points. Recall is not permanently lost (the next
    /// `Engine::new` compares DB ids against the cache and backfills the missing
    /// ones), but recovery costs a full re-insert of the corpus, which defeats
    /// the entire point of the import-only path.
    skip_index_persistence: bool,
    /// True only when `Engine::new` took the cache-miss path (no on-disk
    /// manifest, or one `load_from_disk` rejected outright — a corrupt file,
    /// not negative drift) and built a fresh index from SQLite. That index
    /// is compact by construction and already dumped+`clear_needs_compaction`ed
    /// before this field is set — see [`Self::index_freshly_rebuilt`].
    index_freshly_rebuilt: bool,
    /// Points `Engine::new`'s reconciliation added on top of the loaded
    /// generation, `(chunks, reflections)`: what that generation is missing
    /// relative to SQLite. The daemon counts them toward its dump budget.
    startup_backfill: (usize, usize),
    /// An MCP server that found the daemon live: vector search and query
    /// embedding go to the daemon (see [`Self::new_proxied`]).
    proxied: bool,
}

impl Engine {
    /// Create an engine from pre-built components (for testing).
    ///
    /// Derives `index_dir` as `projects_dir.join("index-v3")`. That derivation
    /// is only correct when the caller's real index directory actually lives
    /// there — true for tests, but **not** for the daemon, whose real index
    /// directory sits next to the database (`~/.claude-self-reflect/index-v3`),
    /// not under `projects_dir` (`~/.claude/projects`). A daemon-assembled
    /// engine that persists the index (`flush_index`/`dump_to_disk`/
    /// `rebuild_search_index`) must use [`Self::from_parts_with_index_dir`]
    /// instead, or it silently writes the compacted HNSW cache into the
    /// wrong directory and the real cache's `needs_compaction` marker is
    /// never cleared.
    pub fn from_parts(
        storage: Arc<Storage>,
        embeddings: Arc<EmbeddingEngine>,
        search: Arc<RwLock<SearchEngine>>,
        projects_dir: PathBuf,
    ) -> Self {
        let index_dir = projects_dir.join("index-v3");
        Self::from_parts_with_index_dir(storage, embeddings, search, projects_dir, index_dir)
    }

    /// Create an engine from pre-built components with an explicit
    /// `index_dir`, independent of `projects_dir`. Use this whenever the
    /// caller already knows its real on-disk index directory (the daemon
    /// does — see `Daemon::index_dir`) instead of relying on `from_parts`'s
    /// `projects_dir.join("index-v3")` derivation, which is wrong for any
    /// caller whose database and projects tree live in different places.
    pub fn from_parts_with_index_dir(
        storage: Arc<Storage>,
        embeddings: Arc<EmbeddingEngine>,
        search: Arc<RwLock<SearchEngine>>,
        projects_dir: PathBuf,
        index_dir: PathBuf,
    ) -> Self {
        Self {
            storage,
            embeddings,
            search,
            projects_dir,
            index_dir,
            skip_index_persistence: false,
            index_freshly_rebuilt: false,
            startup_backfill: (0, 0),
            proxied: false,
        }
    }

    pub fn new(db_path: &Path, projects_dir: &Path) -> Result<Self> {
        Self::new_with_persistence(db_path, projects_dir, true, None)
    }

    /// The daemon's engine: [`Self::new`], then two things only the owner
    /// of the generation on disk does. What startup reconciliation added on
    /// top of the loaded generation counts toward the dump budget, so a
    /// backlog left by a crash is written back instead of re-backfilled by
    /// every loader until enough new content arrives. And a cache miss that
    /// rebuilt and published the index from SQLite is remapped from that
    /// publication, so the daemon does not keep ~1.1 GB of heap vector
    /// copies of what it just wrote (review finding #9).
    pub async fn new_for_daemon(db_path: &Path, projects_dir: &Path) -> Result<Self> {
        // Upgrade and fresh install: a database with vectors and no generation
        // gets its first one here, from a child process, before any index is
        // loaded. The daemon then never builds or holds the hnsw_rs chunk graph.
        // A failure is logged; the daemon starts on the old path and the
        // regeneration tick retries with backoff.
        let bootstrap_db = db_path.to_path_buf();
        match tokio::task::spawn_blocking(move || {
            crate::index_gen::regen::bootstrap_first_generation(&bootstrap_db)
        })
        .await
        {
            Ok(Ok(Some(manifest))) => eprintln!(
                "CSR: first vector generation g{} built ({} vectors)",
                manifest.generation, manifest.count
            ),
            Ok(Ok(None)) => {}
            Ok(Err(error)) => eprintln!("CSR: first vector generation not built: {error:#}"),
            Err(error) => eprintln!("CSR: first vector generation task failed: {error}"),
        }
        let engine = Self::new(db_path, projects_dir)?;
        let _operation = engine.storage.publication_lock(&engine.index_dir)?;
        let (chunks_added, reflections_added) = engine.startup_backfill();
        engine
            .search
            .write()
            .await
            .note_unpublished(chunks_added, reflections_added);
        if engine.index_freshly_rebuilt {
            match engine.remap_published().await {
                Ok(true) => {}
                Ok(false) => {
                    tracing::info!("startup rebuild kept on the heap (no mapped publication)")
                }
                Err(error) => tracing::warn!(%error, "startup remap failed (non-fatal)"),
            }
        }
        Ok(engine)
    }

    /// Hooks proxy to a configured daemon and never rebuild a missing cache.
    pub fn new_for_hook(db_path: &Path, projects_dir: &Path) -> Result<Self> {
        Self::new_for_hook_with_home(
            db_path,
            projects_dir,
            crate::search::vector_ipc::launchd_home().as_deref(),
        )
    }

    /// [`Self::new_for_hook`] looking for the daemon's launchd job under
    /// `home` (None: nowhere).
    pub fn new_for_hook_with_home(
        db_path: &Path,
        projects_dir: &Path,
        home: Option<&Path>,
    ) -> Result<Self> {
        // Acquire before even probing the daemon: hooks do nothing during maintenance.
        let _operation = crate::maintenance::shared(db_path.parent().unwrap_or(Path::new(".")))?;
        if let Some(engine) = Self::new_proxied_with_home(db_path, projects_dir, home)? {
            return Ok(engine);
        }
        Self::new_with_persistence(db_path, projects_dir, false, None)
    }

    /// Construct the engine under an explicitly owned maintenance lock.
    pub fn new_for_maintenance(
        db_path: &Path,
        projects_dir: &Path,
        lock: &crate::maintenance::MaintenanceLock,
    ) -> Result<Self> {
        Self::new_with_persistence(db_path, projects_dir, true, Some(lock))
    }

    fn new_with_persistence(
        db_path: &Path,
        projects_dir: &Path,
        persist: bool,
        maintenance: Option<&crate::maintenance::MaintenanceLock>,
    ) -> Result<Self> {
        let t0 = std::time::Instant::now();

        tracing::info!(?db_path, "opening storage");
        let storage = Arc::new(Storage::open_with_maintenance(db_path, maintenance)?);
        let _operation = storage.operation_lock()?;
        let t_storage = t0.elapsed();

        tracing::info!("initializing embedding engine");
        let data_dir = db_path.parent().unwrap_or(Path::new("."));
        let mut embeddings = Arc::new(EmbeddingEngine::new()?.with_probe_dir(data_dir));
        let t_embed = t0.elapsed();

        // Compute index cache directory alongside the database
        let index_dir = db_path.parent().unwrap_or(Path::new(".")).join("index-v3");

        // Fast O(1) counts for staleness check (~1ms)
        let chunk_count = storage.count_chunk_embeddings()?;
        let reflection_count = storage.count_reflection_embeddings()?;
        let t_count = t0.elapsed();

        // Try loading from disk cache first
        let mut index_freshly_rebuilt = false;
        let mut startup_backfill = (0, 0);
        let cached = if persist {
            load_reconciled(&storage, &index_dir, chunk_count, reflection_count, true)?
        } else {
            let budget = std::time::Duration::from_millis(100);
            let served = load_generation_served(
                !vector_gen_disabled(),
                &storage,
                &index_dir,
                reflection_count,
                budget,
            );
            match served {
                Some(search) => Some(search),
                None => SearchEngine::load_from_disk_with_budget(
                    &index_dir,
                    chunk_count,
                    reflection_count,
                    budget,
                )?,
            }
            .map(|search| LoadedIndex {
                search,
                chunks_added: 0,
                reflections_added: 0,
            })
        };
        let search = if let Some(loaded) = cached {
            let cache_age = std::fs::metadata(index_dir.join("manifest.json"))
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|modified| std::time::SystemTime::now().duration_since(modified).ok());

            let t_total = t0.elapsed();
            let startup_line = format!(
                "CSR startup: storage={:.0}ms embed={:.0}ms cache_load={:.0}ms total={:.0}ms ({} chunks, cached)",
                t_storage.as_secs_f64() * 1000.0,
                (t_embed - t_storage).as_secs_f64() * 1000.0,
                (t_total - t_count).as_secs_f64() * 1000.0,
                t_total.as_secs_f64() * 1000.0,
                chunk_count,
            );
            eprintln!("{}", crate::telemetry::stamp_timing_line(&startup_line));
            log_timing(&startup_line);
            tracing::info!(
                chunks = chunk_count,
                reflections = reflection_count,
                "search index loaded from cache"
            );
            let backfill_added = loaded.chunks_added + loaded.reflections_added;
            if backfill_added > 0 {
                tracing::info!(
                    backfill_added,
                    cache_age_secs = cache_age.map(|d| d.as_secs()),
                    "HNSW cache behind DB at startup — additive backfill applied"
                );
            }
            startup_backfill = (loaded.chunks_added, loaded.reflections_added);
            loaded.search
        } else if !persist {
            embeddings = Arc::new(EmbeddingEngine::disabled().with_probe_dir(data_dir));
            SearchEngine::new(16)
        } else {
            // Cache miss — rebuild from SQLite vectors, streaming in bounded
            // batches so peak transient memory is O(batch) instead of
            // O(corpus) (no `load_all_chunk_vectors()` + clone-into-index).
            // The dump below writes a brand-new manifest, so there is no drift
            // and no stale age to report.
            tracing::info!("building search index from stored vectors");

            // The maintenance generation is read before the stream: a rebuild a
            // maintenance pass overtakes is refused publication and run again,
            // so it never restores rows the pass rewrote (astra r2 #4).
            let mut attempt = 1;
            let (search, chunk_total, reflection_total, t_hnsw) = loop {
                let generation = crate::search::read_maintenance_generation(&index_dir);
                let (mut search, chunk_total, reflection_total, streamed) =
                    rebuild_search_index_streaming(&storage, RECONCILE_BATCH, generation)?;
                reconcile_fresh_against_db(&storage, &mut search, &streamed)?;
                let t_hnsw = t0.elapsed();
                if !persist {
                    break (search, chunk_total, reflection_total, t_hnsw);
                }
                // Re-query counts right before dump to minimize staleness window (E-1)
                let chunk_count = storage.count_chunk_embeddings().unwrap_or(chunk_count);
                let reflection_count = storage
                    .count_reflection_embeddings()
                    .unwrap_or(reflection_count);
                match search.dump_to_disk_locked(
                    &index_dir,
                    chunk_count,
                    reflection_count,
                    &storage.publication_lock(&index_dir)?,
                ) {
                    Err(e)
                        if crate::search::crossed_maintenance(&e) && attempt < REBUILD_ATTEMPTS =>
                    {
                        tracing::warn!(error = %e, attempt, "startup rebuild crossed a maintenance pass; rebuilding");
                        attempt += 1;
                        continue;
                    }
                    Err(e) if crate::search::crossed_maintenance(&e) => return Err(e),
                    Err(e) => {
                        tracing::warn!(error = %e, "failed to cache HNSW index (non-fatal)");
                    }
                    Ok(()) => {}
                }
                crate::search::clear_needs_compaction(&index_dir);
                break (search, chunk_total, reflection_total, t_hnsw);
            };
            index_freshly_rebuilt = true;
            let t_total = t0.elapsed();

            tracing::info!(
                chunks = chunk_total,
                reflections = reflection_total,
                "search index rebuilt and cached"
            );
            let startup_line = format!(
                "CSR startup: storage={:.0}ms embed={:.0}ms hnsw={:.0}ms dump={:.0}ms total={:.0}ms ({} chunks, rebuilt)",
                t_storage.as_secs_f64() * 1000.0,
                (t_embed - t_storage).as_secs_f64() * 1000.0,
                (t_hnsw - t_count).as_secs_f64() * 1000.0,
                (t_total - t_hnsw).as_secs_f64() * 1000.0,
                t_total.as_secs_f64() * 1000.0,
                chunk_total,
            );
            eprintln!("{}", crate::telemetry::stamp_timing_line(&startup_line));
            log_timing(&startup_line);

            search
        };

        let search = if persist { search } else { search.for_hook() };

        // Clean stale numbered HNSW files from previous sessions (crash resilience).
        if persist {
            if let Ok(lock_file) = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(index_dir.join("index.lock"))
            {
                // No wait: a busy lock means a live writer; it cleans up in dump_to_disk.
                if crate::search::lock_index(&lock_file, true, std::time::Duration::ZERO).is_ok() {
                    crate::search::cleanup_stale_index_files(&index_dir);
                }
            }
        }

        // The index is built and reconciled; hand the allocator's freed transient
        // pages back to the OS so this server's steady-state footprint reflects live
        // memory rather than retained slack (macOS-only; no-op elsewhere).
        crate::runtime::release_freed_pages();

        Ok(Self {
            storage,
            embeddings,
            search: Arc::new(RwLock::new(search)),
            projects_dir: projects_dir.to_path_buf(),
            index_dir,
            skip_index_persistence: !persist,
            index_freshly_rebuilt,
            startup_backfill,
            proxied: false,
        })
    }

    /// An MCP server engine for a data dir with a configured daemon
    /// (`vector_ipc::daemon_configured`), or `None` without one (the caller
    /// then builds the full in-process engine, as before).
    ///
    /// Single owner: such a server never loads the HNSW index or the ONNX
    /// model, never starts the watcher or the enrichment loops, never imports
    /// and never publishes — whether or not the daemon answers right now. Its
    /// tools read SQLite directly and send the vector primitives to the
    /// daemon; while it does not answer, they answer keyword-only (see
    /// `mcp::CsrServer`) and try the daemon again on every call.
    pub fn new_proxied(db_path: &Path, projects_dir: &Path) -> Result<Option<Self>> {
        Self::new_proxied_with_home(
            db_path,
            projects_dir,
            crate::search::vector_ipc::launchd_home().as_deref(),
        )
    }

    /// [`Self::new_proxied`] looking for the daemon's launchd job under
    /// `home` (None: nowhere).
    pub fn new_proxied_with_home(
        db_path: &Path,
        projects_dir: &Path,
        home: Option<&Path>,
    ) -> Result<Option<Self>> {
        use crate::search::vector_ipc::{
            daemon_configured_for_database, VectorClient, VectorProxy,
        };
        let Some(data_dir) = db_path.parent() else {
            return Ok(None);
        };
        if !daemon_configured_for_database(db_path, home) {
            return Ok(None);
        }
        let Some(client) = VectorClient::for_database(db_path) else {
            return Ok(None);
        };
        let storage = Arc::new(Storage::open(db_path)?);
        let proxy = Arc::new(VectorProxy::new(client, storage.clone()).with_daemon_home(home));
        tracing::info!("daemon configured: MCP vector search and embedding go to the daemon");
        Ok(Some(Self {
            storage,
            embeddings: Arc::new(
                EmbeddingEngine::with_remote(proxy.clone()).with_probe_dir(data_dir),
            ),
            search: Arc::new(RwLock::new(SearchEngine::proxied(proxy))),
            projects_dir: projects_dir.to_path_buf(),
            index_dir: data_dir.join("index-v3"),
            skip_index_persistence: true,
            index_freshly_rebuilt: false,
            startup_backfill: (0, 0),
            proxied: true,
        }))
    }

    /// See the `proxied` field.
    pub fn is_proxied(&self) -> bool {
        self.proxied
    }

    /// The background loops an MCP server runs. Enrichment (embedding, narration,
    /// consolidation) and the message index are the daemon's when this engine is
    /// proxied to one. The graph drain always runs: a plist on disk does not mean
    /// a daemon is up, or one new enough to drain. It yields to a drainer with a
    /// fresh heartbeat (`extraction::graph_drain::another_drainer_is_live`).
    pub(crate) fn background_handles(&self) -> Vec<tokio::task::JoinHandle<()>> {
        let mut handles = if self.proxied {
            Vec::new()
        } else {
            crate::daemon::spawn_enrichment_loops(
                self.storage.clone(),
                self.embeddings.clone(),
                self.search.clone(),
                self.projects_dir().to_path_buf(),
            )
        };
        handles.extend((!self.proxied).then(|| crate::parts::follow::stand_in(&self.storage)));
        handles.extend(crate::daemon::spawn_graph_drain(self.storage.clone()));
        handles
    }

    /// Construct an engine for write-only hooks (precompact, session-end) that
    /// import a transcript but never search.
    ///
    /// Unlike [`Engine::new`], this skips loading the on-disk HNSW cache
    /// entirely — the `HnswIo::load_hnsw` that walks every point in the graph
    /// (the "setting number of points …" pass, ~O(corpus)). The in-memory index
    /// starts empty and, together with the `flush_index` guard, is never dumped,
    /// so the on-disk cache is left untouched. New embeddings are written to
    /// SQLite; the next search-constructing process picks them up via the
    /// additive-backfill path in [`Engine::new`].
    pub fn new_import_only(db_path: &Path, projects_dir: &Path) -> Result<Self> {
        let storage = Arc::new(Storage::open(db_path)?);
        let data_dir = db_path.parent().unwrap_or(Path::new("."));
        let embeddings = Arc::new(EmbeddingEngine::new()?.with_probe_dir(data_dir));
        let index_dir = data_dir.join("index-v3");
        // Imports persist vectors to SQLite without constructing a local graph.
        let search = SearchEngine::new(IMPORT_ONLY_INDEX_CAPACITY).for_hook();
        Ok(Self {
            storage,
            embeddings,
            search: Arc::new(RwLock::new(search)),
            projects_dir: projects_dir.to_path_buf(),
            index_dir,
            skip_index_persistence: true,
            index_freshly_rebuilt: false,
            startup_backfill: (0, 0),
            proxied: false,
        })
    }

    /// Import conversations from the Claude projects directory.
    /// Uses batch embedding for ~3.4x speedup over single embeds.
    pub async fn import_conversations(&self, limit: Option<usize>) -> Result<usize> {
        let projects = import::discover_projects(&self.projects_dir)?;
        let mut total = 0usize;

        for (dir, project_name) in &projects {
            let files = import::list_conversation_jsonl_files(dir)?;
            for file_path in &files {
                let attribution =
                    import::derive_conversation_attribution(&self.projects_dir, file_path);
                debug_assert_eq!(&attribution.project_name, project_name);
                total += self
                    .import_file_with_attribution(file_path, &attribution)
                    .await?;

                if let Some(lim) = limit {
                    if total >= lim {
                        return Ok(total);
                    }
                }
            }
        }

        self.flush_index().await;
        Ok(total)
    }

    /// Import a single JSONL file: parse, embed, store chunks, enrich.
    /// Supports incremental import — when a transcript grows mid-session,
    /// only new or changed chunks are embedded. Returns their number.
    pub async fn import_file(&self, file_path: &Path, project_name: &str) -> Result<usize> {
        let mut attribution =
            import::derive_conversation_attribution(&self.projects_dir, file_path);
        if attribution.parent_conversation_id.is_none() {
            attribution.project_name = project_name.into();
        }
        self.import_file_with_attribution(file_path, &attribution)
            .await
    }

    async fn import_file_with_attribution(
        &self,
        file_path: &Path,
        attribution: &import::ConversationAttribution,
    ) -> Result<usize> {
        // Mirror first, ahead of the early return below, so a transcript that is
        // already imported but never mirrored still gets its copy. Outside the
        // operation lock and opportunistic: a lock another process holds is not
        // waited for and a big backlog goes to the daemon or a detached child, so it
        // never holds up an import or a maintenance run. A no-op (one stat, a 4 KB
        // read, one indexed lookup) when the mirror is current; errors are counted
        // inside and never fail the import.
        self.mirror().sync_file_opportunistic(file_path);
        let _operation = self.storage.operation_lock()?;
        let conversation_id = file_path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if let Some(parent) = attribution.parent_conversation_id.as_deref() {
            self.storage.rescope_sidechain_conversation(
                &conversation_id,
                &attribution.project_name,
                parent,
            )?;
        }
        // Check if file is unchanged (mtime match = fully imported, nothing new)
        if self.storage.is_file_imported(file_path)? {
            return Ok(0);
        }

        // The source revision this import is about to read. Every checkpoint below
        // records this mtime, not the file's mtime at the moment of writing: a file
        // that grew meanwhile stays changed.
        let parsed_mtime_owned = crate::storage::queries::file_mtime_str(file_path);
        let parsed_mtime = parsed_mtime_owned.as_str();

        let parent_context = attribution
            .parent_conversation_id
            .as_deref()
            .map(|parent_id| {
                let message_key = import::sidechain_parent_message_key(file_path);
                self.storage
                    .parent_provenance_context(parent_id, message_key.as_deref())
            })
            .transpose()?;
        // Chunk rows stored before the scrubber are never rewritten: a legacy
        // conversation is picked up after the last message they cover.
        let resume =
            match import::legacy_resume::resolve(&self.storage, file_path, &conversation_id)? {
                import::legacy_resume::Resume::Fresh => None,
                import::legacy_resume::Resume::At(point) => Some(point),
                import::legacy_resume::Resume::Unplaced => {
                    self.storage.mark_file_imported(
                        file_path,
                        self.storage.get_imported_chunk_count(file_path)?,
                    )?;
                    return Ok(0);
                }
            };
        let stored_chunks = resume.map_or(0, |point| point.first_chunk);
        let parsed = import::parse_jsonl_file_resuming(
            file_path,
            &attribution.project_name,
            parent_context.as_ref(),
            None,
            resume,
        )?;
        let import::ParsedConversation {
            chunks,
            suppression,
            evidence,
            entrypoint,
            queued,
        } = parsed;
        if let Some(ep) = entrypoint.as_deref() {
            self.storage
                .set_conversation_entrypoint(&conversation_id, ep)?;
        }
        if chunks.is_empty() {
            // Record the skip (agent transcripts, empty conversations) so the
            // watcher doesn't re-parse the file every pass and import_percent
            // counts it as processed instead of silently under-reporting.
            self.storage.mark_file_imported_with_suppression_at(
                file_path,
                stored_chunks,
                suppression,
                parsed_mtime,
            )?;
            self.index_queued_prompts(&conversation_id, attribution, &queued)
                .await;
            return Ok(0);
        }

        // Journal v4 P4b: bind any pasted dream prompt to the dream that
        // produced it. Runs over the FULL chunk list (not just the new tail)
        // and before the incremental early-return, so a marker that arrives
        // in a later pass still binds. `INSERT OR IGNORE` makes the repeat
        // scan free. Never fatal — losing an attribution costs a metric,
        // failing the import costs the corpus.
        import::dream_marker::bind_markers(&self.storage, &conversation_id, &chunks);

        let reindexed = import::watcher::reindex_chunks(
            &self.storage,
            &self.embeddings,
            &self.search,
            attribution,
            &chunks,
            &evidence,
        )
        .await?;
        self.storage.relink_conversation(&conversation_id)?;
        self.index_queued_prompts(&conversation_id, attribution, &queued)
            .await;
        import::watcher::enrich_once(
            file_path,
            &conversation_id,
            &attribution.project_name,
            &self.storage,
            &self.embeddings,
            &self.search,
        )
        .await;
        // Last: an import that stops before this line is run again.
        self.storage.mark_file_imported_with_suppression_at(
            file_path,
            stored_chunks + chunks.len(),
            suppression,
            parsed_mtime,
        )?;

        Ok(reindexed)
    }

    /// Index the prompts typed while Claude was busy that this conversation's
    /// import found. Each is indexed once (see `import::queued_prompts`). Never
    /// fatal: a failure leaves the conversation unscanned, and the backfill reads
    /// its transcript again.
    async fn index_queued_prompts(
        &self,
        conversation_id: &str,
        attribution: &import::ConversationAttribution,
        queued: &[import::queued_prompts::QueuedRow],
    ) {
        let target = import::queued_prompts::Target {
            conversation_id,
            project_name: &attribution.project_name,
            source: attribution.source,
            parent_conversation_id: attribution.parent_conversation_id.as_deref(),
        };
        if let Err(error) = import::queued_prompts::index(
            &self.storage,
            &self.embeddings,
            &self.search,
            &target,
            queued,
        )
        .await
        {
            tracing::warn!(conv = %conversation_id, %error, "queued-prompt indexing failed (non-fatal)");
        }
        // Last step of a file's chunk writes on every path of `import_file_with_attribution`:
        // a proxied engine asks the daemon once for the file, not once per chunk.
        self.search.write().await.sync_pending_chunks();
    }

    /// Backfill missing import_state rows and run heuristic enrichment for all unenriched conversations.
    /// This repairs the enrichment pipeline when conversations exist in `chunks` but lack import_state entries.
    pub async fn backfill_and_enrich(&self) -> Result<(usize, usize)> {
        let _operation = self.storage.operation_lock()?;
        // Build conv_id -> (file_path, project_name) map once for both steps
        let projects = import::discover_projects(&self.projects_dir)?;
        let mut conv_to_file: std::collections::HashMap<String, (std::path::PathBuf, String)> =
            std::collections::HashMap::new();

        for (dir, project_name) in &projects {
            if let Ok(files) = import::list_conversation_jsonl_files(dir) {
                for file_path in files {
                    let conv_id = file_path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string();
                    conv_to_file.insert(conv_id, (file_path, project_name.clone()));
                }
            }
        }

        // Step 1: Backfill missing import_state rows
        let missing = self.storage.get_conversations_missing_import_state()?;
        let mut backfilled = 0usize;

        if !missing.is_empty() {
            eprintln!(
                "CSR: found {} conversations missing import_state rows",
                missing.len()
            );

            for conv_id in &missing {
                if let Some((file_path, _)) = conv_to_file.get(conv_id) {
                    if let Err(e) = self.storage.mark_file_imported(file_path, 0) {
                        tracing::warn!(conv = %conv_id, error = %e, "failed to backfill import_state");
                    } else {
                        backfilled += 1;
                    }
                }
            }
            eprintln!("CSR: backfilled {} import_state rows", backfilled);
        }

        // Step 2: Heuristic enrichment for all unenriched conversations
        let needing = self.storage.get_conversations_needing_heuristic()?;
        let mut enriched = 0usize;

        if !needing.is_empty() {
            eprintln!(
                "CSR: found {} conversations needing heuristic enrichment",
                needing.len()
            );

            for (conv_id, project_name) in &needing {
                if let Some((file_path, _)) = conv_to_file.get(conv_id) {
                    if let Err(e) = crate::extraction::heuristic::enrich_conversation(
                        file_path,
                        conv_id,
                        project_name,
                        &self.storage,
                        &self.embeddings,
                        &self.search,
                    )
                    .await
                    {
                        tracing::warn!(
                            conv = %conv_id,
                            error = %e,
                            "heuristic enrichment failed (non-fatal)"
                        );
                    } else {
                        enriched += 1;
                        if enriched.is_multiple_of(100) {
                            eprintln!(
                                "CSR: enriched {}/{} conversations...",
                                enriched,
                                needing.len()
                            );
                            self.flush_index().await;
                        }
                    }
                }
            }
            eprintln!(
                "CSR: heuristic enrichment complete: {}/{}",
                enriched,
                needing.len()
            );
        }

        // Final flush to persist any remaining vectors
        self.flush_index().await;

        Ok((backfilled, enriched))
    }

    // ─── Accessors for hooks ───

    pub fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    pub fn embeddings(&self) -> &Arc<EmbeddingEngine> {
        &self.embeddings
    }

    pub fn search(&self) -> &Arc<RwLock<SearchEngine>> {
        &self.search
    }

    pub fn projects_dir(&self) -> &Path {
        &self.projects_dir
    }

    /// The transcript mirror for this engine's data directory.
    pub fn mirror(&self) -> crate::mirror::Mirror<'_> {
        crate::mirror::Mirror::new(&self.storage, self.data_dir(), &self.projects_dir)
    }

    pub fn index_dir(&self) -> &Path {
        &self.index_dir
    }

    /// The data directory: the database's own, where the index directory and
    /// the maintenance lock live.
    pub fn data_dir(&self) -> &Path {
        self.index_dir.parent().unwrap_or(&self.index_dir)
    }

    /// True when this `Engine::new` call took the cache-miss path and built
    /// a fresh, compact index from SQLite from scratch (first-ever run, or
    /// `load_from_disk` rejecting a missing/corrupt manifest — interface 4,
    /// out of WP-D's scope). That index is already dumped and has
    /// `needs_compaction` cleared before construction returns, so callers
    /// like the `rebuild-index` CLI command that would otherwise
    /// unconditionally call [`Self::rebuild_search_index`] right after
    /// constructing an `Engine` can skip a second, fully redundant ~11-min
    /// rebuild of a corpus this size.
    pub fn index_freshly_rebuilt(&self) -> bool {
        self.index_freshly_rebuilt
    }

    /// See the `startup_backfill` field.
    pub fn startup_backfill(&self) -> (usize, usize) {
        self.startup_backfill
    }

    /// Flush the HNSW index to disk if it has been modified.
    /// Safe to call multiple times — skips if not dirty.
    pub async fn flush_index(&self) {
        if let Err(e) = self.flush_index_checked().await {
            tracing::warn!(error = %e, "failed to flush HNSW index (non-fatal)");
        }
    }

    /// Flush the HNSW index and propagate persistence failures to the caller.
    /// Maintenance commands use this so they cannot report success while the
    /// durable index still contains stale vectors.
    pub async fn flush_index_checked(&self) -> Result<()> {
        // Write-only engines (import-only hooks) never persist the index. The
        // in-memory index holds at most this session's chunks against an empty
        // base; dumping it would overwrite the real on-disk cache with a
        // near-empty graph carrying a full-count manifest. The next load would
        // accept it as current and (via the id-backfill in `Engine::new`)
        // recover only by re-inserting the whole corpus — the expensive rebuild
        // this path exists to avoid. See `skip_index_persistence`.
        if self.skip_index_persistence {
            return Ok(());
        }
        // On the blocking pool, writing the files under a read lock: see
        // `import::watcher::flush_index_blocking`. Current DB counts make the
        // manifest staleness-correct; a failed count is an error here.
        let storage = self.storage.clone();
        let search = self.search.clone();
        let index_dir = self.index_dir.clone();
        let flushed = tokio::task::spawn_blocking(move || {
            crate::import::watcher::flush_index_blocking(&storage, &search, &index_dir, true)
        })
        .await
        .context("index flush task failed")?;
        match flushed {
            None => Ok(()),
            Some(result) => result
                .with_context(|| format!("persisting HNSW index to {}", self.index_dir.display())),
        }
    }

    /// Rebuild the in-memory search index from the vectors stored in SQLite
    /// (chunks and reflections), swap it in, and persist it. Maintenance
    /// commands that blank many HNSW slots (`backfill scrub`) call this at the
    /// end so the persisted index is compact: search never has to over-fetch
    /// past tombstones, and the next process start loads from cache instead
    /// of rebuilding. Returns `(chunks, reflections)` indexed.
    ///
    /// The streaming rebuild itself is synchronous CPU/IO work that takes
    /// minutes on the real corpus (hnsw insert is not async) — it runs on
    /// `spawn_blocking`'s dedicated thread pool rather than directly inside
    /// this `async fn`, so it never pins a tokio runtime worker for the
    /// whole rebuild and starves every other task scheduled on that thread
    /// (the daemon's compaction loop is the caller that matters here: it
    /// shares a runtime with the file watcher and every other background
    /// loop).
    ///
    /// `rebuild_search_index_streaming` reads its id lists once, at the
    /// start of a pass that then runs for minutes — a live watcher/hook can
    /// both import new rows AND delete rows (scrub, seam rewrites) in that
    /// window; none of those other processes take the daemon's heavy-work
    /// permit. Immediately after the stream completes, re-probe current DB
    /// ids and reconcile `fresh` both directions against them, the same way
    /// `Engine::new`'s cached-load path does: backfill anything the fresh
    /// index is missing (rows that landed mid-rebuild — so the swapped-in
    /// index never regresses recall for them), and blank anything `fresh`
    /// holds that the DB no longer has (rows deleted mid-rebuild — WP-D low
    /// #6: without this, a swapped-in "fresh" index could still hand back a
    /// dead id until the next `Engine::new` reconciliation, contradicting
    /// the "no dead id is ever returned" contract).
    ///
    /// The maintenance generation is read before the stream starts; a rebuild
    /// a maintenance pass overtook is refused publication and run again (up to
    /// [`REBUILD_ATTEMPTS`] times), so it never restores rows the pass rewrote.
    pub async fn rebuild_search_index(&self) -> Result<(usize, usize)> {
        // In generation mode a rebuild is a new generation (built in a child
        // process); the hnsw_rs chunk graph is not in use and is not rebuilt.
        // Reflections stay on their hnsw_rs side, untouched here.
        if !vector_gen_disabled() && self.search.read().await.is_generation_mode() {
            let storage = self.storage.clone();
            let search = self.search.clone();
            let index_dir = self.index_dir.clone();
            let counts = tokio::task::spawn_blocking(move || -> Result<(usize, usize)> {
                let db_path = storage_db_path(&storage)
                    .context("generation rebuild needs a database file")?;
                let cfg = RegenCfg::from_env();
                let builder = || crate::index_gen::regen::run_build_child(&db_path);
                if let Tick::Failed(message) =
                    regen_tick(&storage, &search, &index_dir, &cfg, true, &builder)?
                {
                    anyhow::bail!("generation rebuild failed: {message}");
                }
                Ok((
                    storage.count_chunk_embeddings()?,
                    storage.count_reflection_embeddings()?,
                ))
            })
            .await
            .context("generation rebuild task failed")??;
            crate::search::clear_needs_compaction(&self.index_dir);
            return Ok(counts);
        }
        let _operation = self.storage.publication_lock(&self.index_dir)?;
        let mut attempt = 1;
        loop {
            let generation = crate::search::read_maintenance_generation(&self.index_dir);
            let storage = self.storage.clone();
            let operation = _operation.clone();
            let (mut fresh, chunk_count, reflection_count) =
                tokio::task::spawn_blocking(move || {
                    let _operation = operation;
                    let (mut fresh, chunk_count, reflection_count, streamed) =
                        rebuild_search_index_streaming(&storage, RECONCILE_BATCH, generation)?;
                    reconcile_fresh_against_db(&storage, &mut fresh, &streamed)?;
                    Ok::<_, anyhow::Error>((fresh, chunk_count, reflection_count))
                })
                .await
                .context("rebuild_search_index_streaming task panicked")??;

            // Keep publication separate from the streaming worker: if the
            // daemon cancels while that worker runs, its detached result is
            // dropped without ever publishing or swapping the index.
            let storage = self.storage.clone();
            let index_dir = self.index_dir.clone();
            let persist = !self.skip_index_persistence;
            let operation = _operation.clone();
            let rebuilt = tokio::task::spawn_blocking(move || {
                let _operation = operation;
                // Refuse a crossed rebuild before installing it. The serving
                // engine (and its maps) stays owned until a publish succeeds.
                if persist {
                    fresh.dump_to_disk_locked(
                        &index_dir,
                        storage.count_chunk_embeddings()?,
                        storage.count_reflection_embeddings()?,
                        &storage.publication_lock(&index_dir)?,
                    )?;
                }
                Ok::<_, anyhow::Error>((fresh, chunk_count, reflection_count))
            })
            .await
            .context("rebuild publication task panicked")?
            .with_context(|| format!("persisting HNSW index to {}", self.index_dir.display()));

            match rebuilt {
                Err(error)
                    if crate::search::crossed_maintenance(&error) && attempt < REBUILD_ATTEMPTS =>
                {
                    tracing::warn!(%error, attempt, "index rebuild crossed a maintenance pass; rebuilding");
                    attempt += 1;
                }
                Err(error) => return Err(error),
                Ok((mut fresh, chunk_count, reflection_count)) => {
                    let search = self.search.clone();
                    let storage = self.storage.clone();
                    let operation = _operation.clone();
                    tokio::task::spawn_blocking(move || {
                        // Retain exclusion even if the awaiting task is cancelled.
                        let _operation = operation;
                        let mut live = search.blocking_write();
                        catch_up_replacement(&storage, &mut fresh, &live)?;
                        let previous = live.replace_serving(fresh);
                        drop(live);
                        drop(previous);
                        Ok::<_, anyhow::Error>(())
                    })
                    .await
                    .context("replacement catch-up task failed")??;
                    // Compact by construction — clears any pending compaction
                    // request (`needs_compaction` marker) a foreground process
                    // may have left.
                    crate::search::clear_needs_compaction(&self.index_dir);
                    return Ok((chunk_count, reflection_count));
                }
            }
        }
    }

    /// Daemon only: [`remap_published_generation`] on the blocking pool.
    pub async fn remap_published(&self) -> Result<bool> {
        let storage = self.storage.clone();
        let search = self.search.clone();
        let index_dir = self.index_dir.clone();
        tokio::task::spawn_blocking(move || {
            remap_published_generation(&storage, &search, &index_dir)
        })
        .await
        .context("index remap task failed")?
    }

    /// Remove the persisted manifest before a maintenance operation mutates
    /// vectors. If the operation is interrupted or its final dump fails, the
    /// next process must rebuild from SQLite instead of accepting stale files
    /// whose row counts happen to match.
    ///
    /// It also raises the index's maintenance generation (under `index.lock`),
    /// which outlives the manifest: every engine loaded before this call stays
    /// fenced out of publishing its pre-maintenance graph, even once the pass's
    /// own rebuild has published (see `search::invalidate_for_maintenance`).
    pub fn invalidate_index_manifest(&self) -> Result<()> {
        let operation = self.storage.publication_lock(&self.index_dir)?;
        crate::search::invalidate_for_maintenance_locked(&self.index_dir, &operation)
            .map(|_| ())
            .with_context(|| {
                format!(
                    "invalidating HNSW manifest at {}",
                    self.index_dir.join("manifest.json").display()
                )
            })
    }

    /// Start the file system watcher as a background task.
    /// Returns a JoinHandle that can be awaited or dropped.
    pub fn start_watcher(&self) -> tokio::task::JoinHandle<()> {
        let watcher = FileWatcher::new(
            self.projects_dir.clone(),
            self.storage.clone(),
            self.embeddings.clone(),
            self.search.clone(),
            self.index_dir.to_path_buf(),
        );
        watcher.spawn()
    }

    /// The engine of a plain MCP server: a proxied one where a daemon is configured, else the
    /// full one. A proxied server reads a few rows per tool call: a small page cache (see
    /// `storage::MCP_READ_CACHE_KIB`). The full engine keeps the default.
    pub fn new_for_server(db_path: &Path, projects_dir: &Path) -> Result<Self> {
        crate::storage::set_read_cache_kib(crate::storage::MCP_READ_CACHE_KIB);
        if let Some(proxied) = Self::new_proxied(db_path, projects_dir)? {
            return Ok(proxied);
        }
        crate::storage::set_read_cache_kib(crate::storage::DEFAULT_READ_CACHE_KIB);
        Self::new(db_path, projects_dir)
    }

    /// This engine as an MCP server, with its background loops started and the
    /// process recorded; `mcp::late` serves it.
    ///
    /// `startup_identity`/`startup_exe_path` are this process's own exe
    /// identity and path, both captured together by `main()` before
    /// `Engine::new()` ran (storage open, HNSW load/rebuild, embeddings
    /// warm — seconds on a large corpus). Capturing either any later, here
    /// (or re-deriving the path via a fresh `current_exe()` call), would
    /// widen the window in which a replacement landing during this
    /// process's own startup goes permanently invisible to it — on Linux, a
    /// `current_exe()` call made after that window can return a `(deleted)`
    /// path (see `binary_identity::current_exe_path_and_identity`'s doc,
    /// gap-G2 review finding 4).
    pub(crate) async fn into_server(
        self,
        startup_identity: Option<crate::binary_identity::FileIdentity>,
        startup_exe_path: Option<std::path::PathBuf>,
    ) -> (CsrServer, crate::mcp::late::ServerRun) {
        let proxy = self.search.read().await.proxy().cloned();
        crate::search::cross_project::record_server_folder();
        // Enrichment loops (extraction, narrator, consolidation), unless the daemon runs them.
        let background = self.background_handles();

        let server = CsrServer::new(
            self.storage,
            self.embeddings,
            self.search,
            self.projects_dir,
            self.index_dir,
            startup_identity,
            startup_exe_path,
        );
        // Record this process in the run registry so `status` can tell any
        // session when a newer binary was installed underneath its live
        // MCP connection (gap-G2: one record per process, not a single
        // last-writer-wins stamp — see `binary_identity`).
        let run_record_path = startup_identity
            .zip(crate::binary_identity::default_run_dir())
            .and_then(|(identity, run_dir)| {
                crate::binary_identity::write_run_record(&run_dir, "mcp_stdio", identity)
            });
        // Which path answers this server's vector calls, for `status`; a
        // proxied server keeps it current across fallback and recovery.
        if let Some(path) = &run_record_path {
            match &proxy {
                Some(proxy) => proxy.attach_run_record(path.clone()),
                None => crate::binary_identity::set_run_record_search_path(
                    path,
                    crate::search::vector_ipc::PATH_IN_PROCESS,
                ),
            }
        }
        let run = crate::mcp::late::ServerRun {
            background,
            run_record_path,
        };
        (server, run)
    }
}

/// A cached generation reconciled against SQLite (see [`load_reconciled`]).
pub(crate) struct LoadedIndex {
    pub(crate) search: SearchEngine,
    /// Chunk points the generation lacked and the reconciliation inserted.
    pub(crate) chunks_added: usize,
    /// Reflection counterpart of `chunks_added`.
    pub(crate) reflections_added: usize,
}

/// Load the on-disk generation and reconcile it with SQLite: blank ids the DB
/// no longer has, insert ids it gained since the dump (fetching only the
/// missing vectors, in bounded batches). `None` when there is no usable
/// cache. `persist` lets the caller mark `needs_compaction` when tombstones
/// became material; foreground engines that never publish pass `false`.
pub(crate) fn load_reconciled(
    storage: &Storage,
    index_dir: &Path,
    chunk_count: usize,
    reflection_count: usize,
    persist: bool,
) -> Result<Option<LoadedIndex>> {
    load_reconciled_expecting(
        storage,
        index_dir,
        chunk_count,
        reflection_count,
        persist,
        None,
    )
}

/// [`load_reconciled`], refusing (`None`) a manifest that no longer names
/// the `expected` generation basenames.
fn load_reconciled_expecting(
    storage: &Storage,
    index_dir: &Path,
    chunk_count: usize,
    reflection_count: usize,
    persist: bool,
    expected: Option<&(String, String)>,
) -> Result<Option<LoadedIndex>> {
    load_reconciled_gated(
        !vector_gen_disabled(),
        storage,
        index_dir,
        chunk_count,
        reflection_count,
        persist,
        expected,
    )
}

/// `CSR_NO_VECTOR_GEN=1` restores the index-v3 path exactly: the
/// `vector_generation` watermark is ignored.
fn vector_gen_disabled() -> bool {
    std::env::var("CSR_NO_VECTOR_GEN").is_ok_and(|value| value == "1")
}

/// Serve chunks from the activated USearch generation when `enabled` and the
/// `vector_generation` watermark verifies. `None` without a watermark, so the
/// caller takes the index-v3 path. A watermark that will not load never does:
/// the generation or the previous one serves, or chunk search is keyword-only
/// until the regeneration tick builds one (`SearchEngine::load_after_failed_open`).
/// A lock timeout is the exception: `None`, and the caller's own load reports it.
fn load_generation_served(
    enabled: bool,
    storage: &Storage,
    index_dir: &Path,
    reflection_count: usize,
    budget: std::time::Duration,
) -> Option<SearchEngine> {
    if !enabled {
        return None;
    }
    match SearchEngine::load_with_generation_budget(index_dir, storage, reflection_count, budget) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("CSR: vector generation load failed: {error:#}");
            let fallback = SearchEngine::load_after_failed_open;
            fallback(index_dir, storage, reflection_count, budget, &error)
        }
    }
}

/// [`load_reconciled_expecting`] with the generation switch explicit.
fn load_reconciled_gated(
    use_generation: bool,
    storage: &Storage,
    index_dir: &Path,
    chunk_count: usize,
    reflection_count: usize,
    persist: bool,
    expected: Option<&(String, String)>,
) -> Result<Option<LoadedIndex>> {
    let _operation = storage.publication_lock(index_dir)?;
    let served = load_generation_served(
        use_generation,
        storage,
        index_dir,
        reflection_count,
        crate::search::INDEX_LOCK_TIMEOUT,
    );
    let loaded = match served {
        Some(search) => Some(search),
        None => SearchEngine::load_from_disk(index_dir, chunk_count, reflection_count)?,
    };
    let Some(mut search) = loaded else {
        return Ok(None);
    };
    // A generation-served engine reads the chunks from the generation plus the
    // delta it loaded from SQLite; the chunk graph reconciliation below does
    // not apply to it.
    let generation_served = search.is_generation_mode();
    if expected.is_some_and(|expected| search.published_basenames() != Some(expected)) {
        return Ok(None);
    }
    let mut chunks_added = 0usize;
    let mut reflections_added = 0usize;
    // Reconcile HNSW cache with DB:
    // 1. Blank orphan entries (deleted from DB since last dump)
    // 2. Backfill missing entries (added to DB since last dump)
    if let Ok(db_ids) = storage.load_all_reflection_ids() {
        let db_id_set: std::collections::HashSet<&str> =
            db_ids.iter().map(|s| s.as_str()).collect();
        let blanked = search.blank_orphan_reflections(&db_id_set);
        if blanked > 0 {
            tracing::info!(blanked, "blanked orphan reflection entries in HNSW cache");
        }

        // Backfill reflections that exist in DB but not in HNSW.
        // Fetch only the missing ids, in bounded batches — never the
        // whole reflection table.
        let missing: Vec<String> = db_id_set
            .iter()
            .filter(|id| !search.has_reflection(id))
            .map(|s| s.to_string())
            .collect();
        if !missing.is_empty() {
            if let Ok(added) = backfill_missing_reflections(storage, &mut search, &missing) {
                if added > 0 {
                    tracing::info!(added, "backfilled missing reflections into HNSW cache");
                }
                reflections_added += added;
            }
        }
    }

    // Backfill chunks added to DB since the last dump (additive drift).
    // Cheap ID probe first; only fetch the vectors that are actually
    // missing (in bounded batches) if something is missing. This is what
    // lets a stale-but-additive cache load in ~ms instead of triggering a
    // full HNSW rebuild (~tens of seconds), while keeping peak transient
    // memory O(batch) rather than O(corpus).
    // (A generation-served engine has nothing to reconcile here: its delta is
    // the chunks added or removed since the watermark.)
    if let Some(db_chunk_ids) = (!generation_served)
        .then(|| storage.load_all_chunk_ids())
        .and_then(Result::ok)
    {
        // The manifest count is written by whoever dumps, from the DB at
        // dump time. A long-running process that loaded before a purge
        // and dumps after it persists every purged vector under a count
        // that matches the DB, so the count check above accepts it.
        let db_id_set: std::collections::HashSet<&str> =
            db_chunk_ids.iter().map(|s| s.as_str()).collect();
        let orphan_chunks = search.blank_orphan_chunks(&db_id_set);
        if orphan_chunks > 0 {
            tracing::info!(orphan_chunks, "blanked orphan chunk entries in HNSW cache");
        }
        let missing: Vec<String> = db_chunk_ids
            .into_iter()
            .filter(|id| !search.has_chunk(id))
            .collect();
        if !missing.is_empty() {
            if let Ok(added) = backfill_missing_chunks(storage, &mut search, &missing) {
                if added > 0 {
                    tracing::info!(added, "backfilled missing chunks into HNSW cache");
                }
                chunks_added += added;
            }
        }
    }
    // hnsw_rs cannot delete. A blanked slot still takes a neighbour
    // position, so a cache that is materially tombstones eventually
    // wants a full rebuild for compactness. `Engine::new` runs in
    // foreground processes (MCP serve, hooks, CLI query commands), so it
    // never rebuilds here (a minutes-long stall under Claude Code's 30s
    // CONNECT_TIMEOUT); searches overfetch past tombstoned slots, and a
    // `needs_compaction` marker tells the daemon's compaction loop (or
    // `rebuild-index`) to rebuild out-of-band.
    //
    // Materiality is the CUMULATIVE blank share of each id map after this
    // reconciliation, not the ids blanked by this one load: blanks persist
    // through `dump_to_disk`, so a per-load count resets on every round
    // trip while the share grows without bound.
    //
    // Never on a generation-served engine: its rebuild is a chunk
    // generation (~1M vectors, minutes of CPU) that keeps the reflection
    // graph, so the marker came back: a full build per hook start.
    let orphans_material = !generation_served
        && (search.chunk_tombstone_count() * ORPHAN_REBUILD_DIVISOR
            > search.chunk_slot_count().max(1)
            || search.reflection_tombstone_count() * ORPHAN_REBUILD_DIVISOR
                > search.reflection_slot_count().max(1));
    if orphans_material && persist {
        tracing::info!(
            "HNSW cache holds purged vectors — serving with tombstones, marked needs_compaction"
        );
        crate::search::mark_needs_compaction(index_dir);
    }
    // Everything above (blank_orphan_*/backfill_missing_*) is pure
    // DB-mirroring reconciliation, not new content this process
    // should feel responsible for publishing — clear the dirty
    // flags it set so this process's NEXT dump (a real
    // `store_reflection` insert, an import) doesn't republish this
    // possibly-stale reconciliation over a newer generation the
    // daemon's compaction loop may swap in concurrently. See
    // `clear_reconciliation_dirty`'s doc comment (WP-D medium #2).
    search.clear_reconciliation_dirty();
    Ok(Some(LoadedIndex {
        search,
        chunks_added,
        reflections_added,
    }))
}

/// Daemon only: replace the in-memory index with the generation it just
/// published, loaded mapped from disk and reconciled with SQLite.
///
/// A compaction rebuild, and every point the daemon inserts, lives on the
/// heap: at the live size that was 773k vectors x 1.5 KB = 1.1 GB of heap
/// copies while the same vectors sat in the generation file every MCP
/// server maps (sampled live: 0 KB of the daemon's mapped file resident).
/// After the daemon's own publish those vectors are on disk, so the heap
/// copies can go; dropping the old engine also releases the map of the
/// generation it was loaded from, which the publish has already unlinked.
///
/// Returns `false` (and keeps the current engine) when the manifest no
/// longer names this engine's publish, the load fails or is not mapped, or
/// the engine was swapped meanwhile. Nothing is lost by the swap: what the
/// old engine gained after its publish is in SQLite, and the index sync
/// replays it after the loaded generation's change cursor.
pub(crate) fn remap_published_generation(
    storage: &Storage,
    search: &RwLock<SearchEngine>,
    index_dir: &Path,
) -> Result<bool> {
    // Includes reconciliation's needs_compaction marker and the final swap.
    let _operation = storage.publication_lock(index_dir)?;
    let (expected, generation) = {
        let index = search.blocking_read();
        (index.published_basenames().cloned(), index.generation())
    };
    let Some(expected) = expected else {
        return Ok(false);
    };
    let started = std::time::Instant::now();
    let chunk_count = storage.count_chunk_embeddings()?;
    let reflection_count = storage.count_reflection_embeddings()?;
    let Some(loaded) = load_reconciled_expecting(
        storage,
        index_dir,
        chunk_count,
        reflection_count,
        true,
        Some(&expected),
    )?
    else {
        return Ok(false);
    };
    if !loaded.search.is_mapped() {
        return Ok(false);
    }
    let LoadedIndex {
        search: mut fresh,
        chunks_added,
        reflections_added,
    } = loaded;
    fresh.note_unpublished(chunks_added, reflections_added);
    let mut index = search.blocking_write();
    if index.generation() != generation || index.unpublished_changes() > 0 {
        return Ok(false);
    }
    catch_up_replacement(storage, &mut fresh, &index)?;
    if !replacement_covers_live(&fresh, &index) {
        return Ok(false);
    }
    let previous = index.replace_serving(fresh);
    drop(index);
    // Freeing ~700k points takes a moment; never under the lock.
    drop(previous);
    crate::runtime::release_freed_pages();
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        chunks_added,
        reflections_added,
        "index remapped from the published generation"
    );
    Ok(true)
}

/// Result of [`follow_generation`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Follow {
    /// The engine already serves the watermark's generation (or there is none).
    Current,
    /// The engine now serves this generation.
    Swapped(u64),
    /// Not swapped now (unpublished reflection writes, or the engine was
    /// replaced meanwhile); the next tick tries again.
    Deferred,
}

/// Make `search` serve the generation the `vector_generation` watermark names.
///
/// This is the one swap used for a new generation after a regeneration and for
/// the first one (hnsw_rs chunk graph to generation, which frees that graph).
/// The replacement is loaded and caught up before the pointer swap: its delta
/// is `delta_since(watermark.seq)`, so it holds only rows newer than the new
/// watermark. Searches keep running on the old engine until the swap; the old
/// engine (and its mapping) drops after it.
pub(crate) fn follow_generation(
    storage: &Storage,
    search: &RwLock<SearchEngine>,
    index_dir: &Path,
) -> Result<Follow> {
    if vector_gen_disabled() {
        return Ok(Follow::Current);
    }
    let Some(watermark) = crate::index_gen::read_watermark(storage)? else {
        return Ok(Follow::Current);
    };
    let _operation = storage.publication_lock(index_dir)?;
    let (serving, live_generation, reflections_dirty) = {
        let index = search.blocking_read();
        (
            index.serving_generation(),
            index.generation(),
            index.unpublished_reflection_changes() > 0,
        )
    };
    if serving == Some(watermark.generation) {
        return Ok(Follow::Current);
    }
    let chunk_count = storage.count_chunk_embeddings()?;
    let reflection_count = storage.count_reflection_embeddings()?;
    if reflections_dirty {
        // The replacement reads the reflection side from disk, and a daemon
        // publishes it only at a change budget, so it is usually dirty. Write it
        // now (searches keep running under the read lock) instead of waiting.
        let published = search.blocking_read().publish_to_disk_locked(
            index_dir,
            chunk_count,
            reflection_count,
            &_operation,
        )?;
        search.blocking_write().settle_publish(published);
        if search.blocking_read().unpublished_reflection_changes() > 0 {
            return Ok(Follow::Deferred);
        }
    }
    let started = std::time::Instant::now();
    let loaded = load_reconciled_gated(
        true,
        storage,
        index_dir,
        chunk_count,
        reflection_count,
        true,
        None,
    )?;
    let Some(LoadedIndex {
        search: mut fresh, ..
    }) = loaded
    else {
        anyhow::bail!("generation {} could not be loaded", watermark.generation);
    };
    if fresh.serving_generation() != Some(watermark.generation) {
        anyhow::bail!(
            "generation {} failed to open; still serving the previous index",
            watermark.generation
        );
    }
    let mut live = search.blocking_write();
    if live.generation() != live_generation || live.unpublished_reflection_changes() > 0 {
        return Ok(Follow::Deferred);
    }
    catch_up_replacement(storage, &mut fresh, &live)?;
    if !replacement_covers_live(&fresh, &live) {
        return Ok(Follow::Deferred);
    }
    let previous = live.replace_serving(fresh);
    drop(live);
    // Unmapping the old generation (or freeing the hnsw graph) never under the lock.
    drop(previous);
    crate::runtime::release_freed_pages();
    tracing::info!(
        generation = watermark.generation,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "now serving the new vector generation"
    );
    Ok(Follow::Swapped(watermark.generation))
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RegenCfg {
    pub threshold: usize,
    pub floor: std::time::Duration,
}

impl RegenCfg {
    pub(crate) fn from_env() -> Self {
        Self {
            threshold: 0, // Resolve the default against the current watermark each tick.
            floor: std::time::Duration::from_secs(crate::index_gen::regen::regen_min_secs()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tick {
    Idle,
    /// Built this generation and now serving it.
    Regenerated(u64),
    /// Serving a generation another build (or an earlier tick) published.
    Followed(u64),
    /// Built, but the swap waits for the next tick.
    Deferred,
    /// An ordinary build is due but its start was deferred by other heavy work.
    WaitingForHeavyWork,
    Failed(String),
}

#[path = "engine_regen_tick.rs"]
mod engine_regen_tick;
pub(crate) use engine_regen_tick::{regen_tick, regen_tick_with_start};

/// The database file behind `storage` (None for an in-memory one).
pub(crate) fn storage_db_path(storage: &Storage) -> Option<PathBuf> {
    storage
        .with_connection(|conn| Ok(conn.path().map(PathBuf::from)))
        .ok()
        .flatten()
}

/// A replacement must cover the applied cursor of each live side.
fn replacement_covers_live(fresh: &SearchEngine, live: &SearchEngine) -> bool {
    fresh.side_cursor(false) >= live.side_cursor(false)
        && fresh.side_cursor(true) >= live.side_cursor(true)
}

fn catch_up_replacement(
    storage: &Storage,
    fresh: &mut SearchEngine,
    live: &SearchEngine,
) -> Result<()> {
    let _operation = storage.operation_lock()?;
    // The change log coalesces updates by id. One SQLite snapshot keeps a
    // later update from moving a required row past the fence between batches.
    storage.with_connection(|conn| {
        let snapshot = conn
            .unchecked_transaction()
            .context("opening replacement catch-up snapshot")?;
        let target = crate::storage::embedding_changes::latest_seq(&snapshot)?;
        anyhow::ensure!(
            target >= live.side_cursor(false).max(live.side_cursor(true)),
            "stored change cursor is behind the live replacement fence"
        );
        while fresh.change_cursor() < target {
            let changes = crate::storage::embedding_changes::read(
                &snapshot,
                fresh.change_cursor(),
                RECONCILE_BATCH,
            )
            .context("reading changes through replacement fence")?;
            anyhow::ensure!(
                !changes.is_empty(),
                "replacement cannot reach change cursor {target}"
            );
            for change in changes {
                if change.seq > fresh.side_cursor(change.reflection) {
                    fresh.apply_vector(change.id, change.vector, change.reflection);
                }
                fresh.advance_change_cursor(change.seq);
            }
        }
        snapshot
            .commit()
            .context("closing replacement catch-up snapshot")?;
        anyhow::ensure!(
            replacement_covers_live(fresh, live),
            "replacement does not cover live cursor"
        );
        Ok(())
    })
}

/// A loaded cache is rebuilt when orphan slots in either index exceed 1/N of
/// its live rows (5%). Below that the blanked slots cost less than a rebuild.
const ORPHAN_REBUILD_DIVISOR: usize = 20;

/// Batch size for reconciling the HNSW cache against SQLite: both the
/// additive-drift backfill (missing ids only) and the cache-miss full
/// rebuild fetch vectors this many ids at a time, so peak transient memory
/// is O(batch) instead of O(corpus). See src/engine.rs:126-165 history.
const RECONCILE_BATCH: usize = 2_000;

/// How many times a full rebuild runs when a maintenance pass keeps overtaking
/// it before it can publish.
const REBUILD_ATTEMPTS: usize = 3;

/// Fetch and insert only the given missing chunk ids, in bounded batches.
/// Never materializes more than `batch_size` vectors at once. Returns the
/// number of points actually inserted.
fn backfill_missing_chunks_batched(
    storage: &Storage,
    search: &mut SearchEngine,
    missing_ids: &[String],
    batch_size: usize,
) -> Result<usize> {
    let mut added = 0;
    for batch in missing_ids.chunks(batch_size.max(1)) {
        let vecs = storage.get_chunk_vectors_by_ids(batch)?;
        added += vecs.len();
        for (id, vec) in vecs {
            search.insert_chunk(id, vec);
        }
    }
    Ok(added)
}

fn backfill_missing_chunks(
    storage: &Storage,
    search: &mut SearchEngine,
    missing_ids: &[String],
) -> Result<usize> {
    backfill_missing_chunks_batched(storage, search, missing_ids, RECONCILE_BATCH)
}

/// Reflection counterpart of [`backfill_missing_chunks_batched`].
fn backfill_missing_reflections_batched(
    storage: &Storage,
    search: &mut SearchEngine,
    missing_ids: &[String],
    batch_size: usize,
) -> Result<usize> {
    let mut added = 0;
    for batch in missing_ids.chunks(batch_size.max(1)) {
        let vecs = storage.get_reflection_vectors_by_ids(batch)?;
        added += vecs.len();
        for (id, vec) in vecs {
            search.insert_reflection(id, vec);
        }
    }
    Ok(added)
}

fn backfill_missing_reflections(
    storage: &Storage,
    search: &mut SearchEngine,
    missing_ids: &[String],
) -> Result<usize> {
    backfill_missing_reflections_batched(storage, search, missing_ids, RECONCILE_BATCH)
}

/// Reconcile `fresh` against the CURRENT DB state, immediately after a
/// streaming rebuild (`rebuild_search_index_streaming`) completes.
///
/// That streaming pass reads its id lists once, at the start of a pass that
/// then runs for minutes on the real corpus — a live watcher/hook can both
/// import new rows AND delete rows (scrub, seam rewrites) in that window;
/// none of those other processes take the daemon's heavy-work permit. This
/// blanks anything `fresh` still holds that the DB no longer has (rows
/// deleted mid-rebuild — WP-D low #6: the swapped-in index must never hand
/// back a dead id) and backfills anything the DB has that `fresh` is
/// missing (rows that landed mid-rebuild, so the swapped-in index never
/// regresses recall for them).
///
/// Named and called by `Engine::rebuild_search_index` specifically so a
/// test can call this exact function instead of reimplementing its logic
/// inline — a test that copies this reconciliation rather than calling it
/// keeps passing even after the real blanking/backfill calls in
/// `rebuild_search_index` are deleted (WP-D low #7).
fn reconcile_fresh_against_db(
    storage: &Storage,
    fresh: &mut SearchEngine,
    streamed: &StreamedVectors,
) -> Result<()> {
    let (chunks, reflections) =
        replace_vectors_changed_while_streaming(storage, fresh, streamed)
            .context("re-checking vectors changed while the rebuild streamed")?;
    if chunks + reflections > 0 {
        tracing::info!(
            chunks,
            reflections,
            "replaced vectors re-embedded while the rebuild was streaming"
        );
    }
    let db_ids = storage.load_all_reflection_ids()?;
    let db_id_set: std::collections::HashSet<&str> = db_ids.iter().map(|s| s.as_str()).collect();
    let blanked = fresh.blank_orphan_reflections(&db_id_set);
    if blanked > 0 {
        tracing::info!(
            blanked,
            "blanked reflections deleted while the rebuild was streaming"
        );
    }
    let missing: Vec<String> = db_id_set
        .iter()
        .filter(|id| !fresh.has_reflection(id))
        .map(|s| s.to_string())
        .collect();
    if !missing.is_empty() {
        let added = backfill_missing_reflections(storage, fresh, &missing)?;
        if added > 0 {
            tracing::info!(added, "backfilled reflections that landed mid-rebuild");
        }
    }
    let db_chunk_ids = storage.load_all_chunk_ids()?;
    let db_id_set: std::collections::HashSet<&str> =
        db_chunk_ids.iter().map(|s| s.as_str()).collect();
    let blanked = fresh.blank_orphan_chunks(&db_id_set);
    if blanked > 0 {
        tracing::info!(
            blanked,
            "blanked chunks deleted while the rebuild was streaming"
        );
    }
    let missing: Vec<String> = db_id_set
        .iter()
        .filter(|id| !fresh.has_chunk(id))
        .map(|s| s.to_string())
        .collect();
    if !missing.is_empty() {
        let added = backfill_missing_chunks(storage, fresh, &missing)?;
        if added > 0 {
            tracing::info!(added, "backfilled chunks that landed mid-rebuild");
        }
    }
    Ok(())
}

/// Rebuild the HNSW index from SQLite, streaming vectors in bounded batches
/// instead of materializing `load_all_chunk_vectors()` (the whole corpus) as
/// one `Vec<(String, Vec<f32>)>` before inserting. Cheap id probes
/// (`load_all_chunk_ids` / `load_all_reflection_ids`) drive the batching;
/// each batch's vectors are moved (not cloned) into the index and dropped
/// before the next batch is fetched. Returns the built index plus the
/// (chunks, reflections) counts actually inserted and stream fingerprints.
/// `maintenance_generation` must be captured before starting the stream.
pub(crate) fn rebuild_search_index_streaming(
    storage: &Storage,
    batch_size: usize,
    maintenance_generation: u64,
) -> Result<(SearchEngine, usize, usize, StreamedVectors)> {
    // Every change up to here is visible to the reads below, so the index
    // sync may resume after it once this engine is swapped in.
    let change_cursor = storage.latest_embedding_change_seq()?;
    let chunk_ids = storage.load_all_chunk_ids()?;
    let reflection_ids = storage.load_all_reflection_ids()?;

    let estimated_size = (chunk_ids.len() + 1000).max(10_000);
    let mut search = SearchEngine::new(estimated_size);
    search.set_change_cursor(change_cursor);
    search.mark_rebuilt_at(maintenance_generation);
    let batch_size = batch_size.max(1);

    let mut chunk_prints = vec![0_u64; chunk_ids.len()];
    let mut chunk_total = 0usize;
    for (number, batch) in chunk_ids.chunks(batch_size).enumerate() {
        let vecs = storage.get_chunk_vectors_by_ids(batch)?;
        chunk_total += vecs.len();
        let at = batch_positions(batch, number * batch_size);
        for (id, vec) in vecs {
            if let Some(&position) = at.get(id.as_str()) {
                chunk_prints[position] = vector_fingerprint(&vec);
            }
            search.insert_chunk(id, vec);
        }
    }

    let mut reflection_prints = vec![0_u64; reflection_ids.len()];
    let mut reflection_total = 0usize;
    for (number, batch) in reflection_ids.chunks(batch_size).enumerate() {
        let vecs = storage.get_reflection_vectors_by_ids(batch)?;
        reflection_total += vecs.len();
        let at = batch_positions(batch, number * batch_size);
        for (id, vec) in vecs {
            if let Some(&position) = at.get(id.as_str()) {
                reflection_prints[position] = vector_fingerprint(&vec);
            }
            search.insert_reflection(id, vec);
        }
    }

    Ok((
        search,
        chunk_total,
        reflection_total,
        StreamedVectors {
            chunk_ids,
            chunk_prints,
            reflection_ids,
            reflection_prints,
            batch_size,
        },
    ))
}

/// What the streaming rebuild read: every id with a fingerprint of the vector it
/// inserted (0 when the row was gone by its batch). Reconciliation re-reads the
/// same ids and replaces any vector whose fingerprint moved, so a row re-embedded
/// while the rebuild streamed is published at its current revision (astra #7:
/// the id-only reconciliation kept the old vector because the id still existed).
pub(crate) struct StreamedVectors {
    chunk_ids: Vec<String>,
    chunk_prints: Vec<u64>,
    reflection_ids: Vec<String>,
    reflection_prints: Vec<u64>,
    batch_size: usize,
}

fn batch_positions(batch: &[String], base: usize) -> std::collections::HashMap<&str, usize> {
    batch
        .iter()
        .enumerate()
        .map(|(offset, id)| (id.as_str(), base + offset))
        .collect()
}

/// FNV-1a over the vector's bits; never 0, which marks "not read".
fn vector_fingerprint(vector: &[f32]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for value in vector {
        for byte in value.to_bits().to_le_bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash.max(1)
}

/// Replace in `fresh` every streamed vector whose stored revision changed since
/// the stream read it. Returns how many chunks and reflections were replaced.
fn replace_vectors_changed_while_streaming(
    storage: &Storage,
    fresh: &mut SearchEngine,
    streamed: &StreamedVectors,
) -> Result<(usize, usize)> {
    let mut chunks = 0;
    for (number, batch) in streamed.chunk_ids.chunks(streamed.batch_size).enumerate() {
        let at = batch_positions(batch, number * streamed.batch_size);
        for (id, vec) in storage.get_chunk_vectors_by_ids(batch)? {
            let read = at
                .get(id.as_str())
                .map(|&position| streamed.chunk_prints[position]);
            if read.is_some_and(|read| read != 0 && read != vector_fingerprint(&vec))
                && fresh.has_chunk(&id)
            {
                fresh.remove_chunk(&id);
                fresh.insert_chunk(id, vec);
                chunks += 1;
            }
        }
    }
    let mut reflections = 0;
    for (number, batch) in streamed
        .reflection_ids
        .chunks(streamed.batch_size)
        .enumerate()
    {
        let at = batch_positions(batch, number * streamed.batch_size);
        for (id, vec) in storage.get_reflection_vectors_by_ids(batch)? {
            let read = at
                .get(id.as_str())
                .map(|&position| streamed.reflection_prints[position]);
            if read.is_some_and(|read| read != 0 && read != vector_fingerprint(&vec))
                && fresh.has_reflection(&id)
            {
                fresh.remove_reflection(&id);
                fresh.insert_reflection(id, vec);
                reflections += 1;
            }
        }
    }
    Ok((chunks, reflections))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::ConversationChunk;
    use crate::provenance::Speaker;

    fn insert_test_chunk(storage: &Storage, id: &str) {
        storage
            .insert_chunk(
                &ConversationChunk {
                    id: id.into(),
                    conversation_id: "conv".into(),
                    project_name: "proj".into(),
                    timestamp: "2026-09-08T00:00:00Z".into(),
                    content: "x".into(),
                    message_count: 1,
                    summary: None,
                    author: Speaker::User,
                    seq: 0,
                    is_sidechain: false,
                },
                &[0.1_f32; 384],
            )
            .unwrap();
    }

    fn insert_test_chunk_with(storage: &Storage, id: &str, vector: &[f32]) {
        storage
            .insert_chunk(
                &ConversationChunk {
                    id: id.into(),
                    conversation_id: "conv".into(),
                    project_name: "proj".into(),
                    timestamp: "2026-09-08T00:00:00Z".into(),
                    content: "x".into(),
                    message_count: 1,
                    summary: None,
                    author: Speaker::User,
                    seq: 0,
                    is_sidechain: false,
                },
                vector,
            )
            .unwrap();
    }

    /// A unit vector along axis `axis`: orthogonal to every other axis and far
    /// from the `[0.1; 384]` filler every test chunk carries.
    fn axis(axis: usize) -> Vec<f32> {
        let mut vector = vec![0.0_f32; 384];
        vector[axis] = 1.0;
        vector
    }

    // --- WP-D: foreground `Engine::new` must not inline-rebuild on material
    // orphans; it defers to the `needs_compaction` marker instead. ---

    /// A deterministic pseudo-random 384-dim direction per seed.
    fn direction(seed: usize) -> Vec<f32> {
        let mut state = (seed as u64 + 7).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (0..384)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % 2001) as f32 / 1000.0 - 1.0
            })
            .collect()
    }

    fn insert_direction(storage: &Storage, id: &str, seed: usize) {
        storage
            .insert_chunk(
                &ConversationChunk {
                    id: id.into(),
                    conversation_id: "conv".into(),
                    project_name: "proj".into(),
                    timestamp: "2026-10-12T00:00:00Z".into(),
                    content: id.into(),
                    message_count: 1,
                    summary: None,
                    author: Speaker::User,
                    seq: 0,
                    is_sidechain: false,
                },
                &direction(seed),
            )
            .unwrap();
    }

    fn hits(search: &SearchEngine, seed: usize) -> Vec<(String, f32)> {
        search
            .search_chunks(&direction(seed), 10, -1.0)
            .into_iter()
            .map(|hit| (hit.id, hit.score))
            .collect()
    }

    /// The daemon's remap swaps its heap copies for the generation it just
    /// published, mapped: same answers, plus what SQLite gained since.
    #[test]
    fn remap_serves_the_published_generation_from_the_map() {
        let tmp = tempfile::TempDir::new().unwrap();
        let index_dir = tmp.path().join("index-v3");
        let storage = Storage::open(&tmp.path().join("csr-engine.db")).unwrap();
        for i in 0..400 {
            insert_direction(&storage, &format!("c{i}"), i);
        }
        let (rebuilt, _, _, _) = rebuild_search_index_streaming(
            &storage,
            128,
            crate::search::read_maintenance_generation(&index_dir),
        )
        .unwrap();
        assert!(!rebuilt.is_mapped());
        let search = RwLock::new(rebuilt);
        assert!(matches!(
            crate::import::watcher::flush_index_blocking(&storage, &search, &index_dir, true),
            Some(Ok(()))
        ));
        let before: Vec<_> = (0..20)
            .map(|q| hits(&search.blocking_read(), 1000 + q))
            .collect();
        let generation = search.blocking_read().generation();
        // Landed in SQLite after the publish (an extraction-loop write).
        for i in 400..405 {
            insert_direction(&storage, &format!("c{i}"), i);
        }

        assert!(remap_published_generation(&storage, &search, &index_dir).unwrap());
        let index = search.blocking_read();
        assert!(index.is_mapped());
        assert_ne!(index.generation(), generation);
        for i in 0..405 {
            assert!(index.has_chunk(&format!("c{i}")), "c{i}");
        }
        assert_eq!(
            index.unpublished_changes(),
            5,
            "the backfill is the daemon's to publish"
        );
        // The first 400 points are the published graph, untouched by the
        // backfill only where the five new points do not rank.
        for (q, expected) in before.iter().enumerate() {
            let got = hits(&index, 1000 + q);
            let unchanged: Vec<_> = got
                .iter()
                .filter(|(id, _)| id.trim_start_matches('c').parse::<usize>().unwrap() < 400)
                .cloned()
                .collect();
            assert_eq!(unchanged, expected[..unchanged.len()].to_vec(), "query {q}");
        }
    }

    #[test]
    fn r3_hooks_never_backfill_or_build_a_local_graph_for_imports() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        let projects = dir.path().join("projects");
        let storage = Storage::open(&db).unwrap();
        insert_test_chunk(&storage, "cached");
        drop(Engine::new(&db, &projects).unwrap());
        insert_test_chunk(&storage, "missing");
        // A host-level daemon installation must not turn this local-cache test into IPC.
        let cached_hook = Engine::new_with_persistence(&db, &projects, false, None).unwrap();
        let import_hook = Engine::new_import_only(&db, &projects).unwrap();
        for (engine, count) in [(cached_hook, 1), (import_hook, 0)] {
            let mut search = engine.search.blocking_write();
            assert_eq!(search.chunk_count(), count);
            search.insert_chunk("missing".into(), axis(1));
            assert!(!search.insert_reflection("r".into(), axis(2)));
            assert_eq!(search.chunk_count(), count);
            assert_eq!(search.reflection_count(), 0);
            assert_eq!(search.unpublished_changes(), 0);
        }
    }

    // --- S5-FS2: serving chunk kNN from the USearch generation by watermark ---

    pub(super) const VG_N: usize = 24;

    pub(super) fn vg_vector(i: usize) -> Vec<f32> {
        let mut state = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
        let mut v: Vec<f32> = (0..384)
            .map(|_| {
                state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = state;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((z ^ (z >> 31)) >> 40) as f32 / (1u64 << 24) as f32 - 0.5
            })
            .collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= norm);
        v
    }

    /// `VG_N` chunks in SQLite, their index-v3 dump, and a generation of them;
    /// the watermark row only when asked.
    pub(super) fn vg_fixture(watermark: bool) -> (tempfile::TempDir, std::path::PathBuf, Storage) {
        let tmp = tempfile::tempdir().unwrap();
        let index_dir = tmp.path().join("index-v3");
        let storage = Storage::open_memory().unwrap();
        let mut ids = Vec::new();
        let mut flat = Vec::new();
        for i in 0..VG_N {
            let id = format!("chunk-{i}");
            insert_test_chunk_with(&storage, &id, &vg_vector(i));
            flat.extend(vg_vector(i));
            ids.push(id);
        }
        storage
            .insert_reflection("refl-0", "content", &[], &vg_vector(900))
            .unwrap();
        let (mut search, _, _, _) = rebuild_search_index_streaming(&storage, 8, 0).unwrap();
        search.dump_to_disk(&index_dir, VG_N, 1).unwrap();
        let seq = storage
            .with_connection(|conn| {
                Ok(conn.query_row(
                    "SELECT COALESCE(MAX(seq),0) FROM embedding_changes",
                    [],
                    |r| r.get::<_, i64>(0),
                )?)
            })
            .unwrap();
        let manifest = crate::index_gen::build(&flat, 384, &ids, &index_dir, 1, seq, 2).unwrap();
        if watermark {
            crate::index_gen::write_watermark(&storage, &manifest).unwrap();
        }
        (tmp, index_dir, storage)
    }

    // ---- auto-regeneration (index_gen::regen + regen_tick / follow_generation)

    fn regen_search(index_dir: &Path, storage: &Storage) -> RwLock<SearchEngine> {
        let loaded = load_reconciled_gated(true, storage, index_dir, VG_N, 1, true, None)
            .unwrap()
            .unwrap();
        RwLock::new(loaded.search)
    }

    fn add_chunks(storage: &Storage, search: &RwLock<SearchEngine>, range: std::ops::Range<usize>) {
        for i in range {
            insert_test_chunk_with(storage, &format!("chunk-{i}"), &vg_vector(i));
        }
        crate::daemon::index_sync::replay_for_test(storage, search);
    }

    fn cfg(threshold: usize) -> RegenCfg {
        RegenCfg {
            threshold,
            floor: std::time::Duration::ZERO,
        }
    }

    fn top(search: &RwLock<SearchEngine>, i: usize) -> String {
        search.blocking_read().search_chunks(&vg_vector(i), 1, 0.0)[0]
            .id
            .clone()
    }

    #[test]
    fn a_reader_reopens_on_a_new_manifest_and_old_generations_are_pruned_to_two() {
        let (_tmp, index_dir, storage) = vg_fixture(true);
        let reader = regen_search(&index_dir, &storage);
        let writer = regen_search(&index_dir, &storage);
        add_chunks(&storage, &writer, VG_N..VG_N + 4);
        let builder = || crate::index_gen::regen::build_next_generation(&storage, &index_dir, 2);
        assert_eq!(
            regen_tick(&storage, &writer, &index_dir, &cfg(1), false, &builder).unwrap(),
            Tick::Regenerated(2)
        );
        // The reader never built anything: it notices the watermark and reopens.
        assert_eq!(reader.blocking_read().serving_generation(), Some(1));
        assert_eq!(
            follow_generation(&storage, &reader, &index_dir).unwrap(),
            Follow::Swapped(2)
        );
        assert_eq!(reader.blocking_read().serving_generation(), Some(2));
        assert_eq!(reader.blocking_read().delta_stats(), Some((0, 0)));
        assert_eq!(top(&reader, VG_N + 3), format!("chunk-{}", VG_N + 3));
        assert_eq!(
            follow_generation(&storage, &reader, &index_dir).unwrap(),
            Follow::Current
        );
        // A third and fourth generation: only current + previous stay on disk,
        // and an engine still mapping g1 keeps answering from its mapping.
        let old = regen_search(&index_dir, &storage);
        add_chunks(&storage, &writer, VG_N + 4..VG_N + 6);
        builder().unwrap();
        builder().unwrap();
        assert_eq!(
            crate::index_gen::regen::list_generations(&index_dir),
            vec![3, 4]
        );
        assert_eq!(top(&old, 7), "chunk-7");
        let fresh = regen_search(&index_dir, &storage);
        assert_eq!(fresh.blocking_read().serving_generation(), Some(4));
    }
}

#[cfg(test)]
#[path = "engine_generation_tests.rs"]
mod generation_tests;
