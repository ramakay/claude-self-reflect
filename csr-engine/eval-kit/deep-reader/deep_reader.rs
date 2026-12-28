//! Pure, scoped candidate planning for the two-pass passage reader.
//!
//! The caller must authorize and scrub all rows before construction. Handles
//! are zero-based offsets into that immutable row slice; all input rankings
//! must refer to it. Query ranking, transport, and reader calls are external.

use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::OnceLock;

pub type Handle = usize;
const PAGE_SIZE: usize = 5;
const CANDIDATE_LIMIT: usize = 125;
const MAX_RESPONSE_BYTES: usize = 2048;

#[derive(Debug, Clone, Copy)]
pub struct Passage<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub session: usize,
    pub positions: &'a [i64],
    pub eligible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanError {
    DuplicateId,
    UnknownHandle(Handle),
    InvalidCandidates,
    UnauthorizedSupplement(Handle),
    IncompleteSemanticRank,
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateId => write!(f, "duplicate scoped passage ID"),
            Self::UnknownHandle(handle) => write!(f, "unknown scoped handle {handle}"),
            Self::InvalidCandidates => write!(f, "invalid or duplicate candidate handles"),
            Self::UnauthorizedSupplement(handle) => {
                write!(f, "handle {handle} is not authorized as a supplement")
            }
            Self::IncompleteSemanticRank => {
                write!(f, "mean rank must include every eligible handle")
            }
        }
    }
}

impl std::error::Error for PlanError {}

fn normalize(text: &str) -> String {
    // Python's Unicode \w is Unicode letters/numbers plus underscore. Rust's
    // shorthand \w also includes marks and additional connector punctuation.
    static WORDS: OnceLock<Regex> = OnceLock::new();
    let words = WORDS.get_or_init(|| Regex::new(r"[\p{L}\p{N}_]+").expect("literal regex"));
    let lower = text.to_lowercase();
    words
        .find_iter(&lower)
        .map(|word| word.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse a reader's JSON menu offsets, preserving valid abstention as Some([]).
/// Optional `json` fencing matches the experimental Python reader protocol.
pub fn parse_indices(response: &str, count: usize) -> Option<Vec<usize>> {
    if response.len() > MAX_RESPONSE_BYTES {
        return None;
    }
    let mut text = response.trim();
    if let Some(inner) = text
        .strip_prefix("```json\n")
        .and_then(|s| s.strip_suffix("\n```"))
    {
        text = inner;
    }
    let Value::Array(items) = serde_json::from_str::<Value>(text).ok()? else {
        return None;
    };
    if items.len() > PAGE_SIZE {
        return None;
    }
    let mut result = Vec::with_capacity(items.len());
    for item in items {
        let index = usize::try_from(item.as_u64()?).ok()?;
        if index >= count || result.contains(&index) {
            return None;
        }
        result.push(index);
    }
    Some(result)
}

pub struct DeepReader<'a> {
    rows: &'a [Passage<'a>],
    normalized: Vec<OnceLock<String>>,
    eligible_count: usize,
}

impl<'a> DeepReader<'a> {
    pub fn new(rows: &'a [Passage<'a>]) -> Result<Self, PlanError> {
        let mut ids = HashSet::with_capacity(rows.len());
        if rows.iter().any(|row| !ids.insert(row.id)) {
            return Err(PlanError::DuplicateId);
        }
        Ok(Self {
            rows,
            normalized: (0..rows.len()).map(|_| OnceLock::new()).collect(),
            eligible_count: rows.iter().filter(|row| row.eligible).count(),
        })
    }

    fn row(&self, handle: Handle) -> Result<&Passage<'a>, PlanError> {
        self.rows
            .get(handle)
            .ok_or(PlanError::UnknownHandle(handle))
    }

    fn normalized(&self, handle: Handle) -> &str {
        self.normalized[handle]
            .get_or_init(|| normalize(self.rows[handle].text))
            .as_str()
    }

    fn check_candidates(&self, candidates: &[Handle]) -> Result<(), PlanError> {
        if candidates.len() < PAGE_SIZE {
            return Err(PlanError::InvalidCandidates);
        }
        let mut seen = HashSet::with_capacity(candidates.len());
        for (offset, &handle) in candidates.iter().enumerate() {
            let row = self.row(handle)?;
            if !seen.insert(handle) {
                return Err(PlanError::InvalidCandidates);
            }
            if offset >= PAGE_SIZE && !row.eligible {
                return Err(PlanError::UnauthorizedSupplement(handle));
            }
        }
        Ok(())
    }

    // Supplementary routes can only contribute eligible handles, even if a
    // caller accidentally passes a more inclusive ranking. Order is retained.
    fn eligible_rank(&self, rank: &[Handle], limit: usize) -> Result<Vec<Handle>, PlanError> {
        let mut ordered = Vec::new();
        let mut seen = HashSet::new();
        for &handle in rank {
            let row = self.row(handle)?;
            if row.eligible && seen.insert(handle) && ordered.len() < limit {
                ordered.push(handle);
            }
        }
        Ok(ordered)
    }

    /// Select the first five distinct sessions from an authorized raw ranking.
    /// None means the caller retains the original first five without readers.
    pub fn diverse_page(&self, ranked: &[Handle]) -> Result<Option<Vec<Handle>>, PlanError> {
        let mut page = Vec::with_capacity(PAGE_SIZE);
        let mut sessions = HashSet::new();
        for &handle in ranked {
            let session = self.row(handle)?.session;
            if page.len() < PAGE_SIZE && sessions.insert(session) {
                page.push(handle);
            }
        }
        Ok((page.len() == PAGE_SIZE).then_some(page))
    }

    pub(crate) fn blocked(&self, query: &str, page: &[Handle]) -> bool {
        let normalized = normalize(query);
        let words: Vec<_> = normalized.split_whitespace().collect();
        if words.len() < 3 {
            return true;
        }
        let width = 4.min(words.len());
        let windows: Vec<_> = words
            .windows(width)
            .map(|window| format!(" {} ", window.join(" ")))
            .collect();
        page.iter().any(|&handle| {
            let text = format!(" {} ", self.normalized(handle));
            windows.iter().any(|window| text.contains(window.as_str()))
        })
    }

    fn extend(
        &self,
        seeds: &[Handle],
        candidates: impl IntoIterator<Item = Handle>,
    ) -> Vec<Handle> {
        let mut picks = seeds.to_vec();
        let mut seen: HashSet<&str> = seeds
            .iter()
            .map(|&handle| self.normalized(handle))
            .collect();
        for handle in candidates {
            let text = self.normalized(handle);
            if text.chars().count() < 12 || !seen.insert(text) {
                continue;
            }
            picks.push(handle);
            if picks.len() == CANDIDATE_LIMIT {
                break;
            }
        }
        picks
    }

    /// First reader menu. FTS and dense results are ranked best-first by the
    /// caller, preferably already filtered to eligible passages. `pool` is
    /// the caller's original authorized ranking; only eligible tails enter.
    pub fn first(
        &self,
        query: &str,
        page: &[Handle],
        pool: &[Handle],
        first_lexical: &[Handle],
        first_dense: &[Handle],
    ) -> Result<Vec<Handle>, PlanError> {
        self.check_candidates(page)?;
        if page.len() != PAGE_SIZE {
            return Err(PlanError::InvalidCandidates);
        }
        if self.blocked(query, page) {
            return Ok(page.to_vec());
        }
        let lexical = self.eligible_rank(first_lexical, 20)?;
        let dense = self.eligible_rank(first_dense, 20)?;
        let pool = self.eligible_rank(pool, usize::MAX)?;
        Ok(self.extend(page, lexical.into_iter().chain(dense).chain(pool)))
    }

    /// Apply validated menu offsets and fill from the first five handles.
    /// Malformed offsets are treated as empty, matching the Python selector.
    /// A parser or transport failure should be handled by the caller first.
    pub fn choose(
        &self,
        candidates: &[Handle],
        indices: &[usize],
    ) -> Result<Vec<Handle>, PlanError> {
        self.check_candidates(candidates)?;
        let mut offsets = HashSet::new();
        let valid = indices.len() <= PAGE_SIZE
            && indices
                .iter()
                .all(|&index| index < candidates.len() && offsets.insert(index));
        let selected = if valid { indices } else { &[] };
        let mut result = Vec::with_capacity(PAGE_SIZE);
        for handle in selected
            .iter()
            .map(|&index| candidates[index])
            .chain(candidates[..PAGE_SIZE].iter().copied())
        {
            if !result.contains(&handle) {
                result.push(handle);
                if result.len() == PAGE_SIZE {
                    break;
                }
            }
        }
        Ok(result)
    }

    /// Second reader menu. Supply ordered lexical lists for the original and
    /// all alternates, dense lists for available embeddings, and a complete
    /// mean-similarity ordering of eligible handles. Caller ordering breaks
    /// score ties. Earlier candidates cannot reenter except as chosen seeds.
    pub fn second(
        &self,
        prior: &[Handle],
        selected: &[usize],
        lexical_ranks: &[Vec<Handle>],
        dense_ranks: &[Vec<Handle>],
        semantic: &[Handle],
    ) -> Result<Vec<Handle>, PlanError> {
        self.check_candidates(prior)?;
        if prior.len() == PAGE_SIZE {
            return Ok(prior.to_vec());
        }
        let seeds = self.choose(prior, selected)?;
        let semantic = self.eligible_rank(semantic, usize::MAX)?;
        if semantic.len() != self.eligible_count {
            return Err(PlanError::IncompleteSemanticRank);
        }
        let mut rank_scores = vec![0.0f64; self.rows.len()];
        let mut rank_order = Vec::new();
        let mut add_rank = |ranking: &[Handle]| {
            for (offset, &handle) in ranking.iter().enumerate() {
                if rank_scores[handle] == 0.0 {
                    rank_order.push(handle);
                }
                rank_scores[handle] += 1.0 / (24 + offset) as f64;
            }
        };
        for rank in lexical_ranks {
            add_rank(&self.eligible_rank(rank, 80)?);
        }
        for rank in dense_ranks {
            add_rank(&self.eligible_rank(rank, 200)?);
        }
        add_rank(&semantic[..semantic.len().min(200)]);
        // Stable sort: equal RRF scores preserve the first rank insertion order.
        rank_order.sort_by(|&a, &b| rank_scores[b].total_cmp(&rank_scores[a]));

        let mut seed_sessions = HashMap::new();
        let mut seed_positions = Vec::<Vec<i64>>::new();
        for &handle in &seeds {
            let row = &self.rows[handle];
            let session = *seed_sessions.entry(row.session).or_insert_with(|| {
                let index = seed_positions.len();
                seed_positions.push(Vec::new());
                index
            });
            seed_positions[session].extend_from_slice(row.positions);
        }
        let prior_ids: HashSet<_> = prior.iter().copied().collect();
        let mut tails = vec![Vec::new(); seed_positions.len()];
        let mut nearest = Vec::new();
        for &handle in &semantic {
            if prior_ids.contains(&handle) {
                continue;
            }
            let row = &self.rows[handle];
            let Some(&session) = seed_sessions.get(&row.session) else {
                continue;
            };
            if tails[session].len() < 40 {
                tails[session].push(handle);
            }
            if let Some(gap) = seed_positions[session]
                .iter()
                .flat_map(|&a| row.positions.iter().map(move |&b| a.abs_diff(b)))
                .min()
            {
                if gap <= 8 {
                    nearest.push((gap, handle));
                }
            }
        }
        // Equal temporal distances retain mean-semantic ordering.
        nearest.sort_by_key(|&(gap, _)| gap);
        let mut nearby = Vec::new();
        for j in 0..40 {
            for tail in &tails {
                if let Some(&handle) = tail.get(j) {
                    nearby.push(handle);
                }
            }
        }
        let split = nearby.len().min(48);
        let broader = rank_order
            .into_iter()
            .filter(|key| !prior_ids.contains(key))
            .take(96);
        let candidates = nearest
            .into_iter()
            .take(24)
            .map(|(_, handle)| handle)
            .chain(nearby[..split].iter().copied())
            .chain(broader)
            .chain(nearby[split..].iter().copied());
        Ok(self.extend(&seeds, candidates))
    }
}

#[cfg(test)]
#[path = "deep_reader_tests.rs"]
mod tests;

include!("fusion_native32.rs");
