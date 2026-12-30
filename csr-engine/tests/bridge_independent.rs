#![cfg(unix)]

use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, Mode, PublishRequest},
};
use fs2::FileExt;
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};

struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Room {
    _root: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    room: String,
    db: BridgeStore,
    lead: Origin,
    relay: Origin,
    codex_host: Host,
    claude_host: Host,
    _fixture_guard: fs::File,
}

impl Room {
    fn new() -> Self {
        // Cargo's threads and nextest's separate processes share the binary directory.
        // Serialize the subprocess fixtures there without creating a shared file.
        let test_binary = std::env::current_exe().unwrap();
        let fixture_guard = fs::File::open(test_binary.parent().unwrap()).unwrap();
        FileExt::lock_exclusive(&fixture_guard).unwrap();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().canonicalize().unwrap();
        let repo = home.join("repo");
        assert!(Command::new("git")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        fs::create_dir_all(home.join(".claude/sessions")).unwrap();
        fs::create_dir_all(home.join(".claude/projects")).unwrap();
        for provider in ["claude", "codex", "agy"] {
            fs::copy(&test_binary, home.join(provider)).unwrap();
        }
        let host = |provider: &str| {
            Host(
                Command::new(home.join(provider))
                    .args(["--exact", "mock_provider_host", "--ignored", "--nocapture"])
                    .env_clear()
                    .env("CSR_RELAY_FIXTURE_HOLD", "1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap(),
            )
        };
        let codex_host = host("codex");
        let claude_host = host("claude");
        let keep = home.join(".claude-self-reflect/csr-companion");
        scope::set_enabled(
            &keep,
            true,
            "fixture",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        fs::write(
            keep.join("bridge.toml"),
            include_str!("fixtures/bridge/lead.toml")
                .replace("[defaults]", "[defaults]\nauto_handoff = true"),
        )
        .unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let origin = |provider| Origin {
            provider,
            session: uuid::Uuid::new_v4().to_string(),
            worktree: worktree.clone(),
        };
        Self {
            _root: root,
            home,
            repo,
            keep,
            room,
            db,
            lead: origin(Provider::Codex),
            relay: origin(Provider::Claude),
            codex_host,
            claude_host,
            _fixture_guard: fixture_guard,
        }
    }

    fn engine(&self, args: &[&str], hook: Option<Value>, independent: bool) -> Output {
        let engine_stdout = tempfile::NamedTempFile::new_in(&self.home).unwrap();
        let mut cmd = Command::new(self.home.join("claude"));
        cmd.args(["--exact", "mock_provider_host", "--ignored", "--nocapture"])
            .env_clear()
            .env("HOME", &self.home)
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("PATH", "/usr/bin:/bin")
            .env("CLAUDE_CONFIG_DIR", self.home.join(".claude"))
            .env(
                "CSR_RELAY_FIXTURE_SESSION",
                json!({"sessionId": self.relay.session, "cwd": self.repo}).to_string(),
            )
            .env(
                "CSR_RELAY_FIXTURE_ARGS",
                serde_json::to_string(args).unwrap(),
            )
            .env("CSR_RELAY_FIXTURE_STDOUT", engine_stdout.path())
            .env("CSR_NO_PANE", "1")
            .current_dir(&self.repo)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        if independent {
            cmd.env("CSR_BRIDGE_INDEPENDENT", "1");
        }
        if hook.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let mut child = cmd.spawn().unwrap();
        if let Some(input) = hook {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.to_string().as_bytes())
                .unwrap();
        }
        let mut output = child.wait_with_output().unwrap();
        output.stdout = fs::read(engine_stdout.path()).unwrap();
        output
    }

    fn join(&self, session: &str, flags: &[&str]) -> Output {
        let mut args = vec![
            "companion",
            "bridge",
            "join",
            "--provider",
            "claude",
            "--session",
            session,
        ];
        args.extend_from_slice(flags);
        self.engine(&args, None, false)
    }

    fn host_steps(&self, provider: &str, steps: &[Value]) -> Vec<Value> {
        let output = Command::new(self.home.join(provider))
            .args(["--exact", "mock_provider_host", "--ignored", "--nocapture"])
            .env_clear()
            .env("HOME", &self.home)
            .env("CODEX_HOME", self.home.join(".codex"))
            .env("PATH", "/usr/bin:/bin")
            .env("CLAUDE_CONFIG_DIR", self.home.join(".claude"))
            .env("CSR_RELAY_FIXTURE_STEPS", json!(steps).to_string())
            .env("CSR_NO_PANE", "1")
            .current_dir(&self.repo)
            .output()
            .unwrap();
        self.assert_success(&output, "persistent provider fixture");
        let stdout = String::from_utf8(output.stdout).unwrap();
        serde_json::from_str(
            stdout
                .split_once("FIXTURE:")
                .unwrap()
                .1
                .lines()
                .next()
                .unwrap(),
        )
        .unwrap()
    }

    fn step(&self, host_session: &str, args: &[&str], hook: Option<Value>) -> Value {
        json!({
            "session": host_session,
            "cwd": self.repo,
            "args": args,
            "hook": hook,
        })
    }

    fn prompt_step(&self, host_session: &str, hook_session: &str) -> Value {
        self.step(
            host_session,
            &["hook", "prompt-submit"],
            Some(json!({
                "session_id": hook_session, "cwd": self.repo, "prompt": "Check fixture results.",
                "model": "claude-opus-5-5"
            })),
        )
    }

    fn join_step(&self, provider: &str, host_session: &str, session: &str, mode: &str) -> Value {
        let mut args = vec![
            "companion",
            "bridge",
            "join",
            "--provider",
            provider,
            "--session",
            session,
        ];
        if !mode.is_empty() {
            args.push(mode);
        }
        self.step(host_session, &args, None)
    }

    fn human_at(&self, session: &str) -> Option<f64> {
        self.database()
            .query_row(
                "SELECT (SELECT human_at FROM bridge_presence WHERE session = ?1)",
                [session],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn assert_success(&self, output: &Output, operation: &str) {
        assert!(
            output.status.success(),
            "{operation} failed ({})",
            output.status
        );
    }

    fn prompt(&self, independent: bool) -> String {
        self.prompt_for(&self.relay.session, independent)
    }

    fn prompt_for(&self, session: &str, independent: bool) -> String {
        let output = self.engine(
            &["hook", "prompt-submit"],
            Some(json!({
                "session_id": session,
                "cwd": self.repo,
                "model": "claude-opus-5-5",
                "prompt": "Please compare these two fixture results.",
            })),
            independent,
        );
        self.assert_success(&output, "Claude prompt hook");
        let output = String::from_utf8(output.stdout).unwrap();
        if session == self.relay.session && (independent || self.independent(session)) {
            Self::assert_no_lead_instruction(&output);
        }
        output
    }

    fn assert_no_lead_instruction(output: &str) {
        let output = output.to_ascii_lowercase();
        for instruction in [
            "take the lead",
            "no longer lead",
            "leave the lead alone",
            "you are now the lead",
            "csr_bridge_take_lead",
            "companion bridge lead take",
        ] {
            assert!(
                !output.contains(instruction),
                "independent relay received a lead instruction"
            );
        }
    }

    fn independent_prompt(&self, set_env: bool) {
        // A native hook skips a prompt when the enrollment lock is busy, or when a loaded machine
        // does not answer inside its time limit: the next prompt does it. Three prompts as before,
        // and up to ten while nothing was saved yet.
        let brief_delivered = (0..10)
            .take_while(|turn| *turn < 3 || !self.independent(&self.relay.session))
            .any(|_| self.prompt(set_env).contains("Next: independent."));
        assert!(
            self.independent(&self.relay.session),
            "independent mode was not persisted"
        );
        if !brief_delivered {
            let brief = self.engine(&["companion", "bridge", "brief"], None, false);
            self.assert_success(&brief, "independent room brief");
            let brief = String::from_utf8_lossy(&brief.stdout);
            assert!(brief.contains("Next: independent."));
            Self::assert_no_lead_instruction(&brief);
        }
    }

    fn election_preview(&self) -> Value {
        let output = self.engine(
            &["companion", "bridge", "lead", "elect", "--json"],
            None,
            false,
        );
        self.assert_success(&output, "automatic election preview");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn bind_live(&self, origin: &Origin, host: &Host, at: f64) {
        let process = scope::proc_info(host.0.id()).unwrap();
        assert!(scope::provider_of_comm(&process.comm) == Some(origin.provider));
        store::explicit_join(
            &self.db,
            &self.room,
            origin,
            Some((process.pid, process.started_at_us)),
            at,
        )
        .unwrap();
    }

    fn lead_path(&self) -> PathBuf {
        self.keep
            .join("bridge-leads")
            .join(blake3::hash(self.room.as_bytes()).to_hex().as_str())
    }

    fn lead_record(&self) -> Value {
        serde_json::from_slice(&fs::read(self.lead_path()).unwrap()).unwrap()
    }

    fn meter(&self, now: f64, resets: f64) {
        fs::write(
            self.keep.join("usage-history.jsonl"),
            json!({"kind": "seven_day", "at": now, "used": 10., "resets": resets}).to_string(),
        )
        .unwrap();
    }

    fn database(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(store::default_path(&self.keep)).unwrap()
    }

    fn independent(&self, session: &str) -> bool {
        self.database()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_independent_sessions WHERE session = ?1)",
                [session],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn seed_lead(&self, active: bool, term: u64, now: f64) {
        self.bind_live(&self.lead, &self.codex_host, now);
        let usage = self.keep.join("usage");
        fs::create_dir_all(&usage).unwrap();
        fs::write(
            usage.join(format!("{}.json", self.relay.session)),
            json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
        )
        .unwrap();
        self.db
            .note_presence(&self.lead.session, Mode::Interactive, true, now - 2_700.)
            .unwrap();
        self.database()
            .execute(
                "INSERT INTO bridge_session_models(session, model) VALUES (?1, 'gpt-6.2-astra')",
                [&self.lead.session],
            )
            .unwrap();
        if active {
            self.db
                .begin_turn(
                    &self.room,
                    &self.lead,
                    "active",
                    Some("Work on fixture"),
                    now,
                )
                .unwrap();
        }
        fs::create_dir_all(self.lead_path().parent().unwrap()).unwrap();
        fs::write(
            self.lead_path(),
            json!({
                "room": self.room, "lead": self.lead, "mode": "interactive",
                "since": now - 2_700., "checked_at": now - 120., "term": term,
                "ended": false, "pending": false, "announced": true,
                "handoff": "Synthetic handoff", "closing_note": "", "launchers": {}
            })
            .to_string(),
        )
        .unwrap();
    }

    fn poll(&self, now: f64) {
        let output = self.engine(
            &[
                "companion",
                "bridge",
                "lead",
                "poll",
                "--now",
                &now.to_string(),
            ],
            None,
            false,
        );
        assert!(output.status.success(), "fixture monitor failed");
    }

    fn assert_still_leads(&self, term: u64, now: f64) {
        let state = self.lead_record();
        assert!(
            state["lead"]["session"].as_str() == Some(self.lead.session.as_str()),
            "leadership changed"
        );
        assert_eq!(state["term"], term);
        assert_eq!(state["checked_at"], now);
    }
}

#[test]
#[ignore = "dispatched by the isolated provider fixture"]
fn mock_provider_host() {
    if std::env::var_os("CSR_RELAY_FIXTURE_HOLD").is_some() {
        let _ = std::io::stdin().read(&mut [0]);
        return;
    }
    if let Ok(steps) = std::env::var("CSR_RELAY_FIXTURE_STEPS") {
        let steps: Vec<Value> = serde_json::from_str(&steps).unwrap();
        let dir = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
        let file = dir
            .join("sessions")
            .join(format!("{}.json", std::process::id()));
        let mut results = Vec::new();
        for step in steps {
            let session = step["session"].as_str().unwrap();
            fs::write(
                &file,
                json!({"sessionId": session, "cwd": step["cwd"]}).to_string(),
            )
            .unwrap();
            let args: Vec<String> = serde_json::from_value(step["args"].clone()).unwrap();
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
            cmd.args(args)
                .env("CODEX_THREAD_ID", session)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if step["independent"] == true {
                cmd.env("CSR_BRIDGE_INDEPENDENT", "1");
            }
            if step["managed"] == true {
                cmd.env("CSR_BRIDGE_RUN", "fixture-run");
            }
            let mut child = cmd.spawn().unwrap();
            if !step["hook"].is_null() {
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(step["hook"].to_string().as_bytes())
                    .unwrap();
            }
            let out = child.wait_with_output().unwrap();
            results.push(json!({
                "ok": out.status.success(),
                "stdout": String::from_utf8_lossy(&out.stdout),
                "stderr": String::from_utf8_lossy(&out.stderr),
            }));
        }
        println!("FIXTURE:{}", json!(results));
        return;
    }
    let Ok(args) = std::env::var("CSR_RELAY_FIXTURE_ARGS") else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&args).unwrap();
    let config = PathBuf::from(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap());
    let session = std::env::var("CSR_RELAY_FIXTURE_SESSION").unwrap();
    fs::write(
        config
            .join("sessions")
            .join(format!("{}.json", std::process::id())),
        session,
    )
    .unwrap();
    let stdout = fs::File::create(std::env::var_os("CSR_RELAY_FIXTURE_STDOUT").unwrap()).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .args(args)
        .stdout(stdout)
        .status()
        .unwrap();
    std::process::exit(status.code().unwrap_or(1));
}

#[test]
fn claude_relay_inherits_only_for_the_verified_window_and_respects_participate() {
    let room = Room::new();
    let now = store::now_secs();
    room.seed_lead(false, 31, now);
    let sid = room.relay.session.as_str();
    let unrelated = uuid::Uuid::new_v4().to_string();
    let cleared = uuid::Uuid::new_v4().to_string();
    let later = uuid::Uuid::new_v4().to_string();
    let first = room.host_steps(
        "claude",
        &[room.join_step("claude", sid, sid, "--independent")],
    );
    assert_eq!(first[0]["ok"], true);
    // A restarted host resumes the same session id, then /clear changes only the id.
    let results = room.host_steps(
        "claude",
        &[
            room.prompt_step(sid, sid),
            room.prompt_step(sid, &unrelated),
            room.step(
                &cleared,
                &["companion", "bridge", "lead", "take", "--force"],
                None,
            ),
            room.prompt_step(&cleared, &cleared),
            room.join_step("claude", &cleared, &cleared, "--participate"),
            room.prompt_step(&later, &later),
        ],
    );
    assert!(results[..2]
        .iter()
        .chain(&results[3..])
        .all(|step| step["ok"] == true));
    assert_eq!(results[2]["ok"], false);
    assert!(results[2]["stderr"]
        .as_str()
        .unwrap()
        .contains("independent session cannot take the lead"));
    assert!(results[3]["stdout"]
        .as_str()
        .unwrap()
        .contains("Next: independent."));
    assert!(!room.independent(&cleared));
    assert!(room.independent(sid));
    assert!(!room.independent(&later));
    assert!(room.human_at(&later).is_some());
    assert!(room.db.session_by_id(&unrelated).unwrap().is_none());
}

#[test]
fn claude_relay_resumes_a_reaped_session_without_claiming_other_bindings() {
    let room = Room::new();
    let now = store::now_secs().floor();
    room.seed_lead(true, 31, now);
    room.meter(now, now + 3_600.);
    let sid = room.relay.session.as_str();
    let resumed = uuid::Uuid::new_v4().to_string();
    let cleared = uuid::Uuid::new_v4().to_string();
    let left = uuid::Uuid::new_v4().to_string();
    let old = room.host_steps(
        "claude",
        &[
            room.prompt_step(&resumed, &resumed),
            room.prompt_step(&left, &left),
        ],
    );
    assert!(old.iter().all(|step| step["ok"] == true));
    let previous = room.db.session_by_id(&resumed).unwrap().unwrap();
    assert!(previous.agent_pid.is_some());
    assert!(!room.independent(&resumed));
    assert!(room.human_at(&resumed).is_some());
    assert!(room.db.briefed(&resumed).unwrap());
    let reaped_at = store::now_secs();
    assert_eq!(
        room.db
            .reap_dead_sessions(Some(&room.room), reaped_at)
            .unwrap(),
        2
    );
    assert!(room
        .db
        .session_by_id(&resumed)
        .unwrap()
        .unwrap()
        .left_at
        .is_some());
    room.db.mark_session_left(&left, reaped_at).unwrap();

    let live = Origin {
        provider: Provider::Claude,
        session: uuid::Uuid::new_v4().to_string(),
        worktree: room.relay.worktree.clone(),
    };
    room.bind_live(&live, &room.claude_host, now);
    let binding = room.db.session_by_id(&live.session).unwrap().unwrap();
    room.db
        .publish(
            PublishRequest {
                room: room.room.clone(),
                origin: room.lead.clone(),
                kind: ItemKind::Decision,
                summary: "Offline reply for the resumed relay".into(),
                data: json!({}),
                to: Some(resumed.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "resume-reply".into(),
                observed_at: store::now_secs(),
                ttl_secs: None,
                caused_by: None,
            },
            Some(&room.keep),
        )
        .unwrap();

    // Keep the marked host alive through the prompt, inbox push and T4 poll.
    let poll_at = now + 20.;
    let results = room.host_steps(
        "claude",
        &[
            room.join_step("claude", sid, sid, "--independent"),
            room.prompt_step(&cleared, &cleared),
            room.prompt_step(&resumed, &resumed),
            room.step(
                &resumed,
                &[
                    "companion",
                    "bridge",
                    "lead",
                    "poll",
                    "--now",
                    &poll_at.to_string(),
                ],
                None,
            ),
            room.prompt_step(&live.session, &live.session),
            room.prompt_step(&left, &left),
        ],
    );
    assert!(results.iter().all(|step| step["ok"] == true));
    assert!(results[2]["stdout"]
        .as_str()
        .unwrap()
        .contains("Offline reply for the resumed relay"));
    Room::assert_no_lead_instruction(results[2]["stdout"].as_str().unwrap());
    let rebound = room.db.session_by_id(&resumed).unwrap().unwrap();
    let window = room.db.session_by_id(sid).unwrap().unwrap();
    assert_eq!(rebound.left_at, None);
    assert_eq!(
        rebound.agent_pid.zip(rebound.agent_started_at),
        window.agent_pid.zip(window.agent_started_at)
    );
    assert_ne!(
        rebound.agent_pid.zip(rebound.agent_started_at),
        previous.agent_pid.zip(previous.agent_started_at)
    );
    assert!(room.independent(&resumed));
    assert_eq!(room.human_at(&resumed), None);
    assert!(room.independent(&cleared));
    assert_eq!(room.human_at(&cleared), None);
    room.assert_still_leads(31, poll_at);

    let unchanged = room.db.session_by_id(&live.session).unwrap().unwrap();
    assert_eq!(unchanged.agent_pid, binding.agent_pid);
    assert_eq!(unchanged.agent_started_at, binding.agent_started_at);
    assert!(!room.independent(&live.session));
    assert_eq!(room.human_at(&live.session), None);
    assert_eq!(
        room.db.session_by_id(&left).unwrap().unwrap().left_at,
        Some(reaped_at)
    );
    assert!(!room.independent(&left));
}

#[test]
fn claude_post_tool_capture_inherits_before_a_first_prompt() {
    let room = Room::new();
    room.seed_lead(false, 31, store::now_secs());
    let sid = room.relay.session.as_str();
    let cleared = uuid::Uuid::new_v4().to_string();
    let edit = room.repo.join("fixture.txt");
    fs::write(&edit, "fixture edit").unwrap();
    let results = room.host_steps(
        "claude",
        &[
            room.join_step("claude", sid, sid, "--independent"),
            room.step(
                &cleared,
                &["hook", "post-tool-use"],
                Some(json!({
                    "session_id": cleared, "cwd": room.repo, "tool_name": "Write",
                    "tool_input": {"file_path": edit, "content": "fixture edit"},
                })),
            ),
        ],
    );
    assert!(results.iter().all(|step| step["ok"] == true));
    assert!(room.independent(&cleared));
    assert_eq!(room.human_at(&cleared), None);
}

#[test]
fn claude_relay_does_not_follow_a_new_host_or_managed_session() {
    let room = Room::new();
    let sid = room.relay.session.as_str();
    let managed = uuid::Uuid::new_v4().to_string();
    let other_host = uuid::Uuid::new_v4().to_string();
    let mut managed_prompt = room.prompt_step(&managed, &managed);
    managed_prompt["managed"] = json!(true);
    let steps = room.host_steps(
        "claude",
        &[
            room.join_step("claude", sid, sid, "--independent"),
            managed_prompt,
        ],
    );
    assert!(steps.iter().all(|step| step["ok"] == true));
    assert!(room.independent(sid));
    assert!(!room.independent(&managed));
    let steps = room.host_steps("claude", &[room.prompt_step(&other_host, &other_host)]);
    assert_eq!(steps[0]["ok"], true);
    assert!(!room.independent(&other_host));
    assert!(room.human_at(&other_host).is_some());
}

#[test]
fn codex_env_can_first_enroll_only_the_verified_non_shared_thread() {
    let room = Room::new();
    let sid = room.lead.session.as_str();
    let unknown = uuid::Uuid::new_v4().to_string();
    let step = |hook_session: &str| {
        let mut step = room.step(
            sid,
            &["companion", "bridge", "hook", "codex", "session-start"],
            Some(json!({"session_id": hook_session, "cwd": room.repo, "source": "startup"})),
        );
        step["independent"] = json!(true);
        step
    };
    let results = room.host_steps("codex", &[step(&unknown), step(sid)]);
    assert!(results.iter().all(|step| step["ok"] == true));
    assert!(room.db.session_by_id(&unknown).unwrap().is_none());
    assert!(room.independent(sid));
    assert_eq!(room.human_at(sid), None);
}

#[test]
fn codex_and_agy_opt_out_requires_the_calling_session_and_pid() {
    for provider in ["codex", "agy"] {
        let room = Room::new();
        let sid = room.relay.session.as_str();
        let other = uuid::Uuid::new_v4().to_string();
        let pid = room.codex_host.0.id().to_string();
        let results = room.host_steps(
            provider,
            &[
                room.join_step(provider, sid, sid, ""),
                room.join_step(provider, sid, &other, "--independent"),
                room.step(
                    sid,
                    &[
                        "companion",
                        "bridge",
                        "join",
                        "--provider",
                        provider,
                        "--session",
                        sid,
                        "--pid",
                        &pid,
                        "--independent",
                    ],
                    None,
                ),
                room.join_step(provider, sid, sid, "--independent"),
            ],
        );
        assert_eq!(results[0]["ok"], true);
        assert_eq!(results[1]["ok"], false);
        assert_eq!(results[2]["ok"], false);
        assert_eq!(results[3]["ok"], true);
        assert!(!room.independent(&other));
        assert!(room.independent(sid));
    }
}

#[test]
fn live_lead_cannot_opt_out_via_cli_or_env_but_an_ended_lead_can() {
    let room = Room::new();
    let now = store::now_secs();
    room.seed_lead(false, 31, now);
    let mut lead = room.lead_record();
    lead["lead"] = json!(room.relay);
    lead["pending"] = json!(true);
    fs::write(room.lead_path(), lead.to_string()).unwrap();
    let sid = room.relay.session.as_str();
    let cli = room.join(sid, &["--independent"]);
    assert!(!cli.status.success());
    assert!(String::from_utf8_lossy(&cli.stderr).contains("Hand off the lead"));
    let mut prompt = room.prompt_step(sid, sid);
    prompt["independent"] = json!(true);
    let hook = room.host_steps("claude", &[prompt]);
    assert_eq!(hook[0]["ok"], true);
    assert!(hook[0]["stderr"]
        .as_str()
        .unwrap()
        .contains("Hand off the lead"));
    assert!(hook[0]["stdout"]
        .as_str()
        .unwrap()
        .contains("This session leads the room. Relay mode waits for a handoff."));
    assert_eq!(room.lead_record(), lead);
    assert!(room.db.session_by_id(sid).unwrap().is_none());
    assert!(!room.independent(sid));
    assert_eq!(room.human_at(sid), None);

    lead["ended"] = json!(true);
    fs::write(room.lead_path(), lead.to_string()).unwrap();
    room.assert_success(&room.join(sid, &["--independent"]), "ended lead opt-out");
    assert!(room.independent(sid));
    let denied = room.engine(
        &[
            "companion",
            "bridge",
            "run",
            "fixture",
            "--brief",
            "unused",
            "--worktree",
            ".",
        ],
        None,
        false,
    );
    assert!(!denied.status.success());
    let error = String::from_utf8_lossy(&denied.stderr);
    assert!(error.contains("independent session cannot act as lead"));
    Room::assert_no_lead_instruction(&error);
}

#[test]
fn cached_codex_reading_ignores_the_challenger_in_preview_and_t4() {
    for claude_meter in [false, true] {
        let room = Room::new();
        let now = store::now_secs().floor();
        room.seed_lead(true, 31, now);
        let mut state = room.lead_record();
        state["lead"] = json!(room.relay);
        fs::write(room.lead_path(), state.to_string()).unwrap();
        room.bind_live(&room.relay, &room.claude_host, now);
        room.db
            .note_presence(&room.relay.session, Mode::Interactive, true, now)
            .unwrap();
        room.db
            .begin_turn(&room.room, &room.relay, "active-claude", None, now)
            .unwrap();
        let mut history = json!({
            "kind": "codex:weekly", "at": now, "used": 1., "resets": now + 3_600.
        })
        .to_string();
        if claude_meter {
            history.push_str(&format!(
                "\n{}",
                json!({
                    "kind": "seven_day", "at": now, "used": 30., "resets": now + 3_600.
                })
            ));
        }
        fs::write(room.keep.join("usage-history.jsonl"), history).unwrap();
        let preview = room.election_preview();
        let challenger = preview["ranked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["session"] == room.lead.session)
            .unwrap();
        assert!(challenger["quota_left_pct"].is_null());
        assert_eq!(challenger["scores"].is_null(), claude_meter);
        room.poll(now + 20.);
        let state = room.lead_record();
        assert_eq!(state["lead"]["session"], room.relay.session);
        assert_eq!(state["term"], 31);
        assert_eq!(state["checked_at"], now + 20.);
    }
}

#[test]
fn relay_prompts_keep_active_and_unattended_codex_incumbents() {
    for (term, active) in [(31, true), (33, true), (34, false)] {
        let room = Room::new();
        let now = store::now_secs().floor();
        room.seed_lead(active, term, now);
        room.meter(now, now + 3_600.);
        // No Codex weekly reading. The attended Claude relay has a fresh, high reading.
        room.db
            .note_presence(&room.relay.session, Mode::Interactive, true, now)
            .unwrap();
        if term == 31 {
            room.independent_prompt(true);
        } else {
            assert!(room
                .join(&room.relay.session, &["--independent"])
                .status
                .success());
            room.independent_prompt(false);
        }
        room.bind_live(&room.relay, &room.claude_host, now + 20.);
        let preview = room.election_preview();
        let contains_relay = preview["ranked"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["session"].as_str() == Some(room.relay.session.as_str()));
        assert!(
            !contains_relay,
            "independent relay entered the candidate ranking"
        );
        assert!(room
            .db
            .human_window(&room.room)
            .unwrap()
            .is_some_and(|(sid, _)| sid == room.lead.session));
        room.poll(now + 20.);
        room.assert_still_leads(term, now + 20.);

        // The same attending session can challenge again after it explicitly participates.
        assert!(room
            .join(&room.relay.session, &["--participate"])
            .status
            .success());
        room.prompt(false);
        room.bind_live(&room.relay, &room.claude_host, now + 100.);
        let preview = room.election_preview();
        let relay_eligible = preview["ranked"].as_array().unwrap().iter().any(|entry| {
            entry["session"].as_str() == Some(room.relay.session.as_str())
                && entry["scores"].is_object()
        });
        assert!(
            relay_eligible,
            "participating Claude session was not eligible"
        );
        if active {
            let incumbent = &preview["ranked"][0];
            assert_eq!(incumbent["session"], room.lead.session);
            assert_eq!(preview["winner"], incumbent["index"]);
            assert_eq!(preview["held_by_active_turn"], true);
            assert!(incumbent["scores"].is_null());
        }
        if term == 33 {
            let mut history = fs::OpenOptions::new()
                .append(true)
                .open(room.keep.join("usage-history.jsonl"))
                .unwrap();
            writeln!(
                history,
                "\n{}",
                json!({"kind": "codex:weekly", "at": now, "used": 27., "resets": now + 3_600.})
            )
            .unwrap();
            let preview = room.election_preview();
            let incumbent = preview["ranked"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["session"].as_str() == Some(room.lead.session.as_str()))
                .unwrap();
            assert_eq!(incumbent["quota_left_pct"], 73.);
            assert_eq!(preview["winner"], incumbent["index"]);
            assert!(incumbent["scores"].is_object());
            room.meter(now, now + 3_600.);
        }
        room.poll(now + 100.);
        if active {
            room.assert_still_leads(term, now + 100.);
            room.db
                .finish_turn(&room.room, &room.lead, "active", None, now + 101.)
                .unwrap();
            let preview = room.election_preview();
            let relay = preview["ranked"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["session"] == room.relay.session)
                .unwrap();
            assert_eq!(preview["winner"], relay["index"]);
            assert!(preview.get("held_by_active_turn").is_none());
            room.poll(now + 161.);
        }
        let state = room.lead_record();
        assert!(
            state["lead"]["session"].as_str() == Some(room.relay.session.as_str()),
            "eligible succession did not occur"
        );
        assert_eq!(state["term"], term + 1);
    }
}

#[test]
fn env_mode_survives_process_exit_and_rejoin_and_keeps_notes_working() {
    let room = Room::new();
    let now = store::now_secs().floor();
    room.seed_lead(false, 31, now);
    room.meter(now - 20., now - 1.);

    room.independent_prompt(true);
    assert!(room.independent(&room.relay.session));
    assert!(!room
        .join(&room.lead.session, &["--independent"])
        .status
        .success());
    assert!(!room
        .join(
            &format!("claude:{}", room.relay.session),
            &["--participate"]
        )
        .status
        .success());
    assert!(!room.independent(&room.lead.session));

    let denied = room.engine(
        &["companion", "bridge", "lead", "take", "--force"],
        None,
        false,
    );
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr)
        .contains("independent session cannot take the lead"));

    let sent = room.engine(
        &[
            "companion",
            "bridge",
            "publish",
            "--kind",
            "decision",
            "--summary",
            "Relay fixture decision",
        ],
        None,
        false,
    );
    assert!(sent.status.success(), "relay could not publish");
    room.bind_live(&room.relay, &room.claude_host, store::now_secs());
    room.db
        .publish(
            PublishRequest {
                room: room.room.clone(),
                origin: room.lead.clone(),
                kind: ItemKind::Decision,
                summary: "Fixture reply for the relay".into(),
                data: json!({}),
                to: Some(room.relay.session.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "lead-reply".into(),
                observed_at: store::now_secs(),
                ttl_secs: None,
                caused_by: None,
            },
            Some(&room.keep),
        )
        .unwrap();
    let pulled = room.engine(&["companion", "bridge", "pull"], None, false);
    assert!(pulled.status.success(), "relay could not pull");
    assert!(String::from_utf8_lossy(&pulled.stdout).contains("Fixture reply for the relay"));
    assert!(room
        .db
        .room_snapshot(&room.room, None, 10, now + 10.)
        .unwrap()
        .items
        .iter()
        .any(|item| item.item.summary == "Relay fixture decision"));

    assert!(room
        .engine(
            &[
                "companion",
                "bridge",
                "leave",
                "--session",
                &room.relay.session
            ],
            None,
            false,
        )
        .status
        .success());
    room.prompt(false);
    assert!(room
        .db
        .session_by_id(&room.relay.session)
        .unwrap()
        .unwrap()
        .left_at
        .is_some());
    assert!(room.join(&room.relay.session, &[]).status.success());
    room.prompt(false);
    room.bind_live(&room.relay, &room.claude_host, now + 20.);
    room.db
        .note_presence(&room.relay.session, Mode::Interactive, true, now + 21.)
        .unwrap();
    let human_at: Option<f64> = room
        .database()
        .query_row(
            "SELECT human_at FROM bridge_presence WHERE session = ?1",
            [&room.relay.session],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(human_at, None);
    room.poll(now + 22.);
    room.assert_still_leads(31, now + 22.);

    // A persisted handoff addressed to a former lead cannot restore its authority.
    let mut old_lead = room.lead_record();
    old_lead["lead"] = json!(room.relay);
    old_lead["pending"] = json!(true);
    old_lead["handoff"] = json!("STALE FIXTURE HANDOFF");
    fs::write(room.lead_path(), old_lead.to_string()).unwrap();
    assert!(!room.prompt(false).contains("STALE FIXTURE HANDOFF"));
    room.db
        .publish(
            PublishRequest {
                room: room.room.clone(),
                origin: room.lead.clone(),
                kind: ItemKind::Decision,
                summary: "Ordinary mid-turn relay delivery".into(),
                data: json!({}),
                to: Some(room.relay.session.clone()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "ordinary-mid-turn".into(),
                observed_at: store::now_secs(),
                ttl_secs: None,
                caused_by: None,
            },
            Some(&room.keep),
        )
        .unwrap();
    let pushed = room.engine(
        &["hook", "post-tool-use"],
        Some(json!({
            "session_id": room.relay.session, "cwd": room.repo, "tool_name": "Bash",
            "tool_input": {"command": "pwd"},
        })),
        false,
    );
    room.assert_success(&pushed, "relay PostToolUse");
    let pushed = String::from_utf8_lossy(&pushed.stdout);
    assert!(pushed.contains("Ordinary mid-turn relay delivery"));
    assert!(!pushed.contains("STALE FIXTURE HANDOFF"));
    Room::assert_no_lead_instruction(&pushed);
    let denied = room.engine(
        &[
            "companion",
            "bridge",
            "run",
            "fixture",
            "--brief",
            "unused",
            "--worktree",
            ".",
        ],
        None,
        false,
    );
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr)
        .contains("independent session cannot take the lead"));
}

#[test]
fn busy_room_does_not_enroll_env_relay_as_participating() {
    let room = Room::new();
    let now = store::now_secs().floor();
    room.seed_lead(false, 31, now);
    let lock = fs::File::create(room.lead_path().with_extension("lock")).unwrap();
    lock.lock_exclusive().unwrap();
    room.prompt(true);
    assert!(room
        .db
        .session_by_id(&room.relay.session)
        .unwrap()
        .is_none());
    assert!(!room.independent(&room.relay.session));
    FileExt::unlock(&lock).unwrap();
    room.prompt(true);
    assert!(room.independent(&room.relay.session));
}

#[test]
fn env_hook_cannot_enroll_an_unbound_session_of_a_different_live_claude() {
    let room = Room::new();
    let now = store::now_secs().floor();
    room.seed_lead(false, 31, now);
    let unrelated = uuid::Uuid::new_v4().to_string();
    room.prompt_for(&unrelated, true);
    assert!(!room.independent(&unrelated));
    assert!(
        room.db.session_by_id(&unrelated).unwrap().is_none(),
        "the mismatched hook enrolled an unrelated session"
    );
    assert!(!room.independent(&room.relay.session));
    room.independent_prompt(true);
    assert!(room.independent(&room.relay.session));
}

#[test]
fn legacy_supervisor_authority_fails_closed_during_database_recovery() {
    let mut room = Room::new();
    room.assert_success(
        &room.join(&room.relay.session, &["--independent"]),
        "independent join",
    );
    let args = [
        "companion",
        "bridge",
        "run",
        "fixture",
        "--brief",
        "unused",
        "--worktree",
        ".",
    ];
    let denied = room.engine(&args, None, false);
    assert!(!denied.status.success());
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("independent session cannot act as lead")
    );

    // Release the fixture store's shared gate, then simulate exclusive integrity recovery.
    let detached_store = BridgeStore::open(&room.home.join("isolated/fixture.db")).unwrap();
    drop(std::mem::replace(&mut room.db, detached_store));
    let gate = fs::File::open(&room.keep).unwrap();
    FileExt::lock_exclusive(&gate).unwrap();
    let denied = room.engine(&args, None, false);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr)
        .contains("Cannot verify bridge supervisor authority"));
    fs::rename(
        store::default_path(&room.keep),
        room.keep.join("recovery.db"),
    )
    .unwrap();
    let denied = room.engine(&args, None, false);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr)
        .contains("Cannot verify bridge supervisor authority"));
}
