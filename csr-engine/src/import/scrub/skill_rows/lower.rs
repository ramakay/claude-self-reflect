//! Old skill-body rows: lowering the proven ones, in place.
//!
//! The parent module proves which stored events hold the text of a loaded
//! skill. This module takes each such event from the tier of the person's own
//! words down to the tier of outside text, and the cached floor of its chunks
//! with it. Nothing else moves: not the event's id, channel, key or receipt,
//! not a span, not a chunk's text or vector. Nothing is deleted, and nothing
//! built on such an event is touched: an event with anything built on it is
//! left as it is.
//!
//! The default is a dry run, which writes nothing. [`Mode::Apply`] is the only
//! way to write, and it takes the maintenance lock the caller holds.
//!
//! An event is lowered only when all of this holds. Anything else is counted
//! under one reason ([`Skip`] or [`Hold`]) and left as it is:
//!
//! 1. its source row proves it, by the parent module's rules, and the row
//!    names no other session;
//! 2. it is still a `user_message` event with a `jsonl` receipt, at the
//!    person's tier, with no parent event;
//! 3. every stored span of it, in any conversation, is in a chunk of its own
//!    conversation, and each of those chunks holds that one span and no other
//!    text, with a floor no higher than the event's tier;
//! 4. nothing is built on it or on its chunks: no child event, no resolution
//!    ledger row, no artifact derivation, no artifact input;
//! 5. its conversation is not a subagent session, and no subagent session
//!    would take a lower floor from its conversation because of it;
//! 6. no record of an earlier lowering of it is still kept.
//!
//! A run first plans with reads only. Then one write transaction judges each
//! planned event again from its stored row on, source row and all, and lowers
//! the ones that still pass. An event is lowered whole or not at all. The
//! transaction is held for [`LowerBounds::lock`] and one step more at the
//! most: the clock is looked at before each event and before each window of a
//! table read, and when the time is up the run stops and keeps what it
//! lowered before that.
//!
//! A run keeps no cursor, so its cover of a large store is not whole. The next
//! run finds the lowered events at the lower tier and goes on with the rest,
//! but an event that stays held or skipped is listed again by every run. A
//! store with more of those than [`SkillRowBounds::max_events`], or with link
//! tables that take longer to read than the lock time, needs a larger bound
//! to reach the rest. A report says when a bound ran out.
//!
//! Lowering is one-way everywhere else in the store. So the tier each lowered
//! row held before is kept in `skill_row_repairs`, in the same transaction,
//! with a digest of the state the lowering left. `restore` puts an event and
//! its chunk floors back only when it finds all of that state again and
//! nothing built on it since. If not, the event, its chunks and its record
//! stay as they are. That needs no transcript. Only the command's `--restore`
//! calls it: a tier never goes up on its own.
//!
//! Every read and write here goes through the connection the caller passes.
//! [`super::cli`] opens it, after its checks. Reports hold counts only: no
//! path, id or row text.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use rusqlite::OptionalExtension;

use super::*;
use crate::import::derive_conversation_attribution_canonical;
use crate::maintenance::MaintenanceLock;
use crate::storage::sidechain_provenance::begin_immediate;

/// The tier a proven skill body is taken from.
const FROM: TrustTier = TrustTier::UserHistory;

/// The tier it is taken to.
const TO: TrustTier = TrustTier::External;

/// What each lowered row held before, and what a restore must find again.
/// This module is its only writer and its only reader, so the table is made
/// here, in the transaction of the first write, and not in
/// `storage::migrations`. The row with an empty chunk id is the event's own:
/// the tier it had, and a digest of the state the lowering left. Each chunk
/// floor that moved has a row with the floor it had. The numbers are the tiers
/// this module moves between, so the table can keep no other move.
const RECORD_TABLE: &str = "CREATE TABLE IF NOT EXISTS skill_row_repairs (
    event_id     TEXT NOT NULL,
    chunk_id     TEXT NOT NULL,
    prior_tier   INTEGER NOT NULL CHECK (prior_tier IN (2, 3)),
    applied_tier INTEGER NOT NULL CHECK (applied_tier = 1),
    state        TEXT NOT NULL,
    applied_at   TEXT NOT NULL,
    PRIMARY KEY (event_id, chunk_id)
)";

/// Whether a run may write. The default may not.
#[derive(Debug, Clone, Copy, Default)]
pub enum Mode<'a> {
    /// Reads only.
    #[default]
    DryRun,
    /// Lowers what the plan found. The caller holds the maintenance lock of
    /// the database's folder, and has checked that no other process has the
    /// database open, as [`super::cli`] does.
    Apply(&'a MaintenanceLock),
}

/// What one run may do before it stops and says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LowerBounds {
    /// The bounds of the proof: events, row bytes, spans, and the time to plan.
    pub scan: SkillRowBounds,
    /// Events one run lowers, or one restore puts back.
    pub max_lowered: usize,
    /// How long a write transaction is held: its read of the links, its
    /// judging and its writes. The clock is looked at before each event and
    /// before each window of a table read, so one such step can run past it.
    pub lock: Duration,
    /// Rows of a link table that one statement reads before the clock is
    /// looked at again.
    pub window: usize,
}

impl Default for LowerBounds {
    fn default() -> Self {
        Self {
            scan: SkillRowBounds::default(),
            max_lowered: 1_000,
            lock: Duration::from_secs(5),
            window: 50_000,
        }
    }
}

/// Why a proven event was left as it is. Each has its own counter in the
/// report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Hold {
    EventChanged,
    OtherTier,
    HasParent,
    IsParent,
    InLedger,
    InDerivation,
    ArtifactInput,
    SpanElsewhere,
    MixedChunk,
    UnmatchedChunk,
    OtherFloor,
    InSubagent,
    SidechainFloor,
    Recorded,
    OtherSession,
}

impl Hold {
    pub fn label(self) -> &'static str {
        match self {
            Self::EventChanged => "event is no longer a user_message row with a jsonl receipt",
            Self::OtherTier => "event is not at the tier of the person's own words",
            Self::HasParent => "event has a parent event",
            Self::IsParent => "event is the parent of another event",
            Self::InLedger => "a resolution ledger row names the event or a chunk of it",
            Self::InDerivation => "an artifact derivation names the event or a chunk of it",
            Self::ArtifactInput => "an artifact took a chunk of the event as input",
            Self::SpanElsewhere => "a span of the event is outside its conversation",
            Self::MixedChunk => "a chunk of the event holds another span too",
            Self::UnmatchedChunk => "a chunk of the event holds more than its span",
            Self::OtherFloor => "a chunk of the event has a floor above the event's tier",
            Self::InSubagent => "event is in a subagent session",
            Self::SidechainFloor => "a subagent session would take a lower floor from it",
            Self::Recorded => "a record of an earlier lowering of the event is kept",
            Self::OtherSession => "source row names another session",
        }
    }

    /// Whether the reason is something built on the event or on a chunk of it.
    fn built_on(self) -> bool {
        const BUILT_ON: [Hold; 6] = [
            Hold::HasParent,
            Hold::IsParent,
            Hold::InLedger,
            Hold::InDerivation,
            Hold::ArtifactInput,
            Hold::InSubagent,
        ];
        BUILT_ON.contains(&self)
    }
}

/// What a run found and, for an apply, did. Every number is a count.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LowerReport {
    /// The run was an apply: it could write.
    pub applied: bool,
    /// Events the plan judged.
    pub examined: usize,
    /// A bound ran out with events still not judged or not lowered.
    pub stopped_early: bool,
    /// Events the plan found fit to lower.
    pub eligible: usize,
    /// The chunks that hold those events.
    pub eligible_chunks: usize,
    /// Events already at the tier of outside text, or under it. Not judged.
    pub already_low: usize,
    /// Events the write lowered.
    pub lowered_events: usize,
    /// Chunk floors that moved with them.
    pub lowered_chunks: usize,
    /// Planned events that no longer passed inside the write transaction.
    pub stale: usize,
    /// Events the source proof left out.
    pub skips: BTreeMap<Skip, usize>,
    /// Proven events left as they are.
    pub holds: BTreeMap<Hold, usize>,
}

impl LowerReport {
    /// How many events the source proof left out for this reason.
    pub fn skipped(&self, reason: Skip) -> usize {
        self.skips.get(&reason).copied().unwrap_or(0)
    }

    /// How many proven events were left as they are for this reason.
    pub fn held(&self, reason: Hold) -> usize {
        self.holds.get(&reason).copied().unwrap_or(0)
    }

    /// The report as text. Counts only: no path, id or row text.
    pub fn format_text(&self) -> String {
        let title = if self.applied {
            "skill rows lowering (applied)\n"
        } else {
            "skill rows lowering (dry run; nothing was written)\n"
        };
        let mut out = String::from(title);
        let counts = [
            ("events examined", self.examined),
            ("events fit to lower", self.eligible),
            ("chunks of those events", self.eligible_chunks),
            ("events already lowered", self.already_low),
            ("events lowered", self.lowered_events),
            ("chunk floors lowered", self.lowered_chunks),
            ("events changed since the plan", self.stale),
        ];
        for (name, count) in counts {
            push_count(&mut out, name, count);
        }
        for (reason, count) in &self.skips {
            let name = format!("skipped, {}", reason.label());
            push_count(&mut out, &name, *count);
        }
        for (reason, count) in &self.holds {
            let name = format!("held, {}", reason.label());
            push_count(&mut out, &name, *count);
        }
        let stopped = if self.stopped_early { "yes" } else { "no" };
        out.push_str(&format!("stopped early: {stopped}\n"));
        if self.stopped_early {
            out.push_str("a bound ran out: not every event was reached\n");
            out.push_str("held and skipped events are listed again by every run\n");
        }
        out
    }
}

/// Plans inside `bounds` and, for [`Mode::Apply`], lowers what the plan found.
/// Reads the database through `conn` and the transcripts under
/// `projects_root`. The command is its one caller outside the tests.
pub(super) fn run(
    conn: &Connection,
    projects_root: &Path,
    bounds: &LowerBounds,
    mode: Mode<'_>,
) -> Result<LowerReport> {
    let Ok(root) = projects_root.canonicalize() else {
        anyhow::bail!("the projects root cannot be resolved");
    };
    let (mut report, planned) = plan(conn, &root, bounds)?;
    if let Mode::Apply(_) = mode {
        apply_planned(conn, &root, bounds, &planned, &mut report)?;
    }
    Ok(report)
}

/// The dry run: judges every listed event with reads only. Gives the report
/// and the events a write may lower. `root` is the real path of the projects
/// root.
pub(super) fn plan(
    conn: &Connection,
    root: &Path,
    bounds: &LowerBounds,
) -> Result<(LowerReport, Vec<String>)> {
    let clock = Clock::start(bounds.scan.budget);
    let mut report = LowerReport::default();
    let scan = &bounds.scan;
    let events = listed(conn, scan, &clock, &mut report)?;
    let within = Within::new(&clock, bounds);
    let Some(links) = Links::read(conn, &events, &within)? else {
        report.stopped_early = true;
        return Ok((report, Vec::new()));
    };
    let mut planned = Vec::new();
    for event in &events {
        if clock.late() {
            report.stopped_early = true;
            break;
        }
        if links.unread(event) {
            report.stopped_early = true;
            continue;
        }
        let verdict = judge(conn, root, event, scan, &links)?;
        report.examined += 1;
        match verdict {
            Verdict::Eligible(found) => {
                report.eligible += 1;
                report.eligible_chunks += found.spans.len();
                planned.push(found.event.event_id.clone());
            }
            Verdict::AlreadyLow => report.already_low += 1,
            Verdict::Held(reason) => *report.holds.entry(reason).or_default() += 1,
            Verdict::Skipped(reason) => *report.skips.entry(reason).or_default() += 1,
        }
    }
    Ok((report, planned))
}

/// The write: one transaction that judges each planned event again and lowers
/// the ones that still pass. An error leaves every row as it was. When the
/// time is up it stops: the events lowered before that are kept, each whole,
/// and the rest are left for the next run.
pub(super) fn apply_planned(
    conn: &Connection,
    root: &Path,
    bounds: &LowerBounds,
    planned: &[String],
    report: &mut LowerReport,
) -> Result<()> {
    report.applied = true;
    if planned.is_empty() {
        return Ok(());
    }
    let tx = begin_immediate(conn)?;
    let clock = Clock::start(bounds.lock);
    let within = Within::new(&clock, bounds);
    let Some(links) = Links::read(&tx, planned, &within)? else {
        report.stopped_early = true;
        return Ok(());
    };
    let stamp = chrono::Utc::now().to_rfc3339();
    for event in planned {
        if report.lowered_events >= bounds.max_lowered || clock.late() {
            report.stopped_early = true;
            break;
        }
        if links.unread(event) {
            report.stopped_early = true;
            continue;
        }
        let Verdict::Eligible(found) = judge(&tx, root, event, &bounds.scan, &links)? else {
            report.stale += 1;
            continue;
        };
        // The judging read a file, which no clock stops. No write starts
        // after the time is up.
        if clock.late() {
            report.stopped_early = true;
            break;
        }
        if report.lowered_events == 0 {
            tx.execute_batch(RECORD_TABLE)?;
        }
        report.lowered_chunks += lower_one(&tx, &found, &stamp)?;
        report.lowered_events += 1;
    }
    tx.commit()?;
    Ok(())
}

/// A wall clock: the plan's, or a write transaction's.
struct Clock(Option<Instant>);

impl Clock {
    fn start(budget: Duration) -> Self {
        Self(Instant::now().checked_add(budget))
    }

    fn late(&self) -> bool {
        self.0.is_some_and(|end| Instant::now() >= end)
    }
}

/// How far one read of the link tables may go.
struct Within<'a> {
    clock: &'a Clock,
    /// Rows that one statement reads.
    window: i64,
    /// Spans whose chunks are kept for the lookups that need them.
    max_spans: usize,
}

impl<'a> Within<'a> {
    fn new(clock: &'a Clock, bounds: &LowerBounds) -> Self {
        Self {
            clock,
            window: i64::try_from(bounds.window.max(1)).unwrap_or(i64::MAX),
            max_spans: bounds.scan.max_spans,
        }
    }
}

/// The events the parent module lists that are still above the lower tier,
/// each once, in id order. An event already at the lower tier is counted and
/// left out, so a bound is spent only on events that are still to do.
fn listed(
    conn: &Connection,
    bounds: &SkillRowBounds,
    clock: &Clock,
    report: &mut LowerReport,
) -> Result<Vec<String>> {
    let mut seen = HashSet::new();
    let mut events = BTreeSet::new();
    let mut from = Some(i64::MIN);
    'windows: while let Some(start) = from {
        if clock.late() {
            report.stopped_early = true;
            break;
        }
        let Some(first) = next_chunk(conn, start)? else {
            break;
        };
        let through = first.saturating_add(CHUNK_WINDOW - 1);
        for candidate in candidates(conn, first, through)? {
            let event = candidate.event_id;
            if !seen.insert(event.clone()) {
                continue;
            }
            if already_low(conn, &event)? {
                report.already_low += 1;
                continue;
            }
            if events.len() >= bounds.max_events {
                report.stopped_early = true;
                break 'windows;
            }
            events.insert(event);
        }
        from = through.checked_add(1);
    }
    Ok(events.into_iter().collect())
}

/// Whether the event is at the tier this module lowers to, or under it.
fn already_low(conn: &Connection, event: &str) -> Result<bool> {
    let sql = "SELECT trust_tier <= ?2 FROM provenance_events WHERE event_id = ?1";
    let mut statement = conn.prepare_cached(sql)?;
    let low: Option<bool> = statement
        .query_row(params![event, TO.as_i64()], |row| row.get(0))
        .optional()?;
    Ok(low.unwrap_or(false))
}

/// One stored event and every span of it, sound: it passed the guards that
/// lowering and restoring share.
struct Found {
    event: EventRow,
    spans: Vec<StoredSpan>,
}

enum Verdict {
    Eligible(Box<Found>),
    AlreadyLow,
    Held(Hold),
    Skipped(Skip),
}

impl From<Hold> for Verdict {
    fn from(reason: Hold) -> Self {
        Self::Held(reason)
    }
}

impl From<Skip> for Verdict {
    fn from(reason: Skip) -> Self {
        Self::Skipped(reason)
    }
}

/// `Err` holds the verdict that ends the judging of an event.
type Passed<T> = std::result::Result<T, Verdict>;

/// Judges one event for lowering, from its stored row on. Reads only.
fn judge(
    conn: &Connection,
    root: &Path,
    event: &str,
    bounds: &SkillRowBounds,
    links: &Links,
) -> Result<Verdict> {
    let found = match sound(conn, event, FROM, links)? {
        Ok(found) => found,
        Err(verdict) => return Ok(verdict),
    };
    if links.recorded.contains(event) {
        return Ok(Hold::Recorded.into());
    }
    if let Some(reason) = floor_hold(conn, &found.event)? {
        return Ok(reason.into());
    }
    if let Err(verdict) = source_proof(root, &found, bounds.max_row_bytes) {
        return Ok(verdict);
    }
    Ok(Verdict::Eligible(Box::new(found)))
}

/// The guards that lowering and restoring share. The event is still a row
/// this module moves, at the tier `at`. Nothing is built on it or on its
/// chunks. Every span of it is in a chunk of its own conversation that holds
/// nothing else. That conversation is not a subagent session.
fn sound(conn: &Connection, event: &str, at: TrustTier, links: &Links) -> Result<Passed<Found>> {
    let event = match stored_event(conn, event, at)? {
        Ok(event) => event,
        Err(verdict) => return Ok(Err(verdict)),
    };
    if let Some(reason) = event_hold(conn, &event.event_id, links)? {
        return Ok(Err(reason.into()));
    }
    let spans = match stored_spans(conn, &event, links)? {
        Ok(spans) => spans,
        Err(verdict) => return Ok(Err(verdict)),
    };
    if let Some(reason) = chunk_hold(conn, &spans, links)? {
        return Ok(Err(reason.into()));
    }
    if in_subagent(conn, &event.conversation_id)? {
        return Ok(Err(Hold::InSubagent.into()));
    }
    Ok(Ok(Found { event, spans }))
}

/// An event's stored row, as the judging reads it.
struct EventRow {
    event_id: String,
    conversation_id: String,
    message_key: String,
    seq: i64,
    channel: String,
    receipt_kind: String,
    receipt_ref: Option<String>,
    tier: TrustTier,
    has_parent: bool,
}

fn read_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    Ok(EventRow {
        event_id: row.get(0)?,
        conversation_id: row.get(1)?,
        message_key: row.get(2)?,
        seq: row.get(3)?,
        channel: row.get(4)?,
        receipt_kind: row.get(5)?,
        receipt_ref: row.get(6)?,
        tier: TrustTier::from_db(row.get(7)?),
        has_parent: row.get(8)?,
    })
}

/// The event's row as it is stored now, when it is still a row this module
/// moves and its tier is `at`.
fn stored_event(conn: &Connection, event: &str, at: TrustTier) -> Result<Passed<EventRow>> {
    let mut statement = conn.prepare_cached(
        "SELECT event_id, conversation_id, message_key, seq, channel, receipt_kind, receipt_ref,
                trust_tier, parent_event_id IS NOT NULL
           FROM provenance_events
          WHERE event_id = ?1",
    )?;
    let Some(row) = statement.query_row([event], read_event).optional()? else {
        return Ok(Err(Hold::EventChanged.into()));
    };
    if row.channel != "user_message" || row.receipt_kind != "jsonl" {
        return Ok(Err(Hold::EventChanged.into()));
    }
    if row.tier != at {
        if at == FROM && row.tier <= TO {
            return Ok(Err(Verdict::AlreadyLow));
        }
        return Ok(Err(Hold::OtherTier.into()));
    }
    if row.has_parent {
        return Ok(Err(Hold::HasParent.into()));
    }
    Ok(Ok(row))
}

/// What is built on the event itself, if anything. The ledger has no index on
/// the event, so its answer comes from the one read in `links`.
fn event_hold(conn: &Connection, event: &str, links: &Links) -> Result<Option<Hold>> {
    let mut statement = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM provenance_events WHERE parent_event_id = ?1),
                EXISTS(SELECT 1 FROM artifact_derivations WHERE support_event_id = ?1)",
    )?;
    let (parent, derived) = statement.query_row([event], read_flags)?;
    if parent {
        return Ok(Some(Hold::IsParent));
    }
    if links.ledgered.contains(event) {
        return Ok(Some(Hold::InLedger));
    }
    Ok(derived.then_some(Hold::InDerivation))
}

/// Every stored span of the event with its chunk, only when all of them are in
/// chunks of the event's own conversation. The span table does not tie a span
/// to the conversation of its event, so the count from any conversation must
/// be the count found here.
fn stored_spans(
    conn: &Connection,
    event: &EventRow,
    links: &Links,
) -> Result<Passed<Vec<StoredSpan>>> {
    let Some(anywhere) = links.spans.get(&event.event_id).copied() else {
        return Ok(Err(Skip::NoSpans.into()));
    };
    let mut statement = conn.prepare_cached(
        "SELECT s.chunk_id, s.start_char, s.end_char, s.content_hash, c.content,
                c.project_name, c.min_trust,
                (SELECT COUNT(*) FROM chunk_spans o WHERE o.chunk_id = s.chunk_id),
                (SELECT p.author FROM chunk_provenance p WHERE p.chunk_id = s.chunk_id)
           FROM chunks c
          CROSS JOIN chunk_spans s ON s.chunk_id = c.id
          WHERE c.conversation_id = ?1 AND s.event_id = ?2
          ORDER BY s.chunk_id, s.start_char, s.end_char
          LIMIT ?3",
    )?;
    let limit = i64::try_from(anywhere.saturating_add(1)).unwrap_or(i64::MAX);
    let (conversation, id) = (&event.conversation_id, &event.event_id);
    let spans = statement
        .query_map(params![conversation, id, limit], read_span)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if spans.len() != anywhere {
        return Ok(Err(Hold::SpanElsewhere.into()));
    }
    Ok(Ok(spans))
}

/// What stops the chunks of the event from being moved, if anything: other
/// text in one of them, a floor the event's tier cannot have given it, or
/// something built on one of them.
fn chunk_hold(conn: &Connection, spans: &[StoredSpan], links: &Links) -> Result<Option<Hold>> {
    let mut statement = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM resolution_ledger WHERE chunk_id = ?1),
                EXISTS(SELECT 1 FROM provenance_events
                        WHERE receipt_kind = 'artifact_input'
                          AND json_extract(receipt_ref, '$.kind') = 'chunk'
                          AND json_extract(receipt_ref, '$.id') = ?1)",
    )?;
    for span in spans {
        if span.chunk_spans != 1 {
            return Ok(Some(Hold::MixedChunk));
        }
        if content_hash(&span.chunk_text) != span.content_hash {
            return Ok(Some(Hold::UnmatchedChunk));
        }
        if span.chunk_floor > FROM {
            return Ok(Some(Hold::OtherFloor));
        }
        if links.derived.contains(&span.chunk_id) {
            return Ok(Some(Hold::InDerivation));
        }
        let (ledger, input) = statement.query_row([&span.chunk_id], read_flags)?;
        if ledger {
            return Ok(Some(Hold::InLedger));
        }
        if input {
            return Ok(Some(Hold::ArtifactInput));
        }
    }
    Ok(None)
}

/// Whether the conversation is a subagent session of another one. Such a
/// session takes its tiers from its parent's conversation, so they are not
/// this module's to move.
fn in_subagent(conn: &Connection, conversation: &str) -> Result<bool> {
    let mut statement = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM chunks c
                         JOIN chunk_provenance p ON p.chunk_id = c.id
                        WHERE c.conversation_id = ?1 AND c.is_sidechain = 1
                          AND p.source_conv_id <> ?1)",
    )?;
    let child: bool = statement.query_row([conversation], |row| row.get(0))?;
    Ok(child)
}

/// A subagent session with no exact link to its parent takes the lowest tier
/// in the parent's whole conversation as its floor. Lowering this event must
/// not be what lowers that floor: the event is held when its conversation has
/// a subagent session and no other event at the lower tier or under it.
fn floor_hold(conn: &Connection, event: &EventRow) -> Result<Option<Hold>> {
    let (conversation, id) = (&event.conversation_id, &event.event_id);
    let mut linked = conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM chunk_provenance p
                         JOIN chunks c ON c.id = p.chunk_id
                        WHERE p.source_conv_id = ?1
                          AND c.is_sidechain = 1 AND c.conversation_id <> ?1)",
    )?;
    let subagents: bool = linked.query_row([conversation], |row| row.get(0))?;
    if !subagents {
        return Ok(None);
    }
    let mut others = conn.prepare_cached(
        "SELECT MIN(trust_tier) FROM provenance_events
          WHERE conversation_id = ?1 AND event_id <> ?2",
    )?;
    let lowest: Option<i64> = others.query_row(params![conversation, id], |row| row.get(0))?;
    let low = lowest.is_some_and(|tier| tier <= TO.as_i64());
    Ok((!low).then_some(Hold::SidechainFloor))
}

/// The parent module's proof of the event against its source row, and one
/// check more: the row names no other session.
fn source_proof(root: &Path, found: &Found, max_row_bytes: usize) -> Passed<()> {
    let event = &found.event;
    let candidate = Candidate {
        event_id: event.event_id.clone(),
        conversation_id: event.conversation_id.clone(),
        message_key: event.message_key.clone(),
        receipt_ref: event.receipt_ref.clone(),
    };
    let (file, offset) = trusted_source(root, &candidate)?;
    let row = read_row(&file, offset, max_row_bytes)?;
    match row.get("sessionId") {
        None | Some(Value::Null) => {}
        Some(Value::String(session)) if *session == event.conversation_id => {}
        Some(_) => return Err(Hold::OtherSession.into()),
    }
    let text = skill_body_text(&row, &candidate.message_key)?;
    let project = derive_conversation_attribution_canonical(root, &file).project_name;
    if found.spans.iter().any(|span| span.chunk_project != project) {
        return Err(Skip::ProjectMismatch.into());
    }
    if !spans_match(&text, &found.spans) {
        return Err(Skip::SpanMismatch.into());
    }
    Ok(())
}

/// How a link table is read. It has no index that leads with what is looked
/// up here, so it is read by row id, one window of rows to a statement, and
/// the clock is looked at before each window. `next` gives the first row at a
/// row id or above it. `rows` takes a window (its first and last row id) and
/// a JSON array of ids, and gives two columns of text.
struct Scan {
    next: &'static str,
    rows: &'static str,
}

/// The spans of the listed events: each event with the chunk of the span.
const SPANS: Scan = Scan {
    next: "SELECT MIN(rowid) FROM chunk_spans WHERE rowid >= ?1",
    rows: "SELECT s.event_id, s.chunk_id
             FROM chunk_spans s
            WHERE s.rowid >= ?1 AND s.rowid <= ?2
              AND s.event_id IN (SELECT value FROM json_each(?3))",
};

/// The listed chunks that an artifact derivation names as its support.
const DERIVED: Scan = Scan {
    next: "SELECT MIN(rowid) FROM artifact_derivations WHERE rowid >= ?1",
    rows: "SELECT d.support_chunk_id, ''
             FROM artifact_derivations d
            WHERE d.rowid >= ?1 AND d.rowid <= ?2
              AND d.support_chunk_id IN (SELECT value FROM json_each(?3))",
};

/// The listed events that a resolution ledger row names.
const LEDGERED: Scan = Scan {
    next: "SELECT MIN(rowid) FROM resolution_ledger WHERE rowid >= ?1",
    rows: "SELECT l.event_id, ''
             FROM resolution_ledger l
            WHERE l.rowid >= ?1 AND l.rowid <= ?2
              AND l.event_id IN (SELECT value FROM json_each(?3))",
};

impl Scan {
    /// Reads the table to its end, unless the time runs out first. Gives each
    /// row found to `each`, and says whether the end was reached. A row id
    /// can be any 64-bit number: the read starts at the lowest one, and goes
    /// on from one past the last row of a window until there is no such
    /// number.
    fn read(
        &self,
        conn: &Connection,
        within: &Within<'_>,
        listed: &str,
        mut each: impl FnMut(String, String),
    ) -> Result<bool> {
        let mut next = conn.prepare_cached(self.next)?;
        let mut rows = conn.prepare_cached(self.rows)?;
        let mut from = Some(i64::MIN);
        while let Some(start) = from {
            if within.clock.late() {
                return Ok(false);
            }
            let first: Option<i64> = next.query_row([start], |row| row.get(0))?;
            let Some(first) = first else {
                break;
            };
            let through = first.saturating_add(within.window - 1);
            let mut found = rows.query(params![first, through, listed])?;
            while let Some(row) = found.next()? {
                each(row.get(0)?, row.get(1)?);
            }
            from = through.checked_add(1);
        }
        Ok(true)
    }

    /// The first column of every row found. `None` when the time ran out.
    fn names(
        &self,
        conn: &Connection,
        within: &Within<'_>,
        listed: &str,
    ) -> Result<Option<HashSet<String>>> {
        let mut names = HashSet::new();
        if listed == "[]" {
            return Ok(Some(names));
        }
        let whole = self.read(conn, within, listed, |name, _| {
            names.insert(name);
        })?;
        Ok(whole.then_some(names))
    }
}

/// What the span table, the derivation table, the ledger and the record say
/// about the listed events. The first three are read once, whole, for a phase
/// of a run, and not once for each event.
#[derive(Default)]
struct Links {
    /// How many stored spans each event has, in chunks of any conversation.
    spans: HashMap<String, usize>,
    /// Chunks of those events that an artifact derivation names.
    derived: HashSet<String>,
    /// Events that a resolution ledger row names.
    ledgered: HashSet<String>,
    /// Events that the record of earlier lowerings holds.
    recorded: HashSet<String>,
    /// Events with a span that came after the span bound ran out: the chunk
    /// of that span was not kept, so the event cannot be judged in this run.
    over: HashSet<String>,
}

impl Links {
    /// Reads what the link tables say about `events`. `None` when the time
    /// ran out before the tables were read to the end.
    fn read(conn: &Connection, events: &[String], within: &Within<'_>) -> Result<Option<Self>> {
        if events.is_empty() {
            return Ok(Some(Self::default()));
        }
        let listed = serde_json::to_string(events)?;
        let mut spans: HashMap<String, usize> = HashMap::new();
        let mut chunks = Vec::new();
        let mut over = HashSet::new();
        let whole = SPANS.read(conn, within, &listed, |event, chunk| {
            if chunks.len() < within.max_spans {
                chunks.push(chunk);
            } else {
                over.insert(event.clone());
            }
            *spans.entry(event).or_default() += 1;
        })?;
        if !whole {
            return Ok(None);
        }
        let chunks = serde_json::to_string(&chunks)?;
        let Some(derived) = DERIVED.names(conn, within, &chunks)? else {
            return Ok(None);
        };
        let Some(ledgered) = LEDGERED.names(conn, within, &listed)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            spans,
            derived,
            ledgered,
            recorded: recorded_events(conn, &listed)?,
            over,
        }))
    }

    /// Whether the span bound ran out before this event's chunks were all
    /// kept.
    fn unread(&self, event: &str) -> bool {
        self.over.contains(event)
    }
}

/// The events of `listed`, a JSON array, that the record of earlier lowerings
/// holds. The record leads with the event, so this is no table read.
fn recorded_events(conn: &Connection, listed: &str) -> Result<HashSet<String>> {
    if !record_exists(conn)? {
        return Ok(HashSet::new());
    }
    let mut statement = conn.prepare_cached(
        "SELECT DISTINCT r.event_id
           FROM skill_row_repairs r
          WHERE r.event_id IN (SELECT value FROM json_each(?1))",
    )?;
    let named = statement
        .query_map([listed], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<HashSet<_>, _>>()?;
    Ok(named)
}

fn read_flags(row: &rusqlite::Row<'_>) -> rusqlite::Result<(bool, bool)> {
    Ok((row.get(0)?, row.get(1)?))
}

fn record_exists(conn: &Connection) -> Result<bool> {
    let found = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master
                        WHERE type = 'table' AND name = 'skill_row_repairs')",
        [],
        |row| row.get(0),
    )?;
    Ok(found)
}

/// A digest of the state that a restore must find again before it raises a
/// tier: the event's identity and receipt, each span of it with the chunk it
/// is in, and for each chunk the floor before the lowering and the floor after
/// it, moved or not. A chunk's text is in it through the span's hash, which
/// the judging has matched to that text. The digest itself holds no text.
fn state_digest(event: &EventRow, spans: &[StoredSpan], floors: &[(i64, i64)]) -> Result<String> {
    let identity = (&event.event_id, &event.conversation_id);
    let place = (&event.message_key, event.seq);
    let receipt = (&event.channel, &event.receipt_kind, &event.receipt_ref);
    let chunks: Vec<_> = spans
        .iter()
        .zip(floors)
        .map(|(span, floors)| {
            let span_at = (&span.chunk_id, span.start_char, span.end_char);
            (span_at, &span.content_hash, &span.chunk_project, floors)
        })
        .collect();
    let state = serde_json::to_string(&(identity, place, receipt, chunks))?;
    Ok(content_hash(&state))
}

/// Lowers one judged event and the floors of its chunks, and keeps what each
/// row held before with the digest of the state it leaves. Gives how many
/// chunk floors moved.
fn lower_one(conn: &Connection, found: &Found, stamp: &str) -> Result<usize> {
    let (from, to) = (FROM.as_i64(), TO.as_i64());
    let id = &found.event.event_id;
    let moved = conn.execute(
        "UPDATE provenance_events SET trust_tier = ?2
          WHERE event_id = ?1 AND channel = 'user_message' AND trust_tier = ?3",
        params![id, to, from],
    )?;
    anyhow::ensure!(moved == 1, "a judged event did not take the lower tier");
    let mut floors = Vec::with_capacity(found.spans.len());
    let mut lowered = 0;
    for span in &found.spans {
        let prior = span.chunk_floor.as_i64();
        floors.push((prior, prior.min(to)));
        if prior <= to {
            // Already there or under it: the floor stays, and has no row.
            continue;
        }
        let moved = conn.execute(
            "UPDATE chunks SET min_trust = ?2 WHERE id = ?1 AND min_trust = ?3",
            params![span.chunk_id, to, prior],
        )?;
        anyhow::ensure!(moved == 1, "a judged chunk did not take the lower floor");
        record(conn, id, &span.chunk_id, prior, "", stamp)?;
        lowered += 1;
    }
    let state = state_digest(&found.event, &found.spans, &floors)?;
    record(conn, id, "", from, &state, stamp)?;
    Ok(lowered)
}

/// Keeps what a row held before this run lowered it. A plain insert: a record
/// that is already there is never written over, and the judging holds an event
/// that has one.
fn record(
    conn: &Connection,
    event: &str,
    chunk: &str,
    prior: i64,
    state: &str,
    stamp: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO skill_row_repairs
            (event_id, chunk_id, prior_tier, applied_tier, state, applied_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![event, chunk, prior, TO.as_i64(), state, stamp],
    )?;
    Ok(())
}

/// What a restore did. Every number is a count.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// Lowered events the record holds, as far as this run listed them.
    pub recorded: usize,
    /// Events put back to the tier they held before.
    pub restored_events: usize,
    /// Chunk floors put back with them.
    pub restored_chunks: usize,
    /// Events left lowered because their record is not one this module
    /// writes. They, their chunks and their record stay as they are.
    pub left_bad_record: usize,
    /// Events left lowered because the event, a span, a chunk or the record
    /// is not as the lowering left it. All of it stays as it is.
    pub left_changed: usize,
    /// Events left lowered because something is built on them since. All of
    /// it stays as it is.
    pub left_built_on: usize,
    /// A bound ran out with recorded events still not judged.
    pub stopped_early: bool,
}

impl RestoreReport {
    /// How many events stay lowered, with their chunks and their record.
    pub fn left_events(&self) -> usize {
        self.left_bad_record + self.left_changed + self.left_built_on
    }

    /// The report as text. Counts only: no path, id or row text.
    pub fn format_text(&self) -> String {
        let mut out = String::from("skill rows restore\n");
        let counts = [
            ("events in the record", self.recorded),
            ("events restored", self.restored_events),
            ("chunk floors restored", self.restored_chunks),
            ("events left, record not as written", self.left_bad_record),
            ("events left, changed since", self.left_changed),
            ("events left, built on since", self.left_built_on),
        ];
        for (name, count) in counts {
            push_count(&mut out, name, count);
        }
        let stopped = if self.stopped_early { "yes" } else { "no" };
        out.push_str(&format!("stopped early: {stopped}\n"));
        if self.stopped_early {
            out.push_str("a bound ran out: not every recorded event was reached\n");
            out.push_str("events that are left are listed again by every run\n");
        }
        out
    }
}

/// Puts back the tiers that runs of this module lowered, from the record they
/// kept. An event goes back whole or not at all. It goes back only when its
/// record is one this module writes, when the digest of its stored state is
/// the one the lowering kept, and when it passes the guards of a lowering
/// again: nothing built on it or on its chunks, no parent event, no subagent
/// session. If not, the event, its chunks and its record stay as they are.
/// What took a lower tier from a lowered row in the meantime stays lower too.
///
/// It reads no transcript. It is held to the same bounds as a write of
/// lowerings, and an event that is left is listed again by every run. This is
/// the one place a tier goes up, and only from the tier this module lowers to,
/// back to the tier it lowers from. The command's `--restore` is its one
/// caller outside the tests, behind the checks that stand before a lowering.
pub(super) fn restore(
    conn: &Connection,
    bounds: &LowerBounds,
    _lock: &MaintenanceLock,
) -> Result<RestoreReport> {
    let tx = begin_immediate(conn)?;
    let mut report = RestoreReport::default();
    if record_exists(&tx)? {
        let whole = restore_kept(&tx, bounds, &mut report)?;
        report.stopped_early = !whole;
        tx.commit()?;
    }
    Ok(report)
}

/// The work of a restore, inside its transaction. Gives whether it reached
/// every recorded event. When the time is up it stops: the events put back
/// before that are kept, each whole.
fn restore_kept(
    conn: &Connection,
    bounds: &LowerBounds,
    report: &mut RestoreReport,
) -> Result<bool> {
    let clock = Clock::start(bounds.lock);
    let within = Within::new(&clock, bounds);
    let max_events = bounds.scan.max_events;
    let mut events = kept_events(conn, max_events)?;
    let mut whole = events.len() <= max_events;
    events.truncate(max_events);
    report.recorded = events.len();
    let Some(links) = Links::read(conn, &events, &within)? else {
        return Ok(false);
    };
    for event in &events {
        if report.restored_events >= bounds.max_lowered || clock.late() {
            return Ok(false);
        }
        if links.unread(event) {
            whole = false;
            continue;
        }
        match judge_kept(conn, event, &links)? {
            Kept::AsLeft(raise) => {
                report.restored_chunks += raise_one(conn, &raise)?;
                report.restored_events += 1;
            }
            Kept::BadRecord => report.left_bad_record += 1,
            Kept::Changed => report.left_changed += 1,
            Kept::BuiltOn => report.left_built_on += 1,
        }
    }
    Ok(whole)
}

/// What a restore found for one recorded event.
enum Kept {
    /// Every row is as the lowering left it: what to put back.
    AsLeft(Raise),
    BadRecord,
    Changed,
    BuiltOn,
}

/// One event to put back, with each chunk floor that moved and what it was.
struct Raise {
    event_id: String,
    floors: Vec<(String, i64)>,
}

/// Judges one recorded event for a restore. Reads only, and no transcript.
fn judge_kept(conn: &Connection, event: &str, links: &Links) -> Result<Kept> {
    let Some(record) = kept_record(conn, event)? else {
        return Ok(Kept::BadRecord);
    };
    let found = match sound(conn, event, TO, links)? {
        Ok(found) => found,
        Err(Verdict::Held(reason)) if reason.built_on() => return Ok(Kept::BuiltOn),
        Err(_) => return Ok(Kept::Changed),
    };
    let mut floors = Vec::with_capacity(found.spans.len());
    let mut moved = Vec::new();
    for span in &found.spans {
        let now = span.chunk_floor.as_i64();
        let prior = record.floors.get(&span.chunk_id).copied();
        floors.push((prior.unwrap_or(now), now));
        if let Some(prior) = prior {
            moved.push((span.chunk_id.clone(), prior));
        }
    }
    // The record has a row for a chunk that does not hold the event.
    if moved.len() != record.floors.len() {
        return Ok(Kept::BadRecord);
    }
    if state_digest(&found.event, &found.spans, &floors)? != record.state {
        return Ok(Kept::Changed);
    }
    Ok(Kept::AsLeft(Raise {
        event_id: found.event.event_id,
        floors: moved,
    }))
}

/// Puts one judged event and its moved chunk floors back, and drops its
/// record. Gives how many floors went back.
fn raise_one(conn: &Connection, raise: &Raise) -> Result<usize> {
    let (from, to) = (FROM.as_i64(), TO.as_i64());
    let raised = conn.execute(
        "UPDATE provenance_events SET trust_tier = ?2
          WHERE event_id = ?1 AND channel = 'user_message' AND trust_tier = ?3
            AND parent_event_id IS NULL",
        params![raise.event_id, from, to],
    )?;
    anyhow::ensure!(raised == 1, "a judged event did not take its tier back");
    for (chunk, prior) in &raise.floors {
        let raised = conn.execute(
            "UPDATE chunks SET min_trust = ?2 WHERE id = ?1 AND min_trust = ?3",
            params![chunk, prior, to],
        )?;
        anyhow::ensure!(raised == 1, "a judged chunk did not take its floor back");
    }
    conn.execute(
        "DELETE FROM skill_row_repairs WHERE event_id = ?1",
        [&raise.event_id],
    )?;
    Ok(raise.floors.len())
}

/// The first events of the record, in id order: one more than `max` when the
/// record has that many, so the caller can tell that it goes on.
fn kept_events(conn: &Connection, max: usize) -> Result<Vec<String>> {
    let limit = i64::try_from(max.saturating_add(1)).unwrap_or(i64::MAX);
    let mut statement = conn.prepare_cached(
        "SELECT event_id FROM skill_row_repairs
          WHERE chunk_id = '' ORDER BY event_id LIMIT ?1",
    )?;
    let rows = statement
        .query_map([limit], |row| row.get(0))?
        .collect::<std::result::Result<Vec<String>, _>>()?;
    Ok(rows)
}

/// The record of one lowered event: the digest of the state the lowering
/// left, and the floor each moved chunk held before.
struct Record {
    state: String,
    floors: HashMap<String, i64>,
}

/// Reads the record of one event. `None` when it is not a record this module
/// writes: the event's own row is not there or is not a move from the person's
/// tier to the lower one, or a chunk's row holds a floor that such a lowering
/// cannot have moved.
fn kept_record(conn: &Connection, event: &str) -> Result<Option<Record>> {
    let mut statement = conn.prepare_cached(
        "SELECT chunk_id, prior_tier, applied_tier, state FROM skill_row_repairs
          WHERE event_id = ?1",
    )?;
    let rows = statement
        .query_map([event], read_kept)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let (from, to) = (FROM.as_i64(), TO.as_i64());
    let mut state = None;
    let mut floors = HashMap::new();
    for (chunk, prior, applied, digest) in rows {
        if applied != to {
            return Ok(None);
        }
        if chunk.is_empty() {
            if prior != from || digest.is_empty() {
                return Ok(None);
            }
            state = Some(digest);
        } else if (to + 1..=from).contains(&prior) {
            floors.insert(chunk, prior);
        } else {
            return Ok(None);
        }
    }
    Ok(state.map(|state| Record { state, floors }))
}

fn read_kept(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, i64, i64, String)> {
    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
}
