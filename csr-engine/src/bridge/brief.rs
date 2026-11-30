//! The room brief (NEWSESSION1, design section 3): one block, 2,048 bytes at most, once per
//! session id, at the first prompt, through the prompt hook each vendor already runs.
//!
//! Content, in order: read time; room and "you"; the lead, its standing, since when; the
//! owner's window; live runs (3, then a count); open tasks (5); the owner's newest asks (3,
//! quoted, 160 B each); one "next" line; `[[CSR:BRIDGE]]`. Facts, not orders. When the block is
//! over budget, tasks give way first, then asks, then runs; the lead, owner and next lines never.
//!
//! No brief (`build` answers `None`) in a solo room, for a subagent or a managed run
//! (`CSR_BRIDGE_RUN`), with the bridge off, or for a vendor not consented.
#![allow(dead_code)] // I1: callers land in step 3 (E) and in K, CX and AG.

use super::{
    item::Origin,
    store::{BridgeStore, Mode},
};
use anyhow::Result;
use std::path::Path;

/// The brief's byte cap. Under Claude Code's 10,000 characters and Codex's default of about
/// 2,500 tokens per hook message. agy's cap is unverified (design A2).
pub(crate) const BRIEF_MAX_BYTES: usize = 2048;

/// The room brief for `me`, or `None` when no brief is due (see the module notes). Reads only.
pub(crate) fn build(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    mode: Mode,
    now: f64,
) -> Result<Option<String>> {
    let _ = (keep, db, room, me, mode, now);
    todo!("NEWSESSION1 step 3: brief::build")
}

/// Deliver at most one block to `me` on this prompt, through `write` (the hook's own output;
/// it answers whether the block was flushed). Order: a pending lead handoff for this session
/// (`lead::inject`) wins and marks the session briefed; else the room brief, once per session
/// id. When a block is written the 512 B push does not run on that prompt; its items stay
/// pending. A busy lock skips the brief; the next prompt sends it. Answers true when one block
/// was written.
pub(crate) fn deliver_once(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    mode: Mode,
    now: f64,
    write: impl FnOnce(&str) -> bool,
) -> bool {
    let _ = (keep, db, room, me, mode, now, write);
    todo!("NEWSESSION1 step 3: brief::deliver_once")
}

#[cfg(test)]
#[path = "brief_tests.rs"]
mod tests;
