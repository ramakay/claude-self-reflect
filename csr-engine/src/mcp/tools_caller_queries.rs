use super::*;
use crate::mcp::synthetic::{self, ChunkRef, SyntheticBatch};
use crate::mcp::{query_validation, stage_timing, CsrServer, ReflectOnPastParams};

const MAX_EXTRA_QUERIES: usize = 8;
const MAX_QUERY_CHARS: usize = 200;
const SESSION_WINDOW: usize = 20;
const EXTRA_MIN_CHARS: usize = 40;

fn clean_queries(query: &str, extras: Vec<String>, disabled: bool) -> Vec<String> {
    if disabled {
        return Vec::new();
    }
    let query = query.trim();
    let mut seen = HashSet::new();
    extras
        .into_iter()
        .filter_map(|extra| {
            let trimmed = extra.trim();
            let cut = format::truncate_chars(trimmed, MAX_QUERY_CHARS).trim_end();
            if cut.is_empty() || trimmed == query || cut == query {
                return None;
            }
            let cut = cut.to_string();
            seen.insert(cut.clone()).then_some(cut)
        })
        .take(MAX_EXTRA_QUERIES)
        .collect()
}

pub(in crate::mcp) async fn reflect(
    server: &CsrServer,
    params: ReflectOnPastParams,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let disabled = std::env::var("CSR_NO_CALLER_QUERIES").is_ok_and(|value| value == "1");
    reflect_with_switch(server, params, disabled).await
}

async fn reflect_with_switch(
    server: &CsrServer,
    p: ReflectOnPastParams,
    disabled: bool,
) -> Result<rmcp::model::CallToolResult, rmcp::ErrorData> {
    let started = Instant::now();
    query_validation::validate(&p.query, "query")?;
    let limit = p.limit.unwrap_or(5);
    validate_page(0, limit).map_err(|e| rmcp::ErrorData::invalid_params(e.to_string(), None))?;
    let min_score = p.min_score.unwrap_or(0.3);
    let project = p.project.as_deref();
    let queries = clean_queries(&p.query, p.queries.unwrap_or_default(), disabled);
    let extra = (!queries.is_empty()).then(|| CallerQueries {
        queries,
        filter: ExtraFilter {
            caller: server.recall_caller_session(),
        },
    });
    let storage = &server.storage;
    let search = &server.search;
    let run = stage_timing::scope(
        &p.query,
        reflect_on_past_untimed(
            storage,
            &server.embeddings,
            search,
            &p.query,
            limit,
            min_score,
            project,
            extra.as_ref(),
        ),
    );
    let fallback = async {
        if let Some(extra) = &extra {
            let scope = resolve_search_scope(storage, project)?;
            extra
                .search(
                    storage,
                    search,
                    &[],
                    &p.query,
                    limit.max(1),
                    0.0,
                    &scope,
                    0,
                    RecallFilters::runtime(),
                    "other",
                    SearchMode::Fts,
                    RecallRerankMode::Baseline,
                )
                .await
        } else {
            keyword_fallback(
                storage,
                search,
                &p.query,
                limit,
                project,
                KeywordTool::Recall,
            )
            .await
        }
    };
    server
        .vector_backed(stamp_whole_call(started, run), fallback)
        .await
}

#[derive(Clone)]
pub(super) struct ExtraFilter {
    caller: Option<String>,
}

impl ExtraFilter {
    pub(super) fn allows(
        &self,
        storage: &Storage,
        chunk: &crate::import::ConversationChunk,
    ) -> bool {
        self.allows_content(&chunk.content)
            && !self
                .caller
                .as_deref()
                .is_some_and(|caller| is_session_hit(storage, chunk, caller))
    }

    pub(super) fn allows_reflection(&self, id: &str, content: &str) -> bool {
        self.allows_content(content)
            && !self
                .caller
                .as_deref()
                .is_some_and(|caller| matches_session_key(id, caller))
    }

    fn allows_content(&self, content: &str) -> bool {
        content.chars().take(EXTRA_MIN_CHARS).count() == EXTRA_MIN_CHARS
    }
}

/// A session-derived id (`conv_`, `v3_`, `story_`, etc.) ends in its session id.
pub(super) fn matches_session_key(key: &str, session: &str) -> bool {
    key == session
        || key
            .strip_suffix(session)
            .is_some_and(|prefix| prefix.ends_with('_'))
}

#[derive(Clone, Copy)]
pub(super) struct RecallFilters {
    pub(super) partition: bool,
    pub(super) consumption: ConsumptionMode,
    pub(super) forgetting: bool,
}

impl RecallFilters {
    pub(super) fn runtime() -> Self {
        // The partition flag also gates ancestry. Dream consumption only gates the verdict map.
        let partition = validity_partition_enabled();
        Self {
            partition,
            consumption: consumption_mode_for_partition(partition),
            forgetting: active_forgetting_enabled(),
        }
    }
}

pub(super) struct CallerQueries {
    queries: Vec<String>,
    filter: ExtraFilter,
}

pub(super) struct PreparedKeywordPass<'a> {
    pub(super) legs: KeywordLegs,
    pub(super) batch: &'a ExtraCandidateBatch,
}

pub(super) struct ExtraCandidateBatch {
    signals: CandidateSignals,
    pub(super) provenance: HashMap<String, crate::provenance::ChunkProvenance>,
    pub(super) synthetic: SyntheticBatch,
}

impl ExtraCandidateBatch {
    fn load(storage: &Arc<Storage>, legs: &[KeywordLegs], filters: RecallFilters) -> Self {
        let mut seen = HashSet::new();
        let chunks: Vec<_> = legs
            .iter()
            .flat_map(|legs| &legs.keyword.hits)
            .map(|(chunk, _, _)| chunk)
            .filter(|chunk| seen.insert(chunk.id.as_str()))
            .cloned()
            .collect();
        let started = Instant::now();
        // Exact and legacy witness bindings depend on the chunk and its
        // persisted conversation, so the union can share one validity read.
        let signals =
            CandidateSignals::load(storage, &chunks, filters.partition, filters.consumption);
        stage_timing::stage("f_signals_extend", started);
        let ids: Vec<_> = chunks.iter().map(|chunk| chunk.id.as_str()).collect();
        let provenance = storage.get_chunk_provenance_many(&ids).unwrap_or_default();
        let candidates: Vec<_> = chunks
            .into_iter()
            .map(|chunk| ChunkRef {
                author: provenance.get(&chunk.id).map(|row| row.author),
                id: chunk.id,
                conversation_id: chunk.conversation_id,
            })
            .collect();
        let started = Instant::now();
        let synthetic = synthetic::prepare_batch(storage, &candidates);
        stage_timing::stage("synthetic_filter", started);
        Self {
            signals,
            provenance,
            synthetic,
        }
    }

    pub(super) fn signals_for(
        &self,
        chunks: &[crate::import::ConversationChunk],
    ) -> CandidateSignals {
        let mut signals = CandidateSignals {
            ancestry_allowed: self.signals.ancestry_allowed,
            ..CandidateSignals::default()
        };
        for chunk in chunks {
            if let Some(validity) = self.signals.validity.get(&chunk.id) {
                signals.validity.insert(chunk.id.clone(), validity.clone());
            }
            if let Some(ancestry) = self.signals.ancestry.get(&chunk.conversation_id) {
                signals
                    .ancestry
                    .entry(chunk.conversation_id.clone())
                    .or_insert_with(|| ancestry.clone());
            }
        }
        signals
    }
}

async fn prepare_keyword_passes(
    storage: &Arc<Storage>,
    scope: &SearchProjectScope,
    queries: &[String],
    filter: &ExtraFilter,
) -> Result<Vec<KeywordLegs>> {
    prepare_keyword_passes_with(storage, scope, queries, filter, |query, fetch| {
        spawn_keyword_lane(storage, query, fetch, scope, SearchMode::Fts)
    })
    .await
}

async fn prepare_keyword_passes_with(
    storage: &Arc<Storage>,
    scope: &SearchProjectScope,
    queries: &[String],
    filter: &ExtraFilter,
    spawn: impl Fn(&str, usize) -> Option<tokio::task::JoinHandle<Result<KeywordLegs>>>,
) -> Result<Vec<KeywordLegs>> {
    let fetch = recall_pool(SESSION_WINDOW).min(GET_MORE_WINDOW);
    let family: Vec<_> = scope.family_projects.iter().map(String::as_str).collect();
    let family = scope.effective_project.as_ref().map(|_| family.as_slice());
    let mut prepared = Vec::with_capacity(queries.len());
    // Choose a bounded concurrency even when the caller supplies all eight
    // wordings. Collect in input order so tie-breaking in fusion is stable.
    for group in queries.chunks(4) {
        let lanes = group
            .iter()
            .map(|query| spawn(query, fetch))
            .collect::<Vec<_>>();
        for (query, lane) in group.iter().zip(lanes) {
            let mut legs =
                collect_keyword_legs(lane, storage, query, fetch, SearchMode::Fts, family).await?;
            legs.keyword
                .hits
                .retain(|(chunk, _, _)| filter.allows(storage, chunk));
            prepared.push(legs);
        }
    }
    Ok(prepared)
}

pub(super) fn valid_session_count(storage: &Storage, pass: &GatherPass) -> usize {
    pass.enriched
        .iter()
        .filter(|row| !is_demote_channel(&pass.validity, &row.chunk.id))
        .map(|row| session_key_of(storage, &row.chunk))
        .collect::<HashSet<_>>()
        .len()
}

pub(super) fn keep_first_session(storage: &Storage, rows: &mut Vec<EnrichedResult>) {
    let mut sessions = HashSet::new();
    rows.retain(|row| sessions.insert(session_key_of(storage, &row.chunk)));
}

impl CallerQueries {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn search(
        &self,
        storage: &Arc<Storage>,
        search: &Arc<RwLock<SearchEngine>>,
        query_vec: &[f32],
        query: &str,
        limit: usize,
        min_score: f32,
        scope: &SearchProjectScope,
        embed_ms: u64,
        filters: RecallFilters,
        rerank_intent: &str,
        search_mode: SearchMode,
        rerank_mode: RecallRerankMode<'_>,
    ) -> Result<String> {
        let page = reflect_final_page(
            storage,
            search,
            query_vec,
            query,
            limit,
            min_score,
            scope,
            filters.partition,
            filters.consumption,
            filters.forgetting,
            rerank_intent,
            search_mode,
            rerank_mode,
            false,
            true,
        )
        .await?;
        self.finish(
            storage,
            search,
            query,
            limit,
            scope,
            embed_ms,
            filters,
            search_mode,
            page,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish(
        &self,
        storage: &Arc<Storage>,
        search: &Arc<RwLock<SearchEngine>>,
        query: &str,
        limit: usize,
        scope: &SearchProjectScope,
        embed_ms: u64,
        filters: RecallFilters,
        search_mode: SearchMode,
        mut page: FinalPage,
    ) -> Result<String> {
        let started = Instant::now();
        let legs = prepare_keyword_passes(storage, scope, &self.queries, &self.filter).await?;
        let batch = ExtraCandidateBatch::load(storage, &legs, filters);
        let mut lists = Vec::with_capacity(self.queries.len());
        for (wording, legs) in self.queries.iter().zip(legs) {
            let pool = settled_pool(
                storage,
                search,
                &[],
                wording,
                SESSION_WINDOW,
                0.0,
                scope,
                filters.partition,
                filters.consumption,
                filters.forgetting,
                "other",
                SearchMode::Fts,
                RecallRerankMode::Baseline,
                Some(&self.filter),
                Some(PreparedKeywordPass {
                    legs,
                    batch: &batch,
                }),
            )
            .await?;
            lists.push(pool.enriched.into_iter().take(SESSION_WINDOW).collect());
        }
        stage_timing::stage("caller_extra_search", started);
        stage_timing::count("caller_queries", self.queries.len() as u64);
        let fusion_started = Instant::now();
        page.enriched = fuse(storage, page.enriched, lists, limit);
        stage_timing::stage("caller_fusion", fusion_started);
        page.search_ms += started.elapsed().as_millis() as u64;
        for row in &page.enriched {
            let _ = storage.log_retrieval_event(&row.chunk.id, "chunk", "mcp_search", "mcp");
        }
        let xml = recall_page::render(
            storage,
            &page,
            query,
            limit,
            &scope.scope_label,
            embed_ms,
            search_mode,
        );
        Ok(annotate_query_count(xml, self.queries.len()))
    }
}

fn fuse(
    storage: &Storage,
    main: Vec<EnrichedResult>,
    lists: Vec<Vec<EnrichedResult>>,
    limit: usize,
) -> Vec<EnrichedResult> {
    let mut rankings = Vec::with_capacity(1 + lists.len());
    let mut representatives = HashMap::<String, (Option<usize>, EnrichedResult)>::new();
    for (index, rows) in std::iter::once(main).chain(lists).enumerate() {
        let mut seen = HashSet::new();
        let mut ranking = Vec::with_capacity(rows.len());
        for row in rows {
            if index == 0 && ranking.len() == limit.max(SESSION_WINDOW) {
                break;
            }
            let session = session_key_of(storage, &row.chunk);
            if !seen.insert(session.clone()) {
                continue;
            }
            let rank = ranking.len();
            ranking.push(session.clone());
            match representatives.entry(session) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(((index != 0).then_some(rank), row));
                }
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let (extra_rank, best_row) = entry.get_mut();
                    if extra_rank.is_some_and(|best| rank < best) {
                        *best_row = row;
                        *extra_rank = Some(rank);
                    }
                }
            }
        }
        rankings.push(ranking);
    }
    let head = rankings[0].first();
    let weighted: Vec<_> = rankings
        .iter()
        .map(|ranking| (ranking.as_slice(), 1.0))
        .collect();
    // The shared helper uses zero-based ranks; Arm Q uses 1 / (60 + rank) with rank 1 first.
    let fused = crate::search::hybrid::fuse_rrf_weighted(&weighted, RRF_K + 1);
    head.into_iter()
        .chain(fused.iter().filter(|key| Some(*key) != head))
        .take(limit)
        .filter_map(|key| representatives.remove(key).map(|(_, row)| row))
        .collect()
}

fn annotate_query_count(xml: String, count: usize) -> String {
    let closing = if xml.contains("  </summary>\n") {
        "  </summary>\n"
    } else {
        "  </meta>\n"
    };
    xml.replacen(
        closing,
        &format!("    <extra-queries>{count}</extra-queries>\n{closing}"),
        1,
    )
}

#[cfg(all(test, unix))]
#[path = "tools_caller_queries_tests.rs"]
mod tests;
