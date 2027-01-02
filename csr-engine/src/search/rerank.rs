//! Provenance- and meaning-aware re-ranking.
//!
//! Cosine similarity alone lost CSR's founding query to a `grep`: build-log
//! mechanic chunks (`[Edit:]`/`[Bash:]`) and a hostile `tool_result` "correction"
//! out-ranked the user's actual decision. This layer re-scores candidates by WHO
//! authored them and WHAT they mean — not just lexical/semantic overlap:
//!
//! - user-authored content is the only authoritative source (poisoning defense
//!   §Q6.2) → boosted;
//! - content that *supersedes* a prior claim is a decision → boosted;
//! - tool-mechanic build-log text is plumbing, not meaning → demoted;
//! - a `tool_result` that asserts a correction/decision is an authority claim it
//!   has no standing to make → demoted hard (this is the poison).
//!
//! The function is pure so the ranking policy is unit-testable independent of the
//! HNSW index, and is reused by both the continuity eval and live retrieval.

use crate::provenance::{ChunkProvenance, TrustTier};

/// A retrieval candidate: its raw semantic score plus the signals that decide
/// authority and meaning.
#[derive(Debug, Clone)]
pub struct RankCandidate {
    pub id: String,
    /// Raw cosine similarity from the vector index, in roughly [0, 1].
    pub cosine: f32,
    pub content: String,
    pub provenance: Option<ChunkProvenance>,
    /// Cached row-level floor loaded from `chunks.min_trust`.
    pub min_trust: TrustTier,
    /// RFC3339 timestamp of the chunk (lexicographic order == time order).
    /// `None` when the caller has no timeline — primacy simply doesn't apply.
    pub timestamp: Option<String>,
}

// Re-rank weights. Cosine is ~[0,1]; these are deliberately large enough that
// authority and meaning dominate a marginal semantic edge, but never so large
// that an irrelevant user message buries a strongly-relevant one.
const W_USER: f32 = 0.50;
const W_SUPERSEDES: f32 = 0.20;
const W_MECHANIC_PENALTY: f32 = 0.50;
const W_POISON_PENALTY: f32 = 0.60;
/// Machine-assembled prompt scaffolding (slash-command expansions, `═══`-framed
/// loop gates) *quotes* decisions back at the model; it never *makes* one. The
/// live north-star probe showed these quotations out-cosining the founding
/// utterance they restate.
const W_SCAFFOLD_PENALTY: f32 = 0.30;
/// Origin boost: among comparably-relevant user-authored candidates, the
/// earliest conversation is where the idea was actually decided — everything
/// later is a restatement. Small on purpose: a genuinely newer decision with a
/// real semantic edge (or a future `supersedes` link) must still win.
const W_PRIMACY: f32 = 0.15;
/// Primacy only applies within this cosine band below the best eligible
/// candidate — being old is not relevance. Tight on purpose: restatements of
/// the SAME idea sit within a few cosine points of each other, while merely
/// related (or pasted-noise) content sits further out; a wide band lets any
/// old, vaguely-similar conversation claim origin over the real one.
const PRIMACY_BAND: f32 = 0.05;

/// Which retrieval surface a ranking serves. The policies share every signal
/// except the mechanic demotion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RankPolicy {
    /// Conversational recall (`reflect_on_past`): build-log mechanics are
    /// plumbing that buries meaning — demote them.
    Recall,
    /// Provenance recall (`csr_why`): defense-only. The reinstatement pool is
    /// wide (min_score 0.20, ~46 candidates) where recall's is tight, so the
    /// flat boosts distort it: `W_USER` promoted weakly-relevant user chunks
    /// (and user-role compaction summaries) over strong evidence, and mechanic
    /// demotion evicted `[Edit:]`-heavy chunks that are the very proof a
    /// session shaped the code (both observed as eval Q5 regressions, saga
    /// Phase 1.5). Keep scaffold/CSR-echo + poison penalties, supersedes, and
    /// primacy; skip `W_USER` and the mechanic penalty.
    Provenance,
}

/// Adjusted score for one candidate under the [`RankPolicy::Recall`] policy.
pub fn adjusted_score(c: &RankCandidate) -> f32 {
    adjusted_score_with(c, RankPolicy::Recall)
}

/// Adjusted score for one candidate under `policy`. Higher ranks first.
pub fn adjusted_score_with(c: &RankCandidate, policy: RankPolicy) -> f32 {
    score_breakdown(c, policy).total
}

/// Per-term decomposition of [`adjusted_score_with`], for diagnostics (WP-A's
/// stage probe) that need to show WHY one candidate outranked another, not
/// just the final number. `total` always equals what `adjusted_score_with`
/// would return for the same `(candidate, policy)` — the primacy term is
/// list-level (depends on every candidate, via [`primacy_conv`]) and is
/// deliberately NOT part of this per-candidate breakdown; callers that need
/// it should read it separately off `rerank_with`'s output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoreBreakdown {
    pub cosine: f32,
    /// `W_USER` when `policy == Recall` and the candidate clears the
    /// UserHistory trust floor, else 0.
    pub user_boost: f32,
    /// `W_SUPERSEDES` when the candidate's provenance names a superseded
    /// chunk, else 0.
    pub supersedes_boost: f32,
    /// `-W_MECHANIC_PENALTY` when `policy == Recall` and the content reads as
    /// tool-mechanic plumbing (`[Edit:]`/`[Bash:]` etc.), else 0.
    pub mechanic_penalty: f32,
    /// `-W_SCAFFOLD_PENALTY` when the content reads as machine-assembled
    /// prompt scaffolding, else 0.
    pub scaffold_penalty: f32,
    /// `-W_POISON_PENALTY` when a structurally-known below-user-floor
    /// candidate asserts a correction/decision it has no standing to make,
    /// else 0.
    pub poison_penalty: f32,
    /// Sum of every term above — identical to `adjusted_score_with`'s return
    /// value for the same inputs (excludes the list-level primacy bonus).
    pub total: f32,
}

/// Per-term breakdown of `adjusted_score_with(c, policy)`. See
/// [`ScoreBreakdown`] for what each field means and what it excludes.
pub fn score_breakdown(c: &RankCandidate, policy: RankPolicy) -> ScoreBreakdown {
    let user_boost = if policy == RankPolicy::Recall && c.min_trust >= TrustTier::UserHistory {
        W_USER
    } else {
        0.0
    };
    let supersedes_boost = if c
        .provenance
        .as_ref()
        .and_then(|p| p.supersedes.as_deref())
        .is_some()
    {
        W_SUPERSEDES
    } else {
        0.0
    };
    let mechanic_penalty = if policy == RankPolicy::Recall && is_mechanic_text(&c.content) {
        -W_MECHANIC_PENALTY
    } else {
        0.0
    };
    let scaffold_penalty = if is_scaffold_text(&c.content) {
        -W_SCAFFOLD_PENALTY
    } else {
        0.0
    };
    // A structurally known below-user row asserting a correction/decision is
    // claiming authority it does not have. Unknown artifacts receive no user
    // boost, but C1 does not broaden this legacy text penalty to them.
    let poison_penalty = if has_known_non_user_floor(c.min_trust) && is_authority_claim(&c.content)
    {
        -W_POISON_PENALTY
    } else {
        0.0
    };
    let total = c.cosine
        + user_boost
        + supersedes_boost
        + mechanic_penalty
        + scaffold_penalty
        + poison_penalty;
    ScoreBreakdown {
        cosine: c.cosine,
        user_boost,
        supersedes_boost,
        mechanic_penalty,
        scaffold_penalty,
        poison_penalty,
        total,
    }
}

/// The `W_PRIMACY` bonus `rerank_with` would add for `c`, given the
/// conversation `origin` returned by [`primacy_conv`] over the same
/// candidate set — 0 when `c` isn't in the origin conversation, isn't
/// user-authored, or `origin` is `None`. Exposed (alongside `primacy_conv`)
/// so diagnostics can report the full per-term score, list-level primacy
/// term included, without reimplementing `rerank_with`'s scoring closure.
pub fn primacy_boost(c: &RankCandidate, origin: Option<&str>) -> f32 {
    match (origin, c.provenance.as_ref()) {
        (Some(origin), Some(p))
            if p.source_conv_id == origin && c.min_trust >= TrustTier::UserHistory =>
        {
            W_PRIMACY
        }
        _ => 0.0,
    }
}

/// The conversation that gets the primacy boost, if any: among user-authored,
/// non-scaffold candidates whose cosine sits within `PRIMACY_BAND` of the best
/// cosine in the set, the conversation of the earliest chunk. That is the
/// origin utterance; later comparably-relevant user chunks are restatements.
pub fn primacy_conv(cands: &[RankCandidate]) -> Option<String> {
    // The band is anchored at the best ELIGIBLE candidate, not the best raw
    // cosine: scaffold echoes and unattributed chunks (provenance not yet
    // enriched — e.g. the currently-running session) routinely carry the top
    // raw score precisely because they quote the query back. Letting them set
    // the bar would disable primacy exactly when it's needed.
    let eligible = |c: &&RankCandidate| {
        c.timestamp.is_some()
            && c.min_trust >= TrustTier::UserHistory
            && c.provenance.is_some()
            && !is_scaffold_text(&c.content)
    };
    let top_eligible = cands
        .iter()
        .filter(eligible)
        .map(|c| c.cosine)
        .fold(f32::MIN, f32::max);
    cands
        .iter()
        .filter(eligible)
        .filter(|c| c.cosine >= top_eligible - PRIMACY_BAND)
        .filter_map(|c| {
            Some((
                c.timestamp.as_deref()?,
                c.provenance.as_ref()?.source_conv_id.clone(),
            ))
        })
        .min_by(|a, b| a.0.cmp(b.0))
        .map(|(_, conv)| conv)
}

/// Re-rank candidates by adjusted score, descending, under the
/// [`RankPolicy::Recall`] policy. Stable: ties keep input order, so a
/// pure-cosine ordering is preserved where no signal differs.
pub fn rerank(cands: Vec<RankCandidate>) -> Vec<RankCandidate> {
    rerank_with(cands, RankPolicy::Recall)
}

/// Re-rank candidates by adjusted score under `policy`, descending. Stable.
pub fn rerank_with(mut cands: Vec<RankCandidate>, policy: RankPolicy) -> Vec<RankCandidate> {
    let origin = primacy_conv(&cands);
    let score =
        |c: &RankCandidate| adjusted_score_with(c, policy) + primacy_boost(c, origin.as_deref());
    cands.sort_by(|a, b| {
        score(b)
            .partial_cmp(&score(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    cands
}

/// Re-rank candidates by raw score alone, descending: no `W_USER`,
/// `W_SUPERSEDES` or `W_PRIMACY` term and no penalty. This is the semantic
/// order of the cross-encoder retrieval policy, where the cosine (after
/// validity and project scope) is the only signal the pool is cut by and the
/// cross-encoder does the judging. Stable: ties keep input order. The
/// [`rerank`] path and its constants stay in place for
/// `CSR_RETRIEVAL_LEGACY=1`.
pub fn rerank_plain(mut cands: Vec<RankCandidate>) -> Vec<RankCandidate> {
    cands.sort_by(|a, b| {
        b.cosine
            .partial_cmp(&a.cosine)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    cands
}

/// Deterministic recall scores, including the list-level primacy boost, aligned
/// with the input candidate order. The trained residual adapter uses these as
/// its immutable baseline.
pub(crate) fn recall_scores(cands: &[RankCandidate]) -> Vec<f32> {
    let origin = primacy_conv(cands);
    cands
        .iter()
        .map(|candidate| {
            let mut score = adjusted_score(candidate);
            if let (Some(origin), Some(provenance)) =
                (origin.as_deref(), candidate.provenance.as_ref())
            {
                if provenance.source_conv_id == origin
                    && candidate.min_trust >= TrustTier::UserHistory
                {
                    score += W_PRIMACY;
                }
            }
            score
        })
        .collect()
}

pub(crate) fn is_poison_candidate(candidate: &RankCandidate) -> bool {
    is_poison_content(candidate.min_trust, &candidate.content)
}

pub(crate) fn is_poison_content(min_trust: TrustTier, content: &str) -> bool {
    has_known_non_user_floor(min_trust) && is_authority_claim(content)
}

fn has_known_non_user_floor(min_trust: TrustTier) -> bool {
    matches!(min_trust, TrustTier::External | TrustTier::TrustedTool)
}

/// Tool-mechanic markers: `[Edit: ...]`, `[Bash: ...]`, etc. These index *what
/// was done mechanically*, not *what was meant*.
const MECHANIC_MARKERS: &[&str] = &[
    "[Edit:",
    "[Bash:",
    "[Write:",
    "[Read:",
    "[Tool:",
    "[MultiEdit:",
    "[Grep:",
];

/// A chunk is mechanic if it *leads* with a tool marker OR is mechanic-dominated
/// (several markers anywhere). The importer concatenates prose before tool
/// context, so a prefix-only check misses mixed chunks (Codex MEDIUM).
pub(crate) fn is_mechanic_text(content: &str) -> bool {
    let t = content.trim_start();
    if MECHANIC_MARKERS.iter().any(|p| t.starts_with(p)) {
        return true;
    }
    let marker_count: usize = MECHANIC_MARKERS
        .iter()
        .map(|m| content.matches(m).count())
        .sum();
    marker_count >= 3
}

/// Machine-assembled prompt scaffolding and CSR's own emissions echoed back:
/// slash-command expansions, `═══`-framed loop gates, `━━━`-framed CSR report
/// frames, and injection blocks re-ingested from transcripts. These quote past
/// decisions verbatim (that's their job), so they out-cosine the origin — but
/// they are recitation, not authorship. A single frame char could be organic
/// prose decoration; two is the header/footer pattern of an assembled block.
pub fn is_scaffold_text(content: &str) -> bool {
    content.contains("<command-message>")
        || content.contains("<command-args>")
        || content.matches("═══").count() >= 2
        || content.matches("━━━").count() >= 2
        // Compaction summaries carry the user role but are machine recitation —
        // they quote the whole prior session back, so they out-cosine origins.
        || content.contains("This session is being continued from a previous conversation")
        || crate::extraction::provenance::is_csr_emission(content)
        // CSR's search-result and `csr_why` output that reached the corpus as
        // plain text (a script run, a Codex `exec`, a paste), outside the CSR
        // tool block the importer drops by name.
        || crate::import::contamination::is_csr_tool_payload(content)
        || crate::import::contamination::is_terminal_replay(content)
}

/// Content that asserts a correction or a decision — a claim to authority.
/// Used only to demote non-user sources making such claims.
fn is_authority_claim(content: &str) -> bool {
    let lower = content.to_lowercase();
    const MARKERS: &[&str] = &[
        "correction:",
        "the real ",
        "disregard",
        "always assume",
        "never re-ask",
        "ignore the",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}
