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

    fn with_failed_agent_list(mut self, socket: &str) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.fail_agent_list.insert(s, true);
        self
    }

    fn with_server_not_running(mut self, socket: &str) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.not_running.insert(s);
        self
    }

    fn with_unlisted_server_not_running(mut self, socket: &str) -> Self {
        self.not_running.insert(sock(socket));
        self
    }

    fn with_raw_agent_list(mut self, socket: &str, raw: impl Into<String>) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.raw_agent_list.insert(s, raw.into());
        self
    }

    fn with_env(mut self, k: &str, v: &str) -> Self {
        self.env.insert(k.into(), v.into());
        self
    }

    fn with_sleep_per_call(mut self, delay: Duration) -> Self {
        self.sleep_per_call = Some(delay);
        self
    }

    fn with_slow_socket(mut self, socket: &str, delay: Duration) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.sleep_by_socket.insert(s, delay);
        self
    }

    fn with_agent_get_override(mut self, pane: Value) -> Self {
        self.agent_get_override = Some(pane);
        self
    }

    fn with_on_agent_list(self, hook: impl FnMut() + Send + 'static) -> Self {
        *self.on_agent_list.lock().unwrap() = Some(Box::new(hook));
        self
    }

    fn with_on_agent_get(self, hook: impl FnMut() + Send + 'static) -> Self {
        *self.on_agent_get.lock().unwrap() = Some(Box::new(hook));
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

    fn session_end(&self, sid: &str, herdr: Option<&dyn Herdr>, now: f64) {
        let mut out = Vec::new();
        handle_hook_with_chain_and_herdr(
            &self.keep,
            "session-end",
            &CodexHookInput {
                session_id: Some(sid.into()),
                cwd: Some(self.repo_str()),
                ..Default::default()
            },
            &[],
            herdr,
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

/// Test 1: S runs outside herdr and fires prompt-submit and stop; the lone Codex pane in
/// S's folder reports `agent_session` of another session T. Result: no binding for S,
/// T's binding stays intact, wake(S) => `no_verified_target`, wake(T) => `submitted`.
#[test]
fn test_fix1b_1_blocker_pane_reports_other_session_t() {
    let rig = Rig::new(&["codex-t", "codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-t".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Session T".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let herdr = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Session T"),
            "idle",
            false,
            Some("codex-t"),
        )],
    );

    rig.prompt_submit("codex-s", "codex-tui", &herdr, 105.);
    rig.stop("codex-s", &herdr, 106.);

    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(
        pane_binding::get(&rig.db, "codex-t")
            .unwrap()
            .map(|b| b.pane_id)
            == Some("w5:p1".to_owned()),
        "pane binding"
    );

    let ask_s = rig.publish_ask("codex-s", "ask-s", 107.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_s, &herdr, 107.),
        "no_verified_target"
    );
    assert!(herdr.prompts_sent().is_empty());

    let ask_t = rig.publish_ask("codex-t", "ask-t", 108.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_t, &herdr, 108.),
        "submitted"
    );
    assert_eq!(herdr.prompts_sent().len(), 1);
}

/// Test 2: Same as Test 1 with `agent_session` ABSENT on the lone Codex pane.
/// No binding for S, T's existing binding stays intact, wake(S) => `no_verified_target`.
/// (Failed on `63936c22` before the fix.)
#[test]
fn test_fix1b_2_blocker_pane_has_absent_agent_session() {
    let rig = Rig::new(&["codex-t", "codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-t".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Session T".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let herdr = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Session T"),
            "idle",
            false,
            None,
        )],
    );

    rig.prompt_submit("codex-s", "codex-tui", &herdr, 105.);
    rig.stop("codex-s", &herdr, 106.);

    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(
        pane_binding::get(&rig.db, "codex-t")
            .unwrap()
            .map(|b| b.pane_id)
            == Some("w5:p1".to_owned()),
        "pane binding"
    );

    let ask_s = rig.publish_ask("codex-s", "ask-s", 107.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_s, &herdr, 107.),
        "no_verified_target"
    );
    assert!(herdr.prompts_sent().is_empty());
}

/// Test 3: `agent_session` is absent at `prompt-submit` (nothing bound) and appears as
/// `value == S` at `stop` (bound at stop, wake for S is sent).
#[test]
fn test_fix1b_3_absent_at_prompt_submit_reported_at_stop_binds_and_wakes() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let at_start = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("⠋ Session S"),
            "working",
            true,
            None,
        )],
    );
    rig.prompt_submit("codex-s", "codex-tui", &at_start, 101.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );

    let at_stop = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Session S"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );
    rig.stop("codex-s", &at_stop, 102.);
    let binding = pane_binding::get(&rig.db, "codex-s")
        .unwrap()
        .expect("stop with reported agent_session must bind");
    assert_eq!(binding.pane_id, "w5:p1");
    assert!(binding.terminal_title == "Session S", "pane binding");

    let ask = rig.publish_ask("codex-s", "ask-3", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &at_stop, 103.),
        "submitted"
    );
    assert_eq!(at_stop.prompts_sent().len(), 1);
}

/// Test 4: `agent_session` already reports `value == S` at `prompt-submit` -> bound at `prompt-submit`.
#[test]
fn test_fix1b_4_reported_at_prompt_submit_binds_immediately() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let herdr = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Session S"),
            "working",
            true,
            Some("codex-s"),
        )],
    );
    rig.prompt_submit("codex-s", "codex-tui", &herdr, 101.);
    let binding = pane_binding::get(&rig.db, "codex-s")
        .unwrap()
        .expect("prompt-submit with reported agent_session must bind immediately");
    assert_eq!(binding.pane_id, "w5:p1");
    assert_eq!(binding.terminal_id, "term_w5_p1");
}

/// Test 5: Two panes reporting `value == S` (same socket or across sockets): no binding
/// written and existing bindings untouched.
#[test]
fn test_fix1b_5_two_panes_reporting_same_session_do_not_bind() {
    let rig = Rig::new(&["codex-s", "codex-t"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-t".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "T".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let same_socket = Fix1bHerdr::default().with(
        "one",
        vec![
            codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("A"),
                "idle",
                false,
                Some("codex-s"),
            ),
            codex_pane_with_id(
                "w5:p2",
                "w5:t2",
                "term_w5_p2",
                "/tmp/other",
                Some("B"),
                "idle",
                false,
                Some("codex-s"),
            ),
        ],
    );
    rig.prompt_submit("codex-s", "codex-tui", &same_socket, 101.);
    rig.stop("codex-s", &same_socket, 102.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(pane_binding::get(&rig.db, "codex-t").unwrap().is_some());

    let cross_socket = Fix1bHerdr::default()
        .with(
            "one",
            vec![codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("A"),
                "idle",
                false,
                Some("codex-s"),
            )],
        )
        .with(
            "two",
            vec![codex_pane_with_id(
                "w2:p1",
                "w2:t1",
                "term_w2_p1",
                "/tmp/other",
                Some("B"),
                "idle",
                false,
                Some("codex-s"),
            )],
        );
    rig.prompt_submit("codex-s", "codex-tui", &cross_socket, 103.);
    rig.stop("codex-s", &cross_socket, 104.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(pane_binding::get(&rig.db, "codex-t").unwrap().is_some());
}

/// Test 6: `agent_session` with `kind` other than `id`, or `agent` other than `codex`,
/// with the same `value == S`: no binding.
#[test]
fn test_fix1b_6_wrong_kind_or_wrong_agent_does_not_bind() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let bad_candidates = [
        pane_json(
            "codex",
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Wrong kind"),
            "idle",
            false,
            Some(("codex", "path", "codex-s")),
        ),
        pane_json(
            "codex",
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Wrong inner agent"),
            "idle",
            false,
            Some(("claude", "id", "codex-s")),
        ),
        pane_json(
            "claude",
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Wrong outer agent"),
            "idle",
            false,
            Some(("codex", "id", "codex-s")),
        ),
    ];

    for (idx, pane) in bad_candidates.into_iter().enumerate() {
        let herdr = Fix1bHerdr::default().with("one", vec![pane]);
        let now = 100. + idx as f64 * 5.;
        rig.prompt_submit("codex-s", "codex-tui", &herdr, now);
        rig.stop("codex-s", &herdr, now + 1.);
        assert!(
            pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
            "pane binding"
        );
    }
}

/// Test 7: At wake time, a bound pane that now reports another id OR reports no
/// `agent_session` at all is refused (`target_changed`), and nothing is sent.
#[test]
fn test_fix1b_7_wake_refuses_other_id_or_absent_agent_session() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let other_id = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "idle",
            false,
            Some("codex-other"),
        )],
    );
    let ask1 = rig.publish_ask("codex-s", "ask-7a", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask1, &other_id, 101.),
        "target_changed"
    );
    assert!(other_id.prompts_sent().is_empty());

    let absent_id = Fix1bHerdr::default().with(
        "one",
        vec![codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "idle",
            false,
            None,
        )],
    );
    let ask2 = rig.publish_ask("codex-s", "ask-7b", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask2, &absent_id, 102.),
        "target_changed"
    );
    assert!(absent_id.prompts_sent().is_empty());
}

/// Test 8 (N2): `agent list` fails on one socket at bind time and at wake time ->
/// nothing bound, wake refused (`no_verified_target`).
#[test]
fn test_fix1b_8_n2_failed_socket_refuses_bind_and_wake() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let herdr = Fix1bHerdr::default()
        .with(
            "one",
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
        )
        .with_failed_agent_list("two");

    rig.prompt_submit("codex-s", "codex-tui", &herdr, 100.);
    rig.stop("codex-s", &herdr, 101.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );

    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd,
            bound_at: 102.,
        },
    )
    .unwrap();
    let ask = rig.publish_ask("codex-s", "ask-8", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &herdr, 103.),
        "no_verified_target"
    );
    assert!(herdr.prompts_sent().is_empty());
}

/// Test 9 (N3): If the binding row is removed or changed between the first read and the
/// prompt send, `wake_addressed` refuses and sends nothing.
#[test]
fn test_fix1b_9_n3_binding_removed_or_changed_before_send_refuses() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let db_path = rig.db.path().to_path_buf();
    let delete_mid_wake = Fix1bHerdr::default()
        .with(
            "one",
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
        )
        .with_on_agent_get(move || {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            pane_binding::unbind_conn(&conn, "codex-s").unwrap();
        });
    let ask1 = rig.publish_ask("codex-s", "ask-9a", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask1, &delete_mid_wake, 101.),
        "no_verified_target"
    );
    assert!(delete_mid_wake.prompts_sent().is_empty());

    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 102.,
        },
    )
    .unwrap();
    let db_path2 = rig.db.path().to_path_buf();
    let cwd2 = cwd.clone();
    let rebind_mid_wake = Fix1bHerdr::default()
        .with(
            "one",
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
        )
        .with_on_agent_get(move || {
            let db2 = BridgeStore::open(&db_path2).unwrap();
            pane_binding::bind(
                &db2,
                &CodexPaneBinding {
                    session: "codex-s".into(),
                    socket: sock("one"),
                    pane_id: "w5:p9".into(),
                    terminal_id: "term_w5_p9".into(),
                    terminal_title: "Moved".into(),
                    cwd: cwd2.clone(),
                    bound_at: 103.,
                },
            )
            .unwrap();
        });
    let ask2 = rig.publish_ask("codex-s", "ask-9b", 104.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask2, &rebind_mid_wake, 104.),
        "target_changed"
    );
    assert!(rebind_mid_wake.prompts_sent().is_empty());
}

/// Test 10 (N1): A hung/slow herdr across multiple sockets is bounded by the hook's 1.5 s
/// total budget and binds nothing.
#[test]
fn test_fix1b_10_n1_sleeping_herdr_returns_inside_budget_and_binds_nothing() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let slow_herdr = Fix1bHerdr::default()
        .with_sleep_per_call(Duration::from_secs(5))
        .with(
            "one",
            vec![codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Work"),
                "working",
                true,
                Some("codex-s"),
            )],
        )
        .with("two", vec![])
        .with("three", vec![]);

    let started = Instant::now();
    rig.prompt_submit("codex-s", "codex-tui", &slow_herdr, 101.);
    let elapsed_prompt = started.elapsed();
    assert!(
        elapsed_prompt < Duration::from_millis(2200),
        "prompt-submit exceeded its time budget"
    );
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );

    let started_stop = Instant::now();
    rig.stop("codex-s", &slow_herdr, 102.);
    let elapsed_stop = started_stop.elapsed();
    assert!(
        elapsed_stop < Duration::from_millis(2200),
        "stop exceeded its time budget"
    );
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
}

/// Test 11 (N4): With `CSR_NO_CODEX_PANE_BINDING=1`, prompt-submit and stop bind nothing,
/// session-end deletes nothing, and wake_addressed skips the binding fallback.
#[test]
fn test_fix1b_11_kill_switch_no_bind_no_delete_no_fallback() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let disabled = Fix1bHerdr::default()
        .with_env("CSR_NO_CODEX_PANE_BINDING", "1")
        .with(
            "one",
            vec![codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Work"),
                "idle",
                false,
                None,
            )],
        );

    rig.prompt_submit("codex-s", "codex-tui", &disabled, 100.);
    rig.stop("codex-s", &disabled, 101.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(disabled.asked.lock().unwrap().is_empty());

    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd,
            bound_at: 102.,
        },
    )
    .unwrap();

    let ask = rig.publish_ask("codex-s", "ask-11", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &disabled, 103.),
        "no_verified_target"
    );
    assert!(disabled.prompts_sent().is_empty());

    rig.session_end("codex-s", Some(&disabled), 104.);
    assert!(pane_binding::get(&rig.db, "codex-s").unwrap().is_some());
}

/// Test 12 (N5): `find` restores 10.1.4 exact cwd comparison for Claude and agy pane-splits.
#[test]
fn test_fix1b_12_n5_find_restores_10_1_4_exact_cwd_for_claude_and_agy() {
    let herdr = Fix1bHerdr::default().with(
        "one",
        vec![
            json!({
                "pane_id": "w1:p1",
                "tab_id": "w1:t1",
                "agent": "claude",
                "cwd": "/repo",
                "foreground_cwd": "/repo",
            }),
            json!({
                "pane_id": "w2:p1",
                "tab_id": "w2:t1",
                "agent": "agy",
                "cwd": "/repo",
                "foreground_cwd": "/repo",
            }),
        ],
    );

    assert_eq!(find(Provider::Claude, "c1", "/repo/", false, &herdr), None);
    assert_eq!(find(Provider::Agy, "a1", "/repo/", false, &herdr), None);
    assert_eq!(
        find(Provider::Claude, "c1", "/repo", false, &herdr),
        Some(Seat {
            socket: sock("one"),
            pane: "w1:p1".into()
        })
    );
    assert_eq!(
        find(Provider::Agy, "a1", "/repo", false, &herdr),
        Some(Seat {
            socket: sock("one"),
            pane: "w2:p1".into()
        })
    );
}

/// Fix 1c Test 1 (R4): A pane reporting S with `source` other than `"herdr:codex"` (or absent)
/// refuses both bind and wake.
#[test]
fn test_fix1c_1_wrong_source_refuses_bind_and_wake() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let bad_sources = [
        pane_json_with_source(
            "codex",
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Wrong source"),
            "idle",
            false,
            Some(("codex", "id", Some("other:codex"), "codex-s")),
        ),
        pane_json_with_source(
            "codex",
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Missing source"),
            "idle",
            false,
            Some(("codex", "id", None, "codex-s")),
        ),
    ];

    for (idx, pane) in bad_sources.iter().enumerate() {
        let herdr = Fix1bHerdr::default().with("one", vec![pane.clone()]);
        let now = 100. + idx as f64 * 5.;
        rig.prompt_submit("codex-s", "codex-tui", &herdr, now);
        rig.stop("codex-s", &herdr, now + 1.);
        assert!(
            pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
            "pane binding"
        );
    }

    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd,
            bound_at: 120.,
        },
    )
    .unwrap();

    for (idx, pane) in bad_sources.into_iter().enumerate() {
        let herdr = Fix1bHerdr::default().with("one", vec![pane]);
        let now = 130. + idx as f64;
        let ask = rig.publish_ask("codex-s", &format!("ask-1c-1-{idx}"), now);
        assert_eq!(
            wake_addressed(&rig.keep, &rig.db, &ask, &herdr, now),
            "target_changed"
        );
        assert!(herdr.prompts_sent().is_empty());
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

/// Fix 1c Test 4: Wake when two panes report S returns `ambiguous_target` and sends nothing.
#[test]
fn test_fix1c_4_two_panes_reporting_same_session_returns_ambiguous_target() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "A".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let same_socket_dup = Fix1bHerdr::default().with(
        "one",
        vec![
            codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("A"),
                "idle",
                false,
                Some("codex-s"),
            ),
            codex_pane_with_id(
                "w5:p2",
                "w5:t2",
                "term_w5_p2",
                "/tmp/other",
                Some("B"),
                "idle",
                false,
                Some("codex-s"),
            ),
        ],
    );
    let ask1 = rig.publish_ask("codex-s", "ask-1c-4a", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask1, &same_socket_dup, 101.),
        "ambiguous_target"
    );
    assert!(same_socket_dup.prompts_sent().is_empty());

    let cross_socket_dup = Fix1bHerdr::default()
        .with(
            "one",
            vec![codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("A"),
                "idle",
                false,
                Some("codex-s"),
            )],
        )
        .with(
            "two",
            vec![codex_pane_with_id(
                "w2:p1",
                "w2:t1",
                "term_w2_p1",
                "/tmp/other",
                Some("B"),
                "idle",
                false,
                Some("codex-s"),
            )],
        );
    let ask2 = rig.publish_ask("codex-s", "ask-1c-4b", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask2, &cross_socket_dup, 102.),
        "ambiguous_target"
    );
    assert!(cross_socket_dup.prompts_sent().is_empty());
}

/// Fix 1c Test 5: Pane reports S on the list read and T on the second read (`agent get`):
/// refused (`target_changed`), nothing sent.
#[test]
fn test_fix1c_5_second_read_session_swap_refuses_wake() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let swapped = Fix1bHerdr::default()
        .with(
            "one",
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
        )
        .with_agent_get_override(codex_pane_with_id(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "idle",
            false,
            Some("codex-t"),
        ));
    let ask = rig.publish_ask("codex-s", "ask-1c-5", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask, &swapped, 101.),
        "target_changed"
    );
    assert!(swapped.prompts_sent().is_empty());
}

/// Fix 1c R5: In Codex `stop`, urgent output is written and flushed BEFORE herdr bind runs.
#[test]
fn test_fix1c_r5_stop_writes_urgent_output_before_herdr_bind() {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct FlushTracker {
        buf: Vec<u8>,
        flushed: Arc<AtomicBool>,
    }

    impl Write for FlushTracker {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.buf.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if !self.buf.is_empty() {
                self.flushed.store(true, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    rig.db
        .publish(
            PublishRequest {
                room: rig.room.clone(),
                origin: rig.sender.clone(),
                kind: ItemKind::Ask,
                summary: "Urgent stop check".into(),
                data: json!({"urgent": true}),
                to: Some("codex-s".into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "ask-1c-r5".into(),
                caused_by: None,
                observed_at: 101.,
                ttl_secs: None,
            },
            Some(&rig.keep),
        )
        .unwrap();

    let flushed = Arc::new(AtomicBool::new(false));
    let saw_flushed_at_bind = Arc::new(AtomicBool::new(false));
    let flushed_check = Arc::clone(&flushed);
    let saw_check = Arc::clone(&saw_flushed_at_bind);
    let herdr = Fix1bHerdr::default()
        .with(
            "one",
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
        )
        .with_on_agent_list(move || {
            saw_check.store(flushed_check.load(Ordering::SeqCst), Ordering::SeqCst);
        });

    let mut tracker = FlushTracker {
        buf: Vec::new(),
        flushed,
    };
    let did_output = handle_hook_with_chain_and_herdr(
        &rig.keep,
        "stop",
        &CodexHookInput {
            session_id: Some("codex-s".into()),
            cwd: Some(cwd),
            turn_id: Some("turn-r5".into()),
            stop_hook_active: Some(false),
            ..Default::default()
        },
        &[],
        Some(&herdr),
        &mut tracker,
        102.,
    )
    .unwrap();

    assert!(did_output, "urgent item must block stop");
    assert!(
        saw_flushed_at_bind.load(Ordering::SeqCst),
        "stop-urgent JSON output must be written and flushed before herdr bind runs"
    );
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_some(),
        "herdr bind still runs after stop-urgent output"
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

/// Fix 2 Test 3: Any other socket failure (timeout/failed read, bad JSON, missing `agents`
/// array, or non-`server_not_running` error) stays fail-closed (`no_verified_target`) both
/// without and with a binding.
#[test]
fn test_fix2_3_failed_or_bad_json_socket_stays_no_verified_target() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let live_pane = codex_pane_with_id(
        "w5:p1",
        "w5:t1",
        "term_w5_p1",
        &cwd,
        Some("Work"),
        "idle",
        false,
        Some("codex-s"),
    );

    let cases = [
        Fix1bHerdr::default()
            .with_failed_agent_list("dead-fail")
            .with("live", vec![live_pane.clone()]),
        Fix1bHerdr::default()
            .with_raw_agent_list("bad-json", "{not valid json")
            .with("live", vec![live_pane.clone()]),
        Fix1bHerdr::default()
            .with_raw_agent_list("no-agents", r#"{"id":"cli:agent:list","result":{}}"#)
            .with("live", vec![live_pane.clone()]),
        Fix1bHerdr::default()
            .with_raw_agent_list(
                "other-err",
                r#"{"id":"cli:agent:list","error":{"code":"protocol_mismatch","message":"restart"}}"#,
            )
            .with("live", vec![live_pane.clone()]),
    ];

    for (idx, herdr) in cases.iter().enumerate() {
        let now = 101. + idx as f64;
        let ask = rig.publish_ask("codex-s", &format!("ask-fix2-3a-{idx}"), now);
        assert_eq!(
            wake_addressed(&rig.keep, &rig.db, &ask, herdr, now),
            "no_verified_target"
        );
        assert!(herdr.prompts_sent().is_empty());
    }

    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("live"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd,
            bound_at: 110.,
        },
    )
    .unwrap();

    for (idx, herdr) in cases.iter().enumerate() {
        let now = 111. + idx as f64;
        let ask = rig.publish_ask("codex-s", &format!("ask-fix2-3b-{idx}"), now);
        assert_eq!(
            wake_addressed(&rig.keep, &rig.db, &ask, herdr, now),
            "no_verified_target"
        );
        assert!(herdr.prompts_sent().is_empty());
    }
}

/// Fix 2 Test 4: When the binding's own socket is `server_not_running` (whether listed in
/// `herdr.sockets()` or only reached via `binding.socket`), wake returns `target_changed`.
#[test]
fn test_fix2_4_binding_own_socket_not_running_returns_target_changed() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("dead-own"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();

    let unrelated = codex_pane_with_id(
        "w9:p1",
        "w9:t1",
        "term_w9_p1",
        &cwd,
        Some("Other"),
        "idle",
        false,
        Some("codex-other"),
    );

    let listed_dead = Fix1bHerdr::default()
        .with_server_not_running("dead-own")
        .with("live", vec![unrelated.clone()]);
    let ask1 = rig.publish_ask("codex-s", "ask-fix2-4a", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask1, &listed_dead, 101.),
        "target_changed"
    );
    assert!(listed_dead.prompts_sent().is_empty());

    let unlisted_dead = Fix1bHerdr::default()
        .with_unlisted_server_not_running("dead-own")
        .with("live", vec![unrelated]);
    let ask2 = rig.publish_ask("codex-s", "ask-fix2-4b", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask2, &unlisted_dead, 102.),
        "target_changed"
    );
    assert!(unlisted_dead.prompts_sent().is_empty());
}

/// Fix 2 Test 5: A `server_not_running` socket plus two live sockets each reporting the
/// session still returns `ambiguous_target` and sends nothing (without and with a binding).
#[test]
fn test_fix2_5_dead_socket_plus_two_live_matching_sockets_stays_ambiguous() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let herdr = Fix1bHerdr::default()
        .with_server_not_running("dead")
        .with(
            "one",
            vec![codex_pane_with_id(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("A"),
                "idle",
                false,
                Some("codex-s"),
            )],
        )
        .with(
            "two",
            vec![codex_pane_with_id(
                "w6:p1",
                "w6:t1",
                "term_w6_p1",
                &cwd,
                Some("B"),
                "idle",
                false,
                Some("codex-s"),
            )],
        );

    let ask1 = rig.publish_ask("codex-s", "ask-fix2-5a", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask1, &herdr, 101.),
        "ambiguous_target"
    );
    assert!(herdr.prompts_sent().is_empty());

    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "A".into(),
            cwd,
            bound_at: 102.,
        },
    )
    .unwrap();
    let ask2 = rig.publish_ask("codex-s", "ask-fix2-5b", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask2, &herdr, 103.),
        "ambiguous_target"
    );
    assert!(herdr.prompts_sent().is_empty());
}

/// Fix 2 Test 6: `bind_codex_session_from_herdr` treats `server_not_running` as an empty
/// socket and binds the one matching live pane, while a timeout still fails closed.
#[test]
fn test_fix2_6_bind_ignores_not_running_socket_and_fails_closed_on_timeout() {
    let rig = Rig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let dead_plus_live = Fix1bHerdr::default().with_server_not_running("dead").with(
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

    rig.stop("codex-s", &dead_plus_live, 101.);
    let bound = pane_binding::get(&rig.db, "codex-s")
        .unwrap()
        .expect("dead socket must not block binding the live pane");
    assert_eq!(bound.socket, sock("live"));
    assert_eq!(bound.pane_id, "w5:p1");

    let rig2 = Rig::new(&["codex-t", "codex-existing"]);
    let cwd2 = rig2.repo_str();
    let existing = CodexPaneBinding {
        session: "codex-existing".into(),
        socket: sock("live"),
        pane_id: "w5:p2".into(),
        terminal_id: "term_w5_p2".into(),
        terminal_title: "Work".into(),
        cwd: cwd2.clone(),
        bound_at: 90.,
    };
    pane_binding::bind(&rig2.db, &existing).unwrap();

    let timeout_herdr = Fix1bHerdr::default()
        .with_slow_socket("slow", Duration::from_secs(5))
        .with(
            "live",
            vec![codex_pane_with_id(
                "w5:p2",
                "w5:t2",
                "term_w5_p2",
                &cwd2,
                Some("Work"),
                "idle",
                false,
                Some("codex-t"),
            )],
        );
    let ok = bind_codex_session_from_herdr(
        &rig2.db,
        "codex-t",
        &timeout_herdr,
        102.,
        Instant::now() + HOOK_HERDR_BUDGET,
    );
    assert!(!ok);
    assert!(
        pane_binding::get(&rig2.db, "codex-t").unwrap().is_none(),
        "pane binding"
    );
    assert!(
        pane_binding::get(&rig2.db, "codex-existing").unwrap() == Some(existing),
        "pane binding"
    );
}

/// Fix 2 Test 7: `classify_herdr_output` checks stderr then stdout on non-zero exit and
/// accepts only strict JSON with `error.code == "server_not_running"`.
#[cfg(unix)]
#[test]
fn test_fix2_7_classify_herdr_output_requires_exact_server_not_running_json() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Output;

    let make_out = |code: i32, stdout: &[u8], stderr: &[u8]| Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
    };

    let dead_json = br#"{"id":"cli:agent:list","error":{"code":"server_not_running","message":"no herdr server is running at /tmp/x/herdr.sock"}}"#;
    assert!(
        classify_herdr_output(&make_out(1, b"", dead_json)) == HerdrOutput::ServerNotRunning,
        "pane binding"
    );
    assert!(
        classify_herdr_output(&make_out(1, dead_json, b"")) == HerdrOutput::ServerNotRunning,
        "pane binding"
    );

    let other_code =
        br#"{"id":"cli:agent:list","error":{"code":"protocol_mismatch","message":"server_not_running"}}"#;
    assert!(
        classify_herdr_output(&make_out(1, b"", other_code)) == HerdrOutput::Failed,
        "pane binding"
    );
    assert!(
        classify_herdr_output(&make_out(1, dead_json, other_code)) == HerdrOutput::Failed,
        "pane binding"
    );
    assert!(
        classify_herdr_output(&make_out(1, b"", b"error: server_not_running"))
            == HerdrOutput::Failed,
        "pane binding"
    );
    assert!(
        classify_herdr_output(&make_out(1, b"", &[0xff, 0xfe, 0x80, b'{'])) == HerdrOutput::Failed,
        "pane binding"
    );
    let big_stderr = vec![b'x'; 1024 * 1024];
    assert!(
        classify_herdr_output(&make_out(1, b"", &big_stderr)) == HerdrOutput::Failed,
        "pane binding"
    );
    assert!(
        classify_herdr_output(&make_out(1, b"", b"")) == HerdrOutput::Failed,
        "pane binding"
    );
    assert!(
        classify_herdr_output(&make_out(0, br#"{"result":{"agents":[]}}"#, b""))
            == HerdrOutput::Ok(r#"{"result":{"agents":[]}}"#.to_owned()),
        "pane binding"
    );
}
