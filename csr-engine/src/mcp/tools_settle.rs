use super::*;
use crate::bridge::codex::host::request_thread_label;
use crate::bridge::item::Provider;
#[cfg(not(test))]
use crate::bridge::scope::{ancestor_chain, current_ppid};
use crate::bridge::scope::{provider_of_comm, ProcInfo};
use std::path::Path;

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
    // The pagination request identifies a query without hints. A hinted pool
    // must never replace its cache entry.
    pool.published = limit.min(pool.enriched.len());
    if matches!(rerank_mode, RecallRerankMode::Runtime) && !multiquery_recall::active() {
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
    if let Some(offset) = multiquery_recall::passage_offset() {
        if crate::mcp::stage_probe::is_active() {
            let window: Vec<_> = enriched
                .iter()
                .map(|e| (e.chunk.id.clone(), e.chunk.conversation_id.clone(), e.score))
                .collect();
            crate::mcp::stage_probe::record_stage("passage_window", &window);
        }
        slice_passage_page(&mut enriched, offset, limit);
    } else {
        enriched.truncate(limit);
    }

    if crate::mcp::stage_probe::is_active() {
        let ranked: Vec<(String, String, f32)> = enriched
            .iter()
            .map(|e| (e.chunk.id.clone(), e.chunk.conversation_id.clone(), e.score))
            .collect();
        crate::mcp::stage_probe::record_stage("final_page", &ranked);
    }

    // TAD: log each RETURNED memory as an MCP-search retrieval event — after the
    // limit cut, so telemetry agrees with what the caller actually saw.
    if record_retrievals {
        log_mcp_retrievals(storage, enriched.iter().map(|e| e.chunk.id.as_str()));
    }

    Ok(FinalPage {
        enriched,
        inline_evidence: pool.inline_evidence,
        display_rank_scores: pool.display_rank_scores,
        search_ms: pool.search_ms,
        ce: pool.ce,
        cross_source_collapsed: pool.cross_source_collapsed,
        exhausted: pool.exhausted,
    })
}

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
) -> Result<SettledPool> {
    // OVERFETCH (validity partition, issue 2; non-answer sinks): fetching
    // exactly `need` candidates lets one demoted or sunk top-N hit permanently
    // displace the valid N+1 candidate — it was never fetched, so the sink has
    // nothing to promote. Fetch extra, sink over the full set, cut at the end.
    let first = recall_pool(need);
    let memo = CallMemo::default();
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
    if distinct < need && pass.window_full && !multiquery_recall::pooling() {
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
    multiquery_recall::boost_dates(&mut enriched, query);
    // Sink resolved chunks AND dream-verdict-demoted chunks BEFORE the limit
    // cut so stale results do not occupy slots that should go to
    // unresolved/non-demoted chunks ranked below them.
    settle_window(&mut enriched, storage, &pass.validity, active_forgetting);
    // Last ordering step: the caller's own live chat answers no past question.
    sink_live_session(&mut enriched, storage, query);
    // The same text in two conversations is one row, kept at the better place
    // it holds in the order the caller gets. Done last: a copy the sinks move
    // down (the live chat, a resolved or demoted row) must not have given the
    // places of the copies above it away.
    let same_text = collapse_same_text(&mut enriched);
    let mut inline_evidence = Vec::new();
    if let Some(mut alternatives) = pass.passage_candidates {
        // The primary order is now final, including any late fallback rows.
        // Exclude this entire grouped pool before settling and slicing the
        // independent passage list; a normal grouped result is not an
        // alternative merely because it lies beyond the primary limit.
        exclude_primary_passages(&mut alternatives, &enriched);
        format::dedupe_results(&mut alternatives);
        let cross_source = collapse_cross_source_duplicates(&mut alternatives, |id| {
            storage.get_chunk_source(id).ok().flatten()
        });
        multiquery_recall::boost_dates(&mut alternatives, query);
        settle_window(
            &mut alternatives,
            storage,
            &pass.validity,
            active_forgetting,
        );
        sink_live_session(&mut alternatives, storage, query);
        let same_text = collapse_same_text(&mut alternatives);
        if multiquery_recall::passage_offset().is_some() {
            return Ok(SettledPool {
                enriched: alternatives,
                inline_evidence: Vec::new(),
                display_rank_scores: pass.display_rank_scores,
                search_ms,
                // Cross-encoder scores describe grouped representatives only.
                ce: None,
                exhausted: !pass.window_full,
                published: 0,
                cross_source_collapsed: Collapsed {
                    cross_source,
                    same_text,
                },
            });
        }
        inline_evidence = inline_evidence::select(
            storage,
            query,
            &enriched[..need.min(enriched.len())],
            &alternatives,
            &pass.inline_anchor_ids,
        )
        .unwrap_or_default();
    }
    // The label reads the order the caller gets, not the one before the sinks.
    let ce = refresh_ce(pass.ce, pass.ce_inputs.as_ref(), &ids_before, &enriched);
    Ok(SettledPool {
        enriched,
        inline_evidence,
        display_rank_scores: pass.display_rank_scores,
        search_ms,
        ce,
        exhausted: !pass.window_full,
        published: 0,
        cross_source_collapsed: Collapsed {
            same_text,
            ..pass.cross_source_collapsed
        },
    })
}

/// Slice one already-settled list; an exhausted offset is an empty page.
fn slice_passage_page(rows: &mut Vec<EnrichedResult>, offset: usize, limit: usize) {
    rows.drain(..offset.min(rows.len()));
    rows.truncate(limit);
}

/// Exclude both the final primary IDs and its normalized source text. Compare
/// after primary settlement, so late fallback, dedupe and policy sinks cannot
/// return the same evidence on both channels.
fn exclude_primary_passages(alternatives: &mut Vec<EnrichedResult>, primary: &[EnrichedResult]) {
    let primary_ids: HashSet<_> = primary.iter().map(|row| row.chunk.id.as_str()).collect();
    let primary_text: HashSet<_> = primary
        .iter()
        .filter(|row| !row.chunk.content.trim().is_empty())
        .map(|row| cross_source_key(&row.chunk.content))
        .collect();
    alternatives.retain(|row| {
        !primary_ids.contains(row.chunk.id.as_str())
            && !primary_text.contains(&cross_source_key(&row.chunk.content))
    });
}

/// The retrieval log's label when nothing names the caller's session.
const UNKNOWN_SESSION: &str = "mcp";

/// The session a search came from. `request` is the thread the request names (Codex). A Claude
/// host is read from its own per-process record, which follows `/clear`; the inherited variable
/// comes last, and never under another vendor's host, where it names whoever started that host.
fn session_label(
    request: Option<String>,
    chain: &[ProcInfo],
    claude_sessions: Option<&Path>,
    claude_env: Option<&str>,
) -> String {
    if let Some(thread) = request {
        return thread;
    }
    let host = chain
        .iter()
        .find_map(|proc| Some((proc, provider_of_comm(&proc.comm)?)));
    let candidates = match host {
        Some((proc, Provider::Claude)) => std::slice::from_ref(proc),
        Some(_) => return UNKNOWN_SESSION.into(),
        None => chain,
    };
    claude_sessions
        .and_then(|dir| {
            candidates
                .iter()
                .find_map(|proc| crate::claude_sessions::session_of(dir, proc.pid))
        })
        .map(|record| record.session_id)
        .or_else(|| claude_env.map(str::to_owned))
        .unwrap_or_else(|| UNKNOWN_SESSION.into())
}

/// Log each row a search handed back under the caller's session. Never fails the search.
pub(super) fn log_mcp_retrievals<'a>(storage: &Storage, chunk_ids: impl Iterator<Item = &'a str>) {
    // Tests never read the test runner's own ancestors or session records.
    #[cfg(test)]
    let (chain, records) = (Vec::new(), None::<std::path::PathBuf>);
    #[cfg(not(test))]
    let (chain, records) = (
        ancestor_chain(current_ppid()),
        crate::claude_sessions::sessions_dir(),
    );
    let session = session_label(
        request_thread_label(),
        &chain,
        records.as_deref(),
        live_session_id().as_deref(),
    );
    for id in chunk_ids {
        let _ = storage.log_retrieval_event(id, "chunk", "mcp_search", &session);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::codex::host::with_request_meta;

    fn host(comm: &str, pid: u32) -> ProcInfo {
        ProcInfo {
            pid,
            ppid: 1,
            started_at_us: 1,
            comm: comm.into(),
        }
    }

    #[test]
    fn a_search_is_labelled_with_the_session_that_made_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("42.json"),
            r#"{"sessionId":"after-clear","cwd":"/repo"}"#,
        )
        .unwrap();
        let records = Some(dir.path());
        let claude = [host("zsh", 41), host("claude", 42)];
        // Claude's per-process record follows `/clear`; the variable is the spawn's.
        assert_eq!(
            session_label(None, &claude, records, Some("at-spawn")),
            "after-clear"
        );
        assert_eq!(
            session_label(None, &claude, None, Some("at-spawn")),
            "at-spawn"
        );
        // Codex names the thread on the request. An inherited Claude variable is someone else's.
        let codex = [host("codex", 7), host("claude", 42)];
        assert_eq!(
            session_label(Some("thread".into()), &codex, records, Some("outer")),
            "thread"
        );
        assert_eq!(session_label(None, &codex, records, Some("outer")), "mcp");
        // No host recognised: the variable is all there is.
        assert_eq!(session_label(None, &[], None, Some("at-spawn")), "at-spawn");
        assert_eq!(session_label(None, &claude, None, None), "mcp");
    }

    #[tokio::test]
    async fn a_request_names_its_thread_even_from_a_codex_child() {
        let meta = serde_json::from_value(serde_json::json!({
            "threadId": "child", "sessionId": "parent"
        }))
        .unwrap();
        let label = with_request_meta(&meta, async { request_thread_label() }).await;
        assert_eq!(label.as_deref(), Some("child"));
        assert_eq!(request_thread_label(), None);
    }

    fn passage(id: &str, conversation: &str, content: &str) -> EnrichedResult {
        EnrichedResult {
            score: 0.8,
            chunk: crate::import::ConversationChunk {
                id: id.into(),
                conversation_id: conversation.into(),
                project_name: "test".into(),
                timestamp: "2026-12-01T00:00:00Z".into(),
                content: content.into(),
                message_count: 1,
                summary: None,
                author: crate::provenance::Speaker::Assistant,
                seq: 0,
                is_sidechain: false,
            },
            resolution: None,
            validity_demoted: false,
            trust: crate::provenance::TrustTier::Unknown,
        }
    }

    #[test]
    fn passage_pages_exclude_final_primary_ids_and_text_before_cutting() {
        let primary = vec![
            passage("winner", "one", "First visible primary source passage."),
            passage(
                "late",
                "two",
                "Late primary fallback from the same bounded pool.",
            ),
            passage(
                "tail",
                "three",
                "Another grouped representative beyond page one.",
            ),
        ];
        let alternatives = vec![
            passage("winner", "one", "First visible primary source passage."),
            passage("first", "one", "An independent supporting passage."),
            passage(
                "late",
                "two",
                "Late primary fallback from the same bounded pool.",
            ),
            passage(
                "copy",
                "other",
                "[keyword] LATE  PRIMARY fallback from the same bounded pool.",
            ),
            passage(
                "second",
                "two",
                "A provisional candidate with unique evidence.",
            ),
            passage(
                "tail",
                "three",
                "Another grouped representative beyond page one.",
            ),
            passage(
                "third",
                "four",
                "One more source passage with a different detail.",
            ),
        ];
        let page = |offset: usize, limit: usize| {
            let mut rows = alternatives.clone();
            exclude_primary_passages(&mut rows, &primary);
            slice_passage_page(&mut rows, offset, limit);
            rows.into_iter().map(|row| row.chunk.id).collect::<Vec<_>>()
        };
        assert_eq!(page(0, 2), ["first", "second"]);
        assert_eq!(page(2, 2), ["third"]);
        assert_eq!(page(0, 2), ["first", "second"]);
        assert!(page(4, 2).is_empty());
    }
}
