use super::*;
use crate::mcp::multiquery::{interleave, Hints};
use crate::search::identifiers::{exact_id_tokens, find_exact_id};

/// Most chunks the identifier lookup reads. An identifier is rare, so a handful
/// of chunks hold it; the cap only bounds a pasted common token.
const EXACT_FETCH: usize = 200;

/// Quick existence check — count + top match only.
pub async fn quick_check(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    min_score: f32,
    project: Option<&str>,
) -> Result<String> {
    quick_check_with_hints(
        storage,
        embeddings,
        search,
        query,
        min_score,
        project,
        &Hints::default(),
    )
    .await
}

pub(in crate::mcp) async fn quick_check_with_hints(
    storage: &Arc<Storage>,
    embeddings: &Arc<EmbeddingEngine>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    min_score: f32,
    project: Option<&str>,
    hints: &Hints,
) -> Result<String> {
    let (primary, extras) =
        multiquery_recall::embed_phrases(embeddings, query, &hints.phrases).await?;
    if hints.is_empty() {
        return quick_check_with_vec(storage, search, &primary, query, min_score, project).await;
    }
    quick_check_embedded(
        storage, search, &primary, query, min_score, project, &extras, hints,
    )
    .await
}
/// The (at most two) rows `format_quick_check` judges: the hit it may show and
/// the runner-up its margin is read against.
fn quick_check_hits(
    mut enriched: Vec<EnrichedResult>,
    storage: &Storage,
    live: Option<&str>,
    query: &str,
) -> Vec<EnrichedResult> {
    let Some(live) = live else {
        enriched.truncate(2);
        return enriched;
    };
    // `format_quick_check` judges only its first row against the floor, so the
    // floor is applied here, before the row to show is picked: the best
    // qualifying row outside the live session, else the qualifying live one.
    // When nothing qualifies the order stays best-first, so the negative
    // answer reports the best score it rejected.
    let mut ordered = enriched.clone();
    sink_session_hits(&mut ordered, storage, Some(live), query);
    let Some(at) = ordered
        .iter()
        .position(|e| e.score >= format::QUICK_CHECK_FLOOR)
    else {
        enriched.truncate(2);
        return enriched;
    };
    let shown = ordered.remove(at);
    // The runner-up the margin reads against must not outscore the row shown.
    let runner_up = ordered.into_iter().find(|e| e.score <= shown.score);
    std::iter::once(shown).chain(runner_up).collect()
}

/// The stored chunk that holds an identifier of the query literally, if any.
///
/// Similarity search cannot answer this: a long number or an id such as
/// `Bond-ZZHE87751` has no meaning to the embedding, so the nearest vector is
/// some other id-shaped text. Recall finds the right chunk because its keyword
/// lane (`read_keyword_legs` in `tools_multiquery.rs`) reads the full-text index; this
/// reads the same index and then checks the text itself, so `found` can only mean the
/// identifier is in the evidence.
///
/// A row counts only if it holds an identifier as a whole token
/// ([`find_exact_id`]: not inside a longer number or id) and is not a
/// restatement of the question or CSR's own output, which hold the identifier
/// because the caller just typed it. Rows are ordered answers first, the live
/// chat after other chats, then by how many of the query's identifiers they
/// hold, then by full-text rank.
fn exact_evidence(
    storage: &Arc<Storage>,
    ids: &[String],
    primary_count: usize,
    project: Option<&str>,
    live: Option<&str>,
    query: &str,
    hints: &Hints,
) -> Result<(Option<format::ExactHit>, bool)> {
    let required = required_ids(ids, primary_count);
    let quoted: Vec<_> = required.iter().map(|id| id.replace('"', "\"\"")).collect();
    let expr = crate::storage::queries::fts5_or_expr(&quoted);
    let family = project.map(|p| family_chunk_ids(storage, p)).transpose()?;
    let sink_live = live.filter(|live| !query_names_session(query, live));
    let matches = storage.fts5_search_expr(&expr, EXACT_FETCH, None)?;
    // A full window may hold more matches than were read.
    let window_full = matches.len() >= EXACT_FETCH;
    let mut rows: Vec<(EnrichedResult, Vec<String>, usize)> = matches
        .into_iter()
        .filter(|(chunk, _, _)| family.as_ref().is_none_or(|set| set.contains(&chunk.id)))
        .filter_map(|(chunk, ordinal, _)| {
            let matched: Vec<String> = ids
                .iter()
                .filter(|id| find_exact_id(&chunk.content, id).is_some())
                .cloned()
                .collect();
            // Explicit hints can corroborate a hit. If the primary names an
            // identifier, evidence still has to hold one from the primary.
            let answers = required.iter().any(|id| matched.contains(id))
                && non_answer_class(&chunk.content, query) == 0;
            answers.then(|| {
                let row = EnrichedResult {
                    score: 0.0,
                    chunk,
                    resolution: None,
                    trust: crate::provenance::TrustTier::Unknown,
                    validity_demoted: false,
                };
                (row, matched, ordinal)
            })
        })
        .collect();
    if rows.is_empty() {
        return Ok((None, window_full));
    }
    rows.sort_by_cached_key(|(row, matched, ordinal)| {
        let in_live = sink_live.is_some_and(|live| is_session_hit(storage, &row.chunk, live));
        (
            in_live,
            std::cmp::Reverse(matched.len()),
            !hints.matches_when(&row.chunk.timestamp),
            *ordinal,
        )
    });
    let literal_rows = rows.len();
    let (row, matched, _) = rows.swap_remove(0);
    // The labels the similarity path puts on a row: trust, and `[CSR text]`.
    let mut shown = vec![row];
    apply_trust_labels(&mut shown, storage);
    let labeled_chunks: Vec<_> = shown.iter().map(|e| e.chunk.clone()).collect();
    let validity = csr_text_labels_only(storage, &labeled_chunks);
    apply_validity_partition(&mut shown, &validity, false);
    let row = shown.remove(0);
    let missing = ids
        .iter()
        .filter(|id| !matched.contains(id))
        .cloned()
        .collect();
    let hit = format::ExactHit {
        row,
        matched,
        missing,
        literal_rows,
    };
    Ok((Some(hit), window_full))
}

pub(super) async fn quick_check_with_vec(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query_vec: &[f32],
    query: &str,
    min_score: f32,
    project: Option<&str>,
) -> Result<String> {
    quick_check_embedded(
        storage,
        search,
        query_vec,
        query,
        min_score,
        project,
        &[],
        &Hints::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn quick_check_embedded(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query_vec: &[f32],
    query: &str,
    min_score: f32,
    project: Option<&str>,
    extras: &[Vec<f32>],
    hints: &Hints,
) -> Result<String> {
    let (effective_project, _) = cross_project::normalize_project_scope(storage, project)?;
    // With a live session the window is wider than the two rows shown, so
    // its sunk hits can give their places to others; without one it is 2.
    let live = live_session_id();
    let window = if live.is_some() { overfetch(2) } else { 2 };
    let family = effective_project
        .as_deref()
        .map(|p| family_chunk_ids(storage, p))
        .transpose()?;
    let results = {
        let idx = search.read().await;
        let list = |vector: &[f32]| match &family {
            Some(ids) => idx.search_chunks_filtered(vector, window, min_score, ids),
            None => idx.search_chunks(vector, window, min_score),
        };
        let mut results = list(query_vec);
        for vector in extras {
            results.extend(list(vector));
        }
        if !extras.is_empty() {
            results.sort_by(|a, b| b.score.total_cmp(&a.score));
            let mut seen = HashSet::new();
            results.retain(|r| seen.insert(r.id.clone()));
        }
        results
    };

    let ids: Vec<String> = results.iter().map(|r| r.id.clone()).collect();
    let chunks = storage.get_chunks_by_ids(&ids)?;

    let mut enriched: Vec<EnrichedResult> = results
        .iter()
        .filter_map(|r| {
            chunks
                .iter()
                .find(|c| c.id == r.id)
                .map(|c| EnrichedResult {
                    score: r.score,
                    chunk: c.clone(),
                    resolution: None,
                    trust: crate::provenance::TrustTier::Unknown,
                    validity_demoted: false,
                })
        })
        .collect();
    apply_trust_labels(&mut enriched, storage);
    let labeled_chunks: Vec<_> = enriched.iter().map(|e| e.chunk.clone()).collect();
    let validity = csr_text_labels_only(storage, &labeled_chunks);
    apply_validity_partition(&mut enriched, &validity, false);
    let (exact_ids, primary_count) = hinted_exact_ids(query, hints);
    if !extras.is_empty()
        && exact_ids.is_empty()
        && current_retrieval_policy() == RetrievalPolicy::CrossEncoder
    {
        let proxy = search.read().await.proxy().cloned();
        rerank_pooled_quick_hits(&mut enriched, query, &validity, proxy.as_deref());
    }
    if enriched.len() >= 2
        && enriched[1].score >= format::QUICK_CHECK_FLOOR
        && enriched[0].score - enriched[1].score <= 0.02
        && !hints.matches_when(&enriched[0].chunk.timestamp)
        && hints.matches_when(&enriched[1].chunk.timestamp)
    {
        enriched.swap(0, 1);
    }
    let enriched = quick_check_hits(enriched, storage, live.as_deref(), query);

    // A query that is, or holds, an exact identifier is answered from the text
    // that holds it. The similarity hit above is only ever shown, labelled, as
    // the nearest related chunk.
    if exact_ids.is_empty() {
        return Ok(format::quick_check_with_margin(&enriched, hints.is_empty()));
    }
    let (hit, window_full) = exact_evidence(
        storage,
        &exact_ids,
        primary_count,
        effective_project.as_deref(),
        live.as_deref(),
        query,
        hints,
    )?;
    Ok(match hit {
        Some(hit) => format::format_quick_check_exact(&hit),
        None => format::format_quick_check_exact_miss(
            &enriched,
            required_ids(&exact_ids, primary_count),
            window_full,
        ),
    })
}

fn rerank_pooled_quick_hits(
    rows: &mut [EnrichedResult],
    query: &str,
    validity: &HashMap<String, ConvValidity>,
    proxy: Option<&crate::search::vector_ipc::VectorProxy>,
) {
    let eligible: Vec<_> = rows
        .iter()
        .filter(|row| {
            row.score >= format::QUICK_CHECK_FLOOR
                && !is_demote_channel(validity, &row.chunk.id)
                && non_answer_class(&row.chunk.content, query) == 0
        })
        .filter_map(|row| {
            let content = crate::extraction::provenance::extractable(&row.chunk.content)?;
            let chunk = crate::import::ConversationChunk {
                content,
                ..row.chunk.clone()
            };
            Some((chunk.id.clone(), ce_pair_text(&chunk)))
        })
        .take(CE_POOL)
        .collect();
    if eligible.len() < 2 {
        return;
    }
    let texts: Vec<_> = eligible.iter().map(|(_, text)| text.as_str()).collect();
    let scores = match proxy {
        Some(proxy) => proxy.rerank(query, &texts),
        None => cross_encoder::global().and_then(|encoder| encoder.score(query, &texts).ok()),
    };
    let Some(scores) = scores.filter(|scores| scores.len() == eligible.len()) else {
        return;
    };
    let by_id: HashMap<_, _> = eligible.into_iter().map(|(id, _)| id).zip(scores).collect();
    let score = |row: &EnrichedResult| {
        by_id
            .get(&row.chunk.id)
            .copied()
            .filter(|s| s.is_finite())
            .unwrap_or(f32::NEG_INFINITY)
    };
    rows.sort_by(|a, b| score(b).total_cmp(&score(a)));
}

fn hinted_exact_ids(query: &str, hints: &Hints) -> (Vec<String>, usize) {
    let mut ids = exact_id_tokens(query);
    let primary_count = ids.len();
    for text in &hints.exact {
        let literal = text.to_ascii_lowercase();
        if !ids.contains(&literal) {
            ids.push(literal);
        }
    }
    (ids, primary_count)
}

fn required_ids(ids: &[String], primary_count: usize) -> &[String] {
    if primary_count == 0 {
        ids
    } else {
        &ids[..primary_count]
    }
}

pub(in crate::mcp) async fn quick_keyword(
    storage: &Arc<Storage>,
    search: &Arc<RwLock<SearchEngine>>,
    query: &str,
    project: Option<&str>,
    hints: &Hints,
) -> Result<String> {
    if hints.is_empty() {
        return keyword_fallback(storage, search, query, 2, project, KeywordTool::Quick).await;
    }
    let (exact, primary_count) = hinted_exact_ids(query, hints);
    let live = live_session_id();
    if !exact.is_empty() {
        let (effective_project, _) = cross_project::normalize_project_scope(storage, project)?;
        let (hit, full) = exact_evidence(
            storage,
            &exact,
            primary_count,
            effective_project.as_deref(),
            live.as_deref(),
            query,
            hints,
        )?;
        return Ok(match hit {
            Some(hit) => format::format_quick_check_exact(&hit),
            None => format::format_quick_check_exact_miss(
                &[],
                required_ids(&exact, primary_count),
                full,
            ),
        });
    }
    let lists = std::iter::once(query)
        .chain(hints.phrases.iter().map(String::as_str))
        .map(|phrase| keyword_candidates(storage, phrase, project, None))
        .collect::<Result<Vec<_>>>()?;
    let mut results = interleave(lists, |row| &row.chunk.id);
    multiquery_recall::boost_dates_with_hint(&mut results, query, hints);
    sink_rig_rows(storage, &mut results, &HashMap::new(), query);
    sink_live_session(&mut results, storage, query);
    Ok(format::format_keyword_quick_check(&results, query))
}
