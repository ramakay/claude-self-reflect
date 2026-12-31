//! A Codex wake is addressed to a thread, independent of the terminal reporting it.
use super::{
    item::{ItemKind, Provider},
    pane_seat::{self, Herdr},
    store::{BridgeStore, PublishOutcome},
    wake_setting,
};
use std::{io, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Queue {
    Supported,
    Absent,
    Unreachable,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ThreadState {
    Idle,
    /// The server says the thread is unloaded or busy.
    NotIdle,
    Unreachable,
    Unknown,
}

pub(crate) trait Codex {
    fn capability(&self) -> Queue;
    fn idle_thread(&self, session: &str) -> ThreadState;
    fn queue(&self, session: &str, pointer: &str) -> bool;
}

pub(crate) struct NoQueue;
impl Codex for NoQueue {
    fn capability(&self) -> Queue {
        Queue::Absent
    }
    fn idle_thread(&self, _: &str) -> ThreadState {
        ThreadState::Unknown
    }
    fn queue(&self, _: &str, _: &str) -> bool {
        false
    }
}

#[cfg(not(test))]
pub(crate) struct RealCodex;

#[cfg(not(test))]
impl Codex for RealCodex {
    fn capability(&self) -> Queue {
        classify_queue_probe(codex_output(&["queue", "--help"]))
    }

    fn idle_thread(&self, session: &str) -> ThreadState {
        let Some(home) = dirs::home_dir() else {
            return ThreadState::Unreachable;
        };
        let home = crate::hooks::install_codex::codex_home(&home);
        let mut socket = match crate::companion::codex_compact::server::Socket::open(&home) {
            Ok(socket) => socket,
            Err(error) => return classify_server_open_error(&error),
        };
        match socket.wakeable_thread(session) {
            Ok(true) => ThreadState::Idle,
            Ok(false) => ThreadState::NotIdle,
            Err(_) => ThreadState::Unknown,
        }
    }

    fn queue(&self, session: &str, pointer: &str) -> bool {
        codex_output(&["queue", "--thread", session, "--message", pointer])
            .is_ok_and(|out| out.status.success())
    }
}

fn classify_queue_probe(output: io::Result<std::process::Output>) -> Queue {
    match output {
        Ok(out) => classify_queue_help(Some(&out)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Queue::Unreachable,
        Err(_) => Queue::Unknown,
    }
}

fn classify_server_open_error(error: &anyhow::Error) -> ThreadState {
    match error.downcast_ref::<io::Error>().map(io::Error::kind) {
        Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
            ThreadState::Unreachable
        }
        _ => ThreadState::Unknown,
    }
}

fn classify_queue_help(output: Option<&std::process::Output>) -> Queue {
    let Some(out) = output else {
        return Queue::Unknown;
    };
    if !out.status.success() {
        return if String::from_utf8_lossy(&out.stderr)
            .lines()
            .any(|line| line.starts_with("error: unrecognized subcommand 'queue'"))
        {
            Queue::Absent
        } else {
            Queue::Unknown
        };
    }
    // Older Codex accepts a bare word as its prompt and can print root help successfully.
    let help = String::from_utf8_lossy(&out.stdout);
    if help
        .lines()
        .any(|line| line.starts_with("Usage: codex queue"))
    {
        return Queue::Supported;
    }
    if help.lines().any(|line| line.starts_with("Usage: codex ["))
        && help.lines().any(|line| line == "Commands:")
    {
        return if help
            .lines()
            .any(|line| line.split_whitespace().next() == Some("queue"))
        {
            Queue::Supported
        } else {
            Queue::Absent
        };
    }
    Queue::Unknown
}

#[cfg(not(test))]
fn codex_output(args: &[&str]) -> io::Result<std::process::Output> {
    use crate::process::CommandDeadline;
    std::process::Command::new("codex")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output_with_deadline(std::time::Duration::from_secs(3))
}

/// None continues to herdr for older Codex, or for a requested wake without a reachable server.
pub(super) fn submit(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    session: &str,
    codex: &dyn Codex,
    now: f64,
    automatic: bool,
) -> Option<&'static str> {
    match codex.capability() {
        Queue::Absent => return None,
        Queue::Unreachable => return automatic.then_some("codex_server_unreachable"),
        Queue::Unknown => return Some("wake_unavailable"),
        Queue::Supported => {}
    }
    match codex.idle_thread(session) {
        ThreadState::Idle => {}
        ThreadState::Unreachable => return automatic.then_some("codex_server_unreachable"),
        ThreadState::NotIdle | ThreadState::Unknown => return Some("no_verified_live_thread"),
    }
    let claim = if automatic {
        super::herdr_wake::Claim::Automatic
    } else {
        super::herdr_wake::Claim::ManualQueue
    };
    let pointer =
        match super::herdr_wake::register(keep, db, sent, session, Provider::Codex, now, claim) {
            Ok(pointer) => pointer,
            Err(reason) => return Some(reason),
        };
    Some(if codex.queue(session, &pointer) {
        "submitted"
    } else {
        "submission_unconfirmed"
    })
}

fn automatic_candidate(sent: &PublishOutcome) -> bool {
    let item = &sent.item;
    matches!(item.kind, ItemKind::Ask | ItemKind::Task)
        && item
            .to
            .as_ref()
            .is_some_and(|to| to != &item.origin.session)
        && item.data.get("to_agent").is_none()
        && !matches!(
            item.origin.session.as_str(),
            "csr-duck-review" | "csr-derived-goals"
        )
}

pub(crate) fn publish_wake(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    requested: Option<bool>,
    herdr: &dyn Herdr,
    now: f64,
) -> Option<&'static str> {
    let automatic = match requested {
        Some(false) => return None,
        Some(true) => false,
        None if automatic_candidate(sent) => {
            if !wake_setting::enabled(keep) {
                return Some("auto_wake_off");
            }
            true
        }
        None => return None,
    };
    Some(pane_seat::wake_addressed_with_mode(
        keep, db, sent, herdr, now, automatic,
    ))
}

#[cfg(not(test))]
pub(crate) const PUBLISH_HERDR: pane_seat::RealHerdr = pane_seat::RealHerdr;
#[cfg(test)]
pub(crate) const PUBLISH_HERDR: TestHerdr = TestHerdr;

#[cfg(test)]
pub(crate) struct TestHerdr;
#[cfg(test)]
impl Herdr for TestHerdr {
    fn env(&self, _: &str) -> Option<String> {
        None
    }
    fn sockets(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
    fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
        None
    }
}

#[cfg(test)]
#[path = "native_wake_tests.rs"]
mod tests;
