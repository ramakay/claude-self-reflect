use super::*;

/// Gather, fuse, sink and settle a pool wide enough for the first `need`
/// rows. Sinking happens over the whole pool BEFORE any cut, so the rows that
/// carry no answer give their slots to rows that do.
#[allow(clippy::too_many_arguments)]
pub(super) async fn settled_pool(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query_vec: &[f32],
    query: &str,
    need: usize,
    min_score: f32,
    scope: &SearchProjectScope,
    partition_enabled: bool,
    consumption_mode: ConsumptionMode,
    active_forgetting: bool,
    rerank_intent: &str,
    search_mode: SearchMode,
    rerank_mode: RecallRerankMode<'_>,
    hold_limit: usize,
) -> Result<SettledPool> {
    // OVERFETCH (validity partition, issue 2; non-answer sinks): fetching
    // exactly `need` candidates lets one demoted or sunk top-N hit permanently
    // displace the valid N+1 candidate — it was never fetched, so the sink has
    // nothing to promote. Fetch extra, sink over the full set, cut at the end.
    let first = recall_pool(need);
    let memo = CallMemo {
        exact_hold: hold_limit > 1,
        ..CallMemo::default()
    };
    let mut pass = reflect_gather_pass(
        storage,
        search,
        query_vec,
        query,
        first,
        vector_pool(need),
        min_score,
        scope,
        partition_enabled,
        consumption_mode,
        active_forgetting,
        rerank_intent,
        search_mode,
        rerank_mode,
        need,
        &memo,
    )
    .await?;
    let mut search_ms = pass.search_ms;

    // ADAPTIVE REFETCH (single, bounded): when demotions and the same-text collapse
    // leave fewer than `need` valid distinct texts AND the first window came back full,
    // refetch ONCE at 10*need (hard cap) and repartition; if still short, accept.
    let valid = pass
        .enriched
        .iter()
        .filter(|e| !is_demote_channel(&pass.validity, &e.chunk.id));
    let (rows, distinct) = (valid.clone().count(), page::distinct_rows(valid));
    if distinct < need && pass.window_full {
        // Echoes left out of the first window, or copies the page shows once, took
        // places the page needs: read wider than the first window, not the 10x floor.
        let widened = if pass.echo_dropped > 0 || distinct < rows {
            first.saturating_mul(3)
        } else {
            0
        };
        let refetch = need.saturating_mul(10).max(widened);
        if refetch > first {
            pass = reflect_gather_pass(
                storage,
                search,
                query_vec,
                query,
                refetch,
                refetch,
                min_score,
                scope,
                partition_enabled,
                consumption_mode,
                active_forgetting,
                rerank_intent,
                search_mode,
                rerank_mode,
                need,
                &memo,
            )
            .await?;
            search_ms += pass.search_ms;
        }
    }

    let mut enriched = pass.enriched;
    let ids_before: Vec<String> = enriched.iter().map(|e| e.chunk.id.clone()).collect();
    // Sink resolved chunks AND dream-verdict-demoted chunks BEFORE the limit
    // cut so stale results do not occupy slots that should go to
    // unresolved/non-demoted chunks ranked below them.
    settle_window(&mut enriched, storage, &pass.validity, active_forgetting);
    // Last sink: the caller's own live chat answers no past question.
    let live_count = sink_live_session(&mut enriched, storage, query);
    if let Some(window) = &mut pass.keyword_window {
        window.hold_tail(&enriched, live_count);
    }
    // The same text in two conversations is one row, kept at the better place
    // it holds in the order the caller gets. Done last: a copy the sinks move
    // down (the live chat, a resolved or demoted row) must not have given the
    // places of the copies above it away.
    let same_text = collapse_same_text(&mut enriched);
    let moved = pass
        .keyword_window
        .is_some_and(|window| window.apply(&mut enriched, hold_limit, query));
    let frozen = if moved { enriched.len() } else { 0 };
    // The label reads the order the caller gets, not the one before the sinks.
    let ce = refresh_ce(pass.ce, pass.ce_inputs.as_ref(), &ids_before, &enriched);
    Ok(SettledPool {
        enriched,
        display_rank_scores: pass.display_rank_scores,
        search_ms,
        ce,
        exhausted: !pass.window_full,
        published: frozen,
        cross_source_collapsed: Collapsed {
            same_text,
            ..pass.cross_source_collapsed
        },
    })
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
    let key = PoolKey::new(
        query,
        scope,
        min_score,
        search_mode,
        partition_enabled,
        consumption_mode,
        active_forgetting,
        verdict_generation,
    );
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
        if key.exact_hold { limit } else { 0 },
    )
    .await?;
    // Only the runtime ranking is paged later; an offline eval run under
    // another reranker must not stand in for it.
    pool.published = pool.published.max(limit.min(pool.enriched.len()));
    if matches!(rerank_mode, RecallRerankMode::Runtime) {
        cache_pool(storage, key, pool.clone());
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
