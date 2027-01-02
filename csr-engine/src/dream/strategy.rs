//! Strategy category (stage B of `csr-engine dreams`, slice one of
//! `.plans/dreams-product-shape.md`).
//!
//! Where [`crate::dream::cli`]'s unfinished-and-valuable category is zero-LLM
//! and deterministic, strategy is LLM-authored: one `claude -p` call per
//! project, gated behind a deterministic evidence bar so spend never happens
//! on thin evidence, and cached by content so a re-run of an unchanged corpus
//! costs nothing.
//!
//! # Pipeline, per project
//!
//! 1. [`build_project_evidence`] — the evidence bundle: this week's open
//!    items (title/kind/receipt, plus stored-plan "how" lines when a plan
//!    exists) and this week's night-pass thread sentences (with their
//!    receipts), both scoped to the project and the rolling 7-day window
//!    ([`crate::journal::week::within_week`]).
//! 2. Deterministic gate: [`ProjectEvidence::distinct_sessions`] must be
//!    `>= MIN_DISTINCT_SESSIONS` — below that, abstain before any spend is
//!    even considered. Independent evidence, not receipt count, is the bar.
//! 3. [`revision_hash`] — `blake3` over the evidence's sorted receipt-bearing
//!    strings plus [`PROMPT_VERSION`]. A cache hit in `dreams_v1` at
//!    `(project, "strategy", revision_hash)` reuses the stored prose VERBATIM
//!    — zero spend, not even a budget check.
//! 4. On a cache miss: invoke the model chain through
//!    [`crate::dream::threads::invoke_chain`] with a
//!    [`crate::dream::policy::BudgetedActor`]-wrapped actor (never
//!    `ProcessActor` bare — every invocation must count against the shared
//!    nightly budget the same way `dream::threads`'s own passes do), record
//!    usage via [`crate::dream::threads::record_attempts`], then
//!    [`parse_strategy_reply`] defensively. A literal `ABSTAIN` or anything
//!    that doesn't parse as the four required sections abstains — never a
//!    partial card — and nothing is cached for a miss (retried next run,
//!    same as `dream::threads`'s own "no usable reply" contract).
//!
//! # Category competition (decided in `cli::handle`)
//!
//! A project can get at most one dream. When both categories produce a
//! candidate for the same project, strategy wins the slot whenever it
//! produced ANY [`RenderedStrategy`] — a cache hit counts as "passed
//! authoring" exactly like a fresh call, since both mean "the corpus
//! currently supports a strategy judgment for this project". Only when
//! strategy has nothing (gate failed, kill-switched, or the model itself
//! abstained/malformed) does the unfinished card fill the slot. See the
//! comment at the call site in `cli::handle` for where this is decided.

use std::collections::BTreeSet;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};

use crate::dream::policy::Budget;
use crate::dream::threads::{self, DreamThread, NightActor, Receipt};
use crate::journal::composer::{self, PlanStep};
use crate::journal::week;
use crate::storage::dream_clusters::OpenItem;
use crate::storage::Storage;

/// The category name stored in `dreams_v1.category` for every row this
/// module writes.
pub(crate) const CATEGORY: &str = "strategy";

/// Folded into every strategy [`revision_hash`] — bump on any change to the
/// prompt contract or the four-section rendering, so every cached row is
/// treated as stale on the next run.
pub(crate) const PROMPT_VERSION: &str = "dreams-strategy-v1";

/// Deterministic authoring gate: a project needs at least this many distinct
/// origin sessions of week evidence (open items + threads combined) before
/// ANY spend is considered. Independent corroboration, not a single loud
/// session, is what earns a strategy call.
const MIN_DISTINCT_SESSIONS: usize = 3;

// ─── evidence bundle ────────────────────────────────────────────────────

/// One open item's contribution to a project's evidence bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EvidenceOpenItem {
    item_id: String,
    title: String,
    kind: String,
    origin_session: String,
    origin_date: String,
    /// Composed from the item's stored plan (if any) — see
    /// [`compose_how_line`]. Empty when no plan is on record.
    how_lines: Vec<String>,
}

/// One night-pass thread's contribution to a project's evidence bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EvidenceThread {
    session_id: String,
    thread: String,
    /// Formatted receipt strings — see [`format_receipt`].
    receipts: Vec<String>,
}

/// Everything [`build_prompt`] and [`revision_hash`] read: one project's week
/// evidence, corpus data only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectEvidence {
    project: String,
    open_items: Vec<EvidenceOpenItem>,
    threads: Vec<EvidenceThread>,
}

impl ProjectEvidence {
    /// Distinct origin sessions across both evidence channels — the
    /// authoring gate's own measure of "independent corroboration".
    fn distinct_sessions(&self) -> usize {
        let mut sessions: BTreeSet<&str> = BTreeSet::new();
        for oi in &self.open_items {
            sessions.insert(oi.origin_session.as_str());
        }
        for t in &self.threads {
            sessions.insert(t.session_id.as_str());
        }
        sessions.len()
    }

    fn is_empty(&self) -> bool {
        self.open_items.is_empty() && self.threads.is_empty()
    }
}

/// First 8 chars of an oid/session id — the same short-receipt convention
/// `journal::week`'s how-line composer and the board's receipt lines use.
fn short_oid(raw: &str) -> &str {
    raw.get(..8).unwrap_or(raw)
}

/// One how-line from a stored plan step: `"{action} ⌗{short citation}"`, or
/// just the action when the step carries no citation. A step with a blank
/// action contributes nothing (mirrors `journal::week`'s private
/// `compose_how_line` — that function is not reachable from here, so this is
/// a deliberately smaller sibling: no file-basename segment, since the
/// receipt is what a strategy fact needs, not the file).
fn compose_how_line(step: &PlanStep) -> Option<String> {
    let action = step.action.trim();
    if action.is_empty() {
        return None;
    }
    let citation = step.citation.trim();
    if citation.is_empty() {
        return Some(action.to_string());
    }
    Some(format!("{action} ⌗{}", short_oid(citation)))
}

/// One receipt line, formatted for the prompt. `Verdict` receipts show the
/// verdict plus a short oid when one exists; `Witnessed` receipts show the
/// file and how many times it was witnessed.
fn format_receipt(receipt: &Receipt) -> String {
    match receipt {
        Receipt::Verdict {
            symbol,
            verdict,
            receipt_oid,
            witnessed_at: _,
        } => {
            let oid = receipt_oid.as_deref().map(short_oid).unwrap_or("no-oid");
            match symbol {
                Some(s) => format!("{s} {verdict} ⌗{oid}"),
                None => format!("{verdict} ⌗{oid}"),
            }
        }
        Receipt::Witnessed {
            file,
            witness_count,
        } => {
            format!("{file} (witnessed {witness_count}x)")
        }
    }
}

/// Build one project's evidence bundle: this week's still-open items (with
/// stored-plan how-lines when a plan exists) and this week's night-pass
/// threads, both scoped to `project` and the rolling window ending at `now`.
///
/// `open_items` and `dream_threads` are the caller's already-loaded, unfiltered
/// pools (`dream_clusters::load_open_items` / `threads::load_dream_threads`)
/// — this function only filters and shapes them; it issues one `load_plan`
/// query per candidate open item.
pub(crate) fn build_project_evidence(
    conn: &Connection,
    project: &str,
    open_items: &[OpenItem],
    dream_threads: &[DreamThread],
    now: DateTime<Utc>,
) -> Result<ProjectEvidence> {
    let mut items = Vec::new();
    for oi in open_items.iter().filter(|i| {
        i.project == project && i.completed.is_none() && week::within_week(&i.origin_ts, now)
    }) {
        let how_lines = composer::load_plan(conn, &oi.id)?
            .map(|plan| plan.steps.iter().filter_map(compose_how_line).collect())
            .unwrap_or_default();
        items.push(EvidenceOpenItem {
            item_id: oi.id.clone(),
            title: oi.item.clone(),
            kind: oi.kind.clone(),
            origin_session: oi.origin_session.clone(),
            origin_date: oi.origin_date.clone(),
            how_lines,
        });
    }

    let mut threads_ev = Vec::new();
    for t in dream_threads.iter().filter(|t| {
        t.project == project && !t.thread.is_empty() && week::within_week(&t.created_at, now)
    }) {
        threads_ev.push(EvidenceThread {
            session_id: t.session_id.clone(),
            thread: t.thread.clone(),
            receipts: t.receipts.iter().map(format_receipt).collect(),
        });
    }

    Ok(ProjectEvidence {
        project: project.to_string(),
        open_items: items,
        threads: threads_ev,
    })
}

// ─── revision hash ──────────────────────────────────────────────────────

/// Every receipt-bearing string in the bundle, sorted — the content that, if
/// it changes, must invalidate the cache. Order-independent by construction
/// (sorted), so re-running against an unchanged corpus in a different
/// iteration order still hits the cache.
fn evidence_fingerprint(evidence: &ProjectEvidence) -> Vec<String> {
    let mut ids = Vec::new();
    for oi in &evidence.open_items {
        ids.push(format!("item:{}:{}:{}", oi.item_id, oi.kind, oi.title));
        for how in &oi.how_lines {
            ids.push(format!("how:{}:{how}", oi.item_id));
        }
    }
    for t in &evidence.threads {
        ids.push(format!("thread:{}:{}", t.session_id, t.thread));
        for r in &t.receipts {
            ids.push(format!("receipt:{}:{r}", t.session_id));
        }
    }
    ids.sort();
    ids
}

/// `blake3(PROMPT_VERSION || sorted evidence fingerprint)`, truncated to 16
/// bytes (32 hex chars) — same truncation length as `cli`'s sha256-based
/// dream ids, just a different hash function per the design's explicit
/// choice for this cache key. Stable across reordering of the input data
/// (the fingerprint is sorted first); changes whenever the evidence set
/// changes.
pub(crate) fn revision_hash(evidence: &ProjectEvidence) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PROMPT_VERSION.as_bytes());
    for id in evidence_fingerprint(evidence) {
        hasher.update(b"\0");
        hasher.update(id.as_bytes());
    }
    let digest = hasher.finalize();
    digest.to_hex()[..32].to_string()
}

// ─── prompt ─────────────────────────────────────────────────────────────

const STRATEGY_INSTRUCTIONS: &str = "\
INSTRUCTIONS: Author ONE strategy judgment for this project from the \
evidence above, nothing else. Do not invent a fact, receipt, or file name \
that is not present in the evidence above. If the evidence above does not \
support a defensible judgment, output the single word ABSTAIN and nothing \
else — no partial answer, no hedge, no explanation.\n\
\n\
Otherwise output EXACTLY these sections, in this order, plain text, no \
markdown, no commentary before or after:\n\
\n\
Observed:\n\
  - one bullet per material fact you are using. EVERY bullet MUST end with \
a receipt copied verbatim from the evidence above (a token starting with \
\u{2317}). A fact with no receipt must be dropped, never stated anyway.\n\
Dream's take \u{2014} not a fact: one paragraph of judgment, clearly your \
own reasoning, not a fact.\n\
Verify first: homework the corpus above cannot answer on its own (omit this \
line entirely if nothing needs verifying).\n\
Proposal \u{2014} requires verdict: ONE directive. It must be \
verification-first \u{2014} never a free-form execution command \u{2014} \
naming what to confirm before acting.\n";

/// Render the structured evidence + instructions the model sees. Every line
/// the model could cite carries the `⌗` receipt token it is instructed to
/// copy verbatim.
fn build_prompt(evidence: &ProjectEvidence) -> String {
    let mut p = String::new();
    p.push_str(&format!(
        "You are authoring one strategy dream for project \"{}\" from the corpus \
         evidence below.\n\n",
        evidence.project
    ));
    p.push_str(
        "EVIDENCE (this is the ONLY material you may cite; never invent anything \
         beyond it):\n\n",
    );
    p.push_str("Open items still unfinished this week:\n");
    if evidence.open_items.is_empty() {
        p.push_str("  (none)\n");
    }
    for oi in &evidence.open_items {
        p.push_str(&format!(
            "  - [{}] \"{}\" ⌗{} (session ⌗{}, {})\n",
            oi.kind,
            oi.title,
            oi.item_id,
            short_oid(&oi.origin_session),
            oi.origin_date
        ));
        for how in &oi.how_lines {
            p.push_str(&format!("      how: {how}\n"));
        }
    }
    p.push_str("\nNight-pass threads this week:\n");
    if evidence.threads.is_empty() {
        p.push_str("  (none)\n");
    }
    for t in &evidence.threads {
        p.push_str(&format!(
            "  - \"{}\" (session ⌗{})\n",
            t.thread,
            short_oid(&t.session_id)
        ));
        for r in &t.receipts {
            p.push_str(&format!("      receipt: {r}\n"));
        }
    }
    p.push('\n');
    p.push_str(STRATEGY_INSTRUCTIONS);
    p
}

// ─── defensive parse ────────────────────────────────────────────────────

const HDR_OBSERVED: &str = "Observed:";
// `HDR_TAKE`/`HDR_PROPOSAL` are the exact strings the import-side card
// suppressor keys on (`storage::dream_attribution::strip_card_judgment`) —
// reusing its constants here rather than duplicating the literals keeps the
// emitter and the stripper from silently drifting apart.
use crate::storage::dream_attribution::{
    DREAM_CARD_PROPOSAL_HEADER as HDR_PROPOSAL, DREAM_CARD_TAKE_HEADER as HDR_TAKE,
};
const HDR_VERIFY: &str = "Verify first:";

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedStrategyCard {
    observed: Vec<String>,
    take: String,
    verify: Option<String>,
    proposal: String,
}

/// Every `⌗`-prefixed token in `text`: the run of characters immediately
/// after each `⌗` up to the first whitespace, `)`, or `,`. Pure scan, no
/// validation — the caller decides which tokens are legitimate.
fn receipt_tokens_in(text: &str) -> Vec<&str> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find('⌗') {
        let tail = &rest[at + '⌗'.len_utf8()..];
        let end = tail
            .find(|c: char| c.is_whitespace() || c == ')' || c == ',')
            .unwrap_or(tail.len());
        tokens.push(&tail[..end]);
        rest = &tail[end..];
    }
    tokens
}

/// Every receipt token [`build_prompt`] actually put in front of the model:
/// open-item ids and their session oids, how-line citation oids, thread
/// session oids, and thread receipt oids. An `Observed` bullet citing
/// anything outside this set did not come from the evidence bundle — see
/// [`parse_strategy_reply`].
fn valid_receipt_tokens(evidence: &ProjectEvidence) -> BTreeSet<&str> {
    let mut tokens = BTreeSet::new();
    for oi in &evidence.open_items {
        tokens.insert(oi.item_id.as_str());
        tokens.insert(short_oid(&oi.origin_session));
        for how in &oi.how_lines {
            tokens.extend(receipt_tokens_in(how));
        }
    }
    for t in &evidence.threads {
        tokens.insert(short_oid(&t.session_id));
        for r in &t.receipts {
            tokens.extend(receipt_tokens_in(r));
        }
    }
    tokens
}

/// Parse a reply into the four required sections, or `None` for anything
/// that isn't a clean, fully-formed card — a literal `ABSTAIN`, a missing
/// section, sections out of order, an empty required section, an `Observed`
/// bullet with no `⌗` receipt, or an `Observed` bullet whose `⌗` token is
/// not one [`build_prompt`] actually showed the model (a fabricated or
/// training-prior receipt). There is no partial-credit path: malformed
/// output, a fabricated receipt, and an explicit `ABSTAIN` are all
/// indistinguishable to the caller — every one means "no strategy dream this
/// run".
fn parse_strategy_reply(raw: &str, evidence: &ProjectEvidence) -> Option<ParsedStrategyCard> {
    let text = raw.trim();
    if text == "ABSTAIN" {
        return None;
    }

    let observed_pos = text.find(HDR_OBSERVED)?;
    let take_pos = text.find(HDR_TAKE)?;
    let proposal_pos = text.find(HDR_PROPOSAL)?;
    if !(observed_pos < take_pos && take_pos < proposal_pos) {
        return None;
    }
    let verify_pos = text.find(HDR_VERIFY);
    if let Some(vp) = verify_pos {
        if !(take_pos < vp && vp < proposal_pos) {
            return None;
        }
    }

    let valid_tokens = valid_receipt_tokens(evidence);
    let observed_block = &text[observed_pos + HDR_OBSERVED.len()..take_pos];
    let observed: Vec<String> = observed_block
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| l.trim_start_matches('-').trim().to_string())
        .collect();
    let observed_receipts_valid = |line: &str| {
        let tokens = receipt_tokens_in(line);
        !tokens.is_empty() && tokens.iter().all(|t| valid_tokens.contains(t))
    };
    if observed.is_empty() || !observed.iter().all(|l| observed_receipts_valid(l)) {
        return None;
    }

    let take_end = verify_pos.unwrap_or(proposal_pos);
    let take = text[take_pos + HDR_TAKE.len()..take_end].trim().to_string();
    if take.is_empty() {
        return None;
    }

    let verify = verify_pos
        .map(|vp| text[vp + HDR_VERIFY.len()..proposal_pos].trim().to_string())
        .filter(|s| !s.is_empty());

    let proposal_tail = text[proposal_pos + HDR_PROPOSAL.len()..].trim();
    let proposal = proposal_tail
        .lines()
        .take_while(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    if proposal.is_empty() {
        return None;
    }

    Some(ParsedStrategyCard {
        observed,
        take,
        verify,
        proposal,
    })
}

/// Render a parsed card into the same plain-text card shape
/// [`crate::dream::cli`]'s unfinished cards use, ending with the existing
/// dream attribution marker.
fn render_strategy_card(project: &str, parsed: &ParsedStrategyCard, dream_id: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("PROJECT {project} — strategy\n"));
    out.push_str("Observed:\n");
    for line in &parsed.observed {
        out.push_str("  - ");
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(HDR_TAKE);
    out.push(' ');
    out.push_str(&parsed.take);
    out.push('\n');
    if let Some(verify) = &parsed.verify {
        out.push_str(HDR_VERIFY);
        out.push(' ');
        out.push_str(verify);
        out.push('\n');
    }
    out.push_str(HDR_PROPOSAL);
    out.push(' ');
    out.push_str(&parsed.proposal);
    out.push('\n');
    out.push_str(&crate::storage::dream_attribution::marker_line(dream_id));
    out.push('\n');
    out
}

/// The card the contamination canary pastes back: the real renderer over an
/// invented card.
pub(crate) fn canary_card() -> String {
    let parsed = ParsedStrategyCard {
        observed: vec!["the release gate is stuck ⌗abcd1234".to_string()],
        take: "the gate waits on a review nobody is doing".to_string(),
        verify: Some("read the receipt for the last green run".to_string()),
        proposal: "assign the review and rerun the gate".to_string(),
    };
    render_strategy_card("demo", &parsed, "0123456789abcdef")
}

// ─── cache ──────────────────────────────────────────────────────────────

/// `(dream_id, prose)` of the newest `dreams_v1` row at
/// `(project, CATEGORY, revision_hash)`, if one exists. `None` on any error
/// (fail-open to "no cache hit, author fresh" — a cache lookup must never be
/// the reason a strategy dream disappears).
fn lookup_cached(
    storage: &Storage,
    project: &str,
    revision_hash: &str,
) -> Option<(String, String)> {
    storage
        .with_connection(|conn| {
            conn.query_row(
                "SELECT dream_id, prose FROM dreams_v1 \
                 WHERE project = ?1 AND category = ?2 AND revision_hash = ?3 \
                 ORDER BY id DESC LIMIT 1",
                params![project, CATEGORY, revision_hash],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map_err(anyhow::Error::from)
        })
        .ok()
        .flatten()
}

// ─── authoring ──────────────────────────────────────────────────────────

/// One strategy dream, ready to print — either freshly authored or a
/// verbatim cache hit. `cache_hit` is exposed for tests and for anything
/// `status`-shaped that later wants to distinguish spend from reuse; the
/// category-competition logic in `cli::handle` treats both the same way
/// (see the module doc).
pub(crate) struct RenderedStrategy {
    pub(crate) dream_id: String,
    pub(crate) text: String,
    #[allow(dead_code)] // observability seam, not consumed by this slice's renderer
    pub(crate) cache_hit: bool,
}

/// Author (or reuse) one project's strategy dream. `actor` must already be
/// budget-wrapped (`policy::BudgetedActor`) by the caller — this function
/// additionally consults `budget` directly so a cache hit is never blocked by
/// an exhausted budget, and so a genuine miss under an exhausted budget is
/// counted as queued rather than silently dropped.
///
/// Returns `None` when: the evidence gate isn't met, the actor never
/// produced a usable reply, or the reply parsed as `ABSTAIN`/malformed. Every
/// `None` path is a deliberate abstention, never an error swallowed silently
/// — non-fatal issues are logged at `debug` (per-project spend decisions are
/// routine, not warning-worthy).
pub(crate) fn author_for_project(
    storage: &Storage,
    actor: &dyn NightActor,
    budget: &Budget,
    evidence: &ProjectEvidence,
    now: DateTime<Utc>,
) -> Option<RenderedStrategy> {
    if evidence.is_empty() || evidence.distinct_sessions() < MIN_DISTINCT_SESSIONS {
        tracing::debug!(
            project = %evidence.project,
            distinct_sessions = evidence.distinct_sessions(),
            "strategy dream: below the distinct-session gate, abstaining"
        );
        return None;
    }

    let rev_hash = revision_hash(evidence);

    if let Some((dream_id, prose)) = lookup_cached(storage, &evidence.project, &rev_hash) {
        return Some(RenderedStrategy {
            dream_id,
            text: prose,
            cache_hit: true,
        });
    }

    if budget.exhausted() {
        budget.note_queued();
        tracing::debug!(
            project = %evidence.project,
            "strategy dream: nightly budget exhausted, queued for next run"
        );
        return None;
    }

    let prompt = build_prompt(evidence);
    let chain = threads::thread_model_candidates();
    let result = threads::invoke_chain(actor, &chain, &prompt);
    let failures = threads::record_attempts(
        storage,
        &result.attempts,
        "dreams_cli_strategy",
        Some(&rev_hash),
    );
    if failures > 0 {
        tracing::debug!(
            project = %evidence.project,
            failures,
            "strategy dream: usage accounting had failures (counted in status)"
        );
    }

    let text = result.text?;
    let parsed = parse_strategy_reply(&text, evidence).or_else(|| {
        tracing::debug!(
            project = %evidence.project,
            "strategy dream reply was ABSTAIN, did not parse, or cited a fabricated receipt; abstaining"
        );
        None
    })?;

    let dream_id = super::cli::compute_dream_id(&evidence.project, CATEGORY, &rev_hash, now);
    let card_text = render_strategy_card(&evidence.project, &parsed, &dream_id);

    if let Err(error) = super::cli::record_dream_row(
        storage,
        &dream_id,
        &evidence.project,
        CATEGORY,
        None,
        &rev_hash,
        &card_text,
    ) {
        // The call was already paid for; dropping the card because the
        // insert failed would waste the spend for nothing. The next run
        // simply re-authors (and re-pays) since nothing was cached.
        tracing::warn!(%error, project = %evidence.project, "failed to persist strategy dream row");
    }

    Some(RenderedStrategy {
        dream_id,
        text: card_text,
        cache_hit: false,
    })
}

/// `true` when the whole strategy category must be skipped this run:
/// `--no-llm`, `CSR_NO_AI_NARRATIVES=1`, or `CSR_NO_DREAMING=1`. A `true`
/// here means no gate check, no cache lookup, no invocation — the category
/// contributes nothing to any project's slot.
pub(crate) fn category_disabled(no_llm: bool) -> bool {
    no_llm
        || crate::narrative::narratives_disabled()
        || crate::daemon::dream_cadence::dreaming_disabled()
}
