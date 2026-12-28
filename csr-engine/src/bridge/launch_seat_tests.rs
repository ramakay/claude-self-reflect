use super::*;
use crate::bridge::{
    item::{Origin, Provider},
    lead::{self, drive, seat},
    run_cli::{self, Commands, LeadCommand},
    run_state, scope,
    store::{self, BridgeStore},
};
use serde_json::json;
use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn init_repo(dir: &Path) {
    assert!(Command::new("git")
        .args(["init", "-q"])
        .arg(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .arg("-C")
        .arg(dir)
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
}

fn write_config(keep: &Path, root: &Path, with_lead_job: bool) {
    let kit = root.join("kit");
    fs::write(&kit, "Brief for {lead_provider}").unwrap();
    let job_line = if with_lead_job {
        "job = \"lead\"\n"
    } else {
        ""
    };
    let cfg = format!(
        r#"schema = 1
[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = false
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 4
[kits.test]
rules = "{kit}"
studio = "none"
kickoff = "{kit}"
[lanes.neon-lead]
provider = "agy"
{job_line}allow_unguarded = true
binary = "/usr/bin/true"
model = "gemini-4-neon-high"
args = []
env_unset = []
gates = []
kit = "test"
max_live = 1
"#,
        kit = kit.display()
    );
    fs::write(keep.join("bridge.toml"), cfg).unwrap();
}

fn persisted_seat_run(
    keep: &Path,
    repo: &Path,
    room: &str,
    conv: Option<&str>,
    state: &str,
    detail: &str,
) -> Run {
    let lead = Origin {
        provider: Provider::Claude,
        session: "owner-win".into(),
        worktree: repo.to_string_lossy().into_owned(),
    };
    let task_key = Uuid::new_v4().to_string();
    let id = run_state::run_id(room, &lead, &task_key);
    let dir = repo.join(".csr/bridge-runs").join(&id);
    for sub in ["inbox", "outbox", "log", "evidence"] {
        fs::create_dir_all(dir.join(sub)).unwrap();
    }
    fs::write(dir.join("brief.md"), "Lead the room").unwrap();
    fs::write(dir.join("KICKOFF.md"), "Kickoff").unwrap();
    let run = Run {
        supervisor: None,
        id: id.clone(),
        lane: "neon-lead".into(),
        worktree: repo.to_path_buf(),
        directory: dir,
        label: "neon-lead".into(),
        room: room.into(),
        lead,
        task_key,
        conversation: conv.map(str::to_owned),
        provider: Provider::Agy,
        model: "gemini-4-neon-high".into(),
        created: store::now_secs() - 10.0,
        pid: 0,
        start: 0,
        argv: String::new(),
        state: state.into(),
        detail: detail.into(),
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: String::new(),
        grants: vec![],
        unguarded: true,
        guard_incident: None,
        budget: None,
        before: vec![],
        after: vec![],
        window: None,
        attempt: 1,
        seat: true,
        lead_term: 1,
    };
    run_state::save(keep, &run).unwrap();
    run
}

struct A1Env {
    _tmp: TempDir,
    root: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    projects: PathBuf,
    room: String,
    now: f64,
}

impl A1Env {
    fn new(with_lead_job: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let keep = root.join(".claude-self-reflect/csr-companion");
        let projects = root.join(".claude/projects");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&projects).unwrap();
        init_repo(&repo);
        scope::set_enabled(&keep, true, "test", &[Provider::Claude, Provider::Agy]).unwrap();
        write_config(&keep, &root, with_lead_job);
        let (room, _) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .unwrap();
        let _ = BridgeStore::open(&store::default_path(&keep)).unwrap();
        Self {
            _tmp: tmp,
            root,
            repo,
            keep,
            projects,
            room,
            now: store::now_secs(),
        }
    }
}

#[test]
fn seat_off_accepts_v10_1_3_lead_lane_as_an_ordinary_worker() {
    let env = A1Env::new(true);
    let kit = env.root.join("kit");
    let cfg = format!(
        r#"schema = 1
[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = false
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 4
[kits.test]
rules = "{kit}"
studio = "none"
kickoff = "{kit}"
[lanes.neon-lead]
provider = "agy"
job = "lead"
allow_unguarded = true
binary = "/usr/bin/true"
model = "gemini-4-neon-high"
args = []
env_unset = []
gates = []
kit = "test"
max_live = 1
[lanes.worker-builder]
provider = "agy"
job = "builder"
allow_unguarded = true
binary = "/usr/bin/true"
model = "gemini-4-neon-high"
args = []
env_unset = []
gates = []
kit = "test"
max_live = 1
"#,
        kit = kit.display()
    );
    fs::write(env.keep.join("bridge.toml"), cfg).unwrap();

    let resolved = config::load(&env.keep, &env.repo)
        .expect("v10.1.3 config with job = \"lead\" must still load in 10.1.5");
    let mut check_out = Vec::new();
    config::check_to(&env.keep, &env.repo, &mut check_out)
        .expect("bridge config check must succeed with job = \"lead\"");
    let check_text = String::from_utf8(check_out).unwrap();
    let warning_lines: Vec<_> = check_text
        .lines()
        .filter(|line| line.starts_with("warning:"))
        .collect();
    assert_eq!(
        warning_lines.len(),
        1,
        "expected one warning line in config check output, got: {check_text}"
    );
    assert!(
        !warning_lines[0].contains("worker-builder"),
        "warning must not name builder lane: {}",
        warning_lines[0]
    );

    let me = scope::proc_info(std::process::id()).unwrap();
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let lead_origin = Origin {
        provider: Provider::Agy,
        session: "agy-live-lead".into(),
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db,
        &env.room,
        &lead_origin,
        Some((me.pid, me.started_at_us)),
        env.now - 30.0,
    )
    .unwrap();
    lead::observe_model(&db, &lead_origin, Some("gemini-4-neon-high")).unwrap();

    let brief_path = env.root.join("builder-brief.md");
    fs::write(&brief_path, "Run ordinary builder task").unwrap();

    let builder_run = create(
        &env.keep,
        &env.repo,
        &run_cli::Start {
            lane: Some("worker-builder".into()),
            brief: brief_path.clone(),
            worktree: Some(env.repo.clone()),
            new_worktree: None,
            from: None,
            label: Some("builder-ok".into()),
            rework_of: None,
            dry: false,
            budget: None,
            lead: Some("agy:agy-live-lead".into()),
        },
        None,
    )
    .expect("builder lane must launch normally when a lead lane is also configured");
    assert!(!builder_run.seat);
    assert_eq!(builder_run.lane, "worker-builder");

    let lead_run = create(
        &env.keep,
        &env.repo,
        &run_cli::Start {
            lane: Some("neon-lead".into()),
            rework_of: None,
            brief: brief_path,
            worktree: Some(env.repo.clone()),
            new_worktree: None,
            from: None,
            label: Some("lead-as-worker".into()),
            dry: false,
            budget: None,
            lead: Some("agy:agy-live-lead".into()),
        },
        None,
    )
    .expect("legacy lead lane must launch as an ordinary worker");
    assert!(!lead_run.seat);
    assert_eq!(lead_run.lane, "neon-lead");
    assert_eq!(lead_run.lead_term, builder_run.lead_term);
    assert!(seat::read(&env.keep, &env.room).unwrap().is_none());
    let runs = run_state::list(&env.keep).unwrap();
    assert_eq!(runs.len(), 2);
    for run in [&builder_run, &lead_run] {
        assert!(runs.iter().any(|r| r.id == run.id && !r.seat));
        assert_eq!(
            fs::read_to_string(run.directory.join("brief.md")).unwrap(),
            "Run ordinary builder task"
        );
    }
    assert!(
        warning_lines[0]
            == concat!(
                "warning: lanes.neon-lead.job: this lane runs as an ordinary worker in ",
                env!("CARGO_PKG_VERSION")
            ),
        "disabled seat warning"
    );

    let worker = Origin {
        session: "agy-legacy-worker".into(),
        ..lead_origin
    };
    store::explicit_join(
        &db,
        &env.room,
        &worker,
        Some((me.pid, me.started_at_us)),
        env.now,
    )
    .unwrap();
    run_state::update(&env.keep, &lead_run.id, |run| {
        run.conversation = Some(worker.session.clone());
        Ok(())
    })
    .unwrap();
    let cands = lead::candidates::gather(
        &env.keep,
        &db,
        &env.room,
        Some(&resolved.config),
        &lead::policy::Policy::default(),
        &lead::candidates::GatherOpts {
            now: env.now,
            automatic: true,
            include_incumbent: false,
            exclude_sessions: &[],
            exclude_seat_lanes: &[],
        },
    )
    .unwrap();
    assert!(
        cands.iter().all(|c| c.seat_lane.is_none()),
        "election candidates must never include a seat lane when seat is off"
    );
    let legacy_worker = cands
        .iter()
        .find(|c| c.origin.as_ref() == Some(&worker))
        .unwrap();
    assert_eq!(
        legacy_worker.filters.can_command.as_ref().unwrap_err(),
        "session is a managed worker run"
    );
}

#[test]
fn seat_off_refuses_persisted_seat_run_at_supervise_resume_and_capture() {
    let env = A1Env::new(false);
    let run = persisted_seat_run(
        &env.keep,
        &env.repo,
        &env.room,
        Some("agy-seat-persisted"),
        "done",
        "",
    );

    // 1. supervise refuses persisted seat run before spawning.
    let sup_err = supervise(&env.keep, &run.id, None, false).unwrap_err();
    assert!(
        format!("{sup_err:#}").contains("not available in 10."),
        "unexpected supervise error"
    );

    // 2. resume refuses persisted seat run.
    let resume_err = run_cli::run(
        &env.keep,
        &Commands::Resume {
            rework: false,
            run: run.id.clone(),
            message: None,
            text: Some("wake".into()),
        },
    )
    .unwrap_err();
    assert!(
        format!("{resume_err:#}").contains("not available in 10."),
        "unexpected resume error"
    );

    // 3. grant refuses persisted seat run without modifying grants.
    let grant_err = run_cli::run(
        &env.keep,
        &Commands::Grant {
            run: run.id.clone(),
            grant: "command(git status)".into(),
        },
    )
    .unwrap_err();
    assert!(
        format!("{grant_err:#}").contains("not available in 10."),
        "unexpected grant error"
    );
    assert!(
        run_state::read(&env.keep, &run.id)
            .unwrap()
            .grants
            .is_empty(),
        "grant refusal must not persist the grant"
    );

    // 4. capture refuses seat::take / seat::reopen_for_wake and writes no lead record.
    let cfg = config::load(&env.keep, &env.repo).unwrap().config;
    let init_event = json!({"event": "init", "conversation_id": "agy-seat-persisted"});
    let mut bound = false;
    let mut watch = super::super::read_watch::ReadWatch::default();
    let cap_err = capture(
        &env.keep,
        &run,
        &mut bound,
        &init_event,
        &init_event,
        &mut watch,
        &cfg,
    )
    .unwrap_err();
    assert!(
        format!("{cap_err:#}").contains("not available in 10."),
        "unexpected capture error"
    );
    assert!(
        lead::record(&env.keep, &env.room).unwrap().is_none(),
        "capture refusal must not create a room lead record"
    );

    // 5. create_seat_for_election and create_seat_recovery also refuse when seat is off.
    let elec_err = create_seat_for_election(
        &env.keep,
        &env.room,
        &env.repo,
        "neon-lead",
        &run.lead,
        "Lead the room",
        2,
        seat::PendingSeatElection {
            how: "quota".into(),
            reason: "quota".into(),
            runner_up: None,
            scores_json: None,
            gap_secs: None,
        },
    )
    .unwrap_err();
    assert!(
        format!("{elec_err:#}").contains("not available in 10."),
        "unexpected create_seat_for_election error"
    );
    let rec_err = create_seat_recovery(&env.keep, &run, 2, "lost").unwrap_err();
    assert!(
        format!("{rec_err:#}").contains("not available in 10."),
        "unexpected create_seat_recovery error"
    );
}

#[test]
fn seat_off_driver_creates_no_recovery_run() {
    let env = A1Env::new(false);
    let run = persisted_seat_run(
        &env.keep,
        &env.repo,
        &env.room,
        Some("agy-seat-lost"),
        "error",
        r#"conversation "agy-seat-lost" not found"#,
    );
    let seat_state = seat::Seat {
        run: run.id.clone(),
        lane: "neon-lead".into(),
        conversation: Some("agy-seat-lost".into()),
        term: 1,
        last_wake: env.now - 120.0,
        wakes: vec![],
        failures: 1,
        paused: true,
        pause_reason: Some("paused before upgrade".into()),
        wake_attempt: 1,
        pending_asks: vec![],
        reported_runs: Default::default(),
        denied_notified_attempt: 0,
        needs_election: false,
        pending_election: None,
    };
    seat::write(&env.keep, &env.room, &seat_state).unwrap();

    let out = drive::tick(&env.keep, &env.projects, &env.room, env.now).unwrap();
    assert_eq!(out, drive::Outcome::NoSeat);

    let limits = seat::limits(&env.keep);
    let forced =
        drive::tick_with_limits(&env.keep, &env.projects, &env.room, env.now, &limits, true)
            .unwrap();
    assert_eq!(forced, drive::Outcome::NoSeat);

    let wake_err = run_cli::run(
        &env.keep,
        &Commands::Lead {
            command: LeadCommand::Wake,
        },
    )
    .unwrap_err();
    assert!(
        format!("{wake_err:#}").contains("not available in 10."),
        "unexpected wake error"
    );
    assert!(
        seat::read(&env.keep, &env.room).unwrap().unwrap().paused,
        "lead wake refusal must happen before unpause"
    );

    // Poll must not call drive::tick or spawn recovery either.
    lead::poll_once(&env.keep, &env.projects, env.now);
    let runs = run_state::list(&env.keep).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, run.id);
}

#[test]
fn seat_run_session_cannot_take_lead_even_without_seat_env() {
    let env = A1Env::new(false);
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let me = scope::proc_info(std::process::id()).unwrap();
    let chain = vec![scope::ProcInfo {
        comm: "agy".into(),
        ..me
    }];

    // Case 1: persisted seat run bound by conversation id (pid = 0, start = 0), no env vars.
    let seat_session = "agy-seat-conv-only".to_string();
    let origin_a = Origin {
        provider: Provider::Agy,
        session: seat_session.clone(),
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db,
        &env.room,
        &origin_a,
        Some((me.pid, me.started_at_us)),
        env.now,
    )
    .unwrap();
    lead::observe_model(&db, &origin_a, Some("gemini-4-neon-high")).unwrap();
    persisted_seat_run(
        &env.keep,
        &env.repo,
        &env.room,
        Some(&seat_session),
        "running",
        "",
    );
    let err_a = lead::take(
        &env.keep,
        &env.projects,
        &db,
        &scope::BoundCaller {
            room: env.room.clone(),
            origin: origin_a,
        },
        &chain,
        true,
    )
    .unwrap_err();
    assert!(
        format!("{err_a:#}").contains("A worker session cannot take the lead."),
        "seat conversation must be refused by worker_session: {err_a:#}"
    );

    // Case 2: persisted seat run matched only by host process ancestry (different conversation).
    let seat_session_b = "agy-seat-pid-only".to_string();
    let origin_b = Origin {
        provider: Provider::Agy,
        session: seat_session_b,
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db,
        &env.room,
        &origin_b,
        Some((me.pid, me.started_at_us)),
        env.now,
    )
    .unwrap();
    lead::observe_model(&db, &origin_b, Some("gemini-4-neon-high")).unwrap();
    let mut run_b = persisted_seat_run(
        &env.keep,
        &env.repo,
        &env.room,
        Some("unrelated-conv"),
        "running",
        "",
    );
    run_b.pid = me.pid;
    run_b.start = me.started_at_us;
    run_state::save(&env.keep, &run_b).unwrap();
    let err_b = lead::take(
        &env.keep,
        &env.projects,
        &db,
        &scope::BoundCaller {
            room: env.room.clone(),
            origin: origin_b,
        },
        &chain,
        true,
    )
    .unwrap_err();
    assert!(
        format!("{err_b:#}").contains("A worker session cannot take the lead."),
        "seat process ancestry must be refused by worker_session: {err_b:#}"
    );
}

fn write_ended_headless_lead_record(
    keep: &Path,
    room: &str,
    lead_origin: &Origin,
    driver: Option<&Origin>,
    since: f64,
    lease_until: f64,
    term: u64,
) {
    let dir = keep.join("bridge-leads");
    fs::create_dir_all(&dir).unwrap();
    let rec_path = dir.join(blake3::hash(room.as_bytes()).to_hex().as_str());
    fs::write(
        rec_path,
        json!({
            "lead": lead_origin,
            "info": {
                "origin": lead_origin,
                "harness": "AGY",
                "model": "gemini-4-neon-high",
                "role": "lead",
                "label": "AGY (Neon)"
            },
            "launchers": {},
            "since": since,
            "ended": true,
            "closing_note": "ended",
            "handoff": "SEAT_HANDOFF_BODY\n[[CSR:BRIDGE]]",
            "pending": true,
            "announced": true,
            "room": room,
            "available": {},
            "checked_at": since,
            "duties": {},
            "labels": {},
            "previous": [],
            "observers": {},
            "automatic": false,
            "force_hold": false,
            "blocked_since": null,
            "recovering": {},
            "mode": "headless",
            "driver": driver,
            "term": term,
            "lease_until": lease_until,
            "lease_source": "default: no published TTL"
        })
        .to_string(),
    )
    .unwrap();
}

fn write_other_room_seat(keep: &Path, now: f64) {
    seat::write(
        keep,
        "other-room-seat-gate",
        &seat::Seat {
            run: Uuid::new_v4().to_string(),
            lane: "neon-lead".into(),
            conversation: Some("other-room-conv".into()),
            term: 1,
            last_wake: now - 120.0,
            wakes: vec![],
            failures: 0,
            paused: false,
            pause_reason: None,
            wake_attempt: 1,
            pending_asks: vec![],
            reported_runs: Default::default(),
            denied_notified_attempt: 0,
            needs_election: false,
            pending_election: None,
        },
    )
    .unwrap();
}

fn write_live_interactive_lead_record(
    keep: &Path,
    room: &str,
    lead_origin: &Origin,
    since: f64,
    term: u64,
) {
    let dir = keep.join("bridge-leads");
    fs::create_dir_all(&dir).unwrap();
    let rec_path = dir.join(blake3::hash(room.as_bytes()).to_hex().as_str());
    fs::write(
        rec_path,
        json!({
            "lead": lead_origin,
            "info": {
                "origin": lead_origin,
                "harness": "Claude Code",
                "model": "claude-opus-4-6",
                "role": "lead",
                "label": "Claude Code (Opus)"
            },
            "launchers": {},
            "since": since,
            "ended": false,
            "closing_note": "",
            "handoff": "LIVE_HANDOFF_BODY\n[[CSR:BRIDGE]]",
            "pending": false,
            "announced": true,
            "room": room,
            "available": {},
            "checked_at": since,
            "duties": {},
            "labels": {},
            "previous": [],
            "observers": {},
            "automatic": false,
            "force_hold": false,
            "blocked_since": null,
            "recovering": {},
            "mode": "interactive",
            "driver": null,
            "term": term,
            "lease_until": null,
            "lease_source": null
        })
        .to_string(),
    )
    .unwrap();
}

fn seed_non_seat_run_dirs(keep: &Path, repo: &Path, room: &str, count: usize) {
    let registry = run_state::registry(keep);
    fs::create_dir_all(&registry).unwrap();
    let lead = Origin {
        provider: Provider::Claude,
        session: "owner-win".into(),
        worktree: repo.to_string_lossy().into_owned(),
    };
    for idx in 0..count {
        let id = Uuid::new_v4().to_string();
        let dir = repo.join(".csr/bridge-runs").join(&id);
        let run = Run {
            supervisor: None,
            id: id.clone(),
            lane: "worker-lane".into(),
            worktree: repo.to_path_buf(),
            directory: dir,
            label: format!("worker-{idx}"),
            room: room.into(),
            lead: lead.clone(),
            task_key: id.clone(),
            conversation: None,
            provider: Provider::Codex,
            model: "gpt-5.4".into(),
            created: store::now_secs() - 10.0,
            pid: 0,
            start: 0,
            argv: String::new(),
            state: "done".into(),
            detail: String::new(),
            stopped_by: None,
            sandbox_bypasses: Default::default(),
            last_item: String::new(),
            grants: vec![],
            unguarded: true,
            guard_incident: None,
            budget: None,
            before: vec![],
            after: vec![],
            window: None,
            attempt: 1,
            seat: false,
            lead_term: 1,
        };
        let run_dir = registry.join(&id);
        fs::create_dir_all(&run_dir).unwrap();
        fs::write(
            run_dir.join("state.json"),
            serde_json::to_string(&run).unwrap(),
        )
        .unwrap();
    }
}

#[test]
fn seat_off_refuses_prompt_hook_renew_of_ended_seat_record() {
    let me = scope::proc_info(std::process::id()).unwrap();

    // Case A: persisted bridge-seats/<hash>.json + ended headless lead record inside lease, no driver.
    let env_a = A1Env::new(false);
    let db_a = BridgeStore::open(&store::default_path(&env_a.keep)).unwrap();
    let seat_sid_a = "agy-seat-renew-a";
    let seat_origin_a = Origin {
        provider: Provider::Agy,
        session: seat_sid_a.into(),
        worktree: env_a.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_a,
        &env_a.room,
        &seat_origin_a,
        Some((me.pid, me.started_at_us + 1)),
        env_a.now - 60.0,
    )
    .unwrap();
    let run_a = persisted_seat_run(
        &env_a.keep,
        &env_a.repo,
        &env_a.room,
        Some(seat_sid_a),
        "done",
        "",
    );
    seat::write(
        &env_a.keep,
        &env_a.room,
        &seat::Seat {
            run: run_a.id.clone(),
            lane: "neon-lead".into(),
            conversation: Some(seat_sid_a.into()),
            term: 4,
            last_wake: env_a.now - 120.0,
            wakes: vec![],
            failures: 0,
            paused: false,
            pause_reason: None,
            wake_attempt: 1,
            pending_asks: vec![],
            reported_runs: Default::default(),
            denied_notified_attempt: 0,
            needs_election: false,
            pending_election: None,
        },
    )
    .unwrap();
    write_ended_headless_lead_record(
        &env_a.keep,
        &env_a.room,
        &seat_origin_a,
        None,
        env_a.now - 120.0,
        env_a.now + 600.0,
        4,
    );

    let view_a = crate::bridge::standing::standing(&env_a.keep, &db_a, &env_a.room, env_a.now)
        .unwrap()
        .unwrap();
    assert_eq!(
        view_a.standing,
        crate::bridge::standing::Standing::Gone,
        "persisted seat conversation must not hold BetweenTurns when seat_enabled() is false"
    );
    assert!(
        lead::current(&env_a.keep, &env_a.room).is_none(),
        "ended persisted seat lead must not read as current when seat_enabled() is false"
    );
    assert!(
        !lead::renew(&env_a.keep, &env_a.room, &seat_origin_a, env_a.now).unwrap(),
        "lead::renew must refuse ended persisted seat conversation when seat_enabled() is false"
    );
    let _ = crate::bridge::brief::deliver_once(
        &env_a.keep,
        &db_a,
        &env_a.room,
        &seat_origin_a,
        store::Mode::Headless,
        env_a.now,
        |_| true,
    );
    let rec_a = lead::record(&env_a.keep, &env_a.room).unwrap().unwrap();
    assert!(
        rec_a.ended,
        "prompt hook deliver_once must leave ended seat lead record ended"
    );

    // Case B: persisted run_state with seat = true (without bridge-seats file) also stays ended.
    let env_b = A1Env::new(false);
    let db_b = BridgeStore::open(&store::default_path(&env_b.keep)).unwrap();
    let seat_sid_b = "agy-seat-renew-b";
    let seat_origin_b = Origin {
        provider: Provider::Agy,
        session: seat_sid_b.into(),
        worktree: env_b.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_b,
        &env_b.room,
        &seat_origin_b,
        Some((me.pid, me.started_at_us + 1)),
        env_b.now - 60.0,
    )
    .unwrap();
    persisted_seat_run(
        &env_b.keep,
        &env_b.repo,
        &env_b.room,
        Some(seat_sid_b),
        "done",
        "",
    );
    write_other_room_seat(&env_b.keep, env_b.now);
    write_ended_headless_lead_record(
        &env_b.keep,
        &env_b.room,
        &seat_origin_b,
        None,
        env_b.now - 120.0,
        env_b.now + 600.0,
        5,
    );
    let view_b = crate::bridge::standing::standing(&env_b.keep, &db_b, &env_b.room, env_b.now)
        .unwrap()
        .unwrap();
    assert_eq!(
        view_b.standing,
        crate::bridge::standing::Standing::Gone,
        "run_state persisted seat conversation must read Gone when seat_enabled() is false"
    );
    assert!(
        !lead::renew(&env_b.keep, &env_b.room, &seat_origin_b, env_b.now).unwrap(),
        "lead::renew must refuse run_state persisted seat conversation"
    );
    assert!(
        lead::record(&env_b.keep, &env_b.room)
            .unwrap()
            .unwrap()
            .ended
    );

    // Case C: ordinary non-seat headless lead with live driver inside lease still renews.
    let env_c = A1Env::new(false);
    let db_c = BridgeStore::open(&store::default_path(&env_c.keep)).unwrap();
    let driver_c = Origin {
        provider: Provider::Claude,
        session: "claude-live-driver".into(),
        worktree: env_c.repo.to_string_lossy().into_owned(),
    };
    let headless_c = Origin {
        provider: Provider::Codex,
        session: "codex-exec-nonseat".into(),
        worktree: env_c.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_c,
        &env_c.room,
        &driver_c,
        Some((me.pid, me.started_at_us)),
        env_c.now - 30.0,
    )
    .unwrap();
    store::explicit_join(
        &db_c,
        &env_c.room,
        &headless_c,
        Some((me.pid, me.started_at_us + 1)),
        env_c.now - 60.0,
    )
    .unwrap();
    write_ended_headless_lead_record(
        &env_c.keep,
        &env_c.room,
        &headless_c,
        Some(&driver_c),
        env_c.now - 120.0,
        env_c.now + 600.0,
        6,
    );
    let view_c = crate::bridge::standing::standing(&env_c.keep, &db_c, &env_c.room, env_c.now)
        .unwrap()
        .unwrap();
    assert_eq!(
        view_c.standing,
        crate::bridge::standing::Standing::BetweenTurns
    );
    assert!(lead::renew(&env_c.keep, &env_c.room, &headless_c, env_c.now).unwrap());
    assert!(
        !lead::record(&env_c.keep, &env_c.room)
            .unwrap()
            .unwrap()
            .ended
    );
}

#[test]
fn seat_off_fails_closed_on_malformed_run_state_and_seat_file_only_take() {
    let me = scope::proc_info(std::process::id()).unwrap();

    // Case 1a: valid seat run + unrelated malformed state.json in another run dir, no room seat file.
    let env_a = A1Env::new(false);
    let db_a = BridgeStore::open(&store::default_path(&env_a.keep)).unwrap();
    let seat_sid_a = "agy-seat-corrupt-sibling";
    let seat_origin_a = Origin {
        provider: Provider::Agy,
        session: seat_sid_a.into(),
        worktree: env_a.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_a,
        &env_a.room,
        &seat_origin_a,
        Some((me.pid, me.started_at_us + 1)),
        env_a.now - 60.0,
    )
    .unwrap();
    persisted_seat_run(
        &env_a.keep,
        &env_a.repo,
        &env_a.room,
        Some(seat_sid_a),
        "done",
        "",
    );
    let bad_dir_a = run_state::registry(&env_a.keep).join(Uuid::new_v4().to_string());
    fs::create_dir_all(&bad_dir_a).unwrap();
    fs::write(bad_dir_a.join("state.json"), "{corrupt").unwrap();
    write_other_room_seat(&env_a.keep, env_a.now);
    write_ended_headless_lead_record(
        &env_a.keep,
        &env_a.room,
        &seat_origin_a,
        None,
        env_a.now - 120.0,
        env_a.now + 600.0,
        7,
    );
    assert_eq!(
        seat::seat_conversation_match(&env_a.keep, &env_a.room, seat_sid_a),
        seat::SeatMatch::Yes,
        "valid seat run alongside corrupt sibling state.json must return SeatMatch::Yes"
    );
    let view_a = crate::bridge::standing::standing(&env_a.keep, &db_a, &env_a.room, env_a.now)
        .unwrap()
        .unwrap();
    assert_eq!(
        view_a.standing,
        crate::bridge::standing::Standing::Gone,
        "valid seat run alongside corrupt sibling state.json must still read Gone"
    );
    assert!(lead::current(&env_a.keep, &env_a.room).is_none());
    assert!(
        !lead::renew(&env_a.keep, &env_a.room, &seat_origin_a, env_a.now).unwrap(),
        "valid seat run alongside corrupt sibling state.json must refuse renew"
    );
    assert!(
        lead::record(&env_a.keep, &env_a.room)
            .unwrap()
            .unwrap()
            .ended
    );

    // Case 1b: indeterminate lookup (malformed state.json, no matching seat run, no room seat file)
    // must fail closed: no driverless BetweenTurns and no renew.
    let env_b = A1Env::new(false);
    let db_b = BridgeStore::open(&store::default_path(&env_b.keep)).unwrap();
    let sid_b = "agy-indeterminate-seat";
    let origin_b = Origin {
        provider: Provider::Agy,
        session: sid_b.into(),
        worktree: env_b.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_b,
        &env_b.room,
        &origin_b,
        Some((me.pid, me.started_at_us + 1)),
        env_b.now - 60.0,
    )
    .unwrap();
    let bad_dir_b = run_state::registry(&env_b.keep).join(Uuid::new_v4().to_string());
    fs::create_dir_all(&bad_dir_b).unwrap();
    fs::write(bad_dir_b.join("state.json"), "{corrupt").unwrap();
    write_other_room_seat(&env_b.keep, env_b.now);
    write_ended_headless_lead_record(
        &env_b.keep,
        &env_b.room,
        &origin_b,
        None,
        env_b.now - 120.0,
        env_b.now + 600.0,
        8,
    );
    let view_b = crate::bridge::standing::standing(&env_b.keep, &db_b, &env_b.room, env_b.now)
        .unwrap()
        .unwrap();
    assert_eq!(
        view_b.standing,
        crate::bridge::standing::Standing::Gone,
        "indeterminate run registry must fail closed on driverless BetweenTurns"
    );
    assert!(
        !lead::renew(&env_b.keep, &env_b.room, &origin_b, env_b.now).unwrap(),
        "indeterminate run registry must fail closed on renew"
    );
    assert!(
        lead::record(&env_b.keep, &env_b.room)
            .unwrap()
            .unwrap()
            .ended
    );

    // Case 2: seat-file-only (no run record in bridge-control/) refuses renew, standing, and manual take.
    let env_c = A1Env::new(false);
    let db_c = BridgeStore::open(&store::default_path(&env_c.keep)).unwrap();
    let seat_sid_c = "agy-seat-file-only";
    let seat_origin_c = Origin {
        provider: Provider::Agy,
        session: seat_sid_c.into(),
        worktree: env_c.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_c,
        &env_c.room,
        &seat_origin_c,
        Some((me.pid, me.started_at_us)),
        env_c.now - 30.0,
    )
    .unwrap();
    lead::observe_model(&db_c, &seat_origin_c, Some("gemini-4-neon-high")).unwrap();
    fs::write(
        env_c.keep.join("agy-usage.json"),
        json!({"at": env_c.now, "groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.96}]}]})
            .to_string(),
    )
    .unwrap();
    seat::write(
        &env_c.keep,
        &env_c.room,
        &seat::Seat {
            run: Uuid::new_v4().to_string(),
            lane: "neon-lead".into(),
            conversation: Some(seat_sid_c.into()),
            term: 4,
            last_wake: env_c.now - 120.0,
            wakes: vec![],
            failures: 0,
            paused: false,
            pause_reason: None,
            wake_attempt: 1,
            pending_asks: vec![],
            reported_runs: Default::default(),
            denied_notified_attempt: 0,
            needs_election: false,
            pending_election: None,
        },
    )
    .unwrap();
    write_ended_headless_lead_record(
        &env_c.keep,
        &env_c.room,
        &seat_origin_c,
        None,
        env_c.now - 120.0,
        env_c.now + 600.0,
        4,
    );

    assert!(
        !lead::renew(&env_c.keep, &env_c.room, &seat_origin_c, env_c.now).unwrap(),
        "seat-file-only conversation must be refused at renew"
    );
    let rec_after_renew = lead::record(&env_c.keep, &env_c.room).unwrap().unwrap();
    assert!(rec_after_renew.ended);

    let caller_c = scope::BoundCaller {
        room: env_c.room.clone(),
        origin: seat_origin_c,
    };
    let chain_c = vec![scope::ProcInfo {
        comm: "agy".into(),
        ..me
    }];
    let take_plain = lead::take(
        &env_c.keep,
        &env_c.projects,
        &db_c,
        &caller_c,
        &chain_c,
        false,
    )
    .unwrap_err();
    assert!(
        format!("{take_plain:#}").contains("not available in 10."),
        "unexpected plain take error for seat-file-only conversation"
    );
    let take_force = lead::take(
        &env_c.keep,
        &env_c.projects,
        &db_c,
        &caller_c,
        &chain_c,
        true,
    )
    .unwrap_err();
    assert!(
        format!("{take_force:#}").contains("not available in 10."),
        "unexpected force take error for seat-file-only conversation"
    );
    let final_rec = lead::record(&env_c.keep, &env_c.room).unwrap().unwrap();
    assert!(final_rec.ended);
    assert_eq!(final_rec.term, 4);
}

#[cfg(unix)]
struct DirModeGuard {
    path: PathBuf,
    restore: u32,
}

#[cfg(unix)]
impl Drop for DirModeGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.restore));
    }
}

#[cfg(unix)]
#[test]
fn seat_read_permission_error_fails_closed() {
    use std::os::unix::fs::PermissionsExt;
    let me = scope::proc_info(std::process::id()).unwrap();

    // Case A: unreadable bridge-seats dir refuses standing, current, and renew for ended headless record.
    let env_a = A1Env::new(false);
    let db_a = BridgeStore::open(&store::default_path(&env_a.keep)).unwrap();
    let sid_a = "agy-seat-perm-renew";
    let origin_a = Origin {
        provider: Provider::Agy,
        session: sid_a.into(),
        worktree: env_a.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_a,
        &env_a.room,
        &origin_a,
        Some((me.pid, me.started_at_us + 1)),
        env_a.now - 60.0,
    )
    .unwrap();
    seat::write(
        &env_a.keep,
        &env_a.room,
        &seat::Seat {
            run: Uuid::new_v4().to_string(),
            lane: "neon-lead".into(),
            conversation: Some(sid_a.into()),
            term: 9,
            last_wake: env_a.now - 120.0,
            wakes: vec![],
            failures: 0,
            paused: false,
            pause_reason: None,
            wake_attempt: 1,
            pending_asks: vec![],
            reported_runs: Default::default(),
            denied_notified_attempt: 0,
            needs_election: false,
            pending_election: None,
        },
    )
    .unwrap();
    write_ended_headless_lead_record(
        &env_a.keep,
        &env_a.room,
        &origin_a,
        None,
        env_a.now - 120.0,
        env_a.now + 600.0,
        9,
    );
    let seats_dir_a = env_a.keep.join("bridge-seats");
    let _guard_a = DirModeGuard {
        path: seats_dir_a.clone(),
        restore: 0o700,
    };
    fs::set_permissions(&seats_dir_a, fs::Permissions::from_mode(0o000)).unwrap();

    assert!(
        seat::read(&env_a.keep, &env_a.room).is_err(),
        "seat::read must surface permission error instead of Ok(None)"
    );
    assert_eq!(
        seat::seat_conversation_match(&env_a.keep, &env_a.room, sid_a),
        seat::SeatMatch::Unknown
    );
    let view_a = crate::bridge::standing::standing(&env_a.keep, &db_a, &env_a.room, env_a.now)
        .unwrap()
        .unwrap();
    assert_eq!(
        view_a.standing,
        crate::bridge::standing::Standing::Gone,
        "permission error reading bridge-seats must fail closed on driverless BetweenTurns"
    );
    assert!(lead::current(&env_a.keep, &env_a.room).is_none());
    assert!(
        !lead::renew(&env_a.keep, &env_a.room, &origin_a, env_a.now).unwrap(),
        "permission error reading bridge-seats must fail closed on renew"
    );
    assert!(
        lead::record(&env_a.keep, &env_a.room)
            .unwrap()
            .unwrap()
            .ended
    );
    drop(_guard_a);

    // Case B: unreadable bridge-seats dir refuses manual lead::take (plain and --force).
    let env_b = A1Env::new(false);
    let db_b = BridgeStore::open(&store::default_path(&env_b.keep)).unwrap();
    let sid_b = "agy-seat-perm-take";
    let origin_b = Origin {
        provider: Provider::Agy,
        session: sid_b.into(),
        worktree: env_b.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_b,
        &env_b.room,
        &origin_b,
        Some((me.pid, me.started_at_us)),
        env_b.now - 30.0,
    )
    .unwrap();
    lead::observe_model(&db_b, &origin_b, Some("gemini-4-neon-high")).unwrap();
    fs::write(
        env_b.keep.join("agy-usage.json"),
        json!({"at": env_b.now, "groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.96}]}]})
            .to_string(),
    )
    .unwrap();
    seat::write(
        &env_b.keep,
        &env_b.room,
        &seat::Seat {
            run: Uuid::new_v4().to_string(),
            lane: "neon-lead".into(),
            conversation: Some(sid_b.into()),
            term: 10,
            last_wake: env_b.now - 120.0,
            wakes: vec![],
            failures: 0,
            paused: false,
            pause_reason: None,
            wake_attempt: 1,
            pending_asks: vec![],
            reported_runs: Default::default(),
            denied_notified_attempt: 0,
            needs_election: false,
            pending_election: None,
        },
    )
    .unwrap();
    let seats_dir_b = env_b.keep.join("bridge-seats");
    let _guard_b = DirModeGuard {
        path: seats_dir_b.clone(),
        restore: 0o700,
    };
    fs::set_permissions(&seats_dir_b, fs::Permissions::from_mode(0o000)).unwrap();

    assert!(seat::read(&env_b.keep, &env_b.room).is_err());
    assert_eq!(
        seat::seat_conversation_match(&env_b.keep, &env_b.room, sid_b),
        seat::SeatMatch::Unknown
    );
    let caller_b = scope::BoundCaller {
        room: env_b.room.clone(),
        origin: origin_b,
    };
    let chain_b = vec![scope::ProcInfo {
        comm: "agy".into(),
        ..me
    }];
    let take_plain = lead::take(
        &env_b.keep,
        &env_b.projects,
        &db_b,
        &caller_b,
        &chain_b,
        false,
    )
    .unwrap_err();
    assert!(
        format!("{take_plain:#}").contains("not available in 10."),
        "unexpected plain take error on seat permission error"
    );
    let take_force = lead::take(
        &env_b.keep,
        &env_b.projects,
        &db_b,
        &caller_b,
        &chain_b,
        true,
    )
    .unwrap_err();
    assert!(
        format!("{take_force:#}").contains("not available in 10."),
        "unexpected force take error on seat permission error"
    );
    assert!(lead::record(&env_b.keep, &env_b.room).unwrap().is_none());
}

#[test]
fn locked_seat_guard_refuses_take_and_renew_when_seat_appears_mid_flight() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    let me = scope::proc_info(std::process::id()).unwrap();

    // Subcase 1: lead::take starts with no seat file (passes first locked check), seat file
    // appears during unlocked preparation before the second room_lock acquisition.
    let env_t = A1Env::new(false);
    let db_t = BridgeStore::open(&store::default_path(&env_t.keep)).unwrap();
    let sid_t = "agy-seat-midflight-take";
    let origin_t = Origin {
        provider: Provider::Agy,
        session: sid_t.into(),
        worktree: env_t.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_t,
        &env_t.room,
        &origin_t,
        Some((me.pid, me.started_at_us)),
        env_t.now - 30.0,
    )
    .unwrap();
    lead::observe_model(&db_t, &origin_t, Some("gemini-4-neon-high")).unwrap();
    fs::write(
        env_t.keep.join("agy-usage.json"),
        json!({"at": env_t.now, "groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.96}]}]})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        seat::seat_conversation_match(&env_t.keep, &env_t.room, sid_t),
        seat::SeatMatch::No
    );

    let fired_t = Arc::new(AtomicBool::new(false));
    let fired_t_cb = Arc::clone(&fired_t);
    let keep_t = env_t.keep.clone();
    let room_t = env_t.room.clone();
    let now_t = env_t.now;
    lead::set_take_before_second_lock_hook(Some(Box::new(move || {
        fired_t_cb.store(true, Ordering::SeqCst);
        seat::write(
            &keep_t,
            &room_t,
            &seat::Seat {
                run: Uuid::new_v4().to_string(),
                lane: "neon-lead".into(),
                conversation: Some(sid_t.into()),
                term: 5,
                last_wake: now_t - 120.0,
                wakes: vec![],
                failures: 0,
                paused: false,
                pause_reason: None,
                wake_attempt: 1,
                pending_asks: vec![],
                reported_runs: Default::default(),
                denied_notified_attempt: 0,
                needs_election: false,
                pending_election: None,
            },
        )
        .unwrap();
    })));
    let caller_t = scope::BoundCaller {
        room: env_t.room.clone(),
        origin: origin_t,
    };
    let chain_t = vec![scope::ProcInfo {
        comm: "agy".into(),
        ..me
    }];
    let take_res = lead::take(
        &env_t.keep,
        &env_t.projects,
        &db_t,
        &caller_t,
        &chain_t,
        true,
    );
    lead::set_take_before_second_lock_hook(None);
    assert!(
        fired_t.load(Ordering::SeqCst),
        "take mid-flight hook must run"
    );
    let take_err = take_res.expect_err("second locked seat check must refuse mid-flight take");
    assert!(
        format!("{take_err:#}").contains("not available in 10."),
        "unexpected mid-flight take error"
    );
    assert!(
        lead::record(&env_t.keep, &env_t.room).unwrap().is_none(),
        "mid-flight locked refusal must leave room lead record absent"
    );

    // Subcase 2: lead::renew starts with no seat file (passes unlocked early check), seat file
    // appears right before room_lock so the locked check independently refuses renewal.
    let env_r = A1Env::new(false);
    let db_r = BridgeStore::open(&store::default_path(&env_r.keep)).unwrap();
    let sid_r = "agy-seat-midflight-renew";
    let origin_r = Origin {
        provider: Provider::Agy,
        session: sid_r.into(),
        worktree: env_r.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_r,
        &env_r.room,
        &origin_r,
        Some((me.pid, me.started_at_us + 1)),
        env_r.now - 60.0,
    )
    .unwrap();
    write_ended_headless_lead_record(
        &env_r.keep,
        &env_r.room,
        &origin_r,
        None,
        env_r.now - 120.0,
        env_r.now + 600.0,
        6,
    );
    assert_eq!(
        seat::seat_conversation_match(&env_r.keep, &env_r.room, sid_r),
        seat::SeatMatch::No
    );
    drop(db_r);

    let fired_r = Arc::new(AtomicBool::new(false));
    let fired_r_cb = Arc::clone(&fired_r);
    let keep_r = env_r.keep.clone();
    let room_r = env_r.room.clone();
    let now_r = env_r.now;
    lead::set_renew_before_lock_hook(Some(Box::new(move || {
        fired_r_cb.store(true, Ordering::SeqCst);
        seat::write(
            &keep_r,
            &room_r,
            &seat::Seat {
                run: Uuid::new_v4().to_string(),
                lane: "neon-lead".into(),
                conversation: Some(sid_r.into()),
                term: 6,
                last_wake: now_r - 120.0,
                wakes: vec![],
                failures: 0,
                paused: false,
                pause_reason: None,
                wake_attempt: 1,
                pending_asks: vec![],
                reported_runs: Default::default(),
                denied_notified_attempt: 0,
                needs_election: false,
                pending_election: None,
            },
        )
        .unwrap();
        // Make opening bridge.db fail if renew falls through past the explicit locked guard to standing.
        let db_path = store::default_path(&keep_r);
        let _ = fs::remove_file(&db_path);
        for suffix in ["-wal", "-shm"] {
            let sidecar = db_path.with_file_name(format!(
                "{}{suffix}",
                db_path.file_name().unwrap().to_string_lossy()
            ));
            let _ = fs::remove_file(sidecar);
        }
        fs::create_dir(&db_path).unwrap();
    })));
    let renewed = lead::renew(&env_r.keep, &env_r.room, &origin_r, env_r.now)
        .expect("explicit locked guard must refuse before opening bridge.db");
    lead::set_renew_before_lock_hook(None);
    assert!(
        fired_r.load(Ordering::SeqCst),
        "renew mid-flight hook must run"
    );
    assert!(
        !renewed,
        "locked seat check in renew must independently refuse when seat appears after early check"
    );
    assert!(
        lead::record(&env_r.keep, &env_r.room)
            .unwrap()
            .unwrap()
            .ended,
        "locked renew refusal must leave ended record ended"
    );
}

#[test]
fn seat_match_skips_registry_walk_without_seat_files_and_fails_closed_on_unreadable_dir() {
    let env = A1Env::new(false);
    seed_non_seat_run_dirs(&env.keep, &env.repo, &env.room, 200);

    // 1. Missing bridge-seats directory: zero state.json reads.
    seat::reset_seat_match_counters();
    assert_eq!(
        seat::seat_conversation_match(&env.keep, &env.room, "claude-ordinary"),
        seat::SeatMatch::No
    );
    assert_eq!(
        seat::registry_state_reads(),
        0,
        "missing bridge-seats/ must skip the run registry walk"
    );

    // 2. Non-empty bridge-seats directory containing only a .lock file: zero state.json reads.
    let seats_dir = env.keep.join("bridge-seats");
    fs::create_dir_all(&seats_dir).unwrap();
    fs::write(seats_dir.join("room.lock"), "").unwrap();
    seat::reset_seat_match_counters();
    assert_eq!(
        seat::seat_conversation_match(&env.keep, &env.room, "claude-ordinary"),
        seat::SeatMatch::No
    );
    assert_eq!(
        seat::registry_state_reads(),
        0,
        "bridge-seats/ with no *.json file must skip the run registry walk"
    );

    // 3. One *.json seat file present: walks all 200 runs as before.
    write_other_room_seat(&env.keep, env.now);
    seat::reset_seat_match_counters();
    assert_eq!(
        seat::seat_conversation_match(&env.keep, &env.room, "claude-ordinary"),
        seat::SeatMatch::No
    );
    assert_eq!(
        seat::registry_state_reads(),
        200,
        "present seat *.json file must preserve full run registry check"
    );

    // 4. Unreadable bridge-seats directory fails closed with SeatMatch::Unknown and zero reads.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _guard = DirModeGuard {
            path: seats_dir.clone(),
            restore: 0o700,
        };
        fs::set_permissions(&seats_dir, fs::Permissions::from_mode(0o000)).unwrap();
        seat::reset_seat_match_counters();
        assert_eq!(
            seat::seat_conversation_match(&env.keep, &env.room, "claude-ordinary"),
            seat::SeatMatch::Unknown
        );
        assert_eq!(
            seat::registry_state_reads(),
            0,
            "unreadable bridge-seats/ must return Unknown without walking run registry"
        );
    }
}

#[test]
fn standing_brief_and_renew_defer_and_reuse_seat_match() {
    let me = scope::proc_info(std::process::id()).unwrap();

    // Subcase A: standing() and brief::view() do not call seat_conversation_match for a live interactive lead.
    let env = A1Env::new(false);
    let db = BridgeStore::open(&store::default_path(&env.keep)).unwrap();
    let lead_origin = Origin {
        provider: Provider::Claude,
        session: "claude-live-lead".into(),
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    let peer_origin = Origin {
        provider: Provider::Claude,
        session: "claude-live-peer".into(),
        worktree: env.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db,
        &env.room,
        &lead_origin,
        Some((me.pid, me.started_at_us)),
        env.now - 30.0,
    )
    .unwrap();
    db.note_presence(
        &lead_origin.session,
        store::Mode::Interactive,
        true,
        env.now - 10.0,
    )
    .unwrap();
    write_live_interactive_lead_record(&env.keep, &env.room, &lead_origin, env.now - 30.0, 2);
    store::explicit_join(
        &db,
        &env.room,
        &peer_origin,
        Some((me.pid, me.started_at_us)),
        env.now - 20.0,
    )
    .unwrap();
    write_other_room_seat(&env.keep, env.now);
    seed_non_seat_run_dirs(&env.keep, &env.repo, &env.room, 10);

    seat::reset_seat_match_counters();
    let view = crate::bridge::standing::standing(&env.keep, &db, &env.room, env.now)
        .unwrap()
        .unwrap();
    assert_eq!(view.standing, crate::bridge::standing::Standing::Live);
    assert_eq!(
        seat::seat_match_calls(),
        0,
        "live interactive lead standing must not call seat_conversation_match"
    );
    assert_eq!(seat::registry_state_reads(), 0);

    seat::reset_seat_match_counters();
    let brief = crate::bridge::brief::view(
        &env.keep,
        &db,
        &env.room,
        &peer_origin,
        store::Mode::Interactive,
        env.now,
    )
    .unwrap();
    assert!(brief.is_some());
    assert_eq!(
        seat::seat_match_calls(),
        0,
        "brief::view with live interactive lead must not call seat_conversation_match"
    );
    assert_eq!(seat::registry_state_reads(), 0);

    // Subcase B: renew skips expired headless record before seat scan, and scans once when in-lease.
    let env_r = A1Env::new(false);
    let db_r = BridgeStore::open(&store::default_path(&env_r.keep)).unwrap();
    write_other_room_seat(&env_r.keep, env_r.now);
    seed_non_seat_run_dirs(&env_r.keep, &env_r.repo, &env_r.room, 5);
    let driver = Origin {
        provider: Provider::Claude,
        session: "claude-driver".into(),
        worktree: env_r.repo.to_string_lossy().into_owned(),
    };
    let headless = Origin {
        provider: Provider::Codex,
        session: "codex-headless".into(),
        worktree: env_r.repo.to_string_lossy().into_owned(),
    };
    store::explicit_join(
        &db_r,
        &env_r.room,
        &driver,
        Some((me.pid, me.started_at_us)),
        env_r.now - 30.0,
    )
    .unwrap();
    store::explicit_join(
        &db_r,
        &env_r.room,
        &headless,
        Some((me.pid, me.started_at_us + 1)),
        env_r.now - 60.0,
    )
    .unwrap();

    write_ended_headless_lead_record(
        &env_r.keep,
        &env_r.room,
        &headless,
        Some(&driver),
        env_r.now - 120.0,
        env_r.now - 10.0,
        4,
    );
    seat::reset_seat_match_counters();
    assert!(!lead::renew(&env_r.keep, &env_r.room, &headless, env_r.now).unwrap());
    assert_eq!(
        seat::seat_match_calls(),
        0,
        "expired ended record in renew must exit before scanning seats"
    );
    assert_eq!(seat::registry_state_reads(), 0);

    write_ended_headless_lead_record(
        &env_r.keep,
        &env_r.room,
        &headless,
        Some(&driver),
        env_r.now - 120.0,
        env_r.now + 600.0,
        4,
    );
    seat::reset_seat_match_counters();
    assert!(lead::renew(&env_r.keep, &env_r.room, &headless, env_r.now).unwrap());
    assert_eq!(
        seat::seat_match_calls(),
        1,
        "renewable ended headless lead must call seat_conversation_match once under room_lock"
    );
    assert_eq!(
        seat::registry_state_reads(),
        5,
        "renewable ended headless lead must walk run registry once, not two or three times"
    );
    assert!(
        !lead::record(&env_r.keep, &env_r.room)
            .unwrap()
            .unwrap()
            .ended
    );
}
