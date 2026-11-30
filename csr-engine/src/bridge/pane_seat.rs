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
use crate::companion::app::pane_cmd::{Outside, Ran, Real as RealOutside};
use crate::process::CommandDeadline;
use async_trait::async_trait;
use serde_json::Value;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

/// The label of the CSR pane (`pane_cmd::LABEL`).
const CSR_LABEL: &str = "CSR";
/// What one herdr read may take inside a hook.
const HERDR_READ: Duration = Duration::from_millis(800);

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
    /// Run one herdr command against `socket` (for example `["pane", "list"]`); the stdout of
    /// a zero exit, or `None`.
    fn run(&self, socket: &Path, args: &[&str]) -> Option<String>;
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

/// Whether herdr's agent name is this vendor's. herdr names Claude `claude` and Codex `codex`
/// (herdr 0.9.5 `agent list`); agy's name is unverified (design A7), so the Antigravity forms
/// are accepted.
fn vendor_agent(provider: Provider, agent: &str) -> bool {
    let agent = agent.to_ascii_lowercase();
    match provider {
        Provider::Claude => agent == "claude",
        Provider::Codex => agent == "codex",
        Provider::Agy => agent == "agy" || agent.starts_with("antigravity"),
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

impl Herdr for RealHerdr {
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

    fn run(&self, socket: &Path, args: &[&str]) -> Option<String> {
        let out = std::process::Command::new(herdr_bin())
            .args(args)
            .env("HERDR_SOCKET_PATH", socket)
            .stdin(std::process::Stdio::null())
            .output_with_deadline(HERDR_READ)
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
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
