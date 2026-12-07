use super::*;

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
    )
    .await?;
    let format_start = Instant::now();
    let xml = format::format_linked_search(
        Some(storage),
        &page.enriched,
        query,
        &scope.scope_label,
        page.search_ms,
        embed_ms,
        &page.display_rank_scores,
        page.ce.as_ref(),
    );
    let xml = annotate_collapsed(xml, page.cross_source_collapsed);
    let xml = annotate_short_page(xml, limit, &page);
    crate::mcp::stage_timing::stage("format", format_start);
    // Session attributes appear only while the episode channel runs; with it
    // off the page is the chunk-only page, byte for byte.
    if search_mode == SearchMode::Hybrid && crate::search::episodes::channel_active(storage) {
        return Ok(annotate_sessions(xml, &page.enriched));
    }
    Ok(xml)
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
    )
    .await?;
    // Only the runtime ranking is paged later; an offline eval run under
    // another reranker must not stand in for it.
    pool.published = limit.min(pool.enriched.len());
    if matches!(rerank_mode, RecallRerankMode::Runtime) {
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
    enriched.truncate(limit);

    if crate::mcp::stage_probe::is_active() {
        let ranked: Vec<(String, String, f32)> = enriched
            .iter()
            .map(|e| (e.chunk.id.clone(), e.chunk.conversation_id.clone(), e.score))
            .collect();
        crate::mcp::stage_probe::record_stage("final_page", &ranked);
    }

    // TAD: log each RETURNED memory as an MCP-search retrieval event — after the
    // limit cut, so telemetry agrees with what the caller actually saw.
    // session_id="mcp" is a fixed label for the retrieval log, not the Claude Code
    // session (that one is `live_session_id`, used by the sink). Non-fatal.
    if record_retrievals {
        for e in &enriched {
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
