//! The lead rule (NEWSESSION1, design section 4): one reader that says whether the room's lead
//! is live, between turns, or gone, and what a session should do about it.
//!
//! `standing()` never writes. `lead::take` is the only writer of the record's `mode` and
//! `driver` keys. The brief, `lead take` and `bridge brief` all read through here.
#![allow(dead_code)] // I1: callers land in steps 2 and 3.

use super::{
    item::{Origin, Provider},
    lead::{self, identity::TranscriptLookup, RoomLead},
    scope,
    store::{BridgeStore, Mode, SessionRecord},
};
use crate::process::CommandDeadline;
use anyhow::Result;
use rusqlite::OptionalExtension;
use std::{path::Path, time::Duration};

/// Where the recorded lead stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Standing {
    /// Its process (or, for a shared Codex daemon, its thread) is alive, or a headless turn runs.
    Live,
    /// A headless lead whose turn ended inside the last 15 minutes, with its driver session alive
    /// (or, on an older record with no driver field, no live session known). Others follow;
    /// nobody takes it without `--force`.
    BetweenTurns,
    /// Dead, left, ended with no live driver, or quiet for 15 minutes or more (a headless lead
    /// included, whatever its driver does). An interactive session takes it.
    Gone,
}

/// The lead as one reader sees it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LeadView {
    pub origin: Origin,
    /// The display label (`lead::label` form), cleaned for the brief.
    pub label: String,
    pub standing: Standing,
    /// Newest sign of life, unix seconds.
    pub last_active: f64,
    pub mode: Mode,
    /// The live session that started a headless lead, when known.
    pub driver: Option<Origin>,
    /// When a headless lead's lease expires (unix seconds), if recorded.
    pub lease_until: Option<f64>,
    /// Why the lease has that duration.
    pub lease_source: Option<String>,
    /// Effective term of the current lead.
    pub term: u64,
}

/// A lead with no tty of its own (a Codex TUI on the shared daemon, or a row with no pid) is
/// live while it shows a sign of life inside this window.
const SHARED_HOST_QUIET_SECS: f64 = 1800.;
/// A headless lead that ended reads as between turns this long after its last sign of life, and
/// not a second longer, driver or not. Also the pidless window and the take idle threshold.
pub(crate) const IDLE_SECS: f64 = 900.;

/// Shared idle check used by `take`, `election`, and `standing`.
pub(crate) fn session_idle_gone(last_active: f64, now: f64) -> bool {
    (now - last_active).max(0.0) >= IDLE_SECS
}

/// A verified process can spend a whole turn in a tool without another hook update.
pub(crate) fn open_turn_active(
    updated_at: f64,
    now: f64,
    agent_pid: Option<u32>,
    agent_started_at: Option<i64>,
) -> bool {
    match agent_pid.zip(agent_started_at) {
        Some((pid, start)) => scope::is_agent_process_alive(pid, Some(start)),
        None => updated_at > now - IDLE_SECS,
    }
}

/// Sessions with an active open turn, shared by team, take and election.
pub(crate) fn active_turns(
    db: &BridgeStore,
    room: &str,
    now: f64,
) -> Result<std::collections::HashSet<String>> {
    db.with_conn(|c| {
        let mut stmt = c.prepare(
            "SELECT t.session, s.agent_pid, s.agent_started_at, MAX(t.updated_at)
             FROM bridge_turns t
             JOIN bridge_sessions s ON s.session = t.session
             WHERE t.room = ?1
               AND t.started_at IS NOT NULL
               AND t.ended_at IS NULL
               AND s.room = t.room AND s.left_at IS NULL
             GROUP BY t.session, s.agent_pid, s.agent_started_at",
        )?;
        let rows = stmt
            .query_map([room], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<i64>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, f64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter(|(_, pid, start, updated)| {
                open_turn_active(*updated, now, pid.and_then(|p| p.try_into().ok()), *start)
            })
            .map(|(session, _, _, _)| session)
            .collect())
    })
}

/// Read the room's lead record and say where it stands. `None`: no record.
pub(crate) fn standing(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    now: f64,
) -> Result<Option<LeadView>> {
    let Some(rec) = lead::record(keep, room)? else {
        return Ok(None);
    };
    of_record_in(keep, db, room, &rec, now).map(Some)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeatKind {
    None,
    Enabled,
    Disabled,
}

fn seat_kind(match_result: lead::seat::SeatMatch) -> SeatKind {
    match match_result {
        lead::seat::SeatMatch::Yes => {
            if lead::seat::seat_enabled() {
                SeatKind::Enabled
            } else {
                SeatKind::Disabled
            }
        }
        lead::seat::SeatMatch::Unknown => {
            if lead::seat::seat_enabled() {
                SeatKind::None
            } else {
                SeatKind::Disabled
            }
        }
        lead::seat::SeatMatch::No => SeatKind::None,
    }
}

/// `standing()` for a record already read, deferring seat lookup unless seat state can affect standing.
pub(super) fn of_record_in(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    now: f64,
) -> Result<LeadView> {
    of_record_with_lookup(keep, db, room, rec, now, TranscriptLookup::Discover)
}

pub(super) fn of_record_with_lookup(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    now: f64,
    lookup: TranscriptLookup,
) -> Result<LeadView> {
    of_record_with_seat_lookup(Some((keep, lookup)), db, room, rec, now, || {
        seat_kind(lead::seat::seat_conversation_match(
            keep,
            room,
            &rec.lead.session,
        ))
    })
}

/// `standing()` reusing a run list already loaded (avoids an extra registry walk).
pub(super) fn of_record_in_runs(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    now: f64,
    runs: &[super::run_state::Run],
) -> Result<LeadView> {
    of_record_with_seat_lookup(
        Some((keep, TranscriptLookup::Discover)),
        db,
        room,
        rec,
        now,
        || {
            seat_kind(lead::seat::seat_conversation_match_in_runs(
                keep,
                room,
                &rec.lead.session,
                runs,
            ))
        },
    )
}

/// `standing()` reusing a `SeatMatch` already computed under the lock.
pub(super) fn of_record_with_seat_match(
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    now: f64,
    seat_match: lead::seat::SeatMatch,
) -> Result<LeadView> {
    of_record_with_seat_lookup(None, db, room, rec, now, || seat_kind(seat_match))
}

/// `standing()` for a record already read (the take path holds it under the room lock).
pub(super) fn of_record(
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    now: f64,
) -> Result<LeadView> {
    of_record_with_seat_lookup(None, db, room, rec, now, || SeatKind::None)
}

pub(super) fn session_last_active(
    db: &BridgeStore,
    room: &str,
    session: &str,
    row_last_seen: Option<f64>,
) -> Result<Option<f64>> {
    let turn: Option<f64> = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT MAX(updated_at) FROM bridge_turns WHERE room = ?1 AND session = ?2",
            rusqlite::params![room, session],
            |r| r.get(0),
        )?)
    })?;
    Ok(match (turn, row_last_seen) {
        (Some(t), Some(s)) => Some(t.max(s)),
        (Some(t), None) => Some(t),
        (None, Some(s)) => Some(s),
        (None, None) => None,
    })
}

fn last_active_with_row(
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    row: Option<&SessionRecord>,
) -> Result<f64> {
    let session_at = session_last_active(db, room, &rec.lead.session, row.map(|r| r.last_seen))?;
    if rec.automatic {
        // An automatic monitor transfer's `since` records when the monitor moved the lead,
        // not activity by the new lead itself.
        Ok(session_at.unwrap_or(0.0))
    } else {
        Ok(session_at.unwrap_or(rec.since).max(rec.since))
    }
}

pub(super) fn last_active_of(db: &BridgeStore, room: &str, rec: &RoomLead) -> Result<f64> {
    let row = db.session_by_id(&rec.lead.session)?;
    last_active_with_row(db, room, rec, row.as_ref())
}

fn of_record_with_seat_lookup(
    model_lookup: Option<(&Path, TranscriptLookup)>,
    db: &BridgeStore,
    room: &str,
    rec: &RoomLead,
    now: f64,
    lookup_seat: impl FnOnce() -> SeatKind,
) -> Result<LeadView> {
    let origin = rec.lead.clone();
    let row = db.session_by_id(&origin.session)?;
    let last_active = last_active_with_row(db, room, rec, row.as_ref())?;
    let mode = match rec.mode {
        Some(mode) => mode,
        None => presence_mode(db, &origin.session)?.unwrap_or(match origin.provider {
            // An older record says nothing: a Claude lead is a person's session; a Codex or
            // agy lead that ended is a headless run between turns (the owner's Codex exec lead).
            Provider::Claude => Mode::Interactive,
            Provider::Codex | Provider::Agy | Provider::Pi if rec.ended => Mode::Headless,
            Provider::Codex | Provider::Agy | Provider::Pi => Mode::Interactive,
        }),
    };
    let quiet = (now - last_active).max(0.);
    let alive = match &row {
        None => !rec.ended && quiet < IDLE_SECS,
        Some(r) if r.left_at.is_some() => false,
        Some(r) => match r.agent_pid {
            Some(pid) if origin.provider == Provider::Codex && codex_shared_host(pid) => {
                !rec.ended && quiet < SHARED_HOST_QUIET_SECS
            }
            Some(pid) => scope::is_agent_process_alive(pid, r.agent_started_at),
            None => !rec.ended && quiet < IDLE_SECS,
        },
    };
    let in_lease = match rec.lease_until {
        Some(until) => now < until,
        None => quiet < IDLE_SECS,
    };
    let mut driver = None;
    let standing = if db.is_independent(&origin.session)? {
        Standing::Gone
    } else if mode == Mode::Interactive {
        if !rec.ended && alive {
            Standing::Live
        } else {
            Standing::Gone
        }
    } else if !rec.ended && alive {
        Standing::Live
    } else if !alive && !in_lease {
        Standing::Gone
    } else {
        let seat = lookup_seat();
        if rec.ended && seat == SeatKind::Disabled {
            // A disabled lead seat that ended is gone even if its pid lives.
            Standing::Gone
        } else if alive {
            Standing::Live
        } else if seat == SeatKind::Disabled {
            // A headless lead that ended holds the lead only inside its lease; for a disabled
            // seat the lead is always gone.
            Standing::Gone
        } else if seat == SeatKind::Enabled {
            // A seated lead is driven by the daemon; it needs no separate driver session.
            Standing::BetweenTurns
        } else {
            let found = match &rec.driver {
                Some(d) => live_session(db, &d.session)?.map(|_| Some(d.clone())),
                None => {
                    // An older record: the newest live session that led before drives it. With no
                    // such session the lead is still held, inside the window, until it passes.
                    let mut newest = None;
                    for sid in rec.previous.iter().rev().filter(|s| **s != origin.session) {
                        if let Some(r) = live_session(db, sid)? {
                            newest = Some(Origin {
                                provider: r.provider,
                                session: r.session,
                                worktree: r.worktree,
                            });
                            break;
                        }
                    }
                    Some(newest)
                }
            };
            match found {
                Some(d) => {
                    driver = d;
                    Standing::BetweenTurns
                }
                None => Standing::Gone,
            }
        }
    };
    let saved_label = rec
        .info
        .as_ref()
        .map(|info| info.label.as_str())
        .filter(|label| !label.is_empty());
    let claude_model = match (origin.provider, standing, saved_label) {
        (Provider::Claude, Standing::Gone, None) => model_lookup.and_then(|(keep, _)| {
            lead::identity::claude_model_from_usage_cache(keep, &origin.session)
        }),
        (Provider::Claude, Standing::Live | Standing::BetweenTurns, _) => model_lookup
            .and_then(|(keep, lookup)| lead::identity::claude_model(keep, &origin.session, lookup)),
        _ => None,
    };
    let label = claude_model
        .map(|model| lead::label(origin.provider, Some(&model)))
        .or_else(|| saved_label.map(str::to_owned))
        .unwrap_or_else(|| lead::label(origin.provider, None));
    Ok(LeadView {
        origin,
        label,
        standing,
        last_active,
        mode,
        driver,
        lease_until: rec.lease_until,
        lease_source: rec.lease_source.clone(),
        term: lead::effective_term(db, room, rec),
    })
}

pub(super) fn presence_mode(db: &BridgeStore, session: &str) -> Result<Option<Mode>> {
    db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT mode FROM bridge_presence WHERE session = ?1",
            [session],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .map(|m| Mode::parse(&m)))
    })
}

/// The session's row when it has not left and its own process is alive.
fn live_session(db: &BridgeStore, session: &str) -> Result<Option<SessionRecord>> {
    Ok(db.session_by_id(session)?.filter(|r| {
        r.left_at.is_none()
            && r.agent_pid
                .is_some_and(|pid| scope::is_agent_process_alive(pid, r.agent_started_at))
    }))
}

/// The command line of `pid`, or `None` when `ps` cannot say in time.
fn command_line(pid: u32) -> Option<String> {
    let out = std::process::Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output_with_deadline(Duration::from_millis(400))
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Whether a Codex agent pid is the shared `codex app-server` daemon (Codex 0.172.0 TUIs attach
/// to it; every TUI thread then has the daemon's pid, so the pid says nothing about a thread).
fn codex_shared_host(pid: u32) -> bool {
    command_line(pid).is_some_and(|args| args.split_whitespace().any(|a| a == "app-server"))
}

/// How a session that wants the lead runs: its `bridge_presence` row (the vendor hook wrote it
/// from the hook input) wins; with no row, the agent process's arguments.
pub(super) fn caller_mode(
    db: &BridgeStore,
    provider: Provider,
    session: &str,
    pid: u32,
) -> Result<Mode> {
    Ok(presence_mode(db, session)?.unwrap_or_else(|| process_mode(provider, pid)))
}

/// How the agent process `pid` runs: a script (`codex exec`, `agy -p`, `claude -p`) or a
/// person's terminal. Unknown reads as interactive, the old behavior.
pub(super) fn process_mode(provider: Provider, pid: u32) -> Mode {
    verified_process_mode(provider, pid).unwrap_or(Mode::Interactive)
}

pub(super) fn verified_process_mode(provider: Provider, pid: u32) -> Option<Mode> {
    let args = command_line(pid).filter(|args| !args.is_empty())?;
    let headless = args.split_whitespace().skip(1).any(|arg| {
        let flag = arg.split('=').next().unwrap_or(arg);
        match provider {
            Provider::Codex => arg == "exec",
            Provider::Pi => matches!(flag, "-p" | "--print" | "--mode"),
            Provider::Agy => matches!(flag, "-p" | "--print" | "--prompt"),
            Provider::Claude => matches!(flag, "-p" | "--print"),
        }
    });
    Some(if headless {
        Mode::Headless
    } else {
        Mode::Interactive
    })
}

/// The live, enrolled session in `room` that started this headless process: the first process
/// above the agent host in `chain` that is a live row of the room other than `me`.
pub(super) fn driver_from_chain(
    db: &BridgeStore,
    room: &str,
    me: &str,
    chain: &[scope::ProcInfo],
) -> Result<Option<Origin>> {
    let Some(host) = chain
        .iter()
        .position(|p| scope::provider_of_comm(&p.comm).is_some())
    else {
        return Ok(None);
    };
    for p in &chain[host + 1..] {
        let found = db.sessions_for_pid(p.pid)?.into_iter().find(|r| {
            r.room == room
                && r.session != me
                && r.left_at.is_none()
                && r.agent_started_at == Some(p.started_at_us)
        });
        if let Some(r) = found {
            return Ok(Some(Origin {
                provider: r.provider,
                session: r.session,
                worktree: r.worktree,
            }));
        }
    }
    Ok(None)
}

/// What a session should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Verdict {
    /// This session participates in the room without acting as lead.
    Independent,
    /// The lead is live or between turns: follow it.
    Follow,
    /// No lead, or the lead is gone, and this session is interactive and eligible: take it.
    Take,
    /// This session is the recorded lead (a resume, a clear, a compact): carry on leading.
    Resume,
    /// A headless session never takes the lead.
    HeadlessNoTake,
    /// This session's model is worker-class or unknown and cannot lead.
    NotEligible,
}

/// The decision for `me`, given the lead view and whether `me` passes the model gate. Pure.
pub(crate) fn verdict(lead: Option<&LeadView>, me: &Origin, mode: Mode, eligible: bool) -> Verdict {
    if let Some(lead) = lead {
        if lead.origin.provider == me.provider && lead.origin.session == me.session {
            // Its own record that reads gone (it ended, or its row left) refuses lead commands
            // until it is taken back; a take of one's own record needs no --force.
            return if lead.standing == Standing::Gone {
                if eligible {
                    Verdict::Take
                } else {
                    Verdict::NotEligible
                }
            } else {
                Verdict::Resume
            };
        }
        if lead.standing != Standing::Gone {
            return Verdict::Follow;
        }
    }
    match mode {
        Mode::Interactive if eligible => Verdict::Take,
        Mode::Interactive => Verdict::NotEligible,
        Mode::Headless => Verdict::HeadlessNoTake,
    }
}

#[cfg(test)]
#[path = "standing_tests.rs"]
mod tests;
