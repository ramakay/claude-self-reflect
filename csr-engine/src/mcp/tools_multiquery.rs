use super::*;
use crate::mcp::multiquery::{interleave, Hints};

#[path = "tools_parts.rs"]
mod parts;
pub(crate) use parts::cli_hits;
pub(in crate::mcp) use parts::more_from_parts;

struct Prepared {
    hints: Hints,
    extras: Vec<Vec<f32>>,
    /// Filled by the page's own reads, taken once by [`wide_evidence`].
    wide: std::sync::Mutex<wide_evidence::Reads>,
}

tokio::task_local! {
    static CURRENT: Prepared;
}

/// Keep what a page read for [`wide_evidence`]. A later pass replaces it.
pub(super) fn keep_wide(keep: impl FnOnce(&mut wide_evidence::Reads)) {
    let _ = CURRENT.try_with(|p| p.wide.lock().map(|mut reads| keep(&mut reads)).ok());
}

pub(super) fn take_wide() -> wide_evidence::Reads {
    CURRENT
        .try_with(|p| {
            let reads = p.wide.lock().ok();
            reads.map(|mut reads| std::mem::take(&mut *reads))
        })
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Run `run` as a call that sent `hints`, whose phrases embed to `extras`.
#[cfg(test)]
pub(super) async fn with_hints<T>(
    hints: Hints,
    extras: Vec<Vec<f32>>,
    run: impl std::future::Future<Output = T>,
) -> T {
    let wide = std::sync::Mutex::default();
    let prepared = Prepared {
        hints,
        extras,
        wide,
    };
    CURRENT.scope(prepared, run).await
}

pub(super) fn plain_alternates() -> bool {
    CURRENT
        .try_with(|p| p.hints.plain_alternates())
        .unwrap_or(false)
}

pub(super) fn pooling() -> bool {
    CURRENT
        .try_with(|p| !p.hints.phrases.is_empty())
        .unwrap_or(false)
}

pub(super) fn passage_offset() -> Option<usize> {
    CURRENT.try_with(|p| p.hints.passage_offset).ok().flatten()
}

pub(super) fn include_evidence() -> bool {
    CURRENT
        .try_with(|p| p.hints.include_evidence)
        .unwrap_or(false)
}

pub(super) fn active() -> bool {
    CURRENT.try_with(|_| ()).is_ok()
}

pub(super) fn pool_cap() -> usize {
    // Explicit trial only. Protected representatives and admissions remain mandatory.
    if std::env::var("CSR_CE_TRIAL_POOL").as_deref() == Ok("16") {
        return 16;
    }
    // The candidate union already gives each phrasing a turn. Keep the
    // scorer near its single-query budget as that union gets wider.
    CURRENT
        .try_with(|p| CE_POOL + 2 * p.hints.phrases.len())
        .unwrap_or(CE_POOL)
}

pub(super) fn phrases() -> Vec<String> {
    CURRENT
        .try_with(|p| p.hints.phrases.clone())
        .unwrap_or_default()
}

pub(super) fn exact_terms() -> Vec<String> {
    CURRENT
        .try_with(|p| p.hints.exact.iter().map(|s| s.to_lowercase()).collect())
        .unwrap_or_default()
}

pub(super) fn extra_vectors() -> Vec<Vec<f32>> {
    CURRENT.try_with(|p| p.extras.clone()).unwrap_or_default()
}

pub(super) fn alternate_count() -> usize {
    CURRENT.try_with(|p| p.hints.alternate_count).unwrap_or(0)
}

pub(super) fn boost_dates(rows: &mut [EnrichedResult], query: &str) {
    let _ = CURRENT.try_with(|p| boost_dates_with_hint(rows, query, &p.hints));
}

pub(super) fn boost_dates_with_hint(rows: &mut [EnrichedResult], query: &str, hints: &Hints) {
    // A date match can overtake one adjacent row. The primary ranking
    // still governs the page and the normal validity sinks run afterwards.
    let mut at = 1;
    while at < rows.len() {
        if hints.matches_when(&rows[at].chunk.timestamp)
            && !hints.matches_when(&rows[at - 1].chunk.timestamp)
            && non_answer_class(&rows[at].chunk.content, query) == 0
        {
            rows.swap(at - 1, at);
            at += 1;
        }
        at += 1;
    }
}

pub(super) async fn embed_phrases(
    embeddings: &Arc<EmbeddingEngine>,
    query: &str,
    phrases: &[String],
) -> Result<(Vec<f32>, Vec<Vec<f32>>)> {
    if phrases.is_empty() {
        return Ok((embed_query(embeddings, query).await?, Vec::new()));
    }
    let inputs: Vec<_> = std::iter::once(query.to_owned())
        .chain(phrases.iter().cloned())
        .collect();
    let embeddings = embeddings.clone();
    tokio::task::spawn_blocking(move || {
        let texts: Vec<_> = inputs.iter().map(String::as_str).collect();
        let vectors = embeddings.embed(&texts)?;
        anyhow::ensure!(
            vectors.len() == texts.len(),
            "unexpected query embedding count"
        );
        let mut vectors = vectors.into_iter();
        let primary = vectors.next().expect("the primary query is present");
        Ok((primary, vectors.collect()))
    })
    .await?
}

pub(in crate::mcp) async fn keyword_recall(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    limit: usize,
    project: Option<&str>,
    hints: &Hints,
) -> Result<String> {
    anyhow::ensure!(
        hints.passage_offset.is_none(),
        "passage alternatives unavailable while semantic retrieval is unavailable"
    );
    let run = keyword_fallback(storage, search, query, limit, project, KeywordTool::Recall);
    if hints.is_empty() {
        run.await
    } else {
        CURRENT
            .scope(
                Prepared {
                    hints: hints.clone(),
                    extras: Vec::new(),
                    wide: std::sync::Mutex::default(),
                },
                run,
            )
            .await
    }
}

fn leg_rows<T: Default>(read: Result<T>, strict: bool) -> Result<T> {
    match read {
        Err(e) if !strict && !crate::storage::chunk_keyword::is_interrupt(&e) => Ok(T::default()),
        result => result,
    }
}

/// `depth` above 0 also keeps the ids of that many chunk rows, in `wide`.
fn read_keyword_legs(
    storage: &Storage,
    query: &str,
    fetch: usize,
    depth: usize,
    search_mode: SearchMode,
    family: Option<&[&str]>,
    strict: bool,
) -> Result<KeywordLegs> {
    let mut postings_hits: Vec<(String, f64)> = Vec::new();
    let mut postings_weight = 0.0_f64;
    // Empty (no allocation) unless stage timing is on.
    let timing = crate::mcp::stage_timing::enabled();
    let mut leg_ms: Vec<(&'static str, f64)> = Vec::new();
    if search_mode == SearchMode::Hybrid {
        let idents = crate::search::identifiers::analyze_query(query);
        if !idents.is_empty() {
            let sub_start = Instant::now();
            postings_hits = leg_rows(storage.search_postings(&idents, fetch, family), strict)?;
            if timing {
                leg_ms.push(("f_postings", sub_start.elapsed().as_secs_f64() * 1000.0));
            }
            if !postings_hits.is_empty() {
                postings_weight = id_channel_weight(&idents, &postings_term_dfs(storage, &idents));
            }
        }
    }
    let sub_start = Instant::now();
    let deep = if depth > 0 {
        crate::search::hybrid::keyword_chunk_hits_deep(storage, query, fetch, depth, family)?
    } else {
        None
    };
    let family_vec = family.map(<[&str]>::to_vec);
    let (keyword, wide) = if let Some((keyword, ids)) = deep {
        (keyword, vec![ids])
    } else if strict {
        let plain =
            crate::search::hybrid::keyword_chunk_hits_strict(storage, query, fetch, family_vec)?;
        (plain, vec![Vec::new()])
    } else {
        let plain = keyword_chunk_hits(storage, query, fetch, family_vec)?;
        (plain, vec![Vec::new()])
    };
    if timing {
        leg_ms.push(("f_chunks_fts", sub_start.elapsed().as_secs_f64() * 1000.0));
    }
    let sub_start = Instant::now();
    let reflection_fts_hits = leg_rows(storage.fts5_search_reflections(query, fetch), strict)?;
    if timing {
        leg_ms.push(("f_refl_fts", sub_start.elapsed().as_secs_f64() * 1000.0));
    }
    let sub_start = Instant::now();
    let reflection_prefix_ids =
        leg_rows(storage.fts5_reflection_prefix_matches(query, fetch), strict)?;
    if timing {
        leg_ms.push(("f_refl_prefix", sub_start.elapsed().as_secs_f64() * 1000.0));
    }
    Ok(KeywordLegs {
        wide,
        variant_lex: Vec::new(),
        postings_hits,
        postings_weight,
        keyword,
        reflection_fts_hits,
        reflection_prefix_ids,
        phrase: Vec::new(),
        leg_ms,
    })
}

pub(super) fn read_pooled_keywords(
    storage: &Storage,
    query: &str,
    extras: &[String],
    fetch: usize,
    search_mode: SearchMode,
    family: Option<&[&str]>,
    strict: bool,
) -> Result<KeywordLegs> {
    let depth = if extras.is_empty() {
        0
    } else {
        wide_evidence::keyword_depth(search_mode)
    };
    let mut primary = read_keyword_legs(storage, query, fetch, depth, search_mode, family, strict)?;
    // The caller's own words only: an alternate phrasing is a paraphrase.
    primary.phrase = exact_phrase::read(storage, query, search_mode, family, &mut primary.leg_ms);
    if extras.is_empty() {
        return Ok(primary);
    }
    let mut hits = vec![std::mem::take(&mut primary.keyword.hits)];
    let mut postings = vec![std::mem::take(&mut primary.postings_hits)];
    let mut reflections = vec![std::mem::take(&mut primary.reflection_fts_hits)];
    for phrase in extras {
        let leg = read_keyword_legs(storage, phrase, fetch, depth, search_mode, family, strict)?;
        primary.wide.extend(leg.wide);
        primary.keyword.window_full |= leg.keyword.window_full;
        primary.postings_weight = primary.postings_weight.max(leg.postings_weight);
        primary
            .reflection_prefix_ids
            .extend(leg.reflection_prefix_ids);
        primary.leg_ms.extend(leg.leg_ms);
        hits.push(leg.keyword.hits);
        postings.push(leg.postings_hits);
        reflections.push(leg.reflection_fts_hits);
    }
    if weighted_page::enabled() {
        primary.variant_lex = hits
            .iter()
            .take(4)
            .map(|leg| leg.iter().take(80).map(|hit| hit.0.id.clone()).collect())
            .collect();
    }
    primary.keyword.hits = interleave(hits, |hit| &hit.0.id);
    primary.postings_hits = interleave(postings, |hit| &hit.0);
    primary.reflection_fts_hits = interleave(reflections, |hit| &hit.0);
    let mut ids = HashSet::new();
    primary
        .reflection_prefix_ids
        .retain(|id| ids.insert(id.clone()));
    Ok(primary)
}

pub async fn reflect_on_past(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    limit: usize,
    min_score: f32,
    project: Option<&str>,
) -> Result<String> {
    reflect_with_hints(
        storage,
        embeddings,
        search,
        query,
        limit,
        min_score,
        project,
        &Hints::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::mcp) async fn reflect_with_hints(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    limit: usize,
    min_score: f32,
    project: Option<&str>,
    hints: &Hints,
) -> Result<String> {
    super::super::stage_timing::scope(
        query,
        reflect_on_past_untimed(
            storage, embeddings, search, query, limit, min_score, project, hints,
        ),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn reflect_on_past_untimed(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    limit: usize,
    min_score: f32,
    project: Option<&str>,
    hints: &Hints,
) -> Result<String> {
    validate_page(hints.passage_offset.unwrap_or(0), limit)?;
    let search_mode = search_mode_from(std::env::var("CSR_SEARCH_MODE").ok().as_deref());
    if hints.passage_offset.is_some() {
        anyhow::ensure!(
            limit > 0 && !hints.phrases.is_empty(),
            "passage pagination requires a positive limit and a usable alternate or exact hint"
        );
        anyhow::ensure!(
            search_mode == SearchMode::Hybrid,
            "passage alternatives unavailable outside hybrid retrieval mode"
        );
    }
    // `partition_enabled` (the pre-existing `CSR_NO_VALIDITY_PARTITION` kill
    // switch) gates ancestry availability too, so it must NOT be folded with
    // `CSR_DREAM_CONSUMPTION` — that fold is exactly the regression the
    // rejected first T2 attempt shipped (it killed release-ancestry ranking
    // whenever dream consumption defaulted off). `consumption_enabled` gates
    // ONLY whether the resolved verdict map is populated; ancestry loads
    // independently of it — see `CandidateSignals`'s doc.
    let partition_enabled = validity_partition_enabled();
    let consumption_mode = consumption_mode_for_partition(partition_enabled);
    let active_forgetting = active_forgetting_enabled();
    // Retrieval-handle fast path: `conv_<uuid>` (or a bare UUID) resolves by
    // exact tag. Falls through to semantic search only when the tag matches
    // nothing, so a stale handle still gets a best-effort answer.
    if hints.passage_offset.is_none() {
        if let Some(conv_id) = extract_conv_id(query) {
            if let Some(result) = lookup_by_conv_tag(
                storage,
                conv_id,
                query,
                limit.max(5),
                consumption_mode,
                active_forgetting,
            )? {
                return Ok(result);
            }
        }
    }
    let call = parts::Call {
        query,
        limit: (!hints.limit_unnamed).then_some(limit),
        skip: Some(0),
        project,
        hints,
    };
    if let Some(page) = parts::answer(storage, &call).await {
        return Ok(page);
    }

    let embed_start = Instant::now();
    let (query_vec, extras) = embed_phrases(embeddings, query, &hints.phrases).await?;
    let embed_ms = embed_start.elapsed().as_millis() as u64;
    super::super::stage_timing::stage("embed", embed_start);
    let intent_start = Instant::now();
    let rerank_intent = resolve_rerank_intent(embeddings, &query_vec).await;
    super::super::stage_timing::stage("intent", intent_start);

    let run = reflect_on_past_with_vec_intent(
        storage,
        search,
        &query_vec,
        query,
        limit,
        min_score,
        project,
        embed_ms,
        partition_enabled,
        consumption_mode,
        active_forgetting,
        rerank_intent,
        search_mode,
    );
    if hints.is_empty() {
        run.await
    } else {
        CURRENT
            .scope(
                Prepared {
                    hints: hints.clone(),
                    extras,
                    wide: std::sync::Mutex::default(),
                },
                run,
            )
            .await
    }
}

#[cfg(test)]
mod independent_hints_tests {
    use super::*;
    #[test]
    fn plain_expansion_only_and_stable_pagination() {
        let make = || Hints::new("test", Some(vec!["variant".into()]), None, None);
        assert!(!Hints::default().plain_alternates());
        assert!(make().plain_alternates());
        assert!(make()
            .with_passage_offset(Some(5), 5)
            .unwrap()
            .plain_alternates());
        assert!(!make()
            .with_inline_evidence(true)
            .unwrap()
            .plain_alternates());
        assert!(!Hints::new(
            "test",
            Some(vec!["variant".into()]),
            Some(vec!["remaining".into()]),
            None
        )
        .plain_alternates());
        assert!(!Hints::new(
            "test",
            Some(vec!["variant".into()]),
            None,
            Some("yesterday")
        )
        .plain_alternates());
    }
}
