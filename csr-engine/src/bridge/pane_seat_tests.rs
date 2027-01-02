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
    get_panes: HashMap<PathBuf, Vec<Value>>,
    asked: Mutex<Vec<String>>,
    stopped: bool,
}

impl Fake {
    fn with(mut self, socket: &str, panes: Vec<Value>) -> Self {
        self.sockets.push(sock(socket));
        self.panes.insert(sock(socket), panes);
        self
    }
    fn with_get(mut self, socket: &str, panes: Vec<Value>) -> Self {
        self.get_panes.insert(sock(socket), panes);
        self
    }
    fn with_env(mut self, k: &str, v: &str) -> Self {
        self.env.insert(k.into(), v.into());
        self
    }
}

impl Herdr for Fake {
    fn run_checked(&self, socket: &Path, args: &[&str], _: std::time::Duration) -> HerdrOutput {
        if self.stopped {
            HerdrOutput::ServerNotRunning
        } else {
            self.run(socket, args)
                .map_or(HerdrOutput::Failed, HerdrOutput::Ok)
        }
    }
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
            ["agent", "read", id, ..] => {
                let found = panes.iter().find(|p| p["pane_id"] == *id)?;
                Some(
                    if found["agent"] == "agy" {
                        AGY_EMPTY_PROMPT
                    } else {
                        EMPTY_PROMPT
                    }
                    .into(),
                )
            }
            ["agent", "list", ..] => {
                let agents: Vec<_> = panes.iter().filter(|p| p.get("agent").is_some()).collect();
                Some(json!({"id": "cli:agent:list", "result": {"agents": agents, "type": "agent_list"}}).to_string())
            }
            ["agent", "get", id] | ["agent", "prompt", id, _] => {
                let current = self.get_panes.get(socket).unwrap_or(panes);
                let found = current.iter().find(|p| p["pane_id"] == *id)?;
                let kind = if args[1] == "prompt" {
                    "agent_prompted"
                } else {
                    "agent_info"
                };
                Some(json!({"result": {"agent": found, "type": kind}}).to_string())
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

#[test]
fn live_agent_survives_attachment_close_and_another_terminal() {
    let home = tempfile::tempdir().unwrap();
    let keep = home.path();
    let db = BridgeStore::open(&crate::bridge::store::default_path(keep)).unwrap();
    let proc = crate::bridge::scope::proc_info(std::process::id()).unwrap();
    let origin = crate::bridge::item::Origin {
        provider: Provider::Claude,
        session: "attached".into(),
        worktree: CWD.into(),
    };
    let bound = pane(
        "w1:p2",
        "w1:t1",
        Some(("claude", Some("attached"))),
        CWD,
        None,
    );
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![bound])
    ));
    crate::bridge::store::explicit_join(
        &db,
        "room",
        &origin,
        Some((proc.pid, proc.started_at_us)),
        10.,
    )
    .unwrap();
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![])
    ));
    let elsewhere = pane("w2:p4", "w2:t2", None, CWD, None);
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![elsewhere])
    ));
}

#[test]
fn a_stopped_server_needs_a_second_poll_before_releasing_the_seat() {
    let home = tempfile::tempdir().unwrap();
    let keep = home.path();
    let db = BridgeStore::open(&crate::bridge::store::default_path(keep)).unwrap();
    let origin = crate::bridge::item::Origin {
        provider: Provider::Agy,
        session: "restart".into(),
        worktree: CWD.into(),
    };
    let known = agy_pane("w1:p2", "w1:t1", Some("restart"), CWD);
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![known.clone()])
    ));
    let stopped = Fake {
        stopped: true,
        ..Fake::default().with("one", vec![])
    };
    assert!(!confirmed_gone_at(keep, &db, &origin, &stopped, 100.));
    assert!(!confirmed_gone_at(keep, &db, &origin, &stopped, 129.));
    assert!(!confirmed_gone_at(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![known]),
        130.
    ));
    assert!(!confirmed_gone_at(keep, &db, &origin, &stopped, 160.));
    assert!(!confirmed_gone_at(keep, &db, &origin, &stopped, 189.));
    assert!(confirmed_gone_at(keep, &db, &origin, &stopped, 190.));
}

#[test]
fn a_verified_lead_pane_can_move_but_its_disappearance_survives_restart() {
    use crate::bridge::{item::Origin, store};
    let home = tempfile::tempdir().unwrap();
    let keep = home.path();
    let db = BridgeStore::open(&store::default_path(keep)).unwrap();
    let origin = Origin {
        provider: Provider::Agy,
        session: "term-71".into(),
        worktree: CWD.into(),
    };
    let known = agy_pane("w1:p2", "w1:t1", Some("term-71"), CWD);
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![known.clone()])
    ));
    let mut temporarily_unidentified = known.clone();
    temporarily_unidentified
        .as_object_mut()
        .unwrap()
        .remove("agent_session");
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![temporarily_unidentified])
    ));
    assert!(!confirmed_gone(keep, &db, &origin, &Fake::default()));
    let mut moved = known.clone();
    moved["pane_id"] = json!("w2:p3");
    moved["terminal_id"] = json!("new-terminal");
    assert!(!confirmed_gone(
        keep,
        &db,
        &origin,
        &Fake::default().with("one", vec![moved])
    ));
    // A new reader has the old verified binding on disk; successful absence
    // is different from the unresponsive server above.
    drop(db);
    let reopened = BridgeStore::open(&store::default_path(keep)).unwrap();
    assert!(confirmed_gone(
        keep,
        &reopened,
        &origin,
        &Fake::default().with("one", vec![])
    ));
}

#[test]
fn addressed_wake_needs_one_native_idle_session_and_submits_only_the_item_pointer_once() {
    use crate::bridge::{
        item::{ItemKind, Origin, Trust},
        store::{explicit_join, PublishRequest},
    };
    let dir = tempfile::tempdir().unwrap();
    super::super::scope::set_enabled(
        dir.path(),
        true,
        "test",
        &[Provider::Claude, Provider::Codex],
    )
    .unwrap();
    let db = BridgeStore::open(&dir.path().join("bridge.db")).unwrap();
    let room = "r_5a11d1a9c0de";
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: CWD.into(),
    };
    let sender = origin(Provider::Claude, "sender");
    let target = origin(Provider::Codex, "target");
    explicit_join(&db, room, &sender, None, 100.).unwrap();
    explicit_join(&db, room, &target, None, 100.).unwrap();
    let caller = super::super::scope::BoundCaller {
        room: room.into(),
        origin: sender.clone(),
    };
    let unaddressed = serde_json::from_value(json!({
        "kind": "ask", "summary": "must not broadcast", "wake": true
    }))
    .unwrap();
    assert!(crate::mcp::bridge::publish(dir.path(), &db, caller, unaddressed).is_err());
    assert_eq!(
        db.with_conn(
            |c| Ok(c.query_row("SELECT COUNT(*) FROM bridge_items", [], |r| r
                .get::<_, i64>(0))?)
        )
        .unwrap(),
        0,
        "a wake without an address must not publish to the whole room"
    );
    let request = PublishRequest {
        room: room.into(),
        origin: sender,
        kind: ItemKind::Ask,
        summary: "private words".into(),
        data: json!({}),
        to: Some(target.session),
        body: None,
        enforce_body_cap: true,
        trust: Trust::AgentReported,
        event_key: "herdr-live".into(),
        caused_by: None,
        observed_at: 101.,
        ttl_secs: None,
    };
    let sent = db.publish(request.clone(), None).unwrap();
    let no_herdr = Fake::default();
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &no_herdr, 102.),
        "no_verified_target"
    );
    let exact = pane("w1:p2", "t1", Some(("codex", Some("target"))), CWD, None);
    let mut blocked = exact.clone();
    blocked["agent_status"] = json!("blocked");
    let blocked = Fake::default().with("one", vec![blocked]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &blocked, 102.),
        "target_not_idle"
    );
    assert!(blocked
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));
    let mut unknown_native = exact.clone();
    unknown_native["agent_session"]["source"] = json!("unverified");
    let unknown_native = Fake::default().with("one", vec![unknown_native]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &unknown_native, 102.),
        "no_verified_target"
    );
    let same_cwd = pane("w1:p9", "t1", Some(("codex", None)), CWD, None);
    let duplicate = Fake::default()
        .with("one", vec![exact.clone()])
        .with("two", vec![exact.clone()]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &duplicate, 102.),
        "ambiguous_target"
    );
    let herdr = Fake::default().with("one", vec![exact, same_cwd]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &herdr, 102.),
        "submitted"
    );
    let retry = db.publish(request.clone(), None).unwrap();
    assert_eq!(
        wake_addressed(dir.path(), &db, &retry, &herdr, 103.),
        "already_published"
    );
    let calls = herdr.asked.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|x| x.starts_with("agent prompt"))
            .count(),
        1
    );
    assert_eq!(
        calls.last().unwrap(),
        &format!(
            "agent prompt w1:p2 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
            sent.item.id
        )
    );
    drop(calls);
    assert!(
        db.has_pending_addressed("target", 104.).unwrap(),
        "Herdr is not an acknowledgement"
    );

    crate::bridge::codex::host::end_session(&db, dir.path(), "target", 105.).unwrap();
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE bridge_sessions SET agent_pid = ?1, agent_started_at = -1 WHERE session = 'target'",
            [std::process::id()],
        )?;
        Ok(())
    }).unwrap();
    let mut resume_request = request;
    resume_request.event_key = "herdr-after-exit".into();
    resume_request.observed_at = 106.;
    let after_exit = db.publish(resume_request.clone(), None).unwrap();
    assert_eq!(after_exit.recipients, 0);
    assert_eq!(
        wake_addressed_with_mode(dir.path(), &db, &after_exit, &herdr, 106., true),
        "no_active_pending_delivery",
        "an automatic wake requires a live session with a pending inbox row"
    );
    assert_eq!(
        wake_addressed(dir.path(), &db, &after_exit, &herdr, 106.),
        "submitted",
        "a verified pane can resume its reaped session without a live inbox row"
    );

    db.mark_session_left("target", 107.).unwrap();
    resume_request.event_key = "herdr-after-leave".into();
    resume_request.observed_at = 108.;
    let after_leave = db.publish(resume_request, None).unwrap();
    assert_eq!(
        wake_addressed(dir.path(), &db, &after_leave, &herdr, 108.),
        "no_active_pending_delivery",
        "an explicit leave never qualifies for a Herdr wake"
    );
}

#[test]
fn native_wake_keeps_owner_and_human_prompt_attribution_in_both_hooks() {
    use crate::bridge::{
        item::{ItemKind, Origin, Trust},
        store::{self, explicit_join, PublishRequest},
    };

    for (provider, tail_first, kind) in [
        (Provider::Claude, false, ItemKind::Ask),
        (Provider::Codex, false, ItemKind::Ask),
        (Provider::Codex, true, ItemKind::Ask),
        (Provider::Claude, false, ItemKind::Decision),
        (Provider::Codex, false, ItemKind::Decision),
        (Provider::Codex, true, ItemKind::Decision),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        let keep = dir.path().join("keep");
        let vendors = [Provider::Claude, Provider::Codex];
        crate::bridge::scope::set_enabled(&keep, true, "test", &vendors).unwrap();
        let (room, worktree) =
            crate::bridge::scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2))
                .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let owner = Origin {
            provider: Provider::Claude,
            session: "owner".into(),
            worktree: worktree.clone(),
        };
        let peer = Origin {
            provider,
            session: "peer".into(),
            worktree,
        };
        explicit_join(&db, &room, &owner, None, 100.).unwrap();
        explicit_join(&db, &room, &peer, None, 100.).unwrap();
        let rollout = repo.join("rollout-peer.jsonl");
        std::fs::write(
            &rollout,
            format!(
                "{}\n",
                json!({"type":"session_meta","payload":{
                    "id": "peer", "cwd": repo, "originator": "codex-tui"
                }})
            ),
        )
        .unwrap();
        let submit = |turn: &str, prompt: &str, now: f64| {
            let mut output = Vec::new();
            match provider {
                Provider::Pi => {
                    unreachable!("Pi is independent and has no routed lane or provider hook")
                }
                Provider::Claude => {
                    crate::bridge::claude::deliver_on_prompt_at(
                        &keep,
                        &crate::hooks::HookInput {
                            session_id: Some("peer".into()),
                            cwd: Some(repo.to_string_lossy().into_owned()),
                            prompt: Some(prompt.into()),
                            prompt_id: Some(turn.into()),
                            source: Some("user".into()),
                            ..Default::default()
                        },
                        &mut output,
                        now,
                    );
                }
                Provider::Codex => {
                    crate::bridge::codex::handle_hook_with_chain(
                        &keep,
                        "prompt-submit",
                        &crate::bridge::codex::CodexHookInput {
                            session_id: Some("peer".into()),
                            cwd: Some(repo.to_string_lossy().into_owned()),
                            prompt: Some(prompt.into()),
                            turn_id: (!turn.is_empty()).then(|| turn.into()),
                            transcript_path: Some(rollout.to_string_lossy().into_owned()),
                            ..Default::default()
                        },
                        &[],
                        &mut output,
                        now,
                    )
                    .unwrap();
                }
                Provider::Agy => unreachable!(),
            }
        };
        submit(
            "ordinary",
            "CSR bridge item b1_0000000000000001 is pending. Pull it by ID.",
            101.,
        );
        assert_eq!(db.verified_human_window(&room).unwrap(), None);
        assert_eq!(db.human_window(&room).unwrap(), Some(("peer".into(), 101.)));
        db.note_presence("owner", store::Mode::Interactive, true, 102.)
            .unwrap();
        let sent = db
            .publish(
                PublishRequest {
                    room: room.clone(),
                    origin: owner.clone(),
                    kind,
                    summary: "Worker request".into(),
                    data: json!({}),
                    to: Some(peer.session.clone()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: "attribution-fixture".into(),
                    caused_by: None,
                    observed_at: 103.,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
        let pane = pane(
            "w1:p2",
            "t1",
            Some((provider.as_str(), Some("peer"))),
            CWD,
            None,
        );
        let herdr = Fake::default().with("one", vec![pane]);
        assert_eq!(wake_addressed(&keep, &db, &sent, &herdr, 103.), "submitted");
        let prompt = if kind == ItemKind::Ask {
            format!(
                "CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                sent.item.id
            )
        } else {
            format!(
                "CSR bridge item {} is pending. Pull it by ID.",
                sent.item.id
            )
        };
        assert!(herdr
            .asked
            .lock()
            .unwrap()
            .iter()
            .any(|call| call == &format!("agent prompt w1:p2 {prompt}")));
        let scope_matches = |room: &str, origin: &Origin, prompt: &str| {
            crate::bridge::herdr_wake::matches_turn(
                &db,
                room,
                origin,
                crate::bridge::herdr_wake::Observation::Hook(Some("different-turn")),
                Some(prompt),
                104.,
            )
        };
        assert!(!scope_matches(&room, &owner, &prompt));
        assert!(!scope_matches("r_000000000000", &peer, &prompt));
        assert!(!scope_matches(&room, &peer, &format!("{prompt} ")));
        let tail = || {
            let home = dir.path().join("codex");
            let sessions = home.join("sessions/2026/11/28");
            std::fs::create_dir_all(&sessions).unwrap();
            let lines = [
                json!({"type":"session_meta","payload":{"id":"peer","cwd":repo,"originator":"codex-tui"}}),
                json!({"type":"event_msg","timestamp":"1970-01-01T00:01:44Z",
                    "payload":{"type":"task_started","turn_id":"wake-turn","started_at":104}}),
                json!({"type":"event_msg","timestamp":"1970-01-01T00:01:44Z",
                    "payload":{"type":"item_completed","turn_id":"wake-turn",
                        "item":{"type":"UserMessage","content":[{"text":prompt}]}}}),
            ];
            std::fs::write(
                sessions.join("rollout-wake.jsonl"),
                lines
                    .iter()
                    .map(|line| format!("{line}\n"))
                    .collect::<String>(),
            )
            .unwrap();
            crate::bridge::codex::tail_once(&keep, &home, 104.).unwrap();
        };
        if tail_first {
            tail();
        }
        let wake_key = if provider == Provider::Codex {
            ""
        } else {
            "wake-turn"
        };
        submit(wake_key, &prompt, 104.);
        assert_eq!(
            db.human_window(&room).unwrap(),
            Some(("owner".into(), 102.))
        );
        let peer_presence = store::read_presence(db.path(), &room)
            .unwrap()
            .into_iter()
            .find(|presence| presence.session == "peer")
            .unwrap();
        assert_eq!(peer_presence.human_at, Some(101.));
        assert_eq!(peer_presence.mode, store::Mode::Interactive);
        if provider == Provider::Codex && !tail_first {
            tail();
        }
        let captured: Option<String> = db.with_conn(|c| {
            Ok(c.query_row("SELECT prompt FROM bridge_turns WHERE room = ?1 AND session = 'peer' AND key = 'wake-turn'",
                [&room], |r| r.get(0))?)
        }).unwrap();
        assert_eq!(captured, None);
        let typed_key = if provider == Provider::Codex {
            ""
        } else {
            "typed-again"
        };
        submit(typed_key, &prompt, 105.);
        assert_eq!(db.human_window(&room).unwrap(), Some(("peer".into(), 105.)));
        assert_eq!(db.verified_human_window(&room).unwrap(), None);
    }
}

/// Agy pane record matching herdr 0.9.5 + `antigravity-cli` integration v4 (measured 2026-12-07).
fn agy_pane(id: &str, tab: &str, session: Option<&str>, cwd: &str) -> Value {
    let workspace = id.split(':').next().unwrap();
    let mut p = json!({
        "agent": "agy",
        "agent_status": "done",
        "cwd": cwd,
        "foreground_cwd": cwd,
        "focused": false,
        "pane_id": id,
        "revision": 1,
        "scroll": {"max_offset_from_bottom": 0, "offset_from_bottom": 0, "viewport_rows": 30},
        "tab_id": tab,
        "terminal_id": "term_66207c9f45c8b26",
        "workspace_id": workspace
    });
    if let Some(sid) = session {
        p["agent_session"] = json!({
            "agent": "agy",
            "kind": "id",
            "source": "herdr:antigravity_cli",
            "value": sid
        });
    }
    p
}

#[test]
fn native_agent_verifies_exact_agy_herdr_record_and_rejects_mismatches() {
    let exact = json!({
        "agent": "agy",
        "agent_session": {
            "agent": "agy",
            "kind": "id",
            "source": "herdr:antigravity_cli",
            "value": "agy-conv-1"
        },
        "agent_status": "done",
        "pane_id": "wB:p1",
        "terminal_id": "term_66207c9f45c8b26",
        "focused": false
    });
    assert!(native_agent(&exact, Provider::Agy, "agy-conv-1"));
    assert!(!native_agent(&exact, Provider::Agy, "other-conv"));

    let mut wrong_source_claude = exact.clone();
    wrong_source_claude["agent_session"]["source"] = json!("herdr:claude");
    assert!(!native_agent(
        &wrong_source_claude,
        Provider::Agy,
        "agy-conv-1"
    ));

    let mut wrong_source_agy = exact.clone();
    wrong_source_agy["agent_session"]["source"] = json!("herdr:agy");
    assert!(!native_agent(
        &wrong_source_agy,
        Provider::Agy,
        "agy-conv-1"
    ));

    let mut wrong_kind = exact.clone();
    wrong_kind["agent_session"]["kind"] = json!("name");
    assert!(!native_agent(&wrong_kind, Provider::Agy, "agy-conv-1"));

    let mut wrong_outer_agent = exact.clone();
    wrong_outer_agent["agent"] = json!("claude");
    assert!(!native_agent(
        &wrong_outer_agent,
        Provider::Agy,
        "agy-conv-1"
    ));

    let mut wrong_inner_agent = exact.clone();
    wrong_inner_agent["agent_session"]["agent"] = json!("claude");
    assert!(!native_agent(
        &wrong_inner_agent,
        Provider::Agy,
        "agy-conv-1"
    ));

    let mut no_session = exact;
    no_session.as_object_mut().unwrap().remove("agent_session");
    assert!(!native_agent(&no_session, Provider::Agy, "agy-conv-1"));
}

#[test]
fn wake_addressed_verifies_idle_agy_pane_and_enforces_uniqueness_and_idle_state() {
    use crate::bridge::{
        item::{ItemKind, Origin, Trust},
        store::{explicit_join, PublishRequest},
    };

    let dir = tempfile::tempdir().unwrap();
    super::super::scope::set_enabled(dir.path(), true, "test", &[Provider::Claude, Provider::Agy])
        .unwrap();
    let db = BridgeStore::open(&dir.path().join("bridge.db")).unwrap();
    let room = "r_a970a1e00001";
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: CWD.into(),
    };
    let sender = origin(Provider::Claude, "sender");
    let target = origin(Provider::Agy, "agy-target");
    explicit_join(&db, room, &sender, None, 100.).unwrap();
    explicit_join(&db, room, &target, None, 100.).unwrap();

    let sent = db
        .publish(
            PublishRequest {
                room: room.into(),
                origin: sender.clone(),
                kind: ItemKind::Ask,
                summary: "agy wake test".into(),
                data: json!({}),
                to: Some(target.session.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "agy-wake-1".into(),
                caused_by: None,
                observed_at: 101.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();

    let exact_done = agy_pane("wB:p1", "wB:t1", Some("agy-target"), CWD);

    // Agy has no native no-Herdr transport; never guess a terminal or inject raw TTY input.
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &Fake::default(), 102.),
        "no_verified_target"
    );

    let mut focused = exact_done.clone();
    focused["focused"] = json!(true);
    let focused_herdr = Fake::default().with("one", vec![focused]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &focused_herdr, 102.),
        "target_focused"
    );
    assert!(focused_herdr
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));

    let mut working = exact_done.clone();
    working["agent_status"] = json!("working");
    let working_herdr = Fake::default().with("one", vec![working]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &working_herdr, 102.),
        "target_not_idle"
    );
    assert!(working_herdr
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));

    // Herdr list can lag a completed turn; fresh get and prompt screen are idle and empty.
    let sent_stale = db
        .publish(
            PublishRequest {
                room: room.into(),
                origin: origin(Provider::Claude, "sender"),
                kind: ItemKind::Ask,
                summary: "agy stale list test".into(),
                data: json!({}),
                to: Some("agy-target".into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "agy-stale-list".into(),
                caused_by: None,
                observed_at: 101.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    let mut stale_working = exact_done.clone();
    stale_working["agent_status"] = json!("working");
    let stale_list = Fake::default()
        .with("one", vec![stale_working])
        .with_get("one", vec![exact_done.clone()]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_stale, &stale_list, 102.),
        "submitted"
    );

    // The inverse is fail-closed: a fresh busy state blocks even when the list says idle.
    let sent_busy = db
        .publish(
            PublishRequest {
                room: room.into(),
                origin: origin(Provider::Claude, "sender"),
                kind: ItemKind::Ask,
                summary: "agy fresh busy test".into(),
                data: json!({}),
                to: Some("agy-target".into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "agy-fresh-busy".into(),
                caused_by: None,
                observed_at: 101.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    let mut fresh_busy = exact_done.clone();
    fresh_busy["agent_status"] = json!("working");
    let idle_stale = Fake::default()
        .with("one", vec![exact_done.clone()])
        .with_get("one", vec![fresh_busy]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_busy, &idle_stale, 102.),
        "target_not_idle"
    );
    assert!(idle_stale
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));

    let dup_same_socket = Fake::default().with(
        "one",
        vec![
            exact_done.clone(),
            agy_pane("wB:p2", "wB:t2", Some("agy-target"), CWD),
        ],
    );
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &dup_same_socket, 102.),
        "ambiguous_target"
    );
    assert!(dup_same_socket
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));

    let dup_cross_socket = Fake::default()
        .with("one", vec![exact_done.clone()])
        .with("two", vec![exact_done.clone()]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &dup_cross_socket, 102.),
        "ambiguous_target"
    );

    let sent_idle = db
        .publish(
            PublishRequest {
                room: room.into(),
                origin: sender,
                kind: ItemKind::Ask,
                summary: "agy wake idle test".into(),
                data: json!({}),
                to: Some(target.session),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "agy-wake-idle".into(),
                caused_by: None,
                observed_at: 101.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    let mut exact_idle = exact_done.clone();
    exact_idle["agent_status"] = json!("idle");
    let idle_herdr = Fake::default().with("one", vec![exact_idle]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_idle, &idle_herdr, 102.),
        "submitted"
    );

    let herdr = Fake::default().with("one", vec![exact_done]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent, &herdr, 102.),
        "submitted"
    );
    let calls = herdr.asked.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|x| x.starts_with("agent prompt"))
            .count(),
        1
    );
    assert!(
        calls.last().unwrap()
            == &format!(
                "agent prompt wB:p1 CSR bridge item {} is pending. Pull it by ID and answer the sender.",
                sent.item.id
            ),
        "pane wake session state"
    );
    drop(calls);
    assert!(db.has_pending_addressed("agy-target", 103.).unwrap());
}

#[test]
fn bound_codex_wake_uses_fresh_idle_and_focused_state() {
    use crate::bridge::{
        item::{ItemKind, Origin, Trust},
        pane_binding::{self, CodexPaneBinding},
        store::{explicit_join, PublishRequest},
    };

    let dir = tempfile::tempdir().unwrap();
    super::super::scope::set_enabled(
        dir.path(),
        true,
        "test",
        &[Provider::Claude, Provider::Codex],
    )
    .unwrap();
    let db = BridgeStore::open(&dir.path().join("bridge.db")).unwrap();
    let room = "r_c0decafe0001";
    let origin = |provider, session: &str| Origin {
        provider,
        session: session.into(),
        worktree: CWD.into(),
    };
    let sender = origin(Provider::Claude, "sender");
    let target = origin(Provider::Codex, "codex-target");
    explicit_join(&db, room, &sender, None, 100.).unwrap();
    explicit_join(&db, room, &target, None, 100.).unwrap();
    let exact = pane(
        "wC:p1",
        "wC:t1",
        Some(("codex", Some("codex-target"))),
        CWD,
        None,
    );
    pane_binding::bind(
        &db,
        &CodexPaneBinding {
            session: target.session.clone(),
            socket: sock("one"),
            pane_id: "wC:p1".into(),
            terminal_id: "term_wC:p1".into(),
            terminal_title: String::new(),
            cwd: CWD.into(),
            bound_at: 100.,
        },
    )
    .unwrap();
    let publish = |key: &str| {
        db.publish(
            PublishRequest {
                room: room.into(),
                origin: sender.clone(),
                kind: ItemKind::Ask,
                summary: "codex readiness test".into(),
                data: json!({}),
                to: Some(target.session.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: key.into(),
                caused_by: None,
                observed_at: 101.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap()
    };

    let sent_stale = publish("codex-stale-list");
    let mut stale_working = exact.clone();
    stale_working["agent_status"] = json!("working");
    let idle_now = Fake::default()
        .with("one", vec![stale_working])
        .with_get("one", vec![exact.clone()]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_stale, &idle_now, 102.),
        "submitted"
    );

    let sent_busy = publish("codex-fresh-busy");
    let mut fresh_busy = exact.clone();
    fresh_busy["agent_status"] = json!("working");
    let idle_stale = Fake::default()
        .with("one", vec![exact.clone()])
        .with_get("one", vec![fresh_busy]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_busy, &idle_stale, 102.),
        "target_not_idle"
    );
    assert!(idle_stale
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));

    // A focused list snapshot is stale once the fresh exact pane reports unfocused.
    let sent_stale_focus = publish("codex-stale-focus");
    let mut stale_focused = exact.clone();
    stale_focused["focused"] = json!(true);
    let unfocused_now = Fake::default()
        .with("one", vec![stale_focused])
        .with_get("one", vec![exact.clone()]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_stale_focus, &unfocused_now, 102.),
        "submitted"
    );

    let sent_focused = publish("codex-fresh-focused");
    let mut focused_now = exact.clone();
    focused_now["focused"] = json!(true);
    let focused = Fake::default()
        .with("one", vec![exact])
        .with_get("one", vec![focused_now]);
    assert_eq!(
        wake_addressed(dir.path(), &db, &sent_focused, &focused, 102.),
        "target_focused"
    );
    assert!(focused
        .asked
        .lock()
        .unwrap()
        .iter()
        .all(|x| !x.starts_with("agent prompt")));
}

#[test]
fn agy_pre_invocation_keeps_owner_attribution_on_herdr_wake_and_hands_over_item() {
    use crate::bridge::{
        item::{ItemKind, Origin, Trust},
        store::{self, explicit_join, PublishRequest},
    };

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .arg(&repo)
        .status()
        .unwrap()
        .success());
    let keep = dir.path().join("keep");
    crate::bridge::scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy])
        .unwrap();
    let (room, worktree) =
        crate::bridge::scope::resolve_room(&repo, Instant::now() + Duration::from_secs(2)).unwrap();
    let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
    let owner = Origin {
        provider: Provider::Claude,
        session: "owner".into(),
        worktree: worktree.clone(),
    };
    let peer = Origin {
        provider: Provider::Agy,
        session: "agy-peer".into(),
        worktree,
    };
    explicit_join(&db, &room, &owner, None, 100.).unwrap();
    explicit_join(&db, &room, &peer, None, 100.).unwrap();

    let run_pre = |prompt: &str, step: u64, now: f64| {
        let mut output = Vec::new();
        let wrote = crate::bridge::agy::handle_hook_with_chain(
            &keep,
            "pre-invocation",
            &crate::bridge::agy::AgyHookInput {
                conversation_id: Some("agy-peer".into()),
                cwd: Some(repo.to_string_lossy().into_owned()),
                invocation_num: Some(0),
                initial_num_steps: Some(step),
                last_user_input: Some(prompt.into()),
                ..Default::default()
            },
            &[],
            &mut output,
            now,
        )
        .unwrap();
        (wrote, String::from_utf8(output).unwrap())
    };

    let (wrote_first, _) = run_pre("ordinary prompt", 0, 101.);
    assert!(wrote_first);
    assert!(
        db.verified_human_window(&room).unwrap().is_none(),
        "pane wake session state"
    );
    assert_eq!(
        db.human_window(&room).unwrap(),
        Some(("agy-peer".into(), 101.))
    );

    db.note_presence("owner", store::Mode::Interactive, true, 102.)
        .unwrap();
    assert!(
        db.human_window(&room).unwrap() == Some(("owner".into(), 102.)),
        "pane wake session state"
    );

    let sent = db
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: owner,
                kind: ItemKind::Ask,
                summary: "Please read this note".into(),
                data: json!({}),
                to: Some("agy-peer".into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "agy-attribution-fixture".into(),
                caused_by: None,
                observed_at: 103.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    let herdr = Fake::default().with(
        "one",
        vec![agy_pane("wB:p1", "wB:t1", Some("agy-peer"), CWD)],
    );
    assert_eq!(wake_addressed(&keep, &db, &sent, &herdr, 103.), "submitted");

    let wake_prompt = format!(
        "CSR bridge item {} is pending. Pull it by ID and answer the sender.",
        sent.item.id
    );
    let (wrote_wake, stdout) = run_pre(&wake_prompt, 1, 104.);
    assert!(wrote_wake, "pre-invocation should deliver the pending item");
    let parsed: Value = serde_json::from_str(&stdout).unwrap();
    let injected = parsed["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(injected.contains(&sent.item.id));
    assert!(injected.contains("[[CSR:BRIDGE]]"));
    assert!(
        db.human_window(&room).unwrap() == Some(("owner".into(), 102.)),
        "pane wake session state"
    );
    let peer_presence = store::read_presence(db.path(), &room)
        .unwrap()
        .into_iter()
        .find(|p| p.session == "agy-peer")
        .unwrap();
    assert_eq!(peer_presence.human_at, Some(101.));
    assert_eq!(peer_presence.mode, store::Mode::Interactive);
    let captured: Option<String> = db
        .with_conn(|c| {
            Ok(c.query_row(
                "SELECT prompt FROM bridge_turns WHERE room = ?1 AND session = 'agy-peer' AND key = 'agy:agy-peer:s1:104000'",
                [&room],
                |r| r.get(0),
            )?)
        })
        .unwrap();
    assert!(captured.is_none(), "pane wake session state");

    let (wrote_human, _) = run_pre(&format!("{wake_prompt} "), 2, 105.);
    assert!(!wrote_human);
    assert!(
        db.human_window(&room).unwrap() == Some(("agy-peer".into(), 105.)),
        "pane wake session state"
    );
    assert!(db.verified_human_window(&room).unwrap().is_none());
}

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
fn shared_codex_compact_rebind_uses_native_sid_not_inherited_pane_env() {
    use crate::bridge::{
        item::Origin,
        pane_binding::{self, CodexPaneBinding},
        store::{self, explicit_join},
    };

    let home = tempfile::tempdir().unwrap();
    let keep = home.path();
    let db = BridgeStore::open(&store::default_path(keep)).unwrap();
    let caller_sid = "01a2be52";
    let other_sid = "01a2c9be";
    explicit_join(
        &db,
        "room",
        &Origin {
            provider: Provider::Codex,
            session: caller_sid.into(),
            worktree: CWD.into(),
        },
        None,
        100.,
    )
    .unwrap();
    explicit_join(
        &db,
        "room",
        &Origin {
            provider: Provider::Codex,
            session: other_sid.into(),
            worktree: CWD.into(),
        },
        None,
        100.,
    )
    .unwrap();
    let other_binding = CodexPaneBinding {
        session: other_sid.into(),
        socket: sock("one"),
        pane_id: "w1D:p1".into(),
        terminal_id: "term_w1D:p1".into(),
        terminal_title: String::new(),
        cwd: CWD.into(),
        bound_at: 99.,
    };
    pane_binding::bind(&db, &other_binding).unwrap();

    // The shared daemon inherited another pane's env, but Herdr reports each root SID exactly.
    let herdr = Fake::default()
        .with_env("HERDR_PANE_ID", "w1D:p1")
        .with_env("HERDR_SOCKET_PATH", sock("one").to_str().unwrap())
        .with(
            "one",
            vec![
                pane(
                    "w13:p1",
                    "w13:t1",
                    Some(("codex", Some(caller_sid))),
                    CWD,
                    None,
                ),
                pane(
                    "w1D:p1",
                    "w1D:t1",
                    Some(("codex", Some(other_sid))),
                    CWD,
                    None,
                ),
            ],
        );
    assert!(bind_codex_session_from_herdr(
        &db,
        caller_sid,
        &herdr,
        101.,
        Instant::now() + HOOK_HERDR_BUDGET,
    ));
    assert_eq!(
        pane_binding::get(&db, caller_sid).unwrap().unwrap().pane_id,
        "w13:p1"
    );
    assert_eq!(
        pane_binding::get(&db, other_sid).unwrap(),
        Some(other_binding)
    );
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
