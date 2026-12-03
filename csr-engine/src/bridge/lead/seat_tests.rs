use super::*;
use crate::bridge::{
    guard,
    item::{BodyKind, ItemKind, Origin, Provider, Trust},
    lead::{self, drive},
    run_state, scope, store,
    store::{BridgeStore, Mode, PublishRequest},
};
use crate::mcp::bridge as mcp_bridge;
use rusqlite::params;
use serde_json::json;
use std::{os::unix::fs::PermissionsExt, process::Command};
use tempfile::TempDir;

struct TestEnv {
    _seat_guard: SeatEnabledGuard,
    _tmp: TempDir,
    root: std::path::PathBuf,
    repo: std::path::PathBuf,
    keep: std::path::PathBuf,
    room: String,
    t0: f64,
}

impl TestEnv {
    fn new() -> Self {
        let seat_guard = SeatEnabledGuard::enable();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let keep = root.join(".claude-self-reflect/csr-companion");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&keep).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ])
            .status()
            .unwrap()
            .success());
        fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
        fs::write(root.join("kit"), "Brief for {lead_provider}").unwrap();
        let agy_stub = root.join("agy-stub");
        fs::write(&agy_stub, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&agy_stub, fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = format!(
            r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[]
agy_workdir_without_env=false
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.neon-lead]
provider="agy"
job="lead"
allow_unguarded=true
binary="{root}/agy-stub"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=[]
kit="test"
max_live=1
"#,
            root = root.display()
        );
        fs::write(keep.join("bridge.toml"), cfg).unwrap();
        let (room, _) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .unwrap();
        let t0 = store::now_secs() + 10.0;
        Self {
            _seat_guard: seat_guard,
            _tmp: tmp,
            root,
            repo,
            keep,
            room,
            t0,
        }
    }

    fn seat_run(&self, id: &str, attempt: u32, state: &str, detail: &str) -> Run {
        let dir = self.repo.join(".csr/bridge-runs").join(id);
        for sub in ["inbox", "outbox", "log", "evidence"] {
            fs::create_dir_all(dir.join(sub)).unwrap();
        }
        fs::write(dir.join("brief.md"), "Lead the room").unwrap();
        Run {
            supervisor: None,
            id: id.into(),
            lane: "neon-lead".into(),
            worktree: self.repo.clone(),
            directory: dir,
            label: "neon-lead".into(),
            room: self.room.clone(),
            lead: Origin {
                provider: Provider::Claude,
                session: "owner-win".into(),
                worktree: self.repo.to_string_lossy().into_owned(),
            },
            task_key: format!("task-{id}"),
            conversation: Some("agy-seat-1".into()),
            provider: Provider::Agy,
            model: "gemini-4-neon-high".into(),
            created: self.t0 - 10.0,
            pid: 0,
            start: 0,
            argv: String::new(),
            state: state.into(),
            detail: detail.into(),
            stopped_by: None,
            sandbox_bypasses: Default::default(),
            last_item: String::new(),
            grants: vec![],
            unguarded: false,
            guard_incident: None,
            budget: None,
            before: vec![],
            after: vec![],
            window: None,
            attempt,
            seat: true,
            lead_term: 1,
        }
    }

    fn setup_between_turns(&self) -> Run {
        let db = BridgeStore::open(&store::default_path(&self.keep)).unwrap();
        let owner = Origin {
            provider: Provider::Claude,
            session: "owner-win".into(),
            worktree: self.repo.to_string_lossy().into_owned(),
        };
        store::explicit_join(&db, &self.room, &owner, None, self.t0 - 20.0).unwrap();
        db.note_presence("owner-win", Mode::Interactive, true, self.t0 - 20.0)
            .unwrap();

        let run = self.seat_run(&uuid::Uuid::new_v4().to_string(), 1, "done", "");
        let run_id = run.id.clone();
        run_state::save(&self.keep, &run).unwrap();
        take_with_projects(&self.keep, None, &run, "agy-seat-1", "test").unwrap();
        lead::ended(&self.keep, &self.room, "agy-seat-1").unwrap();

        let mut seat = read(&self.keep, &self.room).unwrap().unwrap();
        seat.last_wake = self.t0;
        write(&self.keep, &self.room, &seat).unwrap();
        run_state::read(&self.keep, &run_id).unwrap()
    }
}

fn reason(id: &str, observed_at: f64, owner: Option<&str>) -> WakeReason {
    WakeReason {
        id: id.into(),
        kind: "ask".into(),
        sender: "claude:owner".into(),
        summary: format!("item {id}"),
        observed_at,
        owner_ask: owner.map(str::to_owned),
    }
}

fn sample_seat() -> Seat {
    Seat {
        run: "run-1".into(),
        lane: "neon-lead".into(),
        conversation: Some("agy-seat-1".into()),
        term: 3,
        last_wake: 0.0,
        wakes: vec![],
        failures: 0,
        paused: false,
        pause_reason: None,
        wake_attempt: 1,
        pending_asks: vec![],
        reported_runs: BTreeMap::new(),
        denied_notified_attempt: 0,
        needs_election: false,
        pending_election: None,
    }
}

#[test]
fn wake_due_enforces_pause_settle_cooldown_and_hourly_cap() {
    let lim = SeatLimits::default();
    let mut s = sample_seat();

    assert_eq!(wake_due(&[], &s, &lim, 100.0), WakeDecision::NoReasons);

    s.paused = true;
    assert_eq!(
        wake_due(&[reason("r1", 50.0, None)], &s, &lim, 200.0),
        WakeDecision::Paused
    );
    s.paused = false;

    assert!(matches!(
        wake_due(&[reason("r1", 100.0, None)], &s, &lim, 119.0),
        WakeDecision::Settling { .. }
    ));
    assert_eq!(
        wake_due(&[reason("r1", 100.0, None)], &s, &lim, 120.0),
        WakeDecision::Wake
    );

    s.last_wake = 200.0;
    assert!(matches!(
        wake_due(&[reason("r2", 210.0, None)], &s, &lim, 259.0),
        WakeDecision::Cooldown { .. }
    ));
    assert_eq!(
        wake_due(&[reason("r2", 210.0, None)], &s, &lim, 260.0),
        WakeDecision::Wake
    );

    s.wakes = (0..20).map(|i| 1000.0 + f64::from(i)).collect();
    assert_eq!(
        wake_due(&[reason("r3", 4500.0, None)], &s, &lim, 4590.0),
        WakeDecision::HourlyCap
    );
    assert_eq!(
        wake_due(&[reason("r3", 4500.0, None)], &s, &lim, 4601.0),
        WakeDecision::Wake
    );
}

#[test]
fn wake_message_respects_4kb_cap_and_preserves_footer_and_term() {
    let big = "🔥 ".repeat(3000);
    let r1 = WakeReason {
        id: "b1_first".into(),
        kind: "ask".into(),
        sender: "claude:owner".into(),
        summary: big.clone(),
        observed_at: 10.0,
        owner_ask: Some("owner-1".into()),
    };
    let r2 = WakeReason {
        id: "b1_second".into(),
        kind: "note".into(),
        sender: "codex:worker".into(),
        summary: "second item".into(),
        observed_at: 11.0,
        owner_ask: None,
    };
    let msg = wake_message(&[r1, r2], 9);
    assert!(msg.len() <= 4096);
    assert!(msg.ends_with("Term 9."));
    assert!(msg.contains("bridge pull"));
    assert!(msg.contains("bridge publish --kind answer"));
}

#[test]
fn limits_reads_optional_seat_section_from_bridge_lead_toml() {
    let tmp = tempfile::tempdir().unwrap();
    let def = limits(tmp.path());
    assert_eq!(def.settle_secs, 20.0);
    assert_eq!(def.min_gap_secs, 60.0);
    assert_eq!(def.max_wakes_per_hour, 20);
    assert_eq!(def.loop_input_tokens, 600_000);

    fs::write(
        tmp.path().join("bridge-lead.toml"),
        "[seat]\nsettle_secs = 5.0\nmax_wakes_per_hour = 3\nloop_input_tokens = 900000\n",
    )
    .unwrap();
    let custom = limits(tmp.path());
    assert_eq!(custom.settle_secs, 5.0);
    assert_eq!(custom.min_gap_secs, 60.0);
    assert_eq!(custom.max_wakes_per_hour, 3);
    assert_eq!(custom.loop_input_tokens, 900_000);
}

#[test]
fn option_c_seat_sandbox_bypass_allowlist() {
    for sub in guard::SEAT_BRIDGE_SUBCOMMANDS {
        let cmd = format!("csr-engine companion bridge {sub} --help");
        assert!(guard::check_seat_sandbox_bypass(&cmd).is_ok());
    }
    assert!(
        guard::check_seat_sandbox_bypass("csr-engine companion bridge build -- cargo test")
            .is_err()
    );
    assert!(guard::check_seat_sandbox_bypass("git push origin main").is_err());
    assert!(guard::check_seat_sandbox_bypass("rm -rf /tmp/x").is_err());
    assert!(
        guard::check_seat_sandbox_bypass("csr-engine companion bridge ps && git status").is_err()
    );
}

#[test]
fn resolve_lead_target_looks_up_room_lead() {
    let env = TestEnv::new();
    assert!(resolve_lead_target(&env.keep, &env.room).is_err());
    env.setup_between_turns();
    assert_eq!(
        resolve_lead_target(&env.keep, &env.room).unwrap(),
        "agy-seat-1"
    );
}

#[test]
fn drive_tick_enforces_settle_cooldown_hourly_cap_and_unpause() {
    let env = TestEnv::new();
    env.setup_between_turns();
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let lim = SeatLimits {
        settle_secs: 20.0,
        min_gap_secs: 60.0,
        max_wakes_per_hour: 2,
        loop_input_tokens: 600_000,
    };

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 25.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::NoReasons
    );

    let sender = Origin {
        provider: Provider::Claude,
        session: "owner-win".into(),
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    let mut wake_prompts = Vec::new();

    db.publish_at(
        PublishRequest {
            room: env.room.clone(),
            origin: sender.clone(),
            kind: ItemKind::Ask,
            summary: "first check".into(),
            data: json!({"owner": false}),
            to: Some("agy-seat-1".into()),
            body: Some((BodyKind::Transcript, "detail 1".into())),
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "ev-1".into(),
            caused_by: None,
            observed_at: env.t0 + 5.0,
            ttl_secs: None,
        },
        None,
        None,
        env.t0 + 5.0,
    )
    .unwrap();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 24.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Settling
    );

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 65.0,
            &lim,
            false,
            |_, _, msg| {
                wake_prompts.push(msg.unwrap());
                Ok(())
            }
        )
        .unwrap(),
        drive::Outcome::Woke
    );
    assert!(wake_prompts[0].contains("first check"));

    db.publish_at(
        PublishRequest {
            room: env.room.clone(),
            origin: sender.clone(),
            kind: ItemKind::Decision,
            summary: "second check".into(),
            data: json!({}),
            to: Some("agy-seat-1".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "ev-2".into(),
            caused_by: None,
            observed_at: env.t0 + 70.0,
            ttl_secs: None,
        },
        None,
        None,
        env.t0 + 70.0,
    )
    .unwrap();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 124.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Cooldown
    );

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 130.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Woke
    );

    db.publish_at(
        PublishRequest {
            room: env.room.clone(),
            origin: sender,
            kind: ItemKind::Decision,
            summary: "third check".into(),
            data: json!({}),
            to: Some("agy-seat-1".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "ev-3".into(),
            caused_by: None,
            observed_at: env.t0 + 140.0,
            ttl_secs: None,
        },
        None,
        None,
        env.t0 + 140.0,
    )
    .unwrap();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 200.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::HourlyCapPaused
    );
    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 210.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Paused
    );

    let blockers: i64 = db
        .with_conn(|c| {
            c.query_row(
                "SELECT COUNT(*) FROM bridge_items WHERE room = ?1 AND kind = 'blocker'",
                params![env.room],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(blockers, 1);

    unpause(&env.keep, &env.room).unwrap().unwrap();
    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 270.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Woke
    );
}

#[test]
fn drive_tick_pauses_after_two_failures_and_sets_needs_election() {
    let env = TestEnv::new();
    env.setup_between_turns();
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let lim = SeatLimits {
        settle_secs: 0.0,
        min_gap_secs: 0.0,
        max_wakes_per_hour: 20,
        loop_input_tokens: 600_000,
    };
    db.publish_at(
        PublishRequest {
            room: env.room.clone(),
            origin: Origin {
                provider: Provider::Claude,
                session: "owner-win".into(),
                worktree: env.repo.to_string_lossy().into_owned(),
            },
            kind: ItemKind::Decision,
            summary: "wake up".into(),
            data: json!({}),
            to: Some("agy-seat-1".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "ev-fail".into(),
            caused_by: None,
            observed_at: env.t0 + 1.0,
            ttl_secs: None,
        },
        None,
        None,
        env.t0 + 1.0,
    )
    .unwrap();

    assert!(matches!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 10.0,
            &lim,
            false,
            |_, _, _| anyhow::bail!("spawn failed")
        )
        .unwrap(),
        drive::Outcome::Failed { .. }
    ));
    assert!(!read(&env.keep, &env.room).unwrap().unwrap().paused);

    assert!(matches!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 11.0,
            &lim,
            false,
            |_, _, _| anyhow::bail!("spawn failed again")
        )
        .unwrap(),
        drive::Outcome::Failed { .. }
    ));
    let seat = read(&env.keep, &env.room).unwrap().unwrap();
    assert!(seat.paused);
    assert!(seat.needs_election);
}

#[test]
fn owner_ask_safety_net_publishes_final_reply_once() {
    let env = TestEnv::new();
    let run = env.setup_between_turns();
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let lim = SeatLimits {
        settle_secs: 0.0,
        min_gap_secs: 0.0,
        max_wakes_per_hour: 20,
        loop_input_tokens: 600_000,
    };

    let ask = db
        .publish_at(
            PublishRequest {
                room: env.room.clone(),
                origin: Origin {
                    provider: Provider::Claude,
                    session: "owner-win".into(),
                    worktree: env.repo.to_string_lossy().into_owned(),
                },
                kind: ItemKind::Ask,
                summary: "where is wp3?".into(),
                data: json!({"owner": true}),
                to: Some("agy-seat-1".into()),
                body: Some((BodyKind::Transcript, "status please".into())),
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "owner-ask-1".into(),
                caused_by: None,
                observed_at: env.t0 + 2.0,
                ttl_secs: None,
            },
            None,
            None,
            env.t0 + 2.0,
        )
        .unwrap();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 5.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Woke
    );

    run_state::update(&env.keep, &run.id, |r| {
        r.attempt = 2;
        Ok(())
    })
    .unwrap();
    fs::write(
        run.directory.join("log/agent-2.jsonl"),
        r#"{"event":"result","result":{"text":"WP3 checks passed cleanly."}}"#,
    )
    .unwrap();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 10.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::NoReasons
    );

    let answers: Vec<(String, Option<String>, Option<String>)> = db
        .with_conn(|c| {
            let mut st = c.prepare(
                "SELECT summary, to_session, caused_by FROM bridge_items WHERE room = ?1 AND kind = 'answer'",
            )?;
            let rows = st
                .query_map(params![env.room], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(answers.len(), 1);
    assert!(answers[0].0.contains("WP3 checks passed cleanly."));
    assert_eq!(answers[0].1.as_deref(), Some("owner-win"));
    assert_eq!(answers[0].2.as_deref(), Some(ask.item.id.as_str()));
}

#[test]
fn drive_tick_restarts_lost_conversation_with_next_term() {
    let env = TestEnv::new();
    let run = env.setup_between_turns();
    run_state::update(&env.keep, &run.id, |r| {
        r.state = "error".into();
        r.detail = r#"conversation "agy-seat-1" not found"#.into();
        Ok(())
    })
    .unwrap();
    let lim = SeatLimits::default();
    let mut launched_terms = Vec::new();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 30.0,
            &lim,
            false,
            |_, fresh, msg| {
                assert!(msg.is_none());
                launched_terms.push(fresh.lead_term);
                Ok(())
            }
        )
        .unwrap(),
        drive::Outcome::LostConversationRestarted
    );
    assert_eq!(launched_terms, vec![2]);
    let seat = read(&env.keep, &env.room).unwrap().unwrap();
    assert_eq!(seat.term, 2);
    assert!(seat.conversation.is_none());
}

#[test]
fn drive_tick_pauses_and_asks_owner_on_denied_seat_command() {
    let env = TestEnv::new();
    let run = env.setup_between_turns();
    run_state::update(&env.keep, &run.id, |r| {
        r.state = "denied".into();
        r.detail = "denied command(git status)".into();
        Ok(())
    })
    .unwrap();
    let lim = SeatLimits::default();

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 30.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::DeniedPaused
    );
    let seat = read(&env.keep, &env.room).unwrap().unwrap();
    assert!(seat.paused);
    assert_eq!(seat.denied_notified_attempt, 1);

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 40.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::Paused
    );

    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let asks: Vec<String> = db
        .with_conn(|c| {
            let mut st = c.prepare(
                "SELECT summary FROM bridge_items WHERE room = ?1 AND kind = 'ask' AND to_session = 'owner-win'",
            )?;
            let rows = st
                .query_map(params![env.room], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .unwrap();
    assert_eq!(asks.len(), 1);
    assert!(asks[0].contains("paused"));

    clear_pause_for_run(&env.keep, &env.room, &run.id).unwrap();
    assert!(!read(&env.keep, &env.room).unwrap().unwrap().paused);
}

#[test]
fn drive_tick_wakes_once_for_terminal_worker_run() {
    let env = TestEnv::new();
    env.setup_between_turns();
    let mut worker = env.seat_run(&uuid::Uuid::new_v4().to_string(), 1, "done", "ok");
    worker.seat = false;
    worker.lead = Origin {
        provider: Provider::Agy,
        session: "agy-seat-1".into(),
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    worker.label = "astra".into();
    worker.conversation = Some("codex-worker-1".into());
    run_state::save(&env.keep, &worker).unwrap();

    let lim = SeatLimits {
        settle_secs: 0.0,
        min_gap_secs: 0.0,
        max_wakes_per_hour: 20,
        loop_input_tokens: 600_000,
    };
    let mut messages = Vec::new();
    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 30.0,
            &lim,
            false,
            |_, _, m| {
                messages.push(m.unwrap());
                Ok(())
            }
        )
        .unwrap(),
        drive::Outcome::Woke
    );
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("Run astra reached done"));

    assert_eq!(
        drive::tick_with_launcher(
            &env.keep,
            &env.root,
            &env.room,
            env.t0 + 40.0,
            &lim,
            false,
            |_, _, _| Ok(())
        )
        .unwrap(),
        drive::Outcome::NoReasons
    );
}

#[test]
fn mcp_publish_to_lead_resolves_current_lead_session() {
    let env = TestEnv::new();
    env.setup_between_turns();
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let caller = scope::BoundCaller {
        room: env.room.clone(),
        origin: Origin {
            provider: Provider::Claude,
            session: "owner-win".into(),
            worktree: env.repo.to_string_lossy().into_owned(),
        },
    };
    let raw = mcp_bridge::publish_with_tool_use(
        &env.keep,
        &db,
        caller,
        mcp_bridge::BridgePublishParams {
            kind: "ask".into(),
            summary: "lead question".into(),
            data: None,
            to: Some("lead".into()),
            body: None,
            body_kind: None,
            caused_by: None,
            event_key: Some("mcp-to-lead-1".into()),
            ttl_secs: None,
        },
        None,
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let id = parsed["id"].as_str().unwrap().to_owned();
    let to: Option<String> = db
        .with_conn(|c| {
            c.query_row(
                "SELECT to_session FROM bridge_items WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(to.as_deref(), Some("agy-seat-1"));
}
