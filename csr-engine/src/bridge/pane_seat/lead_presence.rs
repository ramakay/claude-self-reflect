//! A positive binding to a Herdr terminal survives a daemon restart. Absence
//! is evidence only when a previously verified terminal can no longer be found
//! in successfully read pane inventories. A timeout or ambiguous identity holds.
use super::{all_herdr_sockets, native_agent, remaining_budget, Herdr, HerdrOutput};
use crate::bridge::{item::Origin, pane_binding, store::BridgeStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Bound {
    socket: PathBuf,
    terminal: String,
}

fn binding_path(keep: &Path, origin: &Origin) -> PathBuf {
    let id = format!("{}:{}", origin.provider.as_str(), origin.session);
    keep.join("bridge-lead-panes")
        .join(blake3::hash(id.as_bytes()).to_hex().as_str())
}

#[cfg(test)]
pub(in crate::bridge) fn confirmed_gone(
    keep: &Path,
    db: &BridgeStore,
    origin: &Origin,
    herdr: &dyn Herdr,
) -> bool {
    confirmed_gone_at(keep, db, origin, herdr, crate::bridge::store::now_secs())
}

pub(in crate::bridge) fn confirmed_gone_at(
    keep: &Path,
    db: &BridgeStore,
    origin: &Origin,
    herdr: &dyn Herdr,
    now: f64,
) -> bool {
    let file = binding_path(keep, origin);
    let miss = file.with_extension("server-miss");
    let clear_miss = || {
        let _ = fs::remove_file(&miss);
    };
    // An attachment can disappear while its background session runs, or the agent can resume
    // in another terminal. A known live process holds its seat independently of the pane.
    let Ok(session) = db.session_by_id(&origin.session) else {
        clear_miss();
        return false;
    };
    if session.is_some_and(|session| {
        session.left_at.is_none()
            && session
                .agent_pid
                .zip(session.agent_started_at)
                .is_some_and(|(pid, start)| {
                    crate::bridge::scope::is_agent_process_alive(pid, Some(start))
                })
    }) {
        clear_miss();
        return false;
    }
    let previous: Option<Bound> = fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .or_else(|| {
            if origin.provider != crate::bridge::item::Provider::Codex {
                return None;
            }
            let bound = pane_binding::get(db, &origin.session).ok()??;
            Some(Bound {
                socket: bound.socket,
                terminal: bound.terminal_id,
            })
        });
    let sockets = all_herdr_sockets(herdr, previous.as_ref().map(|p| p.socket.as_path()));
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut complete = true;
    let mut exact = Vec::new();
    let mut previous_terminal_exists = false;
    let mut known_server_stopped = false;
    for socket in sockets {
        let Some(left) = remaining_budget(deadline) else {
            clear_miss();
            return false;
        };
        let words = match herdr.run_checked(&socket, &["pane", "list"], left) {
            HerdrOutput::Ok(words) => words,
            HerdrOutput::ServerNotRunning => {
                known_server_stopped |= previous.as_ref().is_some_and(|p| p.socket == socket);
                continue;
            }
            HerdrOutput::Failed => {
                complete = false;
                continue;
            }
        };
        let Ok(body) = serde_json::from_str::<Value>(&words) else {
            complete = false;
            continue;
        };
        let Some(panes) = body["result"]["panes"].as_array() else {
            complete = false;
            continue;
        };
        for pane in panes {
            let Some(terminal) = pane["terminal_id"].as_str().filter(|id| !id.is_empty()) else {
                // An older server cannot prove a terminal disappeared.
                complete = false;
                continue;
            };
            if native_agent(pane, origin.provider, &origin.session) {
                exact.push(Bound {
                    socket: socket.clone(),
                    terminal: terminal.into(),
                });
            }
            if previous
                .as_ref()
                .is_some_and(|bound| bound.terminal == terminal && bound.socket == socket)
            {
                // A temporarily missing agent marker is common during a turn.
                // An explicitly different native session is a replaced seat.
                let replacement = pane["agent_session"]["kind"] == "id"
                    && pane["agent_session"]["value"]
                        .as_str()
                        .is_some_and(|sid| sid != origin.session);
                previous_terminal_exists = !replacement;
            }
        }
    }
    if !complete {
        clear_miss();
        return false;
    }
    if exact.len() == 1 {
        clear_miss();
        let bound = &exact[0];
        if previous.as_ref() != Some(bound) {
            if let Ok(words) = serde_json::to_string(bound) {
                let _ = crate::companion::private::write_atomic(&file, &words, keep);
            }
        }
        return false;
    }
    let absent = exact.is_empty() && previous.is_some() && !previous_terminal_exists;
    if !absent || !known_server_stopped {
        clear_miss();
        return absent;
    }
    let first = fs::read_to_string(&miss)
        .ok()
        .and_then(|text| text.parse::<f64>().ok());
    if let Some(first) = first.filter(|first| *first <= now) {
        return now - first >= 30.;
    }
    let _ = crate::companion::private::write_atomic(&miss, &now.to_string(), keep);
    false
}
