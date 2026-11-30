//! Tests for `pane_seat.rs` and the 108-column herdr split (NEWSESSION1, design Appendix B: T18,
//! T19). Owner: worker T. herdr is reached only through `Herdr` / `Outside`, so every test
//! brings JSON fixtures and none talks to a live herdr.
//!
//! The JSON shapes are the real ones, captured read-only from herdr 0.9.5 on 2026-11-30
//! (`herdr agent list`, `pane list --workspace`, `pane get`, `pane layout`), with session ids
//! replaced. A Claude pane is as captured. A Codex pane has the same fields with `agent` and
//! `agent_session.source` naming codex: **synthetic**, because no Codex TUI pane was live (design
//! C6 and A7 are still open). The fake answers `agent list`, `pane list` (with or without
//! `--workspace`) and `pane get <id>`; it never asserts a call sequence, which is E's to choose.
use super::*;
use crate::companion::app::pane_cmd::{open_herdr_pane, Outside, Ran};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex};

fn sock(name: &str) -> PathBuf {
    PathBuf::from(format!("/herdr/sessions/{name}/herdr.sock"))
}

/// One pane as herdr lists it. `agent` is `claude` or `codex`; none for a plain shell or the CSR pane.
fn pane(
    id: &str,
    tab: &str,
    agent: Option<(&str, Option<&str>)>,
    cwd: &str,
    label: Option<&str>,
) -> Value {
    let workspace = id.split(':').next().unwrap();
    let mut p = json!({
        "agent_status": if agent.is_some() { "done" } else { "unknown" },
        "cwd": cwd, "foreground_cwd": cwd, "focused": false, "pane_id": id, "revision": 1,
        "scroll": {"max_offset_from_bottom": 0, "offset_from_bottom": 0, "viewport_rows": 30},
        "tab_id": tab, "terminal_id": format!("term_{id}"), "workspace_id": workspace
    });
    if let Some((name, session)) = agent {
        p["agent"] = json!(name);
        if let Some(sid) = session {
            p["agent_session"] = json!({"agent": name, "kind": "id", "source": format!("herdr:{name}"), "value": sid});
        }
    }
    if let Some(label) = label {
        p["label"] = json!(label);
        p["terminal_title"] = json!(label);
    }
    p
}

#[derive(Default)]
struct Fake {
    env: HashMap<String, String>,
    sockets: Vec<PathBuf>,
    panes: HashMap<PathBuf, Vec<Value>>,
    asked: Mutex<Vec<String>>,
}

impl Fake {
    fn with(mut self, socket: &str, panes: Vec<Value>) -> Self {
        self.sockets.push(sock(socket));
        self.panes.insert(sock(socket), panes);
        self
    }
    fn with_env(mut self, k: &str, v: &str) -> Self {
        self.env.insert(k.into(), v.into());
        self
    }
}

impl Herdr for Fake {
    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned()
    }
    fn sockets(&self) -> Vec<PathBuf> {
        self.sockets.clone()
    }
    fn run(&self, socket: &Path, args: &[&str]) -> Option<String> {
        self.asked.lock().unwrap().push(args.join(" "));
        let panes = self.panes.get(socket)?;
        match args {
            ["agent", "list", ..] => {
                let agents: Vec<_> = panes.iter().filter(|p| p.get("agent").is_some()).collect();
                Some(json!({"id": "cli:agent:list", "result": {"agents": agents, "type": "agent_list"}}).to_string())
            }
            ["pane", "list", ..] => Some(
                json!({"id": "cli:pane:list", "result": {"panes": panes, "type": "pane_list"}})
                    .to_string(),
            ),
            ["pane", "get", id, ..] => {
                let found = panes.iter().find(|p| p["pane_id"] == *id)?;
                Some(
                    json!({"id": "cli:pane:get", "result": {"pane": found, "type": "pane_info"}})
                        .to_string(),
                )
            }
            _ => None,
        }
    }
}

const CWD: &str = "/Users/dev/projects/repo";

// ---- T18: the seat finder ------------------------------------------------------------------

#[test]
fn the_hooks_own_env_with_a_tty_wins() {
    let herdr = Fake::default()
        .with_env("HERDR_PANE_ID", "w1:p8")
        .with_env("HERDR_SOCKET_PATH", sock("a").to_str().unwrap())
        .with(
            "a",
            vec![pane(
                "w1:p8",
                "w1:t2",
                Some(("claude", Some("sess-own"))),
                CWD,
                None,
            )],
        )
        .with(
            "b",
            vec![pane(
                "w2:p1",
                "w2:t1",
                Some(("claude", Some("sess-other"))),
                CWD,
                None,
            )],
        );
    // Socket b holds another claude pane in the same cwd: the process's own pane still wins
    // (and the env agrees with herdr: w1:p8 is this session's pane).
    let seat = find(Provider::Claude, "sess-own", CWD, true, &herdr).expect("a seat");
    assert_eq!(
        seat,
        Seat {
            socket: sock("a"),
            pane: "w1:p8".into()
        }
    );
}

#[test]
fn a_daemons_env_is_ignored_when_the_agent_process_has_no_tty() {
    // Codex 0.172 runs hooks in a shared daemon: its env names some other pane (design M4, C6).
    let herdr = Fake::default()
        .with_env("HERDR_PANE_ID", "w1:p8")
        .with_env("HERDR_SOCKET_PATH", sock("a").to_str().unwrap())
        .with(
            "a",
            vec![
                pane(
                    "w1:p8",
                    "w1:t2",
                    Some(("claude", Some("sess-driver"))),
                    CWD,
                    None,
                ),
                pane(
                    "w1:p3",
                    "w1:t3",
                    Some(("codex", Some("sess-codex"))),
                    CWD,
                    None,
                ),
            ],
        );
    let seat = find(Provider::Codex, "sess-codex", CWD, false, &herdr).expect("a seat");
    assert_eq!(
        seat.pane, "w1:p3",
        "never the driver's pane from the daemon's env"
    );
    assert_eq!(seat.socket, sock("a"));
}

#[test]
fn a_match_by_agent_session_picks_the_socket_that_has_it() {
    let herdr = Fake::default()
        .with(
            "a",
            vec![pane(
                "w1:p1",
                "w1:t1",
                Some(("codex", Some("someone-else"))),
                CWD,
                None,
            )],
        )
        .with(
            "b",
            vec![pane(
                "w4:p2",
                "w4:t1",
                Some(("codex", Some("sess-codex"))),
                "/elsewhere",
                None,
            )],
        );
    // The cwd differs: the session id alone decides.
    let seat = find(Provider::Codex, "sess-codex", CWD, false, &herdr).expect("a seat");
    assert_eq!(
        seat,
        Seat {
            socket: sock("b"),
            pane: "w4:p2".into()
        }
    );
    // An own-tty process with no herdr env falls through to the same lookup.
    let seat = find(Provider::Codex, "sess-codex", CWD, true, &herdr).expect("a seat");
    assert_eq!(seat.pane, "w4:p2");
}

#[test]
fn one_cwd_candidate_with_this_vendors_agent_is_taken() {
    // The session is unknown to herdr (no agent_session yet). One codex pane sits in this cwd.
    let herdr = Fake::default().with(
        "a",
        vec![
            pane("w3:p1", "w3:t1", Some(("codex", None)), CWD, None),
            pane("w3:p2", "w3:t2", Some(("codex", None)), "/other/repo", None),
            pane(
                "w3:p3",
                "w3:t3",
                Some(("claude", Some("sess-claude"))),
                CWD,
                None,
            ),
            pane("w3:p4", "w3:t4", None, CWD, None),
        ],
    );
    let seat = find(Provider::Codex, "sess-codex", CWD, false, &herdr).expect("one candidate");
    assert_eq!(
        seat,
        Seat {
            socket: sock("a"),
            pane: "w3:p1".into()
        }
    );
}

#[test]
fn two_cwd_candidates_give_no_seat() {
    let herdr = Fake::default().with(
        "a",
        vec![
            pane("w3:p1", "w3:t1", Some(("codex", None)), CWD, None),
            pane("w3:p2", "w3:t2", Some(("codex", None)), CWD, None),
        ],
    );
    assert_eq!(
        find(Provider::Codex, "sess-codex", CWD, false, &herdr),
        None
    );
    // Two candidates across two sockets are two candidates too.
    let herdr = Fake::default()
        .with(
            "a",
            vec![pane("w3:p1", "w3:t1", Some(("codex", None)), CWD, None)],
        )
        .with(
            "b",
            vec![pane("w5:p1", "w5:t1", Some(("codex", None)), CWD, None)],
        );
    assert_eq!(
        find(Provider::Codex, "sess-codex", CWD, false, &herdr),
        None
    );
}

#[test]
fn a_tab_that_already_has_a_csr_pane_gets_no_second_pane() {
    let csr = pane("w3:p9", "w3:t1", None, CWD, Some("CSR"));
    let herdr = Fake::default().with(
        "a",
        vec![
            pane("w3:p1", "w3:t1", Some(("codex", None)), CWD, None),
            csr.clone(),
        ],
    );
    assert_eq!(
        find(Provider::Codex, "sess-codex", CWD, false, &herdr),
        None
    );
    // Control: the same candidate in a tab with no CSR pane is seated.
    let herdr = Fake::default().with(
        "a",
        vec![
            pane("w3:p1", "w3:t1", Some(("codex", None)), CWD, None),
            pane("w3:p9", "w3:t2", None, CWD, Some("CSR")),
        ],
    );
    assert_eq!(
        find(Provider::Codex, "sess-codex", CWD, false, &herdr)
            .unwrap()
            .pane,
        "w3:p1"
    );
}

#[test]
fn outside_herdr_there_is_no_seat() {
    let herdr = Fake::default();
    assert_eq!(find(Provider::Codex, "sess-codex", CWD, true, &herdr), None);
    assert_eq!(find(Provider::Agy, "sess-agy", CWD, false, &herdr), None);
}

// ---- T19: the Claude seating rule at 108 columns -------------------------------------------

/// herdr as `open_herdr_pane` meets it (the `Outside` seam): pane w1:p8 in tab w1:t2 of workspace
/// w1, the tab `width` columns wide, no CSR pane yet. Records every command it is run with.
struct Tab {
    width: u64,
    ran: Mutex<Vec<Vec<String>>>,
}

#[async_trait]
#[allow(clippy::double_must_use)]
impl Outside for Tab {
    async fn shifts(&self, _cwd: &str, _sid: &str) -> Option<Value> {
        None
    }
    fn env(&self, name: &str) -> Option<String> {
        (name == "HERDR_PANE_ID").then(|| "w1:p8".to_owned())
    }
    async fn run(&self, argv: Vec<String>) -> Option<Ran> {
        self.ran.lock().unwrap().push(argv.clone());
        let me = pane(
            "w1:p8",
            "w1:t2",
            Some(("claude", Some("sess-claude"))),
            CWD,
            None,
        );
        let out = |v: Value| {
            Some(Ran {
                code: 0,
                stdout: v.to_string(),
            })
        };
        match argv
            .iter()
            .skip(1)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["pane", "get", _] => out(json!({"result": {"pane": me}})),
            ["pane", "list", ..] => out(json!({"result": {"panes": [me]}})),
            ["pane", "layout", ..] => out(json!({"result": {"layout": {
                "area": {"height": 32, "width": self.width, "x": 0, "y": 0}, "tab_id": "w1:t2"}}})),
            ["pane", "split", ..] => out(json!({"result": {"pane": {"pane_id": "w1:pG"}}})),
            _ => out(json!({})),
        }
    }
    fn engine(&self) -> Option<String> {
        Some("/usr/local/bin/csr-engine".into())
    }
}

fn splits(o: &Tab) -> usize {
    o.ran
        .lock()
        .unwrap()
        .iter()
        .filter(|a| {
            a.get(1).map(String::as_str) == Some("pane")
                && a.get(2).map(String::as_str) == Some("split")
        })
        .count()
}

#[tokio::test]
async fn t19_a_claude_session_splits_at_108_columns_today() {
    // Passes today: the Claude rule has no width gate. This is the rule the others join.
    let herdr = Tab {
        width: 108,
        ran: Mutex::new(Vec::new()),
    };
    assert!(open_herdr_pane("sess-claude", &herdr, CWD, false).await);
    assert_eq!(splits(&herdr), 1);
}

#[tokio::test]
async fn t19_an_automatic_codex_or_agy_pane_splits_at_108_columns_in_herdr() {
    // herdr's tabs on this Mac are 108 wide (design M2): the 144 gate refused every one.
    for width in [108, 80, 143] {
        let herdr = Tab {
            width,
            ran: Mutex::new(Vec::new()),
        };
        assert!(
            open_herdr_pane("sess-codex", &herdr, CWD, true).await,
            "an automatic agent splits at {width} columns"
        );
        assert_eq!(splits(&herdr), 1, "one CSR split at {width} columns");
    }
}
