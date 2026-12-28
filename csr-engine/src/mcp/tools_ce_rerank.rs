use super::*;

#[cfg(test)]
thread_local! {
    pub(super) static DEV_NO_ENCODER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The cross-encoder stage of hybrid recall: score the pool (first
/// [`CE_POOL`] fused chunks plus the S1 top sessions' representatives) and
/// return the new session order with its score summary. Fails open: with no
/// model or a scoring error the S1 order comes back unchanged, no summary.
#[allow(clippy::too_many_arguments)]
pub(super) fn ce_rerank_stage(
    query: &str,
    collapsed: Vec<String>,
    fused: Vec<String>,
    enriched: &[EnrichedResult],
    session_keys: &HashMap<String, String>,
    answer_class: &HashMap<String, u8>,
    representatives: &HashMap<String, Vec<PoolChunk>>,
    admitted: &[String],
    gemma_validity: Option<&HashMap<String, ConvValidity>>,
    memo: &CallMemo,
    daemon: Option<&crate::search::vector_ipc::VectorProxy>,
) -> (Vec<String>, HashMap<String, f32>) {
    if collapsed.is_empty() {
        return (collapsed, HashMap::new());
    }
    #[cfg(test)]
    if DEV_NO_ENCODER.get() {
        return (collapsed, HashMap::new());
    }
    let ce_start = Instant::now();
    let result = ce_rerank_stage_inner(
        query,
        collapsed,
        fused,
        enriched,
        session_keys,
        answer_class,
        representatives,
        admitted,
        gemma_validity,
        memo,
        daemon,
    );
    crate::mcp::stage_timing::stage("ce", ce_start);
    result
}

#[allow(clippy::too_many_arguments)]
pub(super) fn ce_rerank_stage_inner(
    query: &str,
    collapsed: Vec<String>,
    fused: Vec<String>,
    enriched: &[EnrichedResult],
    session_keys: &HashMap<String, String>,
    answer_class: &HashMap<String, u8>,
    representatives: &HashMap<String, Vec<PoolChunk>>,
    admitted: &[String],
    gemma_validity: Option<&HashMap<String, ConvValidity>>,
    memo: &CallMemo,
    daemon: Option<&crate::search::vector_ipc::VectorProxy>,
) -> (Vec<String>, HashMap<String, f32>) {
    let by_id: HashMap<&str, &EnrichedResult> = enriched
        .iter()
        .map(|result| (result.chunk.id.as_str(), result))
        .collect();
    let fused: Vec<String> = fused
        .into_iter()
        .filter(|id| by_id.contains_key(id.as_str()))
        .collect();
    let protected: Vec<String> = collapsed
        .iter()
        .take(CE_PROTECTED_SESSIONS)
        .filter(|id| by_id.contains_key(id.as_str()))
        .cloned()
        .collect();
    let mut pool = ce_pool_ids(&fused, &protected, multiquery_recall::pool_cap());
    // Status-intent admissions ride on top of the window (empty otherwise).
    for id in admitted {
        if by_id.contains_key(id.as_str()) && !pool.contains(id) {
            pool.push(id.clone());
        }
    }
    tracing::debug!(pool = ?pool, "cross-encoder pool (chunk ids)");
    // A server that forwards to the daemon scores there and never loads the
    // model: the model and its ORT arena would stay resident in every
    // server. Without a daemon the process scores for itself.
    let encoder = match daemon {
        Some(_) => None,
        None => {
            let Some(encoder) = cross_encoder::global() else {
                warn_ce_unavailable("model files unavailable");
                return (collapsed, HashMap::new());
            };
            Some(encoder)
        }
    };
    let texts: Vec<String> = pool
        .iter()
        .map(|id| ce_pair_text(&by_id[id.as_str()].chunk))
        .collect();
    let units: Vec<&str> = texts.iter().map(String::as_str).collect();
    let keys: Vec<String> = pool
        .iter()
        .zip(&texts)
        .map(|(id, text)| CallMemo::ce_key(id, text))
        .collect();
    let score_fresh = |fresh: &[&str]| -> Result<Vec<f32>> {
        match (daemon, encoder) {
            (Some(daemon), _) => {
                crate::mcp::stage_timing::count("ce_pairs", fresh.len() as u64);
                daemon
                    .rerank(query, fresh)
                    .ok_or_else(|| anyhow::anyhow!("daemon rerank unavailable"))
            }
            (None, Some(encoder)) => encoder.score(query, fresh),
            (None, None) => anyhow::bail!("no cross-encoder"),
        }
    };
    let scores = match memo.ce_scores(&keys, &units, score_fresh) {
        Ok(scores) if scores.len() == pool.len() => scores,
        Ok(scores) => {
            warn_ce_unavailable(&format!(
                "scorer returned {} scores for {} units",
                scores.len(),
                pool.len()
            ));
            return (collapsed, HashMap::new());
        }
        Err(error) => {
            warn_ce_unavailable(&format!("{error:#}"));
            return (collapsed, HashMap::new());
        }
    };
    let mut scored: Vec<(String, String, u8, f32)> = pool
        .iter()
        .zip(scores)
        .map(|(id, score)| {
            (
                id.clone(),
                session_keys.get(id).cloned().unwrap_or_else(|| id.clone()),
                answer_class.get(id).copied().unwrap_or(0),
                score,
            )
        })
        .collect();
    if let Some(validity) = gemma_validity {
        ce_pool::prefer_valid_siblings(&mut scored, |id| is_demote_channel(validity, id));
    }
    let ordered =
        ce_reorder_with_representatives(&collapsed, session_keys, &scored, representatives);
    if tracing::enabled!(tracing::Level::DEBUG) {
        let picks = ce_reorder(&collapsed, session_keys, &scored).order;
        log_ce_scores(&scored);
        log_ce_rows(&ordered, &picks, session_keys, &scored, &by_id);
    }
    (ordered.order, ordered.by_session)
}
