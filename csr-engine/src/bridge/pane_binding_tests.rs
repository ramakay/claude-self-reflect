use super::*;
use crate::bridge::{
    codex::{handle_hook_with_chain_and_herdr, CodexHookInput},
    item::{ItemKind, Origin, Trust},
    store::{self, explicit_join, PublishRequest},
};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex};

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
