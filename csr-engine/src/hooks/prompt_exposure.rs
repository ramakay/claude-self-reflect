use super::*;

pub(super) fn episode_exposure_item(
    episode: &crate::hooks::stop::Episode,
    score: Option<f64>,
) -> ExposureItem {
    ExposureItem {
        rank: -1,
        memory_id: episode.session_id.clone(),
        conversation_id: Some(episode.session_id.clone()),
        source_type: "episode".into(),
        baseline_score: score,
        cosine: score,
        recency: None,
        graph_proximity: None,
        author: None,
        is_scaffold: false,
        is_mechanic: false,
        supersedes: false,
    }
}

pub(super) fn trial_record(
    input: &HookInput,
    items: &[ExposureItem],
    scored: &[predictor::ScoredResult],
) -> Option<(bool, String)> {
    let session = input.session_id.as_deref()?;
    let prompt = input.prompt_id.as_deref()?.trim();
    if prompt.is_empty() {
        return None;
    }
    let salt =
        crate::telemetry::timing_scrub::load_salt(&crate::telemetry::default_log_path()?).ok()?;
    let key = blake3::derive_key("CSR session injection trial v1", &salt);
    let now = chrono::Utc::now();
    let types: Vec<_> = items
        .iter()
        .map(|item| {
            let days = scored
                .iter()
                .find(|s| {
                    s.memory_id.as_ref() == Some(&item.memory_id) && s.source == item.source_type
                })
                .and_then(|s| s.timestamp.as_deref())
                .and_then(crate::temporal::parse_timestamp)
                .and_then(|ts| u32::try_from((now - ts).num_days()).ok());
            (item.source_type.as_str(), days)
        })
        .collect();
    let a = trial::assign(&key, session, &types)?;
    let id = blake3::keyed_hash(&key, format!("turn:{session:?}:{prompt}").as_bytes()).to_hex();
    Some((a.suppress,format!("csr-injection-trial-v1 turn={} arm={} chunk={} graph={} reflection_le21={} reflection_gt21={} reflection_unknown={}", &id[..32], if a.suppress{"holdout"}else{"serve"},a.chunk,a.graph,a.fresh,a.stale,a.unknown)))
}

pub(super) fn scored_exposure_item(result: &predictor::ScoredResult) -> Option<ExposureItem> {
    let memory_id = result.memory_id.clone()?;
    let recency = result.signals.iter().find_map(|signal| match signal {
        predictor::Signal::RecencyBoost(value) => Some(f64::from(*value)),
        _ => None,
    });
    Some(ExposureItem {
        rank: -1,
        memory_id,
        conversation_id: result.conversation_id.clone(),
        source_type: result.source.clone(),
        baseline_score: Some(f64::from(result.final_score)),
        cosine: Some(f64::from(result.raw_score)),
        recency,
        graph_proximity: None,
        author: (result.min_trust >= crate::provenance::TrustTier::UserHistory)
            .then(|| "user".to_string()),
        is_scaffold: crate::search::rerank::is_scaffold_text(&result.content),
        is_mechanic: crate::search::rerank::is_mechanic_text(&result.content),
        supersedes: false,
    })
}
