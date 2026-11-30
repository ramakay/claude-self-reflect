//! The lead rule (NEWSESSION1, design section 4): one reader that says whether the room's lead
//! is live, between turns, or gone, and what a session should do about it.
//!
//! `standing()` never writes. `lead::take` is the only writer of the record's `mode` and
//! `driver` keys. The brief, `lead take` and `bridge brief` all read through here.
#![allow(dead_code)] // I1: callers land in steps 2 and 3.

use super::{
    item::Origin,
    store::{BridgeStore, Mode},
};
use anyhow::Result;
use std::path::Path;

/// Where the recorded lead stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Its process (or, for a shared Codex daemon, its thread) is alive, or a headless turn runs.
    Live,
    /// A headless lead whose turn ended while its driver session is alive (or, with no driver
    /// known, ended under 15 minutes ago). Others follow; nobody takes it without `--force`.
    BetweenTurns,
    /// Dead, left, ended with no live driver, or quiet past the window. An interactive session
    /// takes it.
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
}

/// Read the room's lead record and say where it stands. `None`: no record.
pub(crate) fn standing(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    now: f64,
) -> Result<Option<LeadView>> {
    let _ = (keep, db, room, now);
    todo!("NEWSESSION1 step 2: standing()")
}

/// What a session should do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The lead is live or between turns: follow it.
    Follow,
    /// No lead, or the lead is gone, and this session is interactive: take it.
    Take,
    /// This session is the recorded lead (a resume, a clear, a compact): carry on leading.
    Resume,
    /// A headless session never takes the lead.
    HeadlessNoTake,
}

/// The decision for `me`, given the lead view. Pure.
pub(crate) fn verdict(lead: Option<&LeadView>, me: &Origin, mode: Mode) -> Verdict {
    if let Some(lead) = lead {
        if lead.origin.provider == me.provider && lead.origin.session == me.session {
            return Verdict::Resume;
        }
        if lead.standing != Standing::Gone {
            return Verdict::Follow;
        }
    }
    match mode {
        Mode::Interactive => Verdict::Take,
        Mode::Headless => Verdict::HeadlessNoTake,
    }
}

#[cfg(test)]
#[path = "standing_tests.rs"]
mod tests;
