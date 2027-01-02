//! Hybrid retrieval primitives shared by the MCP search path and the
//! `UserPromptSubmit` hook: the search mode switch, reciprocal-rank fusion of
//! the vector and keyword rankings, the keyword (FTS5) chunk channel, and the
//! synthetic score a keyword-only chunk carries.
//!
//! One copy. `mcp::tools` and `hooks::prompt_submit` both call these; neither
//! carries its own fusion.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::import::ConversationChunk;
use crate::search::identifiers::QueryIdent;
use crate::storage::Storage;

/// `k` in reciprocal-rank fusion: `score(id) = sum over rankings of 1 / (k + rank)`.
pub const RRF_K: usize = 60;

/// Base score of a chunk reached only through the keyword channel, before age
/// decay. Sits just below the semantic threshold so it ranks after good
/// semantic matches and above nothing.
pub const FTS_ONLY_BASE_SCORE: f32 = 0.45;

/// What a keyword-only chunk scores when its timestamp does not parse: the
/// base score, undecayed, less the amount an undated chunk gives up.
pub const FTS_ONLY_UNDATED_SCORE: f32 = 0.40;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchMode {
    Hybrid,
    Vector,
    Fts,
}

impl SearchMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hybrid => "hybrid",
            Self::Vector => "vector",
            Self::Fts => "fts",
        }
    }
}

/// `CSR_SEARCH_MODE` value to mode. Anything but `vector` or `fts` is hybrid.
pub fn search_mode_from(value: Option<&str>) -> SearchMode {
    match value {
        Some("vector") => SearchMode::Vector,
        Some("fts") => SearchMode::Fts,
        _ => SearchMode::Hybrid,
    }
}

/// The mode the process was asked for through `CSR_SEARCH_MODE`.
pub fn search_mode_from_env() -> SearchMode {
    search_mode_from(std::env::var("CSR_SEARCH_MODE").ok().as_deref())
}

/// Fuse two rankings (best first) by reciprocal rank. An id present in both
/// rankings sums its two contributions. Ties keep first-seen order, semantic
/// list first.
pub fn fuse_rrf(semantic_order: &[String], fts_order: &[String], k: usize) -> Vec<String> {
    fuse_rrf_weighted(&[(semantic_order, 1.0), (fts_order, 1.0)], k)
}

/// Fuse any number of rankings (best first), each with a channel weight, by
/// reciprocal rank: `score(id) = sum over lists of weight / (k + rank)`, rank
/// 0-based, the first occurrence of an id in a list counting. A list with a
/// weight of zero or less is skipped outright, so an inactive channel adds no
/// ids. Ties keep first-seen order, earlier list first.
pub fn fuse_rrf_weighted(lists: &[(&[String], f64)], k: usize) -> Vec<String> {
    let mut fused_order = Vec::new();
    let mut scores: HashMap<String, f64> = HashMap::new();

    for (ranking, weight) in lists {
        if *weight <= 0.0 {
            continue;
        }
        let mut seen = HashSet::new();
        for (rank, id) in ranking.iter().enumerate() {
            if !seen.insert(id.as_str()) {
                continue;
            }
            if !scores.contains_key(id) {
                fused_order.push(id.clone());
            }
            *scores.entry(id.clone()).or_default() += weight / (k + rank) as f64;
        }
    }

    fused_order.sort_by(|left, right| scores[right].total_cmp(&scores[left]));
    fused_order
}

/// Weight of the identifier channel when a rare, name-shaped term of the query
/// (weight 3, document frequency up to [`ID_HEAVY_DF_MAX`]) matched.
pub const ID_CHANNEL_HEAVY_WEIGHT: f64 = 1.5;
/// Weight of the identifier channel when some identifier matched but none was
/// rare enough to be a strong signal.
pub const ID_CHANNEL_BASE_WEIGHT: f64 = 1.0;
/// A weight-3 identifier in more chunks than this is common, not specific.
pub const ID_HEAVY_DF_MAX: usize = 5000;

/// Weight of the postings channel for a query. `dfs[i]` is the number of
/// postings of `idents[i]` (a missing entry counts as 0): 1.5 when any weight-3
/// identifier has `0 < df <= 5000`, 1.0 when any identifier matched at all,
/// 0.0 otherwise (no identifiers, none in the table, or no table).
pub fn id_channel_weight(idents: &[QueryIdent], dfs: &[usize]) -> f64 {
    let mut weight = 0.0;
    for (index, ident) in idents.iter().enumerate() {
        let df = dfs.get(index).copied().unwrap_or(0);
        if df == 0 {
            continue;
        }
        weight = ID_CHANNEL_BASE_WEIGHT;
        if ident.weight >= 3.0 && df <= ID_HEAVY_DF_MAX {
            return ID_CHANNEL_HEAVY_WEIGHT;
        }
    }
    weight
}

/// Session-level reciprocal-rank fusion. A session's rank in a channel is the
/// rank of its best chunk there, so a session scores
/// `sum over channels of weight / (k + best rank)`; rank is 0-based like
/// [`fuse_rrf_weighted`]. Returns one chunk id per session, best session
/// first: the session's chunk with the best chunk-level fused score.
///
/// `chunk_lists` go weakest channel first (semantic, keyword, postings). Two
/// sessions with equal scores keep first-seen order, earlier list first, as
/// [`fuse_rrf`] does. Two chunks of one session with equal scores go to the one
/// reached by the later list: postings over keyword over semantic. A list with
/// a weight of zero or less is skipped. A chunk in no list is not returned.
pub fn collapse_to_sessions(
    chunk_lists: &[(&[String], f64)],
    session_of: impl Fn(&str) -> String,
    k: usize,
) -> Vec<String> {
    collapse_to_sessions_by(chunk_lists, session_of, |_| 0, k)
}

/// [`collapse_to_sessions`] with a standing for each chunk: within a session
/// only the chunks of the lowest `class` present count. They alone represent
/// the session and set its rank in each channel, so a session's echoes of the
/// question cannot lift the answer that stands for it. Fused score and list
/// decide among chunks of that class. The search path passes the class of a row
/// that carries no answer (a question echo, CSR's own output); a session with
/// only such rows is still ranked by them.
pub fn collapse_to_sessions_by(
    chunk_lists: &[(&[String], f64)],
    session_of: impl Fn(&str) -> String,
    class_of: impl Fn(&str) -> u8,
    k: usize,
) -> Vec<String> {
    collapse_ranked_sessions(chunk_lists, session_of, class_of, k, false)
}

/// With distinct ranks, a session uses one place in each lane, regardless
/// of how many sibling chunks precede the next session's first eligible hit.
pub(crate) fn collapse_ranked_sessions(
    chunk_lists: &[(&[String], f64)],
    session_of: impl Fn(&str) -> String,
    class_of: impl Fn(&str) -> u8,
    k: usize,
    distinct_ranks: bool,
) -> Vec<String> {
    let mut session_cache: HashMap<&str, String> = HashMap::new();
    let mut first_seen: Vec<&str> = Vec::new();
    let mut chunk_score: HashMap<&str, f64> = HashMap::new();
    // The latest list a chunk appears in: the tie-break between its siblings.
    let mut latest_list: HashMap<&str, usize> = HashMap::new();
    let mut placements: Vec<(usize, usize, &str)> = Vec::new();

    for (index, (ranking, weight)) in chunk_lists.iter().enumerate() {
        if *weight <= 0.0 {
            continue;
        }
        let mut seen = HashSet::new();
        for (rank, id) in ranking.iter().enumerate() {
            if !seen.insert(id.as_str()) {
                continue;
            }
            session_cache
                .entry(id.as_str())
                .or_insert_with(|| session_of(id));
            if !chunk_score.contains_key(id.as_str()) {
                first_seen.push(id.as_str());
            }
            *chunk_score.entry(id.as_str()).or_default() += weight / (k + rank) as f64;
            latest_list.insert(id.as_str(), index);
            placements.push((index, rank, id.as_str()));
        }
    }

    let class: HashMap<&str, u8> = first_seen.iter().map(|id| (*id, class_of(id))).collect();
    let mut session_class: HashMap<&str, u8> = HashMap::new();
    for id in &first_seen {
        let slot = session_class
            .entry(session_cache[*id].as_str())
            .or_insert(class[*id]);
        *slot = (*slot).min(class[*id]);
    }

    let mut session_order: Vec<&str> = Vec::new();
    let mut representative: HashMap<&str, &str> = HashMap::new();
    for id in &first_seen {
        let session = session_cache[*id].as_str();
        if class[*id] != session_class[session] {
            continue;
        }
        match representative.get(session).copied() {
            None => {
                session_order.push(session);
                representative.insert(session, *id);
            }
            Some(current) => {
                let challenger = (chunk_score[*id], latest_list[*id]);
                let holder = (chunk_score[current], latest_list[current]);
                if challenger.0 > holder.0 || (challenger.0 == holder.0 && challenger.1 > holder.1)
                {
                    representative.insert(session, *id);
                }
            }
        }
    }

    // Ordered, so a session's channel terms always add up in list order.
    let mut best_rank: BTreeMap<(usize, &str), usize> = BTreeMap::new();
    let mut next_rank = vec![0; chunk_lists.len()];
    for (index, rank, id) in placements {
        let session = session_cache[id].as_str();
        if class[id] != session_class[session] {
            continue;
        }
        best_rank.entry((index, session)).or_insert_with(|| {
            let position = if distinct_ranks {
                next_rank[index]
            } else {
                rank
            };
            next_rank[index] += 1;
            position
        });
    }
    let mut session_score: HashMap<&str, f64> = HashMap::new();
    for ((index, session), rank) in &best_rank {
        let weight = chunk_lists[*index].1;
        *session_score.entry(session).or_default() += weight / (k + rank) as f64;
    }

    session_order.sort_by(|left, right| session_score[right].total_cmp(&session_score[left]));
    session_order
        .into_iter()
        .map(|session| representative[session].to_string())
        .collect()
}

/// Keyword chunk hits, best first, plus whether any single FTS window came back
/// full (so the caller knows more matches may exist past `fetch`).
pub struct KeywordChunkHits {
    pub hits: Vec<(ConversationChunk, usize, f64)>,
    pub window_full: bool,
}

/// Recall's chunk keyword windows. A failed project contributes no rows.
pub fn keyword_chunk_hits(
    storage: &Storage,
    query: &str,
    fetch: usize,
    family_projects: Option<Vec<&str>>,
) -> anyhow::Result<KeywordChunkHits> {
    keyword_windows(storage, query, fetch, family_projects, false)
}

/// The worker lane reports ordinary read failures so the owner can retry.
pub fn keyword_chunk_hits_strict(
    storage: &Storage,
    query: &str,
    fetch: usize,
    family_projects: Option<Vec<&str>>,
) -> anyhow::Result<KeywordChunkHits> {
    keyword_windows(storage, query, fetch, family_projects, true)
}

/// The hits of [`keyword_chunk_hits`] at `fetch`, and the ids of the first
/// `depth` rows of the same ranking, best first. `None` when the deep read
/// failed; the caller then reads the plain windows.
pub(crate) fn keyword_chunk_hits_deep(
    storage: &Storage,
    query: &str,
    fetch: usize,
    depth: usize,
    family_projects: Option<&[&str]>,
) -> anyhow::Result<Option<(KeywordChunkHits, Vec<String>)>> {
    let family = family_projects.map(|projects| {
        let mut projects = projects.to_vec();
        projects.sort_unstable();
        projects.dedup();
        projects
    });
    let mut windows = match storage.recall_fts_deep(query, fetch, depth, family.as_deref()) {
        Ok(windows) => windows,
        Err(e) if crate::storage::chunk_keyword::is_interrupt(&e) => return Err(e),
        Err(_) => return Ok(None),
    };
    let mut ranked: Vec<(f64, &str)> = windows
        .iter()
        .flatten()
        .map(|(chunk, _, bm25)| (*bm25, chunk.id.as_str()))
        .collect();
    ranked.sort_by(|left, right| left.0.total_cmp(&right.0));
    let deep = ranked
        .into_iter()
        .take(depth)
        .map(|(_, id)| id.to_owned())
        .collect();
    for window in &mut windows {
        window.truncate(fetch);
    }
    Ok(Some((assemble_keyword_hits(windows, fetch), deep)))
}

fn keyword_windows(
    storage: &Storage,
    query: &str,
    fetch: usize,
    family_projects: Option<Vec<&str>>,
    strict: bool,
) -> anyhow::Result<KeywordChunkHits> {
    use crate::storage::chunk_keyword::is_interrupt;
    let mut windows = Vec::new();
    if let Some(mut projects) = family_projects {
        projects.sort_unstable();
        projects.dedup();
        match storage.recall_fts_projects(query, fetch, &projects) {
            Ok(rows) => windows = rows,
            Err(e) if is_interrupt(&e) => return Err(e),
            Err(_) => {
                for project in projects {
                    match storage.fts5_search(query, fetch, Some(project)) {
                        Ok(rows) => windows.push(rows),
                        Err(e) if strict || is_interrupt(&e) => return Err(e),
                        Err(_) => (),
                    }
                }
            }
        }
    } else {
        match storage.recall_fts_window(query, fetch, None, None) {
            Ok(rows) => windows.push(rows),
            Err(e) if strict || is_interrupt(&e) => return Err(e),
            Err(_) => (),
        }
    }
    Ok(assemble_keyword_hits(windows, fetch))
}

fn assemble_keyword_hits(
    searches: Vec<Vec<(ConversationChunk, usize, f64)>>,
    fetch: usize,
) -> KeywordChunkHits {
    let mut hits = Vec::new();
    let mut window_full = false;
    for window in searches {
        window_full |= window.len() == fetch;
        hits.extend(window);
    }
    // A family's windows are one search: together they can hold `fetch` rows of
    // the reduced expression while each is short, and a wider read finds more.
    window_full |= hits.len() >= fetch;
    hits.sort_by(|left, right| {
        left.2
            .total_cmp(&right.2)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.0.id.cmp(&right.0.id))
    });
    KeywordChunkHits { hits, window_full }
}

/// Hook keyword channel bounds. Ranking a full OR on long prompts took
/// 537-821 ms p95 against a 755k-chunk store. The per-prompt hook probes
/// a fixed number of candidates and keeps only a few specific words.
///
/// Words shorter than this are not candidates.
pub const HOOK_MIN_TERM_CHARS: usize = 5;
/// Candidate words probed for document frequency, identifier-shaped first.
pub const HOOK_MAX_PROBES: usize = 12;
/// A word in more chunks than this is common, not specific: it is dropped.
pub const HOOK_TERM_DOC_CAP: usize = 1500;
/// Words kept for the match expression, rarest first. Each matches at most
/// [`HOOK_TERM_DOC_CAP`] chunks, so the rows ranked per prompt stay bounded.
pub const HOOK_MAX_TERMS: usize = 4;

/// Whether `word` looks like a name rather than prose: it carries an
/// underscore, a hyphen or a digit, or a lowercase letter followed by a capital.
fn identifier_shaped(word: &str) -> bool {
    word.chars()
        .any(|c| c == '_' || c == '-' || c.is_ascii_digit())
        || word
            .chars()
            .zip(word.chars().skip(1))
            .any(|(a, b)| a.is_lowercase() && b.is_uppercase())
}

/// The words of `words` worth a keyword search: candidates are the words of at
/// least [`HOOK_MIN_TERM_CHARS`] characters, once each (case-insensitively),
/// identifier-shaped before prose and longer before shorter, at most
/// [`HOOK_MAX_PROBES`] of them. `doc_count` returns how many chunks contain a
/// word (counted up to [`HOOK_TERM_DOC_CAP`] + 1), or `None` when it could not
/// be counted. Words in no chunk, in more than the cap, or uncounted are
/// dropped; the [`HOOK_MAX_TERMS`] rarest remain, rarest first.
pub fn select_rare_terms(
    words: &[String],
    mut doc_count: impl FnMut(&str) -> Option<usize>,
) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut candidates: Vec<&String> = words
        .iter()
        .filter(|w| w.chars().count() >= HOOK_MIN_TERM_CHARS)
        .filter(|w| seen.insert(w.to_lowercase()))
        .collect();
    candidates.sort_by_key(|w| (!identifier_shaped(w), std::cmp::Reverse(w.chars().count())));
    candidates.truncate(HOOK_MAX_PROBES);
    let mut counted: Vec<(usize, &String)> = candidates
        .into_iter()
        .filter_map(|w| doc_count(w).map(|n| (n, w)))
        .filter(|(n, _)| (1..=HOOK_TERM_DOC_CAP).contains(n))
        .collect();
    counted.sort_by_key(|(n, w)| (*n, (*w).clone()));
    counted
        .into_iter()
        .take(HOOK_MAX_TERMS)
        .map(|(_, w)| w.clone())
        .collect()
}

/// Keyword chunk hits for the prompt hook: the same FTS5 table, phrase quoting
/// and bm25 order as [`keyword_chunk_hits`], over the few rare words of the
/// prompt ([`select_rare_terms`]) instead of every word. No rare word, no
/// keyword hits. `project` scopes the search when given.
pub fn hook_keyword_chunk_hits(
    storage: &Storage,
    query: &str,
    fetch: usize,
    project: Option<&str>,
) -> KeywordChunkHits {
    let words = crate::storage::queries::fts5_query_words(query);
    let terms = select_rare_terms(&words, |w| {
        storage.fts5_chunk_doc_count(w, HOOK_TERM_DOC_CAP + 1).ok()
    });
    let none = KeywordChunkHits {
        hits: Vec::new(),
        window_full: false,
    };
    if terms.is_empty() {
        return none;
    }
    let expr = crate::storage::queries::fts5_or_expr(&terms);
    match storage.fts5_search_expr(&expr, fetch, project) {
        Ok(hits) => KeywordChunkHits {
            window_full: hits.len() == fetch,
            hits,
        },
        Err(_) => none,
    }
}

/// Score of a chunk reached only through the keyword channel: the base score
/// decayed by the chunk's age, [`FTS_ONLY_UNDATED_SCORE`] when the timestamp
/// does not parse. This is the MCP path's undemoted score; the MCP path layers
/// its validity and release-ancestry signals on top of the same base.
pub fn keyword_only_score(timestamp: &str, now: &chrono::DateTime<chrono::Utc>) -> f32 {
    let Ok(timestamp) = timestamp.parse::<chrono::DateTime<chrono::Utc>>() else {
        return FTS_ONLY_UNDATED_SCORE;
    };
    crate::search::decay::apply_decay_with_release_ancestry(
        FTS_ONLY_BASE_SCORE,
        &timestamp,
        now,
        None,
        None,
        None,
    )
}
