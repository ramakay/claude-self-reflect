//! The seat finder (NEWSESSION1, design section 5): which herdr pane an agent session sits in,
//! so the CSR pane can split beside it, for Claude, Codex and agy alike.
//!
//! In order: (a) the hook's own `HERDR_PANE_ID` and `HERDR_SOCKET_PATH`, only when the agent
//! process owns a tty and herdr does not say the pane is another session's (a headless run
//! inherits its driver's pane id: CODEX-FACTS C6); (b) herdr's pane whose `agent_session` is
//! this session; (c) the one pane with this vendor's agent and this cwd, whose herdr session is
//! not another's, with no CSR pane in its tab. Two candidates: no seat.
//!
//! A Codex TUI on the shared app-server daemon (Codex 0.172.0) runs its hooks from the daemon:
//! no tty, the daemon's env, no `HERDR_*` (CODEX-FACTS C1), so (a) never fires for it and it
//! rests on (b) or (c). `codex --no-daemon` makes the TUI the hook host with the pane's tty and
//! env, so (a) seats it (CODEX-FACTS C6).
//!
//! herdr is reached only through [`Herdr`], so tests bring JSON fixtures and never talk to a
//! live herdr. The herdr CLI picks its server from `HERDR_SOCKET_PATH` (herdr 0.9.5, measured
//! 2026-11-30 08:2x PT: `pane list` per socket under `~/.config/herdr/sessions/*/herdr.sock`
//! answered each server's own panes).
use super::item::Provider;
use super::pane_binding::{self, CodexPaneBinding};
use super::store::{BridgeStore, PublishOutcome, SessionRecord};
use crate::companion::app::pane_cmd::{Outside, Ran, Real as RealOutside};
use crate::process::CommandDeadline;
use async_trait::async_trait;
use serde_json::Value;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[path = "pane_seat/codex_writer.rs"]
mod codex_writer;
#[path = "pane_seat/lead_presence.rs"]
mod lead_presence;
#[cfg(test)]
pub(super) use lead_presence::confirmed_gone;
pub(super) use lead_presence::confirmed_gone_at;
#[path = "pane_seat/duck_ready.rs"]
pub(crate) mod duck_ready;
pub(super) use codex_writer::local_writer_is_open_at;

/// The label of the CSR pane (`pane_cmd::LABEL`).
const CSR_LABEL: &str = "CSR";
/// What one herdr read may take inside a hook.
const HERDR_READ: Duration = Duration::from_millis(800);
/// Total herdr budget across all sockets for one Codex hook invocation (N1).
pub(crate) const HOOK_HERDR_BUDGET: Duration = Duration::from_millis(1500);

#[cfg(test)]
pub(crate) const EMPTY_PROMPT: &str = "────────────────────\n❯ \n────────────────────\n";
#[cfg(test)]
pub(crate) const AGY_EMPTY_PROMPT: &str =
    "────────────────────\n>\n────────────────────\n? for shortcuts   auto · Orchestrator";

/// A herdr pane an agent sits in, and the herdr server socket that owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seat {
    pub socket: PathBuf,
    pub pane: String,
}

/// Result of one herdr CLI invocation, separating a dead server (`server_not_running`)
/// from timeouts, spawn errors, or any other herdr error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HerdrOutput {
    Ok(String),
    ServerNotRunning,
    Failed,
}

/// What the seat finder needs from herdr and the hook's environment.
pub(crate) trait Herdr {
    fn codex(&self) -> &dyn super::native_wake::Codex {
        &super::native_wake::NoQueue
    }
    /// A variable of the hook process's own environment (`HERDR_PANE_ID`, `HERDR_SOCKET_PATH`).
    fn env(&self, name: &str) -> Option<String>;
    /// herdr server sockets on this machine: `~/.config/herdr/sessions/*/herdr.sock`.
    fn sockets(&self) -> Vec<PathBuf>;
    /// Whether the same-user, enrolled Codex process has this exact writer file open.
    fn codex_writer_is_open(&self, _target: &SessionRecord, _deadline: Instant) -> bool {
        false
    }
    /// Run one herdr command against `socket` (for example `["pane", "list"]`); the stdout of
    /// a zero exit, or `None`.
    fn run(&self, socket: &Path, args: &[&str]) -> Option<String>;
    /// Run one herdr command bounded by `timeout`.
    fn run_with_timeout(&self, socket: &Path, args: &[&str], timeout: Duration) -> Option<String> {
        if timeout.is_zero() {
            return None;
        }
        self.run(socket, args)
    }
    /// Run one herdr command bounded by `timeout`, distinguishing `server_not_running` from
    /// other failures.
    fn run_checked(&self, socket: &Path, args: &[&str], timeout: Duration) -> HerdrOutput {
        match self.run_with_timeout(socket, args, timeout) {
            Some(out) => HerdrOutput::Ok(out),
            None => HerdrOutput::Failed,
        }
    }
}

/// One pane of `herdr pane list`, as far as seating needs it.
struct Pane {
    id: String,
    tab: String,
    agent: Option<String>,
    session: Option<String>,
    cwds: [Option<String>; 2],
    label: Option<String>,
}

fn remaining_budget(deadline: Instant) -> Option<Duration> {
    let now = Instant::now();
    (deadline > now).then(|| deadline.duration_since(now))
}

fn panes(herdr: &dyn Herdr, socket: &Path) -> Option<Vec<Pane>> {
    let out = herdr.run(socket, &["pane", "list"])?;
    let v: Value = serde_json::from_str(&out).ok()?;
    let text = |p: &Value, k: &str| p[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    Some(
        v["result"]["panes"]
            .as_array()?
            .iter()
            .filter_map(|p| {
                Some(Pane {
                    id: text(p, "pane_id")?,
                    tab: text(p, "tab_id").unwrap_or_default(),
                    agent: text(p, "agent"),
                    session: text(&p["agent_session"], "value"),
                    cwds: [text(p, "cwd"), text(p, "foreground_cwd")],
                    label: text(p, "label"),
                })
            })
            .collect(),
    )
}

/// Whether herdr's agent name is this vendor's. Claude (`claude`), Codex (`codex`), and agy
/// (`agy`) were measured on 2026-12-07 with herdr 0.9.5 (`antigravity-cli` integration v4); the
/// Antigravity prefix form is kept for seat finding compatibility.
fn vendor_agent(provider: Provider, agent: &str) -> bool {
    let agent = agent.to_ascii_lowercase();
    match provider {
        Provider::Claude => agent == "claude",
        Provider::Codex => agent == "codex",
        Provider::Pi => agent == "pi",
        Provider::Agy => agent == "agy" || agent.starts_with("antigravity"),
    }
}

/// Verify herdr's reported native agent session identity. Agy values (`agent: "agy"`,
/// `agent_session.agent: "agy"`, `agent_session.source: "herdr:antigravity_cli"`,
/// `agent_session.kind: "id"`) were measured on 2026-12-07 with herdr 0.9.5, `antigravity-cli`
/// integration v4.
fn native_agent(agent: &Value, provider: Provider, session: &str) -> bool {
    let (vendor, source) = match provider {
        Provider::Claude => ("claude", "herdr:claude"),
        Provider::Codex => ("codex", "herdr:codex"),
        Provider::Pi => ("pi", "herdr:pi"),
        Provider::Agy => ("agy", "herdr:antigravity_cli"),
    };
    let native = &agent["agent_session"];
    agent["agent"] == vendor
        && native["source"] == source
        && native["agent"] == vendor
        && native["kind"] == "id"
        && native["value"] == session
}

fn idle_agent(agent: &Value) -> bool {
    matches!(agent["agent_status"].as_str(), Some("idle" | "done"))
        && agent["launch_pending"] != true
        && agent["focused"] == false
}

fn agent_result(herdr: &dyn Herdr, socket: &Path, args: &[&str]) -> Option<Value> {
    let raw = herdr.run(socket, args)?;
    let mut value: Value = serde_json::from_str(&raw).ok()?;
    value.get_mut("result").map(Value::take)
}

fn agent_result_before(
    herdr: &dyn Herdr,
    socket: &Path,
    args: &[&str],
    deadline: Instant,
) -> Option<Value> {
    let left = remaining_budget(deadline)?;
    let raw = herdr.run_with_timeout(socket, args, left)?;
    let mut value: Value = serde_json::from_str(&raw).ok()?;
    value.get_mut("result").map(Value::take)
}

enum AgentListRead {
    Agents(Vec<Value>),
    ServerNotRunning,
    Failed,
}

fn agent_list_before(herdr: &dyn Herdr, socket: &Path, deadline: Instant) -> AgentListRead {
    let Some(left) = remaining_budget(deadline) else {
        return AgentListRead::Failed;
    };
    let raw = match herdr.run_checked(socket, &["agent", "list"], left) {
        HerdrOutput::Ok(raw) => raw,
        HerdrOutput::ServerNotRunning => return AgentListRead::ServerNotRunning,
        HerdrOutput::Failed => return AgentListRead::Failed,
    };
    let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
        return AgentListRead::Failed;
    };
    let Some(agents) = value
        .get_mut("result")
        .and_then(|r| r.get_mut("agents"))
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
    else {
        return AgentListRead::Failed;
    };
    AgentListRead::Agents(agents)
}

/// Kill switch restoring 10.1.4 Codex wake behavior (no bind, no fallback, no delete).
pub(crate) fn codex_pane_binding_disabled(herdr: &dyn Herdr) -> bool {
    herdr.env("CSR_NO_CODEX_PANE_BINDING").as_deref() == Some("1")
}

fn normalize_cwd(path: &str) -> &str {
    if path == "/" {
        path
    } else {
        path.trim_end_matches('/')
    }
}

fn pane_cwd(agent: &Value) -> Option<&str> {
    agent["cwd"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| agent["foreground_cwd"].as_str().filter(|s| !s.is_empty()))
        .map(normalize_cwd)
}

fn stripped_pane_title(agent: &Value) -> String {
    agent["terminal_title_stripped"]
        .as_str()
        .or_else(|| agent["terminal_title"].as_str())
        .map(pane_binding::strip_terminal_title)
        .unwrap_or_default()
}

fn all_herdr_sockets(herdr: &dyn Herdr, extra: Option<&Path>) -> Vec<PathBuf> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();
    for socket in herdr.sockets() {
        if seen.insert(socket.clone()) {
            out.push(socket);
        }
    }
    if let Some(socket) = herdr
        .env("HERDR_SOCKET_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        if seen.insert(socket.clone()) {
            out.push(socket);
        }
    }
    if let Some(socket) = extra {
        let p = socket.to_path_buf();
        if seen.insert(p.clone()) {
            out.push(p);
        }
    }
    out
}

/// Whitelist: herdr explicitly reports `agent` codex and `agent_session`
/// `{agent: codex, source: "herdr:codex", kind: "id", value: session}`.
fn codex_reported_session(agent: &Value, session: &str) -> bool {
    let reported = &agent["agent_session"];
    agent["agent"]
        .as_str()
        .is_some_and(|a| vendor_agent(Provider::Codex, a))
        && reported["source"] == "herdr:codex"
        && reported["agent"]
            .as_str()
            .is_some_and(|a| vendor_agent(Provider::Codex, a))
        && reported["kind"] == "id"
        && reported["value"] == session
}

fn bound_codex_agent_matches(
    agent: &Value,
    binding: &CodexPaneBinding,
    session: &str,
) -> Result<(), &'static str> {
    if agent["pane_id"].as_str() != Some(binding.pane_id.as_str())
        || agent["terminal_id"].as_str() != Some(binding.terminal_id.as_str())
        || !codex_reported_session(agent, session)
    {
        return Err("target_changed");
    }
    Ok(())
}

/// Bind `sid` only when herdr reports exactly one Codex pane across all sockets with
/// `agent_session` `{agent: codex, source: "herdr:codex", kind: id, value: sid}`.
/// A `server_not_running` socket counts as empty; any other socket error or budget expiry fails
/// closed, and writes/deletes nothing unless `matched.len() == 1`.
pub(crate) fn bind_codex_session_from_herdr(
    db: &BridgeStore,
    sid: &str,
    herdr: &dyn Herdr,
    now: f64,
    deadline: Instant,
) -> bool {
    if codex_pane_binding_disabled(herdr) {
        return false;
    }
    let sockets = all_herdr_sockets(herdr, None);
    if sockets.is_empty() {
        return false;
    }
    let mut matched: Vec<(PathBuf, Value)> = Vec::new();
    for socket in sockets {
        let agents = match agent_list_before(herdr, &socket, deadline) {
            AgentListRead::Agents(agents) => agents,
            AgentListRead::ServerNotRunning => continue,
            AgentListRead::Failed => return false,
        };
        for agent in agents.iter().filter(|a| codex_reported_session(a, sid)) {
            matched.push((socket.clone(), agent.clone()));
        }
    }
    if Instant::now() >= deadline || matched.len() != 1 {
        return false;
    }
    let (socket, agent) = matched.pop().expect("matched has len 1");
    let Some(pane_id) = agent["pane_id"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(terminal_id) = agent["terminal_id"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(bound_cwd) = pane_cwd(&agent) else {
        return false;
    };
    let binding = CodexPaneBinding {
        session: sid.to_owned(),
        socket,
        pane_id: pane_id.to_owned(),
        terminal_id: terminal_id.to_owned(),
        terminal_title: stripped_pane_title(&agent),
        cwd: bound_cwd.to_owned(),
        bound_at: now,
    };
    match pane_binding::bind(db, &binding) {
        Ok(bound) => bound,
        Err(error) => {
            tracing::debug!(error = %super::store::safe_err(&error), "codex pane bind failed");
            false
        }
    }
}

/// The database is the mailbox. A wake submits only a pointer, once, to a verified agent.
/// Submission is not a CSR receipt.
pub(crate) fn wake_addressed(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    herdr: &dyn Herdr,
    now: f64,
) -> &'static str {
    wake_addressed_with_mode(keep, db, sent, herdr, now, false)
}

pub(crate) fn wake_addressed_with_mode(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    herdr: &dyn Herdr,
    now: f64,
    automatic: bool,
) -> &'static str {
    use rusqlite::{params, OptionalExtension};

    if !sent.created {
        return "already_published";
    }
    let Some(session) = sent.item.to.as_deref() else {
        return "requires_address";
    };
    if sent.item.data.get("to_agent").is_some()
        || sent.item.kind.is_stream_only()
        || session == sent.item.origin.session
    {
        return "no_verified_target";
    }
    let pending_provider = || {
        db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT s.provider FROM bridge_sessions s
             LEFT JOIN bridge_inbox b ON b.recipient = s.session AND b.item_id = ?3
             JOIN bridge_items i ON i.id = ?3
             WHERE s.session = ?1 AND s.room = ?2
               AND (s.muted_until IS NULL OR s.muted_until <= ?4)
               AND i.expires_at > ?4
               AND ((s.left_at IS NULL AND b.state = 'pending'
                     AND (s.agent_pid IS NOT NULL OR s.last_seen >= ?5))
                 OR (NOT ?6 AND s.left_at IS NOT NULL AND s.reaped = 1 AND b.item_id IS NULL))",
                    params![
                        session,
                        sent.item.room,
                        sent.item.id,
                        now,
                        now - super::store::PIDLESS_IDLE_SECS,
                        automatic
                    ],
                    |row| row.get::<_, String>(0),
                )
                .optional()?)
        })
        .ok()
        .flatten()
        .as_deref()
        .and_then(Provider::parse)
    };
    let Some(provider) = pending_provider() else {
        return "no_active_pending_delivery";
    };
    if !super::scope::is_provider_enabled(keep, provider) {
        return "wake_unavailable";
    }
    if provider == Provider::Agy {
        if let Some(result) = super::wake_wait::agy::submit(keep, db, sent, session, now, automatic)
        {
            return result;
        }
    }
    if provider == Provider::Pi {
        return super::pi_wake::submit(keep, db, sent, session, now, automatic);
    }
    if provider == Provider::Claude {
        if let Some(result) = super::wake_wait::submit(keep, db, sent, session, now, automatic) {
            return result;
        }
    }
    if provider == Provider::Codex {
        if let Some(result) =
            super::native_wake::submit(keep, db, sent, session, herdr, now, automatic)
        {
            return result;
        }
    }

    let claim = if automatic {
        super::herdr_wake::Claim::Automatic
    } else {
        super::herdr_wake::Claim::ManualHerdr
    };

    let sockets = all_herdr_sockets(herdr, None);
    let mut found = None;
    let mut snapshots: Vec<(PathBuf, Vec<Value>)> = Vec::new();
    let mut any_socket_failed = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    for socket in sockets {
        if Instant::now() >= deadline {
            return "no_verified_target";
        }
        let agents = match agent_list_before(herdr, &socket, deadline) {
            AgentListRead::Agents(agents) => agents,
            AgentListRead::ServerNotRunning => {
                if provider == Provider::Codex {
                    snapshots.push((socket, Vec::new()));
                }
                continue;
            }
            AgentListRead::Failed => {
                any_socket_failed = true;
                continue;
            }
        };
        for agent in agents.iter().filter(|a| native_agent(a, provider, session)) {
            if found.is_some() {
                return "ambiguous_target";
            }
            found = Some((socket.clone(), agent.clone()));
        }
        if provider == Provider::Codex {
            snapshots.push((socket, agents));
        }
    }
    if provider == Provider::Codex && !codex_pane_binding_disabled(herdr) {
        if let Some(binding) = pane_binding::get(db, session).ok().flatten() {
            if any_socket_failed {
                return "no_verified_target";
            }
            if !snapshots.iter().any(|(sock, _)| sock == &binding.socket) {
                let agents = match agent_list_before(herdr, &binding.socket, deadline) {
                    AgentListRead::Agents(agents) => agents,
                    AgentListRead::ServerNotRunning => return "target_changed",
                    AgentListRead::Failed => return "no_verified_target",
                };
                snapshots.push((binding.socket.clone(), agents));
            }
            let Some(target) = snapshots
                .iter()
                .find(|(sock, _)| sock == &binding.socket)
                .and_then(|(_, agents)| {
                    agents
                        .iter()
                        .find(|a| a["pane_id"].as_str() == Some(binding.pane_id.as_str()))
                })
            else {
                return "target_changed";
            };
            if let Err(reason) = bound_codex_agent_matches(target, &binding, session) {
                return reason;
            }
            let reported_matches = snapshots
                .iter()
                .flat_map(|(_, agents)| agents.iter())
                .filter(|a| codex_reported_session(a, session))
                .count();
            if reported_matches > 1 {
                return "ambiguous_target";
            }
            // Readiness and focus are checked from a fresh exact-pane record by duck_ready.
            if let Err(reason) = duck_ready::require_empty(
                db,
                session,
                provider,
                herdr,
                &binding.socket,
                &binding.pane_id,
                &binding.terminal_id,
            ) {
                return reason;
            }
            let Some(second) = agent_result_before(
                herdr,
                &binding.socket,
                &["agent", "get", &binding.pane_id],
                deadline,
            ) else {
                return "target_changed";
            };
            let fresh = &second["agent"];
            if let Err(reason) = bound_codex_agent_matches(fresh, &binding, session) {
                return reason;
            }
            if fresh["focused"] == true {
                return "target_focused";
            }
            if !idle_agent(fresh) {
                return "target_not_idle";
            }
            if pending_provider() != Some(provider) {
                return "no_pending_delivery";
            }
            match pane_binding::get(db, session) {
                Ok(Some(current)) if current == binding => {}
                Ok(Some(_)) => return "target_changed",
                Ok(None) | Err(_) => return "no_verified_target",
            }
            if Instant::now() >= deadline {
                return "no_verified_target";
            }
            let prompt =
                match super::herdr_wake::register(keep, db, sent, session, provider, now, claim) {
                    Ok(prompt) => prompt,
                    Err(reason) => return reason,
                };
            return if agent_result_before(
                herdr,
                &binding.socket,
                &["agent", "prompt", &binding.pane_id, &prompt],
                deadline,
            )
            .is_some_and(|r| {
                r["type"] == "agent_prompted"
                    && bound_codex_agent_matches(&r["agent"], &binding, session).is_ok()
            }) {
                "submitted"
            } else {
                "submission_unconfirmed"
            };
        }
        if any_socket_failed {
            return "no_verified_target";
        }
    }
    let Some((socket, agent)) = found else {
        if provider == Provider::Codex
            && !codex_pane_binding_disabled(herdr)
            && !any_socket_failed
            && codex_writer::verified_open_writer(db, sent, session, herdr, deadline, now)
        {
            return codex_writer::PULL_IN_OWNER_APP;
        }
        if provider == Provider::Claude
            && db
                .open_turn_key(&sent.item.room, session)
                .ok()
                .flatten()
                .is_some()
        {
            return "target_not_idle";
        }
        return "no_verified_target";
    };
    let (Some(pane), Some(terminal)) = (agent["pane_id"].as_str(), agent["terminal_id"].as_str())
    else {
        return "no_verified_target";
    };
    let same_target = |a: &Value| {
        native_agent(a, provider, session) && a["pane_id"] == pane && a["terminal_id"] == terminal
    };
    if let Err(reason) =
        duck_ready::require_empty(db, session, provider, herdr, &socket, pane, terminal)
    {
        return reason;
    }
    let Some(fresh) = agent_result(herdr, &socket, &["agent", "get", pane]) else {
        return "no_verified_target";
    };
    if !same_target(&fresh["agent"]) {
        return "no_verified_target";
    }
    if provider != Provider::Claude && fresh["agent"]["focused"] == true {
        return "target_focused";
    }
    if !idle_agent(&fresh["agent"]) {
        return "target_not_idle";
    }
    if pending_provider() != Some(provider) {
        return "no_pending_delivery";
    }
    let prompt = match super::herdr_wake::register(keep, db, sent, session, provider, now, claim) {
        Ok(prompt) => prompt,
        Err(reason) => return reason,
    };
    if agent_result(herdr, &socket, &["agent", "prompt", pane, &prompt])
        .is_some_and(|r| r["type"] == "agent_prompted" && same_target(&r["agent"]))
    {
        "submitted"
    } else {
        "submission_unconfirmed"
    }
}

/// Find the pane `provider:sid` sits in. `own_tty`: the agent process holds a terminal.
pub(crate) fn find(
    provider: Provider,
    sid: &str,
    cwd: &str,
    own_tty: bool,
    herdr: &dyn Herdr,
) -> Option<Seat> {
    let theirs = |p: &Pane| p.session.as_deref().is_some_and(|s| s != sid);
    // (a) The hook's own pane, from a process that owns a terminal.
    if own_tty {
        if let (Some(pane), Some(socket)) =
            (herdr.env("HERDR_PANE_ID"), herdr.env("HERDR_SOCKET_PATH"))
        {
            let socket = PathBuf::from(socket);
            let foreign = panes(herdr, &socket)
                .is_some_and(|list| list.iter().any(|p| p.id == pane && theirs(p)));
            if !foreign {
                return Some(Seat { socket, pane });
            }
        }
    }
    // (b) and (c), across every herdr server.
    let mut by_session = Vec::new();
    let mut by_cwd = Vec::new();
    for socket in herdr.sockets() {
        let Some(list) = panes(herdr, &socket) else {
            continue;
        };
        let csr_tabs: HashSet<&str> = list
            .iter()
            .filter(|p| p.label.as_deref() == Some(CSR_LABEL))
            .map(|p| p.tab.as_str())
            .collect();
        for p in &list {
            let vendor = p
                .agent
                .as_deref()
                .is_some_and(|a| vendor_agent(provider, a));
            let seat = || Seat {
                socket: socket.clone(),
                pane: p.id.clone(),
            };
            if vendor && p.session.as_deref() == Some(sid) {
                by_session.push(seat());
            } else if vendor
                && !theirs(p)
                && p.cwds.iter().flatten().any(|c| c == cwd)
                && !csr_tabs.contains(p.tab.as_str())
            {
                by_cwd.push(seat());
            }
        }
    }
    match (by_session.len(), by_cwd.len()) {
        (1, _) => by_session.pop(),
        (0, 1) => by_cwd.pop(),
        _ => None,
    }
}

/// The real herdr: the CLI at `HERDR_BIN_PATH` (else `herdr` on PATH), one server per socket.
pub(crate) struct RealHerdr;

/// `HERDR_BIN_PATH`, else herdr's own install path, else `herdr` on PATH. A Codex daemon's env
/// has no `HERDR_*` (design M4) and its PATH is the one it started with.
fn herdr_bin() -> String {
    if let Some(bin) = std::env::var("HERDR_BIN_PATH")
        .ok()
        .filter(|v| !v.is_empty())
    {
        return bin;
    }
    std::env::var_os("HOME")
        .map(|home| Path::new(&home).join(".local/bin/herdr"))
        .filter(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "herdr".into())
}

enum ErrorJson {
    ServerNotRunning,
    OtherJson,
    NotJson,
}

fn inspect_error_json(bytes: &[u8]) -> ErrorJson {
    let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
        return ErrorJson::NotJson;
    };
    match v
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
    {
        Some("server_not_running") => ErrorJson::ServerNotRunning,
        _ => ErrorJson::OtherJson,
    }
}

fn classify_herdr_output(out: &std::process::Output) -> HerdrOutput {
    if out.status.success() {
        return HerdrOutput::Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    match inspect_error_json(&out.stderr) {
        ErrorJson::ServerNotRunning => HerdrOutput::ServerNotRunning,
        ErrorJson::OtherJson => HerdrOutput::Failed,
        ErrorJson::NotJson => match inspect_error_json(&out.stdout) {
            ErrorJson::ServerNotRunning => HerdrOutput::ServerNotRunning,
            ErrorJson::OtherJson | ErrorJson::NotJson => HerdrOutput::Failed,
        },
    }
}

impl Herdr for RealHerdr {
    #[cfg(not(test))]
    fn codex(&self) -> &dyn super::native_wake::Codex {
        &super::native_wake::RealCodex
    }
    fn env(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn sockets(&self) -> Vec<PathBuf> {
        let Some(home) = std::env::var_os("HOME") else {
            return Vec::new();
        };
        let dir = Path::new(&home).join(".config/herdr/sessions");
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path().join("herdr.sock"))
            .filter(|p| p.exists())
            .collect();
        found.sort();
        found
    }

    fn codex_writer_is_open(&self, target: &SessionRecord, deadline: Instant) -> bool {
        codex_writer::local_writer_is_open(target, deadline)
    }

    fn run(&self, socket: &Path, args: &[&str]) -> Option<String> {
        self.run_with_timeout(socket, args, HERDR_READ)
    }

    fn run_with_timeout(&self, socket: &Path, args: &[&str], timeout: Duration) -> Option<String> {
        match self.run_checked(socket, args, timeout) {
            HerdrOutput::Ok(stdout) => Some(stdout),
            HerdrOutput::ServerNotRunning | HerdrOutput::Failed => None,
        }
    }

    fn run_checked(&self, socket: &Path, args: &[&str], timeout: Duration) -> HerdrOutput {
        let cap = timeout.min(HERDR_READ);
        if cap.is_zero() {
            return HerdrOutput::Failed;
        }
        let Ok(out) = std::process::Command::new(herdr_bin())
            .args(args)
            .env("HERDR_SOCKET_PATH", socket)
            .stdin(std::process::Stdio::null())
            .output_with_deadline(cap)
        else {
            return HerdrOutput::Failed;
        };
        classify_herdr_output(&out)
    }
}

/// `pane_cmd::Outside` for a found seat: herdr commands go to the seat's server, and the pane
/// the split starts from is the seat, not whatever `HERDR_*` the hook inherited.
pub(crate) struct Seated(pub Seat);

#[async_trait]
#[allow(clippy::double_must_use)]
impl Outside for Seated {
    async fn shifts(&self, cwd: &str, sid: &str) -> Option<Value> {
        RealOutside.shifts(cwd, sid).await
    }

    fn env(&self, name: &str) -> Option<String> {
        match name {
            "HERDR_PANE_ID" => Some(self.0.pane.clone()),
            "HERDR_SOCKET_PATH" => Some(self.0.socket.to_string_lossy().into_owned()),
            "HERDR_BIN_PATH" => Some(herdr_bin()),
            _ => RealOutside.env(name),
        }
    }

    async fn run(&self, argv: Vec<String>) -> Option<Ran> {
        let (first, rest) = argv.split_first()?;
        let mut command = tokio::process::Command::new(first);
        command
            .args(rest)
            .env("HERDR_SOCKET_PATH", &self.0.socket)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(10), command.output())
            .await
            .ok()?
            .ok()?;
        Some(Ran {
            code: out.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        })
    }

    fn engine(&self) -> Option<String> {
        RealOutside.engine()
    }
}

#[cfg(test)]
#[path = "pane_seat_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "pane_binding_tests.rs"]
mod binding_tests;

#[cfg(test)]
#[path = "pane_binding_fix1_tests.rs"]
mod binding_fix1_tests;

/// E's milestone (design T19): a Codex or agy pane splits in a 108-column herdr tab.
#[cfg(test)]
mod milestone {
    use super::*;
    use crate::companion::app::pane_cmd::open_herdr_pane;
    use serde_json::json;
    use std::sync::Mutex;

    /// A herdr whose tab is `width` columns; it keeps every argv it gets.
    struct Tab {
        width: u64,
        log: Mutex<Vec<String>>,
    }

    #[async_trait]
    #[allow(clippy::double_must_use)]
    impl Outside for Tab {
        async fn shifts(&self, _: &str, _: &str) -> Option<Value> {
            None
        }
        fn env(&self, name: &str) -> Option<String> {
            (name == "HERDR_PANE_ID").then(|| "w1:p8".into())
        }
        async fn run(&self, argv: Vec<String>) -> Option<Ran> {
            let line = argv[1..].join(" ");
            self.log.lock().unwrap().push(line.clone());
            let stdout = match argv.get(1..3) {
                Some([a, b]) if a == "pane" && b == "get" => {
                    json!({"result": {"pane": {"pane_id": "w1:p8", "tab_id": "w1:t2",
                        "workspace_id": "w1"}}})
                }
                Some([a, b]) if a == "pane" && b == "list" => json!({"result": {"panes": [
                    {"pane_id": "w1:p8", "tab_id": "w1:t2", "agent": "codex"}]}}),
                Some([a, b]) if a == "pane" && b == "layout" => {
                    json!({"result": {"layout": {"area": {"width": self.width, "height": 40}}}})
                }
                Some([a, b]) if a == "pane" && b == "split" => {
                    json!({"result": {"pane": {"pane_id": "w1:p9"}}})
                }
                _ => json!({"result": {}}),
            };
            Some(Ran {
                code: 0,
                stdout: stdout.to_string(),
            })
        }
        fn engine(&self) -> Option<String> {
            Some("/usr/local/bin/csr-engine".into())
        }
    }

    #[test]
    fn milestone_t1_5_herdr_split_at_108_columns() {
        let tab = Tab {
            width: 108,
            log: Mutex::default(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let opened = runtime.block_on(open_herdr_pane("codex:01a22d07", &tab, "/repo", true));
        let log = tab.log.lock().unwrap().clone();
        assert!(opened, "a 108-column tab gets the pane: {log:?}");
        assert!(log.iter().any(|l| l.starts_with("pane split --pane w1:p8")));
        assert!(log.iter().any(|l| l == "pane rename w1:p9 CSR"));
        assert!(log
            .iter()
            .any(|l| l.contains("companion pane --repo /repo --watch --sid codex:01a22d07")));
    }

    /// The seat finder never seats a headless worker in the pane its driver's id names.
    #[test]
    fn e_inherited_pane_of_another_session_is_not_a_seat() {
        struct Fake;
        impl Herdr for Fake {
            fn env(&self, name: &str) -> Option<String> {
                match name {
                    "HERDR_PANE_ID" => Some("w1:p8".into()),
                    "HERDR_SOCKET_PATH" => Some("/h/one.sock".into()),
                    _ => None,
                }
            }
            fn sockets(&self) -> Vec<PathBuf> {
                vec![PathBuf::from("/h/one.sock")]
            }
            fn run(&self, _: &Path, _: &[&str]) -> Option<String> {
                Some(
                    json!({"result": {"panes": [
                        {"pane_id": "w1:p8", "tab_id": "w1:t2", "agent": "claude",
                         "agent_session": {"value": "e8804001"}, "cwd": "/repo"},
                        {"pane_id": "w3:p1", "tab_id": "w3:t1", "agent": "codex",
                         "cwd": "/repo"}]}})
                    .to_string(),
                )
            }
        }
        let seat = find(Provider::Codex, "01a22d07", "/repo", true, &Fake);
        assert_eq!(
            seat,
            Some(Seat {
                socket: "/h/one.sock".into(),
                pane: "w3:p1".into()
            }),
            "the driver's pane is skipped; the one Codex pane in this cwd is the seat"
        );
    }
}
