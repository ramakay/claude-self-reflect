//! The seat finder (NEWSESSION1, design section 5): which herdr pane an agent session sits in,
//! so the CSR pane can split beside it, for Claude, Codex and agy alike.
//!
//! In order: (a) the hook's own `HERDR_PANE_ID`, only when the agent process owns a tty (a
//! Codex 0.172 shared app-server daemon has none, and its env is the daemon's, not the pane's);
//! (b) herdr's pane whose `agent_session` is this session; (c) the one pane with this vendor's
//! agent and this cwd, with no CSR pane in its tab. Two candidates: no seat.
//!
//! herdr is reached only through [`Herdr`], so tests bring JSON fixtures and never talk to a
//! live herdr.
#![allow(dead_code)] // I1: callers land in step 4.

use super::item::Provider;
use std::path::{Path, PathBuf};

/// A herdr pane an agent sits in, and the herdr server socket that owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seat {
    pub socket: PathBuf,
    pub pane: String,
}

/// What the seat finder needs from herdr and the hook's environment.
pub(crate) trait Herdr {
    /// A variable of the hook process's own environment (`HERDR_PANE_ID`, `HERDR_SOCKET_PATH`).
    fn env(&self, name: &str) -> Option<String>;
    /// herdr server sockets on this machine: `~/.config/herdr/sessions/*/herdr.sock`.
    fn sockets(&self) -> Vec<PathBuf>;
    /// Run one herdr command against `socket` (for example `["agent", "list"]`); the stdout of
    /// a zero exit, or `None`.
    fn run(&self, socket: &Path, args: &[&str]) -> Option<String>;
}

/// Find the pane `provider:sid` sits in. `own_tty`: the agent process holds a terminal.
pub(crate) fn find(
    provider: Provider,
    sid: &str,
    cwd: &str,
    own_tty: bool,
    herdr: &dyn Herdr,
) -> Option<Seat> {
    let _ = (provider, sid, cwd, own_tty, herdr);
    todo!("NEWSESSION1 step 4: pane_seat::find")
}

#[cfg(test)]
#[path = "pane_seat_tests.rs"]
mod tests;
