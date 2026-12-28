use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, Mode, PublishRequest},
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tempfile::TempDir;

#[path = "support/exec_script.rs"]
mod exec_script;

fn ok(o: Output) -> String {
    if !o.status.success() {
        eprintln!("stderr: {}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(o.status.success());
    String::from_utf8(o.stdout).unwrap()
}

/// A stand-in program; as agy it answers `login --status` with "signed in".
fn script(path: &Path, body: &str) {
    let signed_in = r#"[ "${1-}" != login ] || exit 0"#;
    exec_script::write_executable(path, format!("#!/bin/sh\nset -eu\n{signed_in}\n{body}\n"));
}

struct ElectionFixture {
    _tmp: TempDir,
    root: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    room: String,
    worktree: String,
}

impl ElectionFixture {
    fn new(auto_handoff: bool) -> Self {
        Self::new_inner(auto_handoff, true)
    }

    fn new_seat_free(auto_handoff: bool) -> Self {
        Self::new_inner(auto_handoff, false)
    }

    fn new_inner(auto_handoff: bool, include_seat: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let keep = root.join(".claude-self-reflect/csr-companion");
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&repo).unwrap();
        ok(Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .output()
            .unwrap());
        ok(Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture",
            ])
            .output()
            .unwrap());
        scope::set_enabled(
            &keep,
            true,
            "fixture",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();

        fs::write(
            root.join("kit"),
            "Read {run_dir}/brief.md for {lead_provider}",
        )
        .unwrap();
        let (lanes_header, seat_section) = if include_seat {
            script(
                &root.join("agy"),
                r#"{
  printf '===INVOCATION===\n'
  printf '%s\n' "$@"
} >> "$HOME/agy.argv"
printf '%s\n' '{"event":"init","conversation_id":"agy-seat-e2e-1"}'
printf '%s\n' '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"seated reply"}}'
sleep 0.1"#,
            );
            (
                String::new(),
                format!(
                    r#"[lanes.neon-lead]
provider = "agy"
job = "lead"
allow_unguarded = true
binary = "{root}/agy"
model = "gemini-pro-orchestrator-neon"
args = []
env_unset = []
gates = ["neon"]
kit = "test"
max_live = 1
"#,
                    root = root.display()
                ),
            )
        } else {
            ("lanes = {}\n".to_owned(), String::new())
        };
        let policy = format!(
            r#"schema = 1
{lanes_header}[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
auto_handoff = {auto_handoff}
auto_handoff_margin_pct = 5
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 4
[gates.neon]
kind = "reading"
group = "Gemini Models"
window = "weekly"
min_left_pct = 15
max_age_secs = 3600
[gates.claude]
kind = "reading"
group = "Claude"
window = "weekly"
min_left_pct = 10
max_age_secs = 3600
[kits.test]
rules = "{root}/kit"
studio = "none"
kickoff = "{root}/kit"
{seat_section}"#,
            root = root.display()
        );
        fs::write(keep.join("bridge.toml"), policy).unwrap();

        Self {
            _tmp: tmp,
            root,
            repo,
            keep,
            room,
            worktree,
        }
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&self.repo)
            .args(["companion", "bridge"])
            .env("HOME", &self.root)
            .env("PATH", format!("{}:/usr/bin:/bin", self.root.display()))
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CSR_BRIDGE_SEAT")
            .env_remove("CSR_LEAD_TERM")
            .env_remove("CSR_NO_BRIDGE")
            .env_remove("CLAUDE_CONFIG_DIR");
        cmd
    }

    fn call(&self, args: &[&str]) -> String {
        ok(self.cli().args(args).output().unwrap())
    }

    fn write_quotas(&self, now: f64, gemini_left_frac: f64, claude_used_pct: f64) {
        let resets = now + 86_400.0;
        fs::write(
            self.keep.join("agy-usage.json"),
            json!({
                "at": now,
                "groups": [
                    {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": gemini_left_frac, "resets": resets}]}
                ]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            self.keep.join("usage-history.jsonl"),
            json!({"kind": "seven_day", "at": now, "used": claude_used_pct, "resets": resets})
                .to_string(),
        )
        .unwrap();
    }

    fn lead_record_path(&self) -> PathBuf {
        self.keep
            .join("bridge-leads")
            .join(blake3::hash(self.room.as_bytes()).to_hex().as_str())
    }

    fn seat_path(&self) -> PathBuf {
        self.keep.join("bridge-seats").join(format!(
            "{}.json",
            blake3::hash(self.room.as_bytes()).to_hex()
        ))
    }
}

#[test]
fn fixture_live_provider() {
    let Some(ready_path) = std::env::var_os("CSR_ELECTION_READY_FILE") else {
        return;
    };
    fs::write(ready_path, "ready\n").unwrap();
    let mut buf = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut buf);
}

static READY_SEQ: AtomicU64 = AtomicU64::new(0);

struct LiveProvider {
    child: Child,
    info: scope::ProcInfo,
}

impl LiveProvider {
    fn spawn(dir: &Path, provider: &str) -> Self {
        let exe = dir.join(provider);
        // Copied by a child process: a parallel test's fork cannot hold a write handle (ETXTBSY).
        exec_script::copy_executable(&std::env::current_exe().unwrap(), &exe);
        let seq = READY_SEQ.fetch_add(1, Ordering::Relaxed);
        let ready_file = dir.join(format!("live-ready-{provider}-{seq}.flag"));
        let _ = fs::remove_file(&ready_file);
        let mut child = Command::new(&exe)
            .args(["--exact", "--nocapture", "--", "fixture_live_provider"])
            .env("CSR_ELECTION_READY_FILE", &ready_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready_file.is_file() {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("live provider exited before signaling ready: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for live provider ready file"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let info = scope::proc_info(child.id()).unwrap();
        assert_eq!(
            scope::provider_of_comm(&info.comm).map(Provider::as_str),
            Some(provider),
            "expected live provider comm {provider}, got {}",
            info.comm
        );
        Self { child, info }
    }
}

impl Drop for LiveProvider {
    fn drop(&mut self) {
        let _ = self.child.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn term_71_closed_helper_returns_the_idle_room_to_its_previous_live_lead() {
    let f = ElectionFixture::new_seat_free(true);
    let now = store::now_secs();
    f.write_quotas(now, 0.80, 40.0);
    let claude = LiveProvider::spawn(&f.root, "claude");
    let helper = LiveProvider::spawn(&f.root, "agy");
    let db = BridgeStore::open(&store::default_path(&f.keep)).unwrap();
    let previous = Origin {
        provider: Provider::Claude,
        session: "previous-lead".into(),
        worktree: f.worktree.clone(),
    };
    let mistaken = Origin {
        provider: Provider::Agy,
        session: "term-71-helper".into(),
        worktree: f.worktree.clone(),
    };
    for (origin, live) in [(&previous, &claude), (&mistaken, &helper)] {
        store::explicit_join(
            &db,
            &f.room,
            origin,
            Some((live.info.pid, live.info.started_at_us)),
            now,
        )
        .unwrap();
        db.note_presence(&origin.session, Mode::Interactive, true, now)
            .unwrap();
    }
    fs::create_dir_all(f.keep.join("usage")).unwrap();
    fs::write(
        f.keep.join("usage/previous-lead.json"),
        json!({"at":now,"model":{"id":"claude-opus-5-5"}}).to_string(),
    )
    .unwrap();
    fs::create_dir_all(f.lead_record_path().parent().unwrap()).unwrap();
    fs::write(
        f.lead_record_path(),
        json!({
            "lead": mistaken, "room": f.room, "since": now - 120., "checked_at": now - 120.,
            "ended": false, "closing_note": "", "handoff": "", "pending": false,
            "announced": true, "launchers": {}, "term": 71, "mode": "interactive",
            "previous": [previous.session]
        })
        .to_string(),
    )
    .unwrap();
    drop(db);
    drop(helper);
    f.call(&["lead", "poll", "--now", &(now + 10.).to_string()]);
    let state: Value = serde_json::from_slice(&fs::read(f.lead_record_path()).unwrap()).unwrap();
    assert_eq!(state["lead"]["session"], previous.session);
    assert_eq!(state["term"], 72);
}

#[test]
fn bridge_lead_elect_prints_real_candidate_table_and_stats_without_mutating_room() {
    let f = ElectionFixture::new_seat_free(true);
    let now = store::now_secs();
    f.write_quotas(now, 0.947, 48.0);

    // Enroll both an eligible interactive Opus session (backed by a real live `claude` process)
    // and a worker-class Sonnet session so the release binary renders both winner and filtered rows.
    let live = LiveProvider::spawn(&f.root, "claude");
    let db = BridgeStore::open(&store::default_path(&f.keep)).unwrap();
    let opus = Origin {
        provider: Provider::Claude,
        session: "claude-opus-peer".into(),
        worktree: f.worktree.clone(),
    };
    store::explicit_join(
        &db,
        &f.room,
        &opus,
        Some((live.info.pid, live.info.started_at_us)),
        now,
    )
    .unwrap();
    db.note_presence(&opus.session, Mode::Interactive, true, now)
        .unwrap();
    fs::create_dir_all(f.keep.join("usage")).unwrap();
    fs::write(
        f.keep.join("usage").join(format!("{}.json", opus.session)),
        json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
    )
    .unwrap();

    let sonnet = Origin {
        provider: Provider::Claude,
        session: "claude-sonnet-session".into(),
        worktree: f.worktree.clone(),
    };
    store::explicit_join(
        &db,
        &f.room,
        &sonnet,
        Some((live.info.pid, live.info.started_at_us)),
        now,
    )
    .unwrap();
    db.note_presence(&sonnet.session, Mode::Interactive, true, now)
        .unwrap();
    fs::write(
        f.keep
            .join("usage")
            .join(format!("{}.json", sonnet.session)),
        json!({"at": now, "model": {"id": "claude-sonnet-5-5"}}).to_string(),
    )
    .unwrap();
    drop(db);

    let table_out = f.call(&["lead", "elect"]);
    assert!(table_out.contains("Candidate"), "{table_out}");
    assert!(table_out.contains("Claude Code (Opus)"), "{table_out}");
    assert!(
        table_out.contains("Winner: Claude Code (Opus)"),
        "{table_out}"
    );
    assert!(table_out.contains("filtered:"), "{table_out}");
    // Read-only: creates no lead record or seat file.
    assert!(!f.lead_record_path().exists());
    assert!(!f.seat_path().exists());

    let json_out: Value = serde_json::from_str(&f.call(&["lead", "elect", "--json"])).unwrap();
    assert!(json_out["winner"].is_number());
    assert!(json_out["ranked"].as_array().unwrap().len() >= 2);

    // Insert two term rows and verify `lead elect --stats`.
    let conn = Connection::open(store::default_path(&f.keep)).unwrap();
    conn.execute(
        "INSERT INTO bridge_lead_terms (room, term, session, provider, model, mode, how, reason, at, gap_secs, handoff_tokens, handoff_cache_read_tokens, runs_finished, accept_secs_json)
         VALUES (?1, 1, 's1', 'claude', 'claude-opus-5-5', 'interactive', 'manual', 'initial take', ?2, 120.0, 1000, 600, 2, '[10.0, 20.0]')",
        rusqlite::params![f.room, now - 3600.0],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO bridge_lead_terms (room, term, session, provider, model, mode, seat_lane, how, reason, at, gap_secs, runs_finished)
         VALUES (?1, 2, 's2', 'agy', 'gemini-pro-orchestrator-neon', 'headless', 'neon-lead', 'succession', 'weekly quota 94.7% to 52.0%', ?2, 60.0, 1)",
        rusqlite::params![f.room, now],
    )
    .unwrap();

    let stats_out = f.call(&["lead", "elect", "--stats"]);
    assert!(stats_out.contains("Lead outcome stats"));
    assert!(stats_out.contains("terms: 2"));
    assert!(stats_out.contains("minutes with no lead able to act: 3.0 min"));
    assert!(stats_out.contains("runs finished: 3"));

    let stats_json: Value =
        serde_json::from_str(&f.call(&["lead", "elect", "--stats", "--json"])).unwrap();
    assert_eq!(stats_json["terms"], 2);
    assert_eq!(stats_json["total_runs_finished"], 3);
}

#[ignore = "lead seat is off in 10.1.5"]
#[test]
fn gone_lead_waiting_note_and_stub_seat_seats_wakes_and_logs_one_term_row() {
    let f = ElectionFixture::new(true);
    let now = store::now_secs();
    f.write_quotas(now, 0.95, 60.0);

    let db = BridgeStore::open(&store::default_path(&f.keep)).unwrap();
    let old_lead = Origin {
        provider: Provider::Claude,
        session: "old-claude-lead".into(),
        worktree: f.worktree.clone(),
    };
    let me = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &db,
        &f.room,
        &old_lead,
        Some((me.pid, me.started_at_us + 1)),
        now - 7200.0,
    )
    .unwrap();
    db.mark_session_left(&old_lead.session, now - 3600.0)
        .unwrap();
    db.note_presence(&old_lead.session, Mode::Interactive, true, now - 7200.0)
        .unwrap();

    fs::create_dir_all(f.keep.join("bridge-leads")).unwrap();
    fs::write(
        f.lead_record_path(),
        json!({
            "lead": old_lead,
            "info": {"origin": old_lead, "harness": "Claude Code", "model": "claude-opus-5-5", "role": "lead", "label": "Claude Code (Opus)"},
            "launchers": {},
            "since": now - 7200.0,
            "ended": true,
            "closing_note": "ended",
            "handoff": "Old handoff",
            "pending": false,
            "announced": true,
            "room": f.room,
            "available": {},
            "checked_at": now - 120.0,
            "duties": {},
            "labels": {},
            "previous": [],
            "observers": {},
            "automatic": false,
            "force_hold": false,
            "blocked_since": null,
            "recovering": {},
            "mode": "interactive"
        })
        .to_string(),
    )
    .unwrap();

    // Waiting worker note addressed to the gone lead.
    let worker = Origin {
        provider: Provider::Agy,
        session: "worker-waiting-1".into(),
        worktree: f.worktree.clone(),
    };
    store::explicit_join(&db, &f.room, &worker, None, now - 60.0).unwrap();
    db.publish(
        PublishRequest {
            room: f.room.clone(),
            origin: worker.clone(),
            kind: ItemKind::Ask,
            summary: "Worker waiting on gone lead".into(),
            data: json!({}),
            to: Some(old_lead.session.clone()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "e2e-waiting-ask-1".into(),
            caused_by: None,
            observed_at: now - 60.0,
            ttl_secs: None,
        },
        Some(&f.keep),
    )
    .unwrap();
    drop(db);

    // 1. Monitor poll elects `neon-lead`, starts the stub seat, seats it, and logs 1 term row.
    f.call(&["lead", "poll", "--now", &format!("{now}")]);

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut seated_done = false;
    while Instant::now() < deadline {
        if f.seat_path().is_file() {
            let seat: Value = serde_json::from_slice(&fs::read(f.seat_path()).unwrap()).unwrap();
            let run_id = seat["run"].as_str().unwrap_or("");
            let rec: Value =
                serde_json::from_slice(&fs::read(f.lead_record_path()).unwrap()).unwrap();
            let state_path = f
                .keep
                .join("bridge-control")
                .join(run_id)
                .join("state.json");
            if rec["lead"]["session"] == "agy-seat-e2e-1"
                && rec["ended"] == true
                && state_path.is_file()
            {
                let run_json: Value =
                    serde_json::from_slice(&fs::read(state_path).unwrap()).unwrap();
                if run_json["state"] == "done" {
                    seated_done = true;
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(seated_done);

    // Verify bridge_lead_terms holds one row with the election reason.
    let conn = Connection::open(store::default_path(&f.keep)).unwrap();
    let (count, term, sid, seat_lane, how, reason): (i64, i64, String, Option<String>, String, String) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM bridge_lead_terms WHERE room = ?1), term, session, seat_lane, how, reason
             FROM bridge_lead_terms WHERE room = ?1 LIMIT 1",
            [&f.room],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(term, 2);
    assert_eq!(sid, "agy-seat-e2e-1");
    assert_eq!(seat_lane.as_deref(), Some("neon-lead"));
    assert_eq!(how, "succession");
    assert!(!reason.trim().is_empty());

    // After exit, the seated lead is BetweenTurns with a lease.
    let rec: Value = serde_json::from_slice(&fs::read(f.lead_record_path()).unwrap()).unwrap();
    assert_eq!(rec["mode"], "headless");
    assert!(rec["lease_until"].as_f64().is_some());

    // 2. Publish a new note addressed to the seat and run monitor poll past settle + cooldown.
    let seat_json: Value = serde_json::from_slice(&fs::read(f.seat_path()).unwrap()).unwrap();
    let last_wake = seat_json["last_wake"].as_f64().unwrap();
    let db = BridgeStore::open(&store::default_path(&f.keep)).unwrap();
    db.publish(
        PublishRequest {
            room: f.room.clone(),
            origin: worker,
            kind: ItemKind::Ask,
            summary: "Follow-up task for seated lead".into(),
            data: json!({}),
            to: Some("agy-seat-e2e-1".into()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "e2e-wake-ask-2".into(),
            caused_by: None,
            observed_at: last_wake + 5.0,
            ttl_secs: None,
        },
        Some(&f.keep),
    )
    .unwrap();
    drop(db);

    let wake_now = last_wake + 75.0;
    f.call(&["lead", "poll", "--now", &format!("{wake_now}")]);

    let wake_deadline = Instant::now() + Duration::from_secs(20);
    let mut woke = false;
    while Instant::now() < wake_deadline {
        let argv = fs::read_to_string(f.root.join("agy.argv")).unwrap_or_default();
        if argv.contains("--conversation")
            && argv.contains("agy-seat-e2e-1")
            && argv.contains("Follow-up task for seated lead")
        {
            woke = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(woke);
}

#[test]
fn auto_handoff_off_e2e_posts_one_notice_and_moves_nothing() {
    let f = ElectionFixture::new_seat_free(false);
    let now = store::now_secs();
    f.write_quotas(now, 0.95, 60.0);

    let live = LiveProvider::spawn(&f.root, "claude");
    let db = BridgeStore::open(&store::default_path(&f.keep)).unwrap();
    let old_lead = Origin {
        provider: Provider::Claude,
        session: "old-claude-lead".into(),
        worktree: f.worktree.clone(),
    };
    let me = scope::proc_info(std::process::id()).unwrap();
    store::explicit_join(
        &db,
        &f.room,
        &old_lead,
        Some((me.pid, me.started_at_us + 1)),
        now - 7200.0,
    )
    .unwrap();
    db.mark_session_left(&old_lead.session, now - 3600.0)
        .unwrap();
    db.note_presence(&old_lead.session, Mode::Interactive, true, now - 7200.0)
        .unwrap();

    // Enroll an interactive peer backed by a real live `claude` process so release-binary polling
    // ranks it and addresses the take notice to it.
    let claude_peer = Origin {
        provider: Provider::Claude,
        session: "claude-opus-peer".into(),
        worktree: f.worktree.clone(),
    };
    store::explicit_join(
        &db,
        &f.room,
        &claude_peer,
        Some((live.info.pid, live.info.started_at_us)),
        now - 60.0,
    )
    .unwrap();
    db.note_presence(&claude_peer.session, Mode::Interactive, true, now - 60.0)
        .unwrap();
    fs::create_dir_all(f.keep.join("usage")).unwrap();
    fs::write(
        f.keep
            .join("usage")
            .join(format!("{}.json", claude_peer.session)),
        json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
    )
    .unwrap();

    fs::create_dir_all(f.keep.join("bridge-leads")).unwrap();
    fs::write(
        f.lead_record_path(),
        json!({
            "lead": old_lead,
            "info": {"origin": old_lead, "harness": "Claude Code", "model": "claude-opus-5-5", "role": "lead", "label": "Claude Code (Opus)"},
            "launchers": {},
            "since": now - 7200.0,
            "ended": true,
            "closing_note": "ended",
            "handoff": "Old handoff",
            "pending": false,
            "announced": true,
            "room": f.room,
            "available": {},
            "checked_at": now - 120.0,
            "duties": {},
            "labels": {},
            "previous": [],
            "observers": {},
            "automatic": false,
            "force_hold": false,
            "blocked_since": null,
            "recovering": {},
            "mode": "interactive"
        })
        .to_string(),
    )
    .unwrap();

    let worker = Origin {
        provider: Provider::Agy,
        session: "worker-waiting-off".into(),
        worktree: f.worktree.clone(),
    };
    store::explicit_join(&db, &f.room, &worker, None, now - 60.0).unwrap();
    db.publish(
        PublishRequest {
            room: f.room.clone(),
            origin: worker,
            kind: ItemKind::Ask,
            summary: "Worker waiting with auto_handoff off".into(),
            data: json!({}),
            to: Some(old_lead.session.clone()),
            body: None,
            enforce_body_cap: true,
            trust: Trust::AgentReported,
            event_key: "e2e-off-ask-1".into(),
            caused_by: None,
            observed_at: now - 60.0,
            ttl_secs: None,
        },
        Some(&f.keep),
    )
    .unwrap();
    drop(db);

    f.call(&["lead", "poll", "--now", &format!("{now}")]);

    // Moves nothing: lead stays old_lead, no seat started, 0 rows in bridge_lead_terms.
    let rec: Value = serde_json::from_slice(&fs::read(f.lead_record_path()).unwrap()).unwrap();
    assert_eq!(rec["lead"]["session"], "old-claude-lead");
    assert!(!f.seat_path().exists());
    assert!(!f.root.join("agy.argv").exists());

    let conn = Connection::open(store::default_path(&f.keep)).unwrap();
    let term_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM bridge_lead_terms WHERE room = ?1",
            [&f.room],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(term_count, 0);

    let notices: Vec<(Option<String>, String)> = conn
        .prepare("SELECT to_session, summary FROM bridge_items WHERE room = ?1 AND kind = 'context_state'")
        .unwrap()
        .query_map([&f.room], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].0.as_deref(), Some("claude-opus-peer"));
    assert!(notices[0].1.contains("Take the lead"));
}
