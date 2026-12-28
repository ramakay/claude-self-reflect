//! Which chunks the cross-encoder scores, and the debug lines that show what it did with them.
//!
//! The pool is the first [`CE_POOL`](crate::search::cross_encoder::CE_POOL) distinct ids of the
//! fused chunk order, with the S1 top sessions' representatives forced in from the tail. The
//! debug lines (`RUST_LOG=csr_engine=debug`) carry ids and numbers only, never chunk text: the
//! pool, each pooled chunk's score and answer class, which chunk each session is shown and
//! ranked by and why, and the key of every row in the final order.

use std::collections::{HashMap, HashSet};

use crate::format::EnrichedResult;

pub(super) fn promote_witness(
    reordered: &mut [String],
    witness: Option<&String>,
    session_keys: &HashMap<String, String>,
    eligible: &HashSet<String>,
    scoped: bool,
    fts: &[String],
) {
    let Some(id) = witness else { return };
    let session = session_keys.get(id).unwrap_or(id);
    let Some(slot) = reordered
        .iter()
        .take(super::multiquery_recall::pool_cap())
        .position(|row| session_keys.get(row).unwrap_or(row) == session && eligible.contains(row))
    else {
        return;
    };
    // A scoped two-lane hit still supports its session when the displayed
    // assistant answer replaces a tool chunk that supplied the keyword hit.
    if scoped {
        let supported: HashSet<_> = fts
            .iter()
            .filter(|row| eligible.contains(*row))
            .map(|row| session_keys.get(row).unwrap_or(row))
            .collect();
        if reordered[..slot]
            .iter()
            .any(|row| supported.contains(session_keys.get(row).unwrap_or(row)))
        {
            return;
        }
    }
    reordered[..=slot].rotate_right(1);
}

/// Keep the lineage's fused rank while displaying a matching origin.
pub(super) fn prefer_origins(
    collapsed: &mut [String],
    rows: &[EnrichedResult],
    keys: &HashMap<String, String>,
    ranked: &[String],
    tool_origin: impl Fn(&str) -> Option<bool>,
) {
    let derived: HashSet<_> = rows
        .iter()
        .filter(|r| r.chunk.is_sidechain || r.chunk.conversation_id.starts_with("plan:"))
        .filter(|r| {
            keys.get(&r.chunk.id)
                .is_some_and(|key| key != &r.chunk.conversation_id)
        })
        .map(|r| &r.chunk.id)
        .collect();
    if !collapsed.iter().any(|id| derived.contains(id)) {
        return;
    }
    let mut origins = HashMap::new();
    for id in ranked.iter().filter(|id| !derived.contains(*id)) {
        let (Some(key), Some(tool)) = (keys.get(id), tool_origin(id)) else {
            continue;
        };
        let origin = origins.entry(key).or_insert((id, tool));
        if origin.1 && !tool {
            *origin = (id, tool);
        }
    }
    for id in collapsed {
        if derived.contains(&*id) {
            if let Some((origin, _)) = keys.get(id).and_then(|key| origins.get(key)) {
                id.clone_from(origin);
            }
        }
    }
}

/// Restore native Gemma order among the surviving chunks. Reflections and
/// other semantic units keep the places assigned by the existing reranker.
pub(super) fn restore_chunk_order(order: &mut [String], native: &[String]) {
    let positions: HashMap<&str, usize> = native
        .iter()
        .enumerate()
        .map(|(rank, id)| (id.as_str(), rank))
        .collect();
    let mut chunks: Vec<_> = order
        .iter()
        .filter(|id| positions.contains_key(id.as_str()))
        .cloned()
        .collect();
    chunks.sort_by_key(|id| positions[id.as_str()]);
    let slots = order
        .iter_mut()
        .filter(|id| positions.contains_key(id.as_str()));
    for (slot, id) in slots.zip(chunks) {
        *slot = id;
    }
}

/// Blend the session's RRF rank with its Ettin rank. Keep each scored
/// session's chosen chunk and retain the unscored tail in its original order.
pub(super) fn blend_order(
    order: &mut [String],
    prior: &[String],
    keys: &HashMap<String, String>,
    scores: &HashMap<String, f32>,
    weight: f64,
) {
    let key = |id: &String| keys.get(id).cloned().unwrap_or_else(|| id.clone());
    let ranks: HashMap<_, _> = prior
        .iter()
        .enumerate()
        .map(|(i, id)| (key(id), i))
        .collect();
    let n = scores.len().min(order.len());
    let mut scored: Vec<_> = order[..n]
        .iter()
        .enumerate()
        .map(|(ce, id)| {
            let rrf = ranks.get(&key(id)).copied().unwrap_or(prior.len());
            let score = 1.0 / (8.0 + rrf as f64) + weight / (8.0 + ce as f64);
            (id.clone(), score)
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    for ((id, _), slot) in scored.into_iter().zip(order) {
        *slot = id;
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static FUSION_LEXICAL_WEIGHT: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
}

pub(super) fn lexical_weight(gemma: bool, weak: bool, scoped: bool, query: &str) -> f64 {
    match (gemma, weak, scoped) {
        (true, true, false) => 0.125,
        (true, true, true) if query.chars().any(super::lexical::is_japanese) => 0.125,
        (true, false, _) => 0.25,
        // A scope can disqualify a keyword-only phrase witness. Preserve
        // lexical credit for in-project answers supported by both channels.
        _ => 1.0,
    }
}

/// Each channel contributes up to five distinct sessions before fusion can
/// bury its first answer. For the fused sessions in `paired`, also score
/// their best eligible sibling in each channel.
pub(super) fn lane_evidence(
    lane: &[String],
    keys: &HashMap<String, String>,
    paired: &HashSet<&String>,
    eligible: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut sessions = HashSet::new();
    lane.iter()
        .filter(|id| {
            let session = keys.get(*id).unwrap_or(id);
            eligible(id)
                && sessions.insert(session)
                && (sessions.len() <= 5 || paired.contains(session))
        })
        .cloned()
        .collect()
}

/// Keep all-demoted sessions available for the downstream validity partition.
/// For mixed sessions only ordinary finite scores may choose or replace the pick.
pub(super) fn prefer_valid_siblings(
    scores: &mut Vec<(String, String, u8, f32)>,
    demoted: impl Fn(&str) -> bool,
) {
    let ordinary: HashSet<String> = scores
        .iter()
        .filter(|(id, _, _, score)| score.is_finite() && !demoted(id))
        .map(|(_, session, _, _)| session.clone())
        .collect();
    scores.retain(|(id, session, _, _)| !ordinary.contains(session) || !demoted(id));
}

/// The cross-encoder summary of the list the caller finally shows, for the
/// relevance label. `final_sessions` is the session of each final row, best
/// first; `scores` the cross-encoder score per session. The top is the score of
/// the row that ended up first, the runner-up the next scored row, the median
/// over every scored row: the label reads the scores that order the output,
/// not the pool's best before later filters and sinks moved rows. `None` when
/// the first row has no finite score (not pooled, or the cross-encoder did not
/// run), where the caller keeps the cosine label.
pub(super) fn final_ce_summary(
    final_sessions: &[&str],
    scores: &HashMap<String, f32>,
) -> Option<crate::format::CeSummary> {
    let mut seen: HashSet<&str> = HashSet::new();
    let ranked: Vec<Option<f32>> = final_sessions
        .iter()
        .filter(|session| seen.insert(**session))
        .map(|session| scores.get(*session).copied().filter(|s| s.is_finite()))
        .collect();
    let top = (*ranked.first()?)?;
    let runner_up = ranked.iter().skip(1).flatten().next().copied();
    let all: Vec<f32> = ranked.iter().flatten().copied().collect();
    let median = crate::format::CeSummary::from_scores(&all)?.median;
    Some(crate::format::CeSummary {
        top,
        runner_up,
        median,
    })
}

/// The chunk ids the cross-encoder scores: the first `limit` distinct ids of
/// the fused chunk ranking, then every id in `protected` (the S1 top
/// sessions' representatives) forced in by replacing, from the tail, ids that
/// are not themselves protected. The pool never exceeds `limit`.
pub(super) fn ce_pool_ids(fused: &[String], protected: &[String], limit: usize) -> Vec<String> {
    let mut pool: Vec<String> = Vec::with_capacity(limit);
    let mut seen: HashSet<&str> = HashSet::new();
    for id in fused {
        if pool.len() >= limit {
            break;
        }
        if seen.insert(id.as_str()) {
            pool.push(id.clone());
        }
    }
    for id in protected {
        if pool.contains(id) {
            continue;
        }
        if pool.len() < limit {
            pool.push(id.clone());
        } else if let Some(tail) = pool.iter().rposition(|held| !protected.contains(held)) {
            pool.remove(tail);
            pool.push(id.clone());
        }
    }
    pool
}

/// One debug line per pooled chunk: `(chunk, session, answer class, score)`. Answer class 0 is
/// a row that can answer, 1 a question echo, 2 CSR's own payload or a terminal replay.
pub(super) fn log_ce_scores(scored: &[(String, String, u8, f32)]) {
    for (place, (chunk, session, class, score)) in scored.iter().enumerate() {
        tracing::debug!(
            place,
            chunk = chunk.as_str(),
            session = session.as_str(),
            class,
            score,
            "cross-encoder score"
        );
    }
}

/// The label a shown row carries: `ce` when the cross-encoder scored that chunk, else `keyword`
/// for a chunk only the keyword channel found, else `cosine`.
fn label(id: &str, score: Option<f32>, by_id: &HashMap<&str, &EnrichedResult>) -> &'static str {
    if score.is_some() {
        "ce"
    } else if by_id
        .get(id)
        .is_some_and(|row| row.chunk.content.starts_with("[keyword] "))
    {
        "keyword"
    } else {
        "cosine"
    }
}

/// One debug line per session row after the cross-encoder: the chunk it is shown by, the
/// chunk the cross-encoder ranked it by (`pick`), both scores, the session score that sets its
/// place, the shown chunk's label and why that chunk was chosen.
pub(super) fn log_ce_rows(
    ordered: &super::CeOrdered,
    picks: &[String],
    session_keys: &HashMap<String, String>,
    scored: &[(String, String, u8, f32)],
    by_id: &HashMap<&str, &EnrichedResult>,
) {
    let (order, by_session) = (&ordered.order, &ordered.by_session);
    let score_of = |id: &str| {
        scored
            .iter()
            .find(|row| row.0 == id)
            .map(|row| row.3)
            .filter(|score| score.is_finite())
    };
    let class_of = |id: &str| scored.iter().find(|row| row.0 == id).map(|row| row.2);
    for (rank, (shown, pick)) in order.iter().zip(picks).enumerate() {
        let session = session_keys
            .get(shown)
            .map_or(shown.as_str(), String::as_str);
        let session_score = by_session.get(session).copied();
        let why = match (session_score, shown == pick) {
            (None, _) => "no pooled chunk: kept its S1 place after the scored sessions",
            (Some(_), true) => "best score among its pooled rows of the lowest answer class",
            (Some(_), false) => "content chunk within 0.25 of the pick, shown in its place",
        };
        tracing::debug!(
            rank,
            session,
            shown = shown.as_str(),
            shown_score = ?score_of(shown),
            shown_class = ?class_of(shown),
            label = label(shown, score_of(shown), by_id),
            pick = pick.as_str(),
            pick_score = ?score_of(pick),
            session_score = ?session_score,
            why,
            "cross-encoder row"
        );
    }
}

/// One debug line per row of the order the page is cut from, with its sort key: the session's
/// cross-encoder score, or its S1 place when no chunk of it was pooled.
pub(super) fn log_final_order(
    order: &[String],
    session_keys: &HashMap<String, String>,
    scores: &HashMap<String, f32>,
) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let mut unscored = 0;
    for (rank, id) in order.iter().enumerate() {
        let session = session_keys.get(id).map_or(id.as_str(), String::as_str);
        let id = id.as_str();
        match scores.get(session) {
            Some(score) => {
                tracing::debug!(rank, id, session, key = "ce", score = *score, "final row")
            }
            None => {
                tracing::debug!(rank, id, session, key = "s1", s1 = unscored, "final row");
                unscored += 1;
            }
        }
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[test]
    fn r2_scoped_witness_keeps_an_existing_two_lane_leader() {
        let mut ranked = ["leader".to_owned(), "witness".to_owned()];
        let keywords = ranked.clone();
        let eligible = HashSet::from(ranked.clone());
        promote_witness(
            &mut ranked,
            Some(&keywords[1]),
            &HashMap::new(),
            &eligible,
            true,
            &keywords,
        );
        assert_eq!(ranked, keywords);
    }

    #[test]
    fn lane_prefix_counts_eligible_sessions() {
        let lane = ["echo", "a1", "a2", "b", "c", "d", "e", "f"].map(String::from);
        let keys = HashMap::from([
            ("a1".to_string(), "a".to_string()),
            ("a2".to_string(), "a".to_string()),
        ]);
        assert_eq!(
            lane_evidence(&lane, &keys, &HashSet::new(), |id| id != "echo"),
            ["a1", "b", "c", "d", "e"]
        );
        let paired = HashSet::from([&lane[7]]);
        assert_eq!(
            lane_evidence(&lane, &keys, &paired, |id| id != "echo"),
            ["a1", "b", "c", "d", "e", "f"]
        );
    }

    #[test]
    fn demotion_uses_the_valid_siblings_own_score() {
        let mut scores = vec![
            ("marked".into(), "mixed".into(), 0, 9.0),
            ("valid".into(), "mixed".into(), 0, 2.0),
            ("single".into(), "alone".into(), 0, 5.0),
            ("invalid".into(), "alone".into(), 0, f32::NAN),
        ];
        prefer_valid_siblings(&mut scores, |id| matches!(id, "marked" | "single"));
        let ordered = super::super::ce_reorder(&[], &HashMap::new(), &scores);
        assert_eq!(ordered.order, ["single", "valid"]);
        assert_eq!(ordered.by_session["mixed"], 2.0);
    }
}
