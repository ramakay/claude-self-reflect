use super::*;
use crate::bridge::{
    codex::{handle_hook_with_chain_and_herdr, CodexHookInput},
    item::{ItemKind, Origin, Trust},
    pane_binding::{strip_terminal_title, CodexPaneBinding},
    store::{self, explicit_join, PublishRequest},
};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex};

const REPO_CWD: &str = "/Users/dev/projects/repo";

fn sock(name: &str) -> PathBuf {
    PathBuf::from(format!("/herdr/sessions/{name}/herdr.sock"))
}

#[allow(clippy::too_many_arguments)]
fn codex_pane(
    id: &str,
    tab: &str,
    terminal_id: &str,
    cwd: &str,
    title: Option<&str>,
    status: &str,
    focused: bool,
    session: Option<&str>,
) -> Value {
    let workspace = id.split(':').next().unwrap();
    let mut p = json!({
        "agent": "codex",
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
    if let Some(sid) = session {
        p["agent_session"] = json!({
            "agent": "codex",
            "kind": "id",
            "source": "herdr:codex",
            "value": sid,
        });
    }
    p
}

fn csr_pane(id: &str, tab: &str, cwd: &str) -> Value {
    let workspace = id.split(':').next().unwrap();
    json!({
        "agent_status": "unknown",
        "cwd": cwd,
        "foreground_cwd": cwd,
        "focused": false,
        "label": "CSR",
        "pane_id": id,
        "tab_id": tab,
        "terminal_id": format!("term_{id}"),
        "terminal_title": "CSR",
        "workspace_id": workspace,
    })
}

#[derive(Default)]
struct FixtureHerdr {
    env: HashMap<String, String>,
    sockets: Vec<PathBuf>,
    panes: HashMap<PathBuf, Vec<Value>>,
    agent_get_override: Mutex<Option<Value>>,
    asked: Mutex<Vec<String>>,
}

impl FixtureHerdr {
    fn with(mut self, socket: &str, panes: Vec<Value>) -> Self {
        let s = sock(socket);
        self.sockets.push(s.clone());
        self.panes.insert(s, panes);
        self
    }

    fn with_env(mut self, k: &str, v: &str) -> Self {
        self.env.insert(k.into(), v.into());
        self
    }

    fn with_agent_get_override(self, agent: Value) -> Self {
        *self.agent_get_override.lock().unwrap() = Some(agent);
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

impl Herdr for FixtureHerdr {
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
            ["agent", "read", ..] => Some(EMPTY_PROMPT.into()),
            ["agent", "list", ..] => {
                let agents: Vec<_> = panes.iter().filter(|p| p.get("agent").is_some()).collect();
                Some(
                    json!({"id": "cli:agent:list", "result": {"agents": agents, "type": "agent_list"}})
                        .to_string(),
                )
            }
            ["agent", "get", id] => {
                if let Some(over) = self.agent_get_override.lock().unwrap().take() {
                    return Some(
                        json!({"result": {"agent": over, "type": "agent_info"}}).to_string(),
                    );
                }
                let found = panes.iter().find(|p| p["pane_id"] == *id)?;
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
}

struct WakeRig {
    _dir: tempfile::TempDir,
    keep: PathBuf,
    repo: PathBuf,
    room: String,
    db: BridgeStore,
    sender: Origin,
}

impl WakeRig {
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

    fn submit_codex_prompt(&self, sid: &str, originator: &str, herdr: &FixtureHerdr, now: f64) {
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

    fn stop_codex_turn(&self, sid: &str, herdr: &FixtureHerdr, now: f64) {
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

    fn bind_codex_turn(
        &self,
        sid: &str,
        originator: &str,
        start_herdr: &FixtureHerdr,
        stop_herdr: &FixtureHerdr,
        now: f64,
    ) {
        self.submit_codex_prompt(sid, originator, start_herdr, now);
        self.stop_codex_turn(sid, stop_herdr, now + 0.5);
    }

    fn end_codex_session(&self, sid: &str, now: f64) {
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
            None,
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
                    summary: "Check room lead and open items".into(),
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

/// Test 1 (updated for fix 1b whitelist):
/// A Codex pane with `agent_session` `{agent: codex, kind: id, value: S}`, a turn-time
/// binding for S, all checks true: the wake is sent to that pane with the fixed pointer prompt.
#[test]
fn test_1_codex_pane_with_reported_session_wakes_via_turn_time_binding() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();

    // At prompt-submit time on turn 1, agent_session may still be absent and the title has a
    // braille spinner; at stop time, herdr reports agent_session and the spinner is gone.
    let bind_herdr = FixtureHerdr::default().with(
        "one",
        vec![
            codex_pane(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("⠋ Check room lead and open items"),
                "working",
                true,
                None,
            ),
            csr_pane("w5:p2", "w5:t1", &cwd),
        ],
    );
    let wake_herdr = FixtureHerdr::default().with(
        "one",
        vec![
            codex_pane(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Check room lead and open items"),
                "idle",
                false,
                Some("codex-s"),
            ),
            csr_pane("w5:p2", "w5:t1", &cwd),
        ],
    );
    rig.bind_codex_turn("codex-s", "codex-tui", &bind_herdr, &wake_herdr, 101.);

    let stored = pane_binding::get(&rig.db, "codex-s")
        .unwrap()
        .expect("stop with herdr-reported session must record the pane binding");
    assert_eq!(stored.socket, sock("one"));
    assert_eq!(stored.pane_id, "w5:p1");
    assert_eq!(stored.terminal_id, "term_w5_p1");
    assert!(
        stored.terminal_title == "Check room lead and open items",
        "pane binding"
    );

    let sent = rig.publish_ask("codex-s", "ask-1", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent, &wake_herdr, 102.),
        "submitted"
    );
    assert!(
        wake_herdr.prompts_sent()
            == vec![format!(
                "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                sent.item.id
            )],
        "pane binding"
    );

    // Both titles empty also passes when all other checks match.
    let rig_empty = WakeRig::new(&["codex-empty"]);
    let empty_cwd = rig_empty.repo_str();
    let empty_bind = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w6:p1",
            "w6:t1",
            "term_w6_p1",
            &empty_cwd,
            None,
            "working",
            true,
            Some("codex-empty"),
        )],
    );
    let empty_wake = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w6:p1",
            "w6:t1",
            "term_w6_p1",
            &empty_cwd,
            Some(""),
            "done",
            false,
            Some("codex-empty"),
        )],
    );
    rig_empty.bind_codex_turn("codex-empty", "codex-tui", &empty_bind, &empty_wake, 201.);
    let sent_empty = rig_empty.publish_ask("codex-empty", "ask-empty", 202.);
    assert_eq!(
        wake_addressed(
            &rig_empty.keep,
            &rig_empty.db,
            &sent_empty,
            &empty_wake,
            202.
        ),
        "submitted"
    );
}

/// Test 2 (preserved behavior; already returned `no_verified_target` on `bc652a6e`):
/// No binding -> `no_verified_target`, nothing sent.
#[test]
fn test_2_codex_pane_without_binding_returns_no_verified_target() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Check room lead"),
            "idle",
            false,
            None,
        )],
    );
    let sent = rig.publish_ask("codex-s", "ask-2", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent, &herdr, 102.),
        "no_verified_target"
    );
    assert!(herdr.prompts_sent().is_empty());
}

/// Test 3 (new behavior):
/// The bound pane now carries another session's `agent_session.value`: refused, nothing sent.
#[test]
fn test_3_pane_carrying_another_session_id_is_refused() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let bind_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "working",
            true,
            Some("codex-s"),
        )],
    );
    rig.submit_codex_prompt("codex-s", "codex-tui", &bind_herdr, 101.);

    let other_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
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
    let sent = rig.publish_ask("codex-s", "ask-3", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent, &other_herdr, 102.),
        "target_changed"
    );
    assert!(other_herdr.prompts_sent().is_empty());
}

/// Test 4 (fix 1c behavior):
/// Two Codex panes with the same cwd across one or multiple sockets: the pane
/// reporting `codex-s` still wakes cleanly when the other does not report `codex-s`.
#[test]
fn test_4_two_codex_panes_with_same_cwd_wake_bound_pane() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let bind_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Work"),
            "working",
            true,
            Some("codex-s"),
        )],
    );
    rig.submit_codex_prompt("codex-s", "codex-tui", &bind_herdr, 101.);

    let same_socket_dup = FixtureHerdr::default().with(
        "one",
        vec![
            codex_pane(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Work"),
                "idle",
                false,
                Some("codex-s"),
            ),
            codex_pane(
                "w5:p9",
                "w5:t2",
                "term_w5_p9",
                &cwd,
                Some("Other"),
                "idle",
                false,
                None,
            ),
        ],
    );
    let sent = rig.publish_ask("codex-s", "ask-4a", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent, &same_socket_dup, 102.),
        "submitted"
    );
    assert!(
        same_socket_dup.prompts_sent()
            == vec![format!(
                "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                sent.item.id
            )],
        "pane binding"
    );

    let cross_socket_dup = FixtureHerdr::default()
        .with(
            "one",
            vec![codex_pane(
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
        .with(
            "two",
            vec![codex_pane(
                "w2:p1",
                "w2:t1",
                "term_w2_p1",
                &cwd,
                Some("Other"),
                "idle",
                false,
                None,
            )],
        );
    let sent2 = rig.publish_ask("codex-s", "ask-4b", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent2, &cross_socket_dup, 103.),
        "submitted"
    );
    assert!(
        cross_socket_dup.prompts_sent()
            == vec![format!(
                "agent prompt w5:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                sent2.item.id
            )],
        "pane binding"
    );
}

/// Test 5 (fix 1c behavior):
/// Different `terminal_id` or changed second read (`agent get`) is refused, while
/// a changed title or changed cwd still wakes the bound pane.
#[test]
fn test_5_changed_terminal_id_or_second_read_refused_title_and_cwd_allowed() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let bind_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Check room lead"),
            "working",
            true,
            Some("codex-s"),
        )],
    );
    rig.submit_codex_prompt("codex-s", "codex-tui", &bind_herdr, 101.);

    // Different terminal_id.
    let diff_term = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_reused",
            &cwd,
            Some("Check room lead"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );
    let s1 = rig.publish_ask("codex-s", "ask-5a", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &s1, &diff_term, 102.),
        "target_changed"
    );
    assert!(diff_term.prompts_sent().is_empty());

    // Different stripped title: still wakes when pane_id, terminal_id, and session id match.
    let diff_title = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Different thread title"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );
    let s2 = rig.publish_ask("codex-s", "ask-5b", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &s2, &diff_title, 103.),
        "submitted"
    );
    assert_eq!(diff_title.prompts_sent().len(), 1);

    // Different cwd: still wakes when pane_id, terminal_id, and session id match.
    let diff_cwd = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            "/tmp/other-repo",
            Some("Check room lead"),
            "idle",
            false,
            Some("codex-s"),
        )],
    );
    let s3 = rig.publish_ask("codex-s", "ask-5c", 104.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &s3, &diff_cwd, 104.),
        "submitted"
    );
    assert_eq!(diff_cwd.prompts_sent().len(), 1);

    // Second read (`agent get`) reports a changed terminal_id after `agent list` matched.
    let second_read_changed = FixtureHerdr::default()
        .with(
            "one",
            vec![codex_pane(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Check room lead"),
                "idle",
                false,
                Some("codex-s"),
            )],
        )
        .with_agent_get_override(codex_pane(
            "w5:p1",
            "w5:t1",
            "term_changed_mid_check",
            &cwd,
            Some("Check room lead"),
            "idle",
            false,
            Some("codex-s"),
        ));
    let s4 = rig.publish_ask("codex-s", "ask-5d", 105.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &s4, &second_read_changed, 105.),
        "target_changed"
    );
    assert!(second_read_changed.prompts_sent().is_empty());
}

/// Test 6 (new behavior):
/// The pane is focused (or busy): refused, nothing sent.
#[test]
fn test_6_focused_or_busy_codex_pane_is_refused() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let bind_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Check room lead"),
            "working",
            true,
            Some("codex-s"),
        )],
    );
    rig.submit_codex_prompt("codex-s", "codex-tui", &bind_herdr, 101.);

    let focused_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Check room lead"),
            "idle",
            true,
            Some("codex-s"),
        )],
    );
    let sent = rig.publish_ask("codex-s", "ask-6a", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent, &focused_herdr, 102.),
        "target_focused"
    );
    assert!(focused_herdr.prompts_sent().is_empty());

    let working_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("Check room lead"),
            "working",
            false,
            Some("codex-s"),
        )],
    );
    let sent2 = rig.publish_ask("codex-s", "ask-6b", 103.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent2, &working_herdr, 103.),
        "target_not_idle"
    );
    assert!(working_herdr.prompts_sent().is_empty());
}

/// Test 7 (new behavior):
/// A newer binding of the same pane to session T removes S's binding:
/// wake for S is refused (`no_verified_target`), wake for T is sent.
#[test]
fn test_7_newer_binding_to_session_t_evicts_session_s() {
    let rig = WakeRig::new(&["codex-s", "codex-t"]);
    let cwd = rig.repo_str();
    let herdr_s = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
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
    rig.submit_codex_prompt("codex-s", "codex-tui", &herdr_s, 101.);
    assert!(pane_binding::get(&rig.db, "codex-s").unwrap().is_some());

    let herdr_t = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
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
    rig.submit_codex_prompt("codex-t", "codex-tui", &herdr_t, 110.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(pane_binding::get(&rig.db, "codex-t").unwrap().is_some());

    let ask_s = rig.publish_ask("codex-s", "ask-7s", 111.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_s, &herdr_t, 111.),
        "no_verified_target"
    );
    assert!(herdr_t.prompts_sent().is_empty());

    let ask_t = rig.publish_ask("codex-t", "ask-7t", 112.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask_t, &herdr_t, 112.),
        "submitted"
    );
    assert_eq!(herdr_t.prompts_sent().len(), 1);
}

/// Test 8 (new behavior):
/// Kill switch `CSR_NO_CODEX_PANE_BINDING=1` disables both bind and fallback wake.
#[test]
fn test_8_kill_switch_restores_10_1_4_behavior() {
    let rig = WakeRig::new(&["codex-s"]);
    let cwd = rig.repo_str();
    let disabled_herdr = FixtureHerdr::default()
        .with_env("CSR_NO_CODEX_PANE_BINDING", "1")
        .with(
            "one",
            vec![codex_pane(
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
    rig.submit_codex_prompt("codex-s", "codex-tui", &disabled_herdr, 101.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
    assert!(disabled_herdr.asked.lock().unwrap().is_empty());

    // Even if a binding already exists from before the kill switch was set, fallback is skipped.
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "term_w5_p1".into(),
            terminal_title: "Work".into(),
            cwd: cwd.clone(),
            bound_at: 101.,
        },
    )
    .unwrap();
    let sent = rig.publish_ask("codex-s", "ask-8", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &sent, &disabled_herdr, 102.),
        "no_verified_target"
    );
    assert!(disabled_herdr.prompts_sent().is_empty());
}

/// Test 9 (Claude path unchanged):
/// Claude never falls back to Codex pane bindings and keeps its native reason words.
#[test]
fn test_9_claude_path_never_uses_codex_binding_fallback() {
    let rig = WakeRig::new(&[]);
    let claude_target = Origin {
        provider: Provider::Claude,
        session: "claude-peer".into(),
        worktree: rig.sender.worktree.clone(),
    };
    explicit_join(&rig.db, &rig.room, &claude_target, None, 100.).unwrap();
    let cwd = rig.repo_str();

    // Even with a hypothetical binding row, Claude without native agent_session gets `no_verified_target`.
    pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "claude-peer".into(),
            socket: sock("one"),
            pane_id: "w1:p8".into(),
            terminal_id: "term_w1_p8".into(),
            terminal_title: "Claude".into(),
            cwd: cwd.clone(),
            bound_at: 100.,
        },
    )
    .unwrap();
    let no_native = FixtureHerdr::default().with(
        "one",
        vec![json!({
            "agent": "claude",
            "agent_status": "idle",
            "cwd": cwd,
            "foreground_cwd": cwd,
            "focused": false,
            "pane_id": "w1:p8",
            "tab_id": "w1:t2",
            "terminal_id": "term_w1_p8",
            "terminal_title": "Claude",
        })],
    );
    let ask1 = rig.publish_ask("claude-peer", "ask-9a", 101.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask1, &no_native, 101.),
        "no_verified_target"
    );

    // A focused native Claude pane still returns `target_not_idle` (not `target_focused`).
    let focused_native = FixtureHerdr::default().with(
        "one",
        vec![json!({
            "agent": "claude",
            "agent_session": {"agent": "claude", "kind": "id", "source": "herdr:claude", "value": "claude-peer"},
            "agent_status": "idle",
            "cwd": cwd,
            "foreground_cwd": cwd,
            "focused": true,
            "pane_id": "w1:p8",
            "tab_id": "w1:t2",
            "terminal_id": "term_w1_p8",
        })],
    );
    let ask2 = rig.publish_ask("claude-peer", "ask-9b", 102.);
    assert_eq!(
        wake_addressed(&rig.keep, &rig.db, &ask2, &focused_native, 102.),
        "target_not_idle"
    );
}

#[test]
fn lifecycle_session_end_leave_headless_and_title_stripping() {
    assert_eq!(
        strip_terminal_title("⠋ Check room lead and open items"),
        "Check room lead and open items"
    );
    assert_eq!(
        strip_terminal_title("\x1b[32m⠙ Fix bug\x1b[0m\x1b]7;file:///tmp\x07"),
        "Fix bug"
    );
    assert_eq!(strip_terminal_title("✳  "), "");
    assert_eq!(
        strip_terminal_title("Braille stays untouched"),
        "Braille stays untouched"
    );

    let rig = WakeRig::new(&["codex-s", "codex-s2", "codex-exec"]);
    let cwd = rig.repo_str();
    let start_herdr = FixtureHerdr::default().with(
        "one",
        vec![codex_pane(
            "w5:p1",
            "w5:t1",
            "term_w5_p1",
            &cwd,
            Some("⠙ Active task"),
            "working",
            true,
            None,
        )],
    );
    let stop_herdr_for = |sid: &str| {
        FixtureHerdr::default().with(
            "one",
            vec![codex_pane(
                "w5:p1",
                "w5:t1",
                "term_w5_p1",
                &cwd,
                Some("Active task"),
                "idle",
                false,
                Some(sid),
            )],
        )
    };

    // Headless `codex exec` must not bind the interactive Codex TUI pane.
    let exec_herdr = stop_herdr_for("codex-exec");
    rig.bind_codex_turn("codex-exec", "codex_exec", &exec_herdr, &exec_herdr, 100.);
    assert!(
        pane_binding::get(&rig.db, "codex-exec").unwrap().is_none(),
        "pane binding"
    );

    // Interactive `codex-tui` binds and unbinds cleanly on SessionEnd.
    let s_stop = stop_herdr_for("codex-s");
    rig.bind_codex_turn("codex-s", "codex-tui", &start_herdr, &s_stop, 101.);
    assert!(pane_binding::get(&rig.db, "codex-s").unwrap().is_some());
    rig.end_codex_session("codex-s", 102.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );

    // Explicit room leave also clears the binding.
    let s2_stop = stop_herdr_for("codex-s2");
    rig.bind_codex_turn("codex-s2", "codex-tui", &start_herdr, &s2_stop, 103.);
    assert!(pane_binding::get(&rig.db, "codex-s2").unwrap().is_some());
    rig.db.mark_session_left("codex-s2", 104.).unwrap();
    assert!(
        pane_binding::get(&rig.db, "codex-s2").unwrap().is_none(),
        "pane binding"
    );
}

#[test]
fn bind_requires_single_cwd_candidate_and_ignores_stale_order() {
    let rig = WakeRig::new(&["codex-s", "codex-t"]);
    let cwd = rig.repo_str();
    let two_panes = FixtureHerdr::default().with(
        "one",
        vec![
            codex_pane("w5:p1", "w5:t1", "t1", &cwd, None, "idle", false, None),
            codex_pane("w5:p2", "w5:t2", "t2", &cwd, None, "idle", false, None),
        ],
    );
    rig.submit_codex_prompt("codex-s", "codex-tui", &two_panes, 100.);
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );

    assert!(pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-t".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "t1".into(),
            terminal_title: "Newer".into(),
            cwd: REPO_CWD.into(),
            bound_at: 200.,
        },
    )
    .unwrap());
    // Older out-of-order hook cannot overwrite newer binding on the same pane.
    assert!(!pane_binding::bind(
        &rig.db,
        &CodexPaneBinding {
            session: "codex-s".into(),
            socket: sock("one"),
            pane_id: "w5:p1".into(),
            terminal_id: "t1".into(),
            terminal_title: "Older".into(),
            cwd: REPO_CWD.into(),
            bound_at: 150.,
        },
    )
    .unwrap());
    assert!(pane_binding::get(&rig.db, "codex-t").unwrap().is_some());
    assert!(
        pane_binding::get(&rig.db, "codex-s").unwrap().is_none(),
        "pane binding"
    );
}
