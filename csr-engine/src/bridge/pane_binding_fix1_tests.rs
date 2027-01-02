use super::*;
use crate::bridge::{
    codex::{handle_hook_with_chain_and_herdr, CodexHookInput},
    item::{ItemKind, Origin, Trust},
    pane_binding::CodexPaneBinding,
    store::{self, explicit_join, PublishRequest},
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
};

fn sock(name: &str) -> PathBuf {
    PathBuf::from(format!("/herdr/sessions/{name}/herdr.sock"))
}

#[allow(clippy::too_many_arguments)]
fn pane_json_with_source(
    agent: &str,
    id: &str,
    tab: &str,
    terminal_id: &str,
    cwd: &str,
    title: Option<&str>,
    status: &str,
    focused: bool,
    session: Option<(&str, &str, Option<&str>, &str)>,
) -> Value {
    let workspace = id.split(':').next().unwrap();
    let mut p = json!({
        "agent": agent,
        "agent_status": status,
        "cwd": cwd,
        "foreground_cwd": cwd,
        "focused": focused,
        "launch_pending": false,
        "pane_id": id,
        "revision": 1,
        "tab_id": tab,
        "terminal_id": terminal_id,
        "workspace_id": workspace,
    });
    if let Some(title) = title {
        p["terminal_title"] = json!(title);
    }
    if let Some((sess_agent, kind, source, sid)) = session {
        let mut obj = json!({
            "agent": sess_agent,
            "kind": kind,
            "value": sid,
        });
        if let Some(source) = source {
            obj["source"] = json!(source);
        }
        p["agent_session"] = obj;
    }
    p
}

#[allow(clippy::too_many_arguments)]
fn pane_json(
    agent: &str,
    id: &str,
    tab: &str,
    terminal_id: &str,
    cwd: &str,
    title: Option<&str>,
    status: &str,
    focused: bool,
    session: Option<(&str, &str, &str)>,
) -> Value {
    let default_source;
    let mapped = match session {
        Some((sess_agent, kind, sid)) => {
            default_source = format!("herdr:{sess_agent}");
            Some((sess_agent, kind, Some(default_source.as_str()), sid))
        }
        None => None,
    };
    pane_json_with_source(
        agent,
        id,
        tab,
        terminal_id,
        cwd,
        title,
        status,
        focused,
        mapped,
    )
}

#[allow(clippy::too_many_arguments)]
fn codex_pane_with_id(
    id: &str,
    tab: &str,
    terminal_id: &str,
    cwd: &str,
    title: Option<&str>,
    status: &str,
    focused: bool,
    sid: Option<&str>,
) -> Value {
    pane_json(
        "codex",
        id,
        tab,
        terminal_id,
        cwd,
        title,
        status,
        focused,
        sid.map(|s| ("codex", "id", s)),
    )
}

#[derive(Default)]
struct Fix1bHerdr {
    env: HashMap<String, String>,
    sockets: Vec<PathBuf>,
    panes: HashMap<PathBuf, Vec<Value>>,
    fail_agent_list: HashMap<PathBuf, bool>,
    not_running: HashSet<PathBuf>,
    raw_agent_list: HashMap<PathBuf, String>,
    sleep_per_call: Option<Duration>,
    sleep_by_socket: HashMap<PathBuf, Duration>,
    agent_get_override: Option<Value>,
    on_agent_list: Mutex<Option<Box<dyn FnMut() + Send>>>,
    on_agent_get: Mutex<Option<Box<dyn FnMut() + Send>>>,
    asked: Mutex<Vec<String>>,
}

impl Fix1bHerdr {
    fn with(mut self, socket: &str, panes: Vec<Value>) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.panes.insert(s, panes);
        self
    }

    fn with_server_not_running(mut self, socket: &str) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.not_running.insert(s);
        self
    }

    fn prompts_sent(&self) -> Vec<String> {
        self.asked
            .lock()
            .unwrap()
            .iter()
            .filter(|cmd| cmd.starts_with("agent prompt "))
            .cloned()
            .collect()
    }
}

impl Herdr for Fix1bHerdr {
    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned()
    }

    fn sockets(&self) -> Vec<PathBuf> {
        self.sockets.clone()
    }

    fn run(&self, socket: &Path, args: &[&str]) -> Option<String> {
        self.asked.lock().unwrap().push(args.join(" "));
        if args.first() == Some(&"agent") && args.get(1) == Some(&"list") {
            if self.fail_agent_list.get(socket).copied().unwrap_or(false) {
                return None;
            }
            if let Some(raw) = self.raw_agent_list.get(socket) {
                return Some(raw.clone());
            }
        }
        let panes = self.panes.get(socket)?;
        match args {
            ["agent", "read", ..] => Some(EMPTY_PROMPT.into()),
            ["agent", "list", ..] => {
                if let Some(cb) = self.on_agent_list.lock().unwrap().as_mut() {
                    cb();
                }
                let agents: Vec<_> = panes.iter().filter(|p| p.get("agent").is_some()).collect();
                Some(
                    json!({"id": "cli:agent:list", "result": {"agents": agents, "type": "agent_list"}})
                        .to_string(),
                )
            }
            ["agent", "get", id] => {
                if let Some(cb) = self.on_agent_get.lock().unwrap().as_mut() {
                    cb();
                }
                let found = self
                    .agent_get_override
                    .as_ref()
                    .or_else(|| panes.iter().find(|p| p["pane_id"] == *id))?;
                Some(json!({"result": {"agent": found, "type": "agent_info"}}).to_string())
            }
            ["agent", "prompt", id, _] => {
                let found = panes.iter().find(|p| p["pane_id"] == *id)?;
                Some(json!({"result": {"agent": found, "type": "agent_prompted"}}).to_string())
            }
            ["pane", "list", ..] => Some(
                json!({"id": "cli:pane:list", "result": {"panes": panes, "type": "pane_list"}})
                    .to_string(),
            ),
            _ => None,
        }
    }

    fn run_with_timeout(&self, socket: &Path, args: &[&str], timeout: Duration) -> Option<String> {
        match self.run_checked(socket, args, timeout) {
            HerdrOutput::Ok(out) => Some(out),
            HerdrOutput::ServerNotRunning | HerdrOutput::Failed => None,
        }
    }

    fn run_checked(&self, socket: &Path, args: &[&str], timeout: Duration) -> HerdrOutput {
        let cap = timeout.min(HERDR_READ);
        if cap.is_zero() {
            return HerdrOutput::Failed;
        }
        if let Some(delay) = self
            .sleep_by_socket
            .get(socket)
            .copied()
            .or(self.sleep_per_call)
        {
            if delay > cap {
                std::thread::sleep(cap);
                return HerdrOutput::Failed;
            }
            std::thread::sleep(delay);
        }
        if self.not_running.contains(socket) {
            self.asked.lock().unwrap().push(args.join(" "));
            return HerdrOutput::ServerNotRunning;
        }
        match self.run(socket, args) {
            Some(out) => HerdrOutput::Ok(out),
            None => HerdrOutput::Failed,
        }
    }
}

struct Rig {
    _dir: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    room: String,
    db: BridgeStore,
    sender: Origin,
}

impl Rig {
    fn new(codex_sessions: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let keep = dir.path().join("keep");
        crate::bridge::scope::set_enabled(
            &keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex],
        )
        .unwrap();
        let (room, worktree) =
            crate::bridge::scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2))
                .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let sender = Origin {
            provider: Provider::Claude,
            session: "claude-lead".into(),
            worktree: worktree.clone(),
        };
        explicit_join(&db, &room, &sender, None, 100.).unwrap();
        for sid in codex_sessions {
            let target = Origin {
                provider: Provider::Codex,
                session: (*sid).into(),
                worktree: worktree.clone(),
            };
            explicit_join(&db, &room, &target, None, 100.).unwrap();
        }
        Self {
            _dir: dir,
            keep,
            repo,
            room,
            db,
            sender,
        }
    }

    fn repo_str(&self) -> String {
        self.repo.to_string_lossy().into_owned()
    }

    fn write_rollout(&self, sid: &str, originator: &str) -> PathBuf {
        let rollout = self.repo.join(format!("rollout-{sid}.jsonl"));
        std::fs::write(
            &rollout,
            format!(
                "{}\n",
                json!({
                    "type": "session_meta",
                    "payload": {
                        "id": sid,
                        "cwd": self.repo,
                        "originator": originator,
                    }
                })
            ),
        )
        .unwrap();
        rollout
    }

    fn prompt_submit(&self, sid: &str, originator: &str, herdr: &dyn Herdr, now: f64) {
        let rollout = self.write_rollout(sid, originator);
        let mut out = Vec::new();
        handle_hook_with_chain_and_herdr(
            &self.keep,
            "prompt-submit",
            &CodexHookInput {
                session_id: Some(sid.into()),
                cwd: Some(self.repo_str()),
                prompt: Some("check status".into()),
                turn_id: Some(format!("turn-{now}")),
                transcript_path: Some(rollout.to_string_lossy().into_owned()),
                ..Default::default()
            },
            &[],
            Some(herdr),
            &mut out,
            now,
        )
        .unwrap();
    }

    fn stop(&self, sid: &str, herdr: &dyn Herdr, now: f64) {
        let mut out = Vec::new();
        handle_hook_with_chain_and_herdr(
            &self.keep,
            "stop",
            &CodexHookInput {
                session_id: Some(sid.into()),
                cwd: Some(self.repo_str()),
                turn_id: Some(format!("turn-{now}")),
                stop_hook_active: Some(false),
                ..Default::default()
            },
            &[],
            Some(herdr),
            &mut out,
            now,
        )
        .unwrap();
    }

    fn publish_ask(&self, to: &str, event_key: &str, now: f64) -> PublishOutcome {
        self.db
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: self.sender.clone(),
                    kind: ItemKind::Ask,
                    summary: "Check room".into(),
                    data: json!({}),
                    to: Some(to.into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: event_key.into(),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap()
    }
}

/// Fix 1c Test 2 (R2): Two Codex panes in the same cwd, one reporting S (bound) and the other
/// reporting T (bound), both wake their own pane.
#[test]
fn test_fix1c_2_two_codex_panes_same_cwd_both_wake_own_pane() {
    let rig = Rig::new(&["codex-s", "codex-t"]);
    let cwd = rig.repo_str();
    let herdr = Fix1bHerdr::default().with(
        "one",
        vec![
            codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Session S"),
                "idle",
                false,
                Some("codex-s"),
            ),
            codex_pane_with_id(
                "w5:p2",
                "w5:t2",
                "term_w5_p2",
                &cwd,
                Some("Session T"),
                "idle",
                false,
                Some("codex-t"),
            ),
        ],
    );

    rig.stop("codex-s", &herdr, 101.);
    rig.stop("codex-t", &herdr, 102.);
    assert!(
        pane_binding::get(&rig.db, "codex-s")
            .unwrap()
            .map(|b| b.pane_id)
            == Some("w5:p1".into()),
        "pane binding"
    );
    assert!(
        pane_binding::get(&rig.db, "codex-t")
            .unwrap()
            .map(|b| b.pane_id)
            == Some("w5:p2".into()),
        "pane binding"
    );

    let ask_s = rig.publish_ask("codex-s", "ask-1c-2s", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_s, &herdr, 103.),
        "submitted"
    );
    let ask_t = rig.publish_ask("codex-t", "ask-1c-2t", 104.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_t, &herdr, 104.),
        "submitted"
    );
    assert!(
        herdr.prompts_sent()
            == vec![
                format!(
                    "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                    ask_s.item.id
                ),
                format!(
                    "agent prompt w5:p2 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                    ask_t.item.id
                ),
            ],
        "pane binding"
    );
}

/// Fix 1c Test 3 (R3): Wake still succeeds after the bound pane's title and cwd both change,
/// provided `pane_id`, `terminal_id`, and reported S (`source == "herdr:codex"`) match.
#[test]
fn test_fix1c_3_title_and_cwd_change_still_wake_bound_pane() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let at_bind = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Original title"),
            "working",
            true,
            Some("codex-s"),
        )],
    );
    rig.prompt_submit("codex-s", "codex-tui", &at_bind, 101.);

    let after_move = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            "/tmp/completely-other-repo",
            Some("Renamed thread title"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );
    let ask = rig.publish_ask("codex-s", "ask-1c-3", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &after_move, 102.),
        "submitted"
    );
    assert!(
        after_move.prompts_sent()
            == vec![format!(
                "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                ask.item.id
            )],
        "pane binding"
    );
}

/// Fix 2 Test 1: Two sockets (one `server_not_running`, one live with an idle Codex pane
/// reporting the session) and no binding -> `submitted`.
#[test]
fn test_fix2_1_dead_socket_plus_live_codex_no_binding_submits() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let herdr = Fix1bHerdr::default().with_server_not_running("dead").with(
        "live",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );

    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    let ask = rig.publish_ask("codex-s", "ask-fix2-1", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &herdr, 101.),
        "submitted"
    );
    assert!(
        herdr.prompts_sent()
            == vec![format!(
                "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                ask.item.id
            )],
        "pane binding"
    );
}

/// Fix 2 Test 2: Bound Codex pane reported by herdr for the session, plus one
/// `server_not_running` socket -> `submitted`.
#[test]
fn test_fix2_2_dead_socket_plus_live_codex_with_binding_submits() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("live"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let herdr = Fix1bHerdr::default().with_server_not_running("dead").with(
        "live",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );
    let ask = rig.publish_ask("codex-s", "ask-fix2-2", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &herdr, 101.),
        "submitted"
    );
    assert!(
        herdr.prompts_sent()
            == vec![format!(
                "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                ask.item.id
            )],
        "pane binding"
    );
}
