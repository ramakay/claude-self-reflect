use super::*;
use crate::bridge::{
    item::{Origin, Provider},
    lead::{self, seat},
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

struct A1Env {
    _tmp: TempDir,
    repo: PathBuf,
    keep: PathBuf,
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
            repo,
            keep,
            room,
            now: store::now_secs(),
        }
    }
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
