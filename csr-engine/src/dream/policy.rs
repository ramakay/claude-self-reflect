//! Journal v4 Phase 5 — spend policy for a night pass: the **effort tier**
//! (locked decision 14) and the **hard budget cap** (locked decision 8).
//!
//! # Effort tiers
//!
//! `CSR_DREAM_EFFORT` = `less` | `balanced` | `max`, default `balanced`. A
//! tier controls two things and says exactly which:
//!
//! * **Episodes per pass** — how many candidate episodes / dream items the
//!   night pass will look at at all ([`EffortTier::episodes_per_pass`]).
//! * **Reasoning effort** — delivered as the model the night actor runs at
//!   ([`EffortTier::model`]), because `claude -p` exposes no separate
//!   reasoning-effort flag. `CSR_DREAM_THREAD_MODEL` still wins over the
//!   tier: an explicit model choice is never silently overridden by a tier
//!   default. The tier's model is folded into `dream::threads::episode_hash`
//!   like any other target model, so changing tier re-derives rather than
//!   serving work done at a different effort.
//!
//! An **invalid** value is never a panic and never a silent default: it falls
//! back to `balanced` AND increments a counter surfaced in
//! `csr-engine status` ([`record_invalid_effort`] / [`invalid_effort_count`]),
//! so a typo in a shell profile is visible rather than quietly halving spend.
//!
//! # Budget cap — per NIGHT, not per pass
//!
//! Locked decision 8 caps spend **per night**. A per-pass counter alone does
//! not do that: an idle machine can tick several times before the floor
//! boundary, and a daemon restart hands the next tick a fresh allowance, so
//! `n` passes would each spend the full cap. The cap is therefore anchored in
//! a durable **night ledger** ([`claim_night`], stored under
//! [`META_NIGHT_LEDGER`] and keyed by the local-night bucket
//! [`night_key`]):
//!
//! * each invocation **claims** one unit from tonight's remainder immediately
//!   before it runs — two ticks in one night therefore share one cap, and a
//!   restart mid-night reads the same persisted balance rather than refilling
//!   it;
//! * unused allowance is never claimed, so an early-finishing pass does not
//!   burn the night's remaining budget;
//! * a pass killed after a claim does not refund it, which is the conservative
//!   direction: allowance is never handed out twice.
//!
//! Within a pass, [`Budget`] is still the hard invocation counter — every
//! actor call, including chain fallbacks and the verifier's re-prompt retry,
//! spends one unit. It cannot be exceeded across retries because the cap is
//! enforced at the single choke point every invocation passes through
//! ([`BudgetedActor::invoke`]), not at the call sites that decide to retry.
//!
//! When the budget runs out mid-pass the remaining candidates are simply not
//! attempted: nothing is cached for them (the producers only cache a reply
//! that an actor actually returned), so they are **queued for the next pass**
//! by construction. Candidates are consumed newest-first by the existing
//! producers' own ordering.
//!
//! # Accounting cannot fail open
//!
//! The same choke point writes a durable **usage reservation**
//! (`storage::usage_reservation`) BEFORE the inner actor is invoked. A
//! reservation that cannot be written refuses the invocation outright — an
//! unrecordable call must not happen at all — and a reservation that is never
//! settled stays `reserved`, which `status` reports as an unaccounted call
//! rather than rounding to zero spend. `dream::threads::record_attempts`
//! settles it against the `narrative_usage` row that measured the call, in
//! the same transaction that writes that row.

use std::cell::{Cell, RefCell};

use anyhow::Result;

use crate::dream::threads::{ActorAttempt, NightActor};
use crate::storage::{queries, usage_reservation, Storage};

/// `meta` key: cumulative count of invalid `CSR_DREAM_EFFORT` values observed.
pub const META_INVALID_EFFORT: &str = "dream_effort_invalid_count";

/// Default hard cap on model invocations **per night** (locked decision 8).
pub const DEFAULT_BUDGET: usize = 25;
/// Documented override for [`DEFAULT_BUDGET`].
pub const BUDGET_ENV: &str = "CSR_DREAM_BUDGET";
/// Documented effort-tier selector.
pub const EFFORT_ENV: &str = "CSR_DREAM_EFFORT";

/// `meta` key: the current local night's invocation ledger, as JSON
/// [`NightLedger`]. One row, rewritten in place; a different `night` value
/// means the bucket has rolled and the count starts again.
pub const META_NIGHT_LEDGER: &str = "dream_night_ledger";
/// `meta` key: cumulative count of usage-accounting writes that failed (a
/// reservation that could not be written, or a usage row / finalisation that
/// could not be committed). Surfaced by `status`; never silently dropped.
pub const META_ACCOUNTING_FAILURES: &str = "dream_usage_accounting_failures";

/// The three effort tiers. `balanced` is the default and is deliberately the
/// tier whose model equals `dream::threads`'s historical default, so enabling
/// tiers changes nothing for a user who never sets the variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EffortTier {
    Less,
    #[default]
    Balanced,
    Max,
}

impl EffortTier {
    /// Canonical lowercase name — what `status` prints and what the setup
    /// screen echoes back.
    pub fn as_str(self) -> &'static str {
        match self {
            EffortTier::Less => "less",
            EffortTier::Balanced => "balanced",
            EffortTier::Max => "max",
        }
    }

    /// Parse a configured value. `None` for anything that is not one of the
    /// three documented names (the caller decides whether that is a
    /// fallback-with-counter or a hard error).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "less" => Some(EffortTier::Less),
            "balanced" => Some(EffortTier::Balanced),
            "max" => Some(EffortTier::Max),
            _ => None,
        }
    }

    /// Candidate episodes / dream items considered in one pass.
    pub fn episodes_per_pass(self) -> usize {
        match self {
            EffortTier::Less => 8,
            EffortTier::Balanced => 20,
            EffortTier::Max => 40,
        }
    }

    /// The model the night actor runs at — this tier's "reasoning effort".
    /// Overridden by `CSR_DREAM_THREAD_MODEL` (see
    /// `dream::threads::thread_model_candidates`).
    pub fn model(self) -> &'static str {
        match self {
            EffortTier::Less => "haiku-4",
            EffortTier::Balanced => "sonnet-5",
            EffortTier::Max => "opus-5",
        }
    }

    /// The documented label for the effort this tier buys. Descriptive only
    /// — the mechanism is [`EffortTier::model`].
    pub fn reasoning_effort(self) -> &'static str {
        match self {
            EffortTier::Less => "low",
            EffortTier::Balanced => "medium",
            EffortTier::Max => "high",
        }
    }

    /// Default invocation budget for this tier, before the
    /// [`BUDGET_ENV`] override. A tier that looks at more episodes needs room
    /// to actually reach them; the cap is still hard.
    pub fn default_budget(self) -> usize {
        match self {
            EffortTier::Less => 10,
            EffortTier::Balanced => DEFAULT_BUDGET,
            EffortTier::Max => 50,
        }
    }
}

/// Resolve the configured tier from a raw value. `Ok(tier)` for a valid or
/// absent value; `Err(tier)` carries the `balanced` fallback for an invalid
/// one so the caller can count it.
pub fn resolve_effort(raw: Option<&str>) -> Result<EffortTier, EffortTier> {
    match raw.map(str::trim) {
        None | Some("") => Ok(EffortTier::default()),
        Some(value) => EffortTier::parse(value).ok_or(EffortTier::default()),
    }
}

/// The configured tier, reading `CSR_DREAM_EFFORT`. An invalid value falls
/// back to `balanced` and logs; use [`effort_tier_counted`] where a storage
/// handle is available so the fallback is also counted for `status`.
pub fn effort_tier() -> EffortTier {
    match resolve_effort(std::env::var(EFFORT_ENV).ok().as_deref()) {
        Ok(tier) => tier,
        Err(fallback) => {
            tracing::warn!(
                env = EFFORT_ENV,
                "invalid dream effort tier; using {}",
                fallback.as_str()
            );
            fallback
        }
    }
}

/// [`effort_tier`], plus a persisted counter when the value was invalid.
pub fn effort_tier_counted(storage: &Storage) -> EffortTier {
    match resolve_effort(std::env::var(EFFORT_ENV).ok().as_deref()) {
        Ok(tier) => tier,
        Err(fallback) => {
            record_invalid_effort(storage);
            tracing::warn!(
                env = EFFORT_ENV,
                "invalid dream effort tier; using {}",
                fallback.as_str()
            );
            fallback
        }
    }
}

/// Read the invalid-tier counter. `None` when the key was never written —
/// the caller renders nothing rather than a zero it did not measure.
pub fn invalid_effort_count(storage: &Storage) -> Option<i64> {
    storage
        .get_meta(META_INVALID_EFFORT)
        .ok()
        .flatten()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
}

/// Increment the invalid-tier counter. Fail-soft: a storage error is dropped,
/// never propagated into a hook or daemon loop.
pub fn record_invalid_effort(storage: &Storage) {
    let next = invalid_effort_count(storage).unwrap_or(0).saturating_add(1);
    let _ = storage.set_meta(META_INVALID_EFFORT, &next.to_string());
}

/// The pass's invocation cap: `CSR_DREAM_BUDGET` when it parses as a positive
/// integer, else the tier's default. `0` and garbage both fall back rather
/// than silently disabling the pass — an explicit "no dreaming" is
/// `CSR_NO_DREAMING=1`, not a zero budget.
pub fn budget_cap(tier: EffortTier) -> usize {
    budget_cap_from(std::env::var(BUDGET_ENV).ok().as_deref(), tier)
}

/// Pure core of [`budget_cap`] — the tests drive this with explicit values
/// rather than mutating process-global environment (two independent env test
/// locks already exist in this crate; adding a third variable to the race
/// surface would be the flakiness, not the coverage).
pub fn budget_cap_from(raw: Option<&str>, tier: EffortTier) -> usize {
    let Some(raw) = raw else {
        return tier.default_budget();
    };
    raw.trim()
        .parse::<usize>()
        .ok()
        .filter(|&value| value > 0)
        .unwrap_or_else(|| {
            tracing::warn!(value = %raw, env = BUDGET_ENV, "invalid dream budget; using tier default");
            tier.default_budget()
        })
}

// ─── the night ledger (locked decision 8: a cap per NIGHT) ────────────────

/// Tonight's invocation ledger as stored. `reserved` is what has been handed
/// out to passes, not what they proved they spent — a pass that dies without
/// releasing its remainder leaves the allowance claimed, which is the
/// conservative direction for a spend cap.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NightLedger {
    pub night: String,
    pub reserved: usize,
}

/// The local-night bucket a moment belongs to: the date of the most recent
/// nightly-floor boundary at or before it. Derived from
/// `dream_cadence::floor_boundary` rather than restated, so the ledger's night
/// and the floor pass's night can never drift apart.
pub fn night_key(now_local: chrono::NaiveDateTime, floor_hour: u32) -> String {
    crate::daemon::dream_cadence::floor_boundary(now_local, floor_hour)
        .date()
        .format("%Y-%m-%d")
        .to_string()
}

/// [`night_key`] for an offset-bearing local timestamp. Keeping the UTC
/// offset attached until this boundary makes daylight-saving transitions
/// explicit in tests while the bucket itself remains a local calendar date.
pub fn night_key_at<Tz: chrono::TimeZone>(
    now_local: chrono::DateTime<Tz>,
    floor_hour: u32,
) -> String {
    night_key(now_local.naive_local(), floor_hour)
}

/// The night bucket for the system clock and configured floor hour.
pub fn current_night_key() -> String {
    night_key_at(
        chrono::Utc::now().with_timezone(&chrono::Local),
        crate::daemon::dream_cadence::floor_hour(),
    )
}

/// The stored ledger, or `None` when none was ever written. A read or parse
/// failure is an `Err`, never a `None` — a ledger that cannot be read must not
/// be mistaken for a night with nothing spent yet.
pub fn read_night_ledger(storage: &Storage) -> Result<Option<NightLedger>> {
    let Some(raw) = storage.get_meta(META_NIGHT_LEDGER)? else {
        return Ok(None);
    };
    Ok(Some(serde_json::from_str::<NightLedger>(&raw)?))
}

/// How much of `night`'s allowance is already claimed. A ledger written for a
/// *different* night reads as 0 for this one — that is the bucket rolling, not
/// an inference from absence. A ledger that cannot be read is an `Err`.
pub fn night_claimed(storage: &Storage, night: &str) -> Result<usize> {
    Ok(read_night_ledger(storage)?
        .filter(|ledger| ledger.night == night)
        .map(|ledger| ledger.reserved)
        .unwrap_or(0))
}

/// Invocations still available tonight under `cap`.
pub fn night_remaining(storage: &Storage, night: &str, cap: usize) -> Result<usize> {
    Ok(cap.saturating_sub(night_claimed(storage, night)?))
}

/// Claim up to `want` invocations from `night`'s remaining allowance under
/// `cap`, and return how many were actually granted. This is the one place
/// the nightly cap is enforced, and it is durable: the claim survives the
/// pass, the daemon process and the machine.
///
/// The read-modify-write runs inside one `BEGIN IMMEDIATE` transaction (the
/// idiom `witness_verdicts::insert_verdict_if_changed` uses) so two processes
/// against the same database cannot both be granted the same last invocation.
/// Within a process the `Storage` mutex already serializes it.
pub fn claim_night(storage: &Storage, night: &str, cap: usize, want: usize) -> Result<usize> {
    storage.with_connection(|conn| {
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let claimed = match queries::get_meta(&tx, META_NIGHT_LEDGER)? {
            Some(raw) => serde_json::from_str::<NightLedger>(&raw)?,
            None => NightLedger {
                night: night.to_string(),
                reserved: 0,
            },
        };
        let already = if claimed.night == night {
            claimed.reserved
        } else {
            0
        };
        let granted = cap.saturating_sub(already).min(want);
        if granted == 0 && claimed.night == night {
            return Ok(0); // nothing to write; tonight is spent.
        }
        let next = NightLedger {
            night: night.to_string(),
            reserved: already.saturating_add(granted),
        };
        queries::set_meta(&tx, META_NIGHT_LEDGER, &serde_json::to_string(&next)?)?;
        tx.commit()?;
        Ok(granted)
    })
}

// ─── usage-accounting failure counter ─────────────────────────────────────

/// How many usage-accounting writes have failed. `None` when the counter was
/// never written — which is "never observed", not "observed zero".
pub fn accounting_failure_count(storage: &Storage) -> Option<i64> {
    storage
        .get_meta(META_ACCOUNTING_FAILURES)
        .ok()
        .flatten()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
}

/// Record one accounting failure. Best-effort by necessity (the storage that
/// just failed is the same storage this writes to), but never silent: the
/// caller logs at error level as well.
pub fn note_accounting_failure(storage: &Storage) {
    let next = accounting_failure_count(storage)
        .unwrap_or(0)
        .saturating_add(1);
    let _ = storage.set_meta(META_ACCOUNTING_FAILURES, &next.to_string());
}

/// Invocations that started and never had their spend measured — reservations
/// still in `reserved` state. A non-zero count is a known unknown.
pub fn unaccounted_invocations(storage: &Storage) -> Option<i64> {
    storage
        .with_connection(usage_reservation::unaccounted_count)
        .ok()
}

// ─── reservation hand-off (choke point → usage writer) ────────────────────

thread_local! {
    /// The attempt key [`BudgetedActor::invoke`] just reserved, waiting for
    /// the caller that collects the attempt to take it.
    ///
    /// A single slot rather than a queue, because the handoff is immediate:
    /// `dream::threads::invoke_chain` takes the key on the statement right
    /// after `actor.invoke` returns, before any other invocation can happen
    /// (one pass runs single-threaded inside one `spawn_blocking` closure).
    /// If a key is ever overwritten before being taken, the older reservation
    /// is simply never settled — it stays `reserved` and is counted as an
    /// unaccounted call, which is the honest outcome rather than a mispaired
    /// usage row.
    static PENDING_RESERVATION: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(crate) fn push_pending_reservation(key: String) {
    PENDING_RESERVATION.with(|slot| {
        if let Some(stale) = slot.borrow_mut().replace(key) {
            tracing::warn!(
                attempt_key = %stale,
                "dream usage reservation was never settled; it stays unaccounted"
            );
        }
    });
}

/// Take the reservation key belonging to the invocation that just returned.
pub(crate) fn take_pending_reservation() -> Option<String> {
    PENDING_RESERVATION.with(|slot| slot.borrow_mut().take())
}

// ─── per-night token estimate (locked decision 15) ────────────────────────

/// Prompt ceiling in `dream::threads` is 8 KiB; at the ~4 chars/token rule of
/// thumb that is ~2,048 input tokens for a full-size prompt.
pub const EST_INPUT_TOKENS_PER_CALL: u64 = 2_048;
/// A reply is at most 4 threads of one sentence each plus quotes — ~400
/// output tokens at the cap.
pub const EST_OUTPUT_TOKENS_PER_CALL: u64 = 400;
/// Hours of a night an idle-triggered pass could plausibly land in. Used
/// only to bound how many passes a night can hold.
pub const EST_NIGHT_HOURS: u64 = 8;

/// A per-night spend estimate, with the numbers it was derived from carried
/// alongside so the reader can check it. Every field is a bound, not a
/// measurement — [`NightEstimate::label`] says so in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NightEstimate {
    /// Candidate episodes measured in the corpus right now.
    pub candidates: usize,
    /// Passes a night can hold at the configured cadence (at least the one
    /// guaranteed nightly floor pass).
    pub passes: usize,
    /// Upper bound on model invocations across those passes.
    pub invocations: usize,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

impl NightEstimate {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    /// One line, explicitly labelled an estimate and naming its basis.
    pub fn label(&self, tier: EffortTier) -> String {
        format!(
            "~{} tokens/night (estimate: up to {} model calls at effort '{}',              from {} candidate episodes in your corpus; a call is capped at              ~{} in / ~{} out)",
            self.total_tokens(),
            self.invocations,
            tier.as_str(),
            self.candidates,
            EST_INPUT_TOKENS_PER_CALL,
            EST_OUTPUT_TOKENS_PER_CALL,
        )
    }
}

/// Estimate one night's dreaming spend from the **measured** candidate count,
/// the tier, the nightly budget and the cadence interval.
///
/// `cap` is the NIGHTLY cap, so it bounds the whole night and not each pass:
/// several passes in one night share it (see the night ledger above), and the
/// estimate must say the same thing the enforcement does. Modelling
/// `passes × cap` would promise a ceiling the implementation refuses to spend.
///
/// Deliberately an upper bound within that cap: it assumes every allowed
/// invocation happens and every prompt is full-size. Convergence (an unchanged
/// corpus costs nothing on a re-run) means real spend is usually far lower —
/// which is why this is presented as a ceiling, never as a forecast.
pub fn estimate_night(
    candidates: usize,
    tier: EffortTier,
    cap: usize,
    interval_secs: u64,
) -> NightEstimate {
    let per_pass = candidates.min(tier.episodes_per_pass());
    let passes = (EST_NIGHT_HOURS * 3_600)
        .checked_div(interval_secs)
        .unwrap_or(1)
        .max(1) as usize;
    let invocations = per_pass.saturating_mul(passes).min(cap);
    NightEstimate {
        candidates,
        passes,
        invocations,
        input_tokens: invocations as u64 * EST_INPUT_TOKENS_PER_CALL,
        output_tokens: invocations as u64 * EST_OUTPUT_TOKENS_PER_CALL,
    }
}

/// What a pass measured about its own spend, detached from the borrow the
/// live [`Budget`] holds — what the daemon persists after the pass has ended
/// and its budget has been dropped (and its remainder released).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BudgetSnapshot {
    pub cap: usize,
    pub used: usize,
    pub queued: usize,
}

/// The night ledger a [`Budget`] spends against, plus the accounting context
/// every invocation through it is recorded under.
struct PassAccounting<'a> {
    storage: &'a Storage,
    night: String,
    /// The NIGHTLY cap this pass debits against — not the pass's own cap.
    nightly_cap: usize,
    /// Per-pass unique prefix for reservation keys, so a retry after a
    /// restart claims a NEW row rather than silently reusing (and
    /// under-counting) the one a previous, unfinished pass left behind.
    nonce: String,
}

/// A hard invocation counter for one pass, spending against the durable night
/// ledger when it was built with [`Budget::for_night`]. Single-threaded by
/// construction — one pass runs inside one `spawn_blocking` closure — so a
/// `Cell` is enough and no lock can be contended on the spend path.
pub struct Budget<'a> {
    cap: usize,
    used: Cell<usize>,
    /// Candidates skipped because the budget was already gone — the measured
    /// remainder queued for the next pass.
    queued: Cell<usize>,
    /// Invocation counter feeding reservation keys (never reset).
    seq: Cell<usize>,
    /// Set when the night ledger refused a debit — the pass is finished
    /// spending even though its own local counter has room. Kept separate
    /// from `used` so the recorded usage stays a measurement.
    closed: Cell<bool>,
    accounting: Option<PassAccounting<'a>>,
}

impl std::fmt::Debug for Budget<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Budget")
            .field("cap", &self.cap)
            .field("used", &self.used.get())
            .field("queued", &self.queued.get())
            .field(
                "night",
                &self.accounting.as_ref().map(|acc| acc.night.as_str()),
            )
            .finish()
    }
}

impl Budget<'static> {
    /// A pass-local budget with no night ledger and no durable accounting —
    /// the shape tests and one-shot manual runs use.
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            used: Cell::new(0),
            queued: Cell::new(0),
            seq: Cell::new(0),
            closed: Cell::new(false),
            accounting: None,
        }
    }

    /// A budget sized from the environment for `tier`, with no night ledger.
    /// Prefer [`Budget::for_night`] anywhere the nightly cap must hold.
    pub fn for_tier(tier: EffortTier) -> Self {
        Self::new(budget_cap(tier))
    }
}

impl<'a> Budget<'a> {
    /// A budget that spends against **tonight's remaining allowance**, one
    /// durable debit per invocation. Two passes in one night therefore share
    /// one cap, and a daemon restart reads the same persisted balance instead
    /// of being handed a fresh one. Nothing is claimed up front, so a pass
    /// that dies mid-flight forfeits only what it actually spent.
    ///
    /// A ledger that cannot be read starts the pass at **zero** — an
    /// unenforceable cap must not become an unlimited one. The pass then does
    /// no model work at all and every candidate is counted as queued.
    pub fn for_night(storage: &'a Storage, tier: EffortTier, night: &str) -> Self {
        Self::for_night_with_cap(storage, night, budget_cap(tier))
    }

    /// [`Budget::for_night`] with the nightly cap passed explicitly rather
    /// than resolved from the environment — the shape the ledger tests drive,
    /// and the seam that keeps them off process-global state.
    pub fn for_night_with_cap(storage: &'a Storage, night: &str, cap: usize) -> Self {
        let remaining = match night_remaining(storage, night, cap) {
            Ok(remaining) => remaining,
            Err(error) => {
                tracing::error!(
                    %error,
                    "dream night ledger unreadable; refusing to spend this pass"
                );
                note_accounting_failure(storage);
                0
            }
        };
        Self {
            cap: remaining,
            used: Cell::new(0),
            queued: Cell::new(0),
            seq: Cell::new(0),
            closed: Cell::new(false),
            accounting: Some(PassAccounting {
                storage,
                night: night.to_string(),
                nightly_cap: cap,
                nonce: uuid::Uuid::new_v4().to_string(),
            }),
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn used(&self) -> usize {
        self.used.get()
    }

    pub fn remaining(&self) -> usize {
        if self.closed.get() {
            return 0;
        }
        self.cap.saturating_sub(self.used.get())
    }

    pub fn exhausted(&self) -> bool {
        self.remaining() == 0
    }

    /// Claim one invocation. `false` means the cap is reached — the caller
    /// must NOT invoke anything.
    ///
    /// For a night-scoped budget the claim is **durable**: one row-level debit
    /// against the night ledger, committed before this returns `true`. That is
    /// what makes the cap hold across passes, retries and daemon restarts
    /// rather than only within one pass. A ledger that refuses or fails closes
    /// the budget out instead of spending on an unenforceable cap.
    pub fn try_spend(&self) -> bool {
        if self.remaining() == 0 {
            return false;
        }
        if let Some(acc) = &self.accounting {
            match claim_night(acc.storage, &acc.night, acc.nightly_cap, 1) {
                Ok(1) => {}
                Ok(_) => {
                    tracing::info!(
                        night = %acc.night,
                        cap = acc.nightly_cap,
                        "tonight's dream invocation allowance is spent; queueing the remainder"
                    );
                    self.closed.set(true);
                    return false;
                }
                Err(error) => {
                    tracing::error!(
                        %error,
                        "dream night ledger debit failed; refusing to spend on an unenforceable cap"
                    );
                    note_accounting_failure(acc.storage);
                    self.closed.set(true);
                    return false;
                }
            }
        }
        self.used.set(self.used.get() + 1);
        true
    }

    /// Record that one candidate was skipped for want of budget.
    pub fn note_queued(&self) {
        self.queued.set(self.queued.get() + 1);
    }

    pub fn queued(&self) -> usize {
        self.queued.get()
    }

    /// The measured cap/used/queued triple, copyable out of the pass.
    pub fn snapshot(&self) -> BudgetSnapshot {
        BudgetSnapshot {
            cap: self.cap,
            used: self.used.get(),
            queued: self.queued.get(),
        }
    }

    /// The night bucket this budget is spending against, if any.
    pub fn night(&self) -> Option<&str> {
        self.accounting.as_ref().map(|acc| acc.night.as_str())
    }

    /// Reserve one durable attempt row before an invocation. `Err` means the
    /// call must not happen: spending without a reservation is precisely the
    /// fail-open the reservation exists to prevent.
    fn reserve_attempt(&self, acc: &PassAccounting<'a>, model: Option<&str>) -> Result<String> {
        let seq = self.seq.get().saturating_add(1);
        self.seq.set(seq);
        let key = format!("dream:{}:{seq}", acc.nonce);
        acc.storage.with_connection(|conn| {
            usage_reservation::reserve(conn, &key, "dream_actor", None, model)
        })?;
        Ok(key)
    }
}

impl Drop for Budget<'_> {
    /// Nothing to return to the ledger — allowance is debited per invocation,
    /// so a pass never holds any. What a pass CAN leave behind is a
    /// reservation whose usage row never landed; say so rather than clearing
    /// it, since it stays `reserved` and counts as an unaccounted call.
    fn drop(&mut self) {
        if self.accounting.is_some() {
            if let Some(stale) = take_pending_reservation() {
                tracing::warn!(
                    attempt_key = %stale,
                    "dream pass ended with an unsettled usage reservation; it stays unaccounted"
                );
            }
        }
    }
}

/// Wraps any [`NightActor`] so that **every** invocation — first attempt,
/// model-chain fallback, verifier retry — is charged to one [`Budget`] and
/// carries a durable usage reservation. Once the cap is reached the wrapper
/// returns [`ActorAttempt::Failed`] WITHOUT invoking the inner actor, which
/// the producers treat as "no usable reply", so nothing is cached and the
/// candidate is retried on the next pass.
///
/// Order of operations, which is the whole point of the type:
/// 1. refuse outright if the cap is reached — nothing is written, nothing is
///    spent;
/// 2. write the reservation; if that fails, refuse WITHOUT invoking and
///    WITHOUT charging the budget (an unrecordable call must not happen);
/// 3. charge the budget, invoke, and hand the reservation key to the caller
///    that will settle it against the measured `narrative_usage` row.
pub(crate) struct BudgetedActor<'a> {
    inner: &'a dyn NightActor,
    budget: &'a Budget<'a>,
}

impl<'a> BudgetedActor<'a> {
    pub(crate) fn new(inner: &'a dyn NightActor, budget: &'a Budget<'a>) -> Self {
        Self { inner, budget }
    }
}

impl NightActor for BudgetedActor<'_> {
    fn invoke(&self, model: Option<&str>, prompt: &str) -> ActorAttempt {
        if self.budget.exhausted() {
            return ActorAttempt::Failed(format!(
                "dream budget exhausted ({} of {} invocations used)",
                self.budget.used(),
                self.budget.cap()
            ));
        }
        let reservation = match &self.budget.accounting {
            Some(acc) => match self.budget.reserve_attempt(acc, model) {
                Ok(key) => Some(key),
                Err(error) => {
                    tracing::error!(
                        %error,
                        "dream usage reservation failed; refusing to invoke the actor"
                    );
                    note_accounting_failure(acc.storage);
                    return ActorAttempt::Failed(
                        "usage reservation failed; invocation refused".to_string(),
                    );
                }
            },
            None => None,
        };
        if !self.budget.try_spend() {
            // Unreachable while the pass is single-threaded (the cap was
            // checked above), but if it ever is reached the reservation
            // describes a call that provably did not happen — say so rather
            // than leaving it as an unknown.
            if let (Some(key), Some(acc)) = (reservation.as_deref(), &self.budget.accounting) {
                let _ = acc.storage.with_connection(|conn| {
                    usage_reservation::abandon(conn, key, "budget exhausted before invoking")
                });
            }
            return ActorAttempt::Failed(format!(
                "dream budget exhausted ({} of {} invocations used)",
                self.budget.used(),
                self.budget.cap()
            ));
        }
        if let Some(key) = reservation {
            push_pending_reservation(key);
        }
        self.inner.invoke(model, prompt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn naive(text: &str) -> chrono::NaiveDateTime {
        chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S").unwrap()
    }

    #[test]
    fn the_night_bucket_rolls_at_the_local_floor_boundary() {
        // Before the floor hour still belongs to the previous night's bucket;
        // at and after it, to the new one.
        assert_eq!(night_key(naive("2026-08-11 02:59:59"), 3), "2026-08-10");
        assert_eq!(night_key(naive("2026-08-11 03:00:00"), 3), "2026-08-11");
        assert_eq!(night_key(naive("2026-08-11 23:30:00"), 3), "2026-08-11");
        assert_eq!(night_key(naive("2026-08-12 01:00:00"), 3), "2026-08-11");
        assert_eq!(
            night_key(naive("2026-08-11 09:00:00"), 3),
            crate::daemon::dream_cadence::floor_boundary(naive("2026-08-11 09:00:00"), 3)
                .date()
                .format("%Y-%m-%d")
                .to_string(),
            "the ledger's night and the floor pass's night must be the same boundary"
        );

        let storage = Storage::open_memory().unwrap();
        {
            let budget = Budget::for_night_with_cap(&storage, "2026-08-10", 3);
            assert_eq!(budget.cap(), 3);
            for _ in 0..3 {
                assert!(budget.try_spend());
            }
            assert!(!budget.try_spend());
        }
        let next_night = Budget::for_night_with_cap(&storage, "2026-08-11", 3);
        assert_eq!(
            next_night.cap(),
            3,
            "the allowance is restored when the bucket rolls, not before"
        );
        assert!(next_night.try_spend());
        assert_eq!(
            night_claimed(&storage, "2026-08-10").unwrap(),
            0,
            "last night's ledger is not counted against tonight"
        );
        assert_eq!(night_claimed(&storage, "2026-08-11").unwrap(), 1);
    }
}
