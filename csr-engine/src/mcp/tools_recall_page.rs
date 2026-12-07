use super::*;
use crate::mcp::{stage_timing, synthetic};
use crate::provenance::ChunkProvenance;
use caller_queries::ExtraCandidateBatch;

pub(super) fn chunk_provenance(
    storage: &Storage,
    enriched: &[EnrichedResult],
    reflection_tags: &HashMap<String, Vec<String>>,
    batch: Option<&ExtraCandidateBatch>,
) -> HashMap<String, Option<ChunkProvenance>> {
    let ids: Vec<&str> = enriched
        .iter()
        .filter(|e| !reflection_tags.contains_key(&e.chunk.id))
        .map(|e| e.chunk.id.as_str())
        .collect();
    let found;
    let provenance = if let Some(batch) = batch {
        &batch.provenance
    } else {
        found = storage.get_chunk_provenance_many(&ids).unwrap_or_default();
        &found
    };
    ids.iter()
        .map(|id| (id.to_string(), provenance.get(*id).cloned()))
        .collect()
}

pub(super) fn filter_synthetic_rows(
    storage: &Storage,
    enriched: &mut Vec<EnrichedResult>,
    provenance: &HashMap<String, Option<ChunkProvenance>>,
    reflection_tags: &HashMap<String, Vec<String>>,
    batch: Option<&ExtraCandidateBatch>,
    echo_dropped: &mut HashSet<String>,
) {
    if let Some(batch) = batch {
        enriched.retain(|row| {
            let id = &row.chunk.id;
            if !reflection_tags.contains_key(id) && batch.synthetic.dropped.contains(id) {
                echo_dropped.insert(id.clone());
                return false;
            }
            true
        });
    } else {
        echo_dropped.extend(drop_synthetic_rows(
            storage,
            enriched,
            provenance,
            reflection_tags,
        ));
    }
}

/// Drop eval transcripts before ranking. Stored reflections are exempt.
pub(super) fn drop_synthetic_rows(
    storage: &Storage,
    enriched: &mut Vec<EnrichedResult>,
    provenance: &HashMap<String, Option<ChunkProvenance>>,
    reflection_tags: &HashMap<String, Vec<String>>,
) -> HashSet<String> {
    if !synthetic::filter_enabled() {
        return HashSet::new();
    }
    let candidates: Vec<synthetic::ChunkRef> = enriched
        .iter()
        .filter(|e| !reflection_tags.contains_key(&e.chunk.id))
        .map(|e| synthetic::ChunkRef {
            id: e.chunk.id.clone(),
            conversation_id: e.chunk.conversation_id.clone(),
            author: provenance
                .get(&e.chunk.id)
                .and_then(|row| row.as_ref())
                .map(|row| row.author),
        })
        .collect();
    let started = Instant::now();
    let dropped = synthetic::synthetic_ids(storage, &candidates);
    stage_timing::stage("synthetic_filter", started);
    if !dropped.is_empty() {
        enriched.retain(|e| !dropped.contains(&e.chunk.id));
    }
    dropped
}

pub(super) fn sink_rig_rows(
    storage: &Storage,
    enriched: &mut [EnrichedResult],
    reflection_tags: &HashMap<String, Vec<String>>,
    query: &str,
) {
    sink_rig_rows_with_batch(storage, enriched, reflection_tags, query, None);
}

/// Stable sink for rig material. Keep the query-local quote check even when
/// the caller's passes share the scan of their sessions and parents.
pub(super) fn sink_rig_rows_with_batch(
    storage: &Storage,
    enriched: &mut [EnrichedResult],
    reflection_tags: &HashMap<String, Vec<String>>,
    query: &str,
    batch: Option<&ExtraCandidateBatch>,
) {
    if !synthetic::filter_enabled() {
        return;
    }
    let started = Instant::now();
    let candidates: Vec<synthetic::SinkRef<'_>> = enriched
        .iter()
        .filter(|e| !reflection_tags.contains_key(&e.chunk.id))
        .map(|e| synthetic::SinkRef {
            id: &e.chunk.id,
            conversation_id: &e.chunk.conversation_id,
            content: &e.chunk.content,
        })
        .collect();
    let sunk = if let Some(batch) = batch {
        batch.synthetic.rig_sunk_ids(&candidates, query)
    } else {
        synthetic::rig_sunk_ids(storage, &candidates, query)
    };
    stage_timing::stage("synthetic_sink", started);
    if !sunk.is_empty() {
        enriched.sort_by_key(|e| sunk.contains(&e.chunk.id));
    }
}

pub(super) fn collapse_sessions_timed(
    chunk_lists: &[(&[String], f64)],
    session_of: impl Fn(&str) -> String,
    class_of: impl Fn(&str) -> u8,
    k: usize,
) -> Vec<String> {
    let started = Instant::now();
    let order = collapse_to_sessions_by(chunk_lists, session_of, class_of, k);
    crate::mcp::stage_timing::stage("main_session_fusion", started);
    order
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reflect_main_query(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query_vec: &[f32],
    query: &str,
    limit: usize,
    min_score: f32,
    project: Option<&str>,
    embed_ms: u64,
    filters: RecallFilters,
    rerank_intent: &str,
    search_mode: SearchMode,
    caller_queries: Option<&CallerQueries>,
) -> Result<String> {
    if let Some(extra) = caller_queries {
        let scope = resolve_search_scope(storage, project)?;
        return extra
            .search(
                storage,
                search,
                query_vec,
                query,
                limit,
                min_score,
                &scope,
                embed_ms,
                filters,
                rerank_intent,
                search_mode,
                RecallRerankMode::Runtime,
            )
            .await;
    }
    reflect_on_past_with_vec_intent(
        storage,
        search,
        query_vec,
        query,
        limit,
        min_score,
        project,
        embed_ms,
        filters.partition,
        filters.consumption,
        filters.forgetting,
        rerank_intent,
        search_mode,
    )
    .await
}

pub(super) fn reflect_conv_tag(
    storage: &Arc<Storage>,
    query: &str,
    limit: usize,
    filters: RecallFilters,
) -> Result<Option<String>> {
    let Some(conv_id) = extract_conv_id(query) else {
        return Ok(None);
    };
    lookup_by_conv_tag(
        storage,
        conv_id,
        query,
        limit.max(5),
        filters.consumption,
        filters.forgetting,
    )
}

/// Extract a conversation UUID from a query that is (or contains) a
/// `conv_<uuid>` retrieval handle, or that is a bare UUID. Injection blocks
/// hand out `csr_reflect_on_past("conv_<id>")` handles — those must resolve
/// by exact tag, never by embedding (a UUID embeds as noise and returns
/// unrelated cross-project hits; measured live 2026-07-08).
pub(super) fn extract_conv_id(query: &str) -> Option<&str> {
    if let Some(pos) = query.find("conv_") {
        if let Some(candidate) = query.get(pos + 5..pos + 5 + 36) {
            if is_uuid(candidate) {
                return Some(candidate);
            }
        }
    }
    let trimmed = query.trim();
    if is_uuid(trimmed) {
        return Some(trimmed);
    }
    None
}

/// Strict 8-4-4-4-12 hex UUID shape check.
pub(super) fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn render_exact(
    storage: &Storage,
    query: &str,
    enriched: &[EnrichedResult],
    search_ms: u64,
) -> String {
    format::format_linked_search(
        Some(storage),
        enriched,
        query,
        "conv-tag exact",
        search_ms,
        0,
        &[],
        None,
    )
}

pub(super) fn lookup_by_conv_tag(
    storage: &Arc<Storage>,
    conv_id: &str,
    query: &str,
    limit: usize,
    consumption_mode: ConsumptionMode,
    active_forgetting: bool,
) -> Result<Option<String>> {
    Ok(
        lookup_conv_tag_rows(storage, conv_id, limit, consumption_mode, active_forgetting)?
            .map(|(rows, search_ms)| render_exact(storage, query, &rows, search_ms)),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reflect_on_past_with_vec_in_scope_mode(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query_vec: &[f32],
    query: &str,
    limit: usize,
    min_score: f32,
    scope: &SearchProjectScope,
    embed_ms: u64,
    partition_enabled: bool,
    consumption_mode: ConsumptionMode,
    active_forgetting: bool,
    rerank_intent: &str,
    search_mode: SearchMode,
    rerank_mode: RecallRerankMode<'_>,
    record_retrievals: bool,
) -> Result<String> {
    let page = reflect_final_page(
        storage,
        search,
        query_vec,
        query,
        limit,
        min_score,
        scope,
        partition_enabled,
        consumption_mode,
        active_forgetting,
        rerank_intent,
        search_mode,
        rerank_mode,
        record_retrievals,
        false,
    )
    .await?;
    Ok(render(
        storage,
        &page,
        query,
        limit,
        &scope.scope_label,
        embed_ms,
        search_mode,
    ))
}

pub(super) fn render(
    storage: &Storage,
    page: &FinalPage,
    query: &str,
    limit: usize,
    scope_label: &str,
    embed_ms: u64,
    search_mode: SearchMode,
) -> String {
    let format_start = Instant::now();
    let xml = format::format_linked_search(
        Some(storage),
        &page.enriched,
        query,
        scope_label,
        page.search_ms,
        embed_ms,
        &page.display_rank_scores,
        page.ce.as_ref(),
    );
    let xml = annotate_collapsed(xml, page.cross_source_collapsed);
    let xml = annotate_short_page(xml, limit, page);
    crate::mcp::stage_timing::stage("format", format_start);
    // Session attributes appear only while the episode channel runs; with it
    // off the page is the chunk-only page, byte for byte.
    if search_mode == SearchMode::Hybrid && crate::search::episodes::channel_active(storage) {
        return annotate_sessions(xml, &page.enriched);
    }
    xml
}

/// The final result page of the production recall pipeline, before it is
/// formatted: what `reflect_on_past` returns and what the health probe reads.
pub(super) struct FinalPage {
    pub(super) enriched: Vec<EnrichedResult>,
    pub(super) display_rank_scores: Vec<DisplayRankScore>,
    pub(super) search_ms: u64,
    /// Cross-encoder summary of the recall; `None` off the CE path.
    pub(super) ce: Option<format::CeSummary>,
    /// Rows left out because another row carries the same text.
    pub(super) cross_source_collapsed: Collapsed,
    /// The last candidate window came back short: no candidate lies beyond it.
    pub(super) exhausted: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn reflect_final_page(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query_vec: &[f32],
    query: &str,
    limit: usize,
    min_score: f32,
    scope: &SearchProjectScope,
    partition_enabled: bool,
    consumption_mode: ConsumptionMode,
    active_forgetting: bool,
    rerank_intent: &str,
    search_mode: SearchMode,
    rerank_mode: RecallRerankMode<'_>,
    record_retrievals: bool,
    retain_pool: bool,
) -> Result<FinalPage> {
    // Read before the pool is built: a verdict that lands while it is built
    // leaves the pool keyed to the older generation, i.e. stale, never fresh.
    let gen_start = Instant::now();
    let verdict_generation = storage.verdict_generation();
    crate::mcp::stage_timing::stage("p_verdict_gen", gen_start);
    let mut pool = settled_pool(
        storage,
        search,
        query_vec,
        query,
        limit,
        min_score,
        scope,
        partition_enabled,
        consumption_mode,
        active_forgetting,
        rerank_intent,
        search_mode,
        rerank_mode,
        None,
        None,
    )
    .await?;
    // Only the runtime ranking is paged later; an offline eval run under
    // another reranker or a pool reserved for fusion must not stand in for it.
    pool.published = limit.min(pool.enriched.len());
    if matches!(rerank_mode, RecallRerankMode::Runtime) && !retain_pool {
        cache_pool(
            storage,
            PoolKey::new(
                query,
                scope,
                min_score,
                search_mode,
                partition_enabled,
                consumption_mode,
                active_forgetting,
                verdict_generation,
            ),
            pool.clone(),
        );
    }
    let mut enriched = pool.enriched;
    // Fusion can use candidates below the cut. The same settled ranking
    // supplies the first row whether the caller requested fusion or not.
    if !retain_pool {
        enriched.truncate(limit);
    }

    if crate::mcp::stage_probe::is_active() {
        let ranked: Vec<(String, String, f32)> = enriched
            .iter()
            .take(limit)
            .map(|e| (e.chunk.id.clone(), e.chunk.conversation_id.clone(), e.score))
            .collect();
        crate::mcp::stage_probe::record_stage("final_page", &ranked);
    }

    // TAD: log each RETURNED memory as an MCP-search retrieval event — after the
    // limit cut, so telemetry agrees with what the caller actually saw.
    // session_id="mcp" is a fixed label for the retrieval log, not the Claude Code
    // session (that one is `live_session_id`, used by the sink). Non-fatal.
    if record_retrievals {
        for e in enriched.iter().take(limit) {
            let _ = storage.log_retrieval_event(&e.chunk.id, "chunk", "mcp_search", "mcp");
        }
    }

    Ok(FinalPage {
        enriched,
        display_rank_scores: pool.display_rank_scores,
        search_ms: pool.search_ms,
        ce: pool.ce,
        cross_source_collapsed: pool.cross_source_collapsed,
        exhausted: pool.exhausted,
    })
}
