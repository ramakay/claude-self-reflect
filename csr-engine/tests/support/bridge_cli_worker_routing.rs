use super::{ok, script, Fixture};
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output, Stdio},
};

fn start(f: &Fixture, lane: Option<&str>, extra: &[&str]) -> Output {
    start_in(f, &f.repo, lane, extra).output().unwrap()
}

fn start_in(f: &Fixture, worktree: &Path, lane: Option<&str>, extra: &[&str]) -> Command {
    let mut cmd = f.cli();
    cmd.arg("run")
        .args(lane)
        .arg("--brief")
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(worktree)
        .args(["--lead", "agy:test-lead"])
        .args(extra);
    cmd
}

fn run_id(output: Output) -> String {
    serde_json::from_str::<Value>(&ok(output)).unwrap()["run"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn refused(output: Output, reason: &str) {
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason),
        "{output:?}"
    );
}

fn approval_diagnostic(denial: &Output) -> (&str, &str) {
    assert!(!denial.status.success(), "{denial:?}");
    let diagnostic = std::str::from_utf8(&denial.stderr).unwrap();
    let (before, after) = diagnostic
        .split_once(" and request digest ")
        .expect("missing request digest in fixture stderr");
    let room = before.rsplit_once("room ").unwrap().1;
    let digest = after.split_once('.').unwrap().0;
    let command =
        format!("csr-engine companion bridge approve-architecture {digest} --room {room}");
    assert_eq!(
        diagnostic
            .lines()
            .filter(|line| line.trim() == command)
            .count(),
        0,
        "{diagnostic}"
    );
    // A redirected account can identify the rejected request but cannot stage its review.
    assert!(
        diagnostic.contains("bridge home is redirected"),
        "{diagnostic}"
    );
    assert_eq!(digest.len(), 64);
    assert!(digest
        .bytes()
        .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()));
    (room, digest)
}

#[test]
fn omitted_lane_launches_sol_with_medium_effort_and_honors_configured_high() {
    let f = Fixture::new();
    let argv_path = f.root.join("codex.argv");
    let id = run_id(start(&f, None, &[]));
    assert_eq!(f.wait(&id)["lane"], "sol");
    assert!(fs::read_to_string(&argv_path)
        .unwrap()
        .contains("-m\ngpt-6.2-sol\n-c\nmodel_reasoning_effort=\"medium\"\n"));

    let policy = f
        .policy
        .replace("[lanes.sol]", "[lanes.sol]\neffort=\"high\"");
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();
    f.wait(&run_id(start(&f, None, &[])));
    assert!(fs::read_to_string(argv_path)
        .unwrap()
        .contains("-c\nmodel_reasoning_effort=\"high\"\n"));
}

#[test]
fn omitted_lane_uses_eligible_worker_when_sol_is_blocked() {
    let f = Fixture::new();
    fs::write(
        f.keep.join("bridge.json"),
        r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
    )
    .unwrap();
    let (before, rest) = f.policy.split_once("[lanes.sol]").unwrap();
    let (sol, after) = rest.split_once("[lanes.writer]").unwrap();
    // This fixture is testing an eligible worker, so give it a known worker-class model.
    let after = after.replacen(
        "model=\"test-model\"",
        "model=\"claude-sonnet-5-5-medium\"",
        1,
    );
    let policy = format!("{before}[lanes.sol]{}[lanes.writer]{after}\n[gates.blocked]\nkind=\"command\"\nargv=[\"/usr/bin/false\"]\nblock_exit=1\nunknown_exit=69\non_unknown=\"block\"\nwhen=[\"before\"]\n", sol.replace("gates=[\"quota\"]", "gates=[\"blocked\"]"));
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();
    let id = run_id(start(&f, None, &[]));
    assert_eq!(f.wait(&id)["lane"], "writer");
    assert!(!f.root.join("codex.argv").exists());
    let record = fs::read(
        f.keep
            .join("bridge-control")
            .join(id)
            .join("assignment.json"),
    )
    .unwrap();
    let assignment: Value = serde_json::from_slice(&record).unwrap();
    assert_eq!(assignment["offered"], "writer");
    assert_eq!(assignment["chosen"], "writer");
    assert_eq!(assignment["end_result"], "done");
}

#[test]
fn omitted_lane_refuses_an_explicit_empty_provider_consent_list() {
    let f = Fixture::new();
    fs::write(f.keep.join("bridge.json"), r#"{"on":true,"vendors":[]}"#).unwrap();
    let output = start(&f, None, &[]);
    assert!(!output.status.success(), "{output:?}");
    for provider in ["codex", "claude", "agy"] {
        assert!(!f.root.join(format!("{provider}.argv")).exists());
    }
}

#[test]
fn omitted_lane_refuses_before_registration_when_all_worker_gates_block() {
    let f = Fixture::new();
    fs::write(
        f.keep.join("bridge.json"),
        r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
    )
    .unwrap();
    fs::write(
        f.keep.join("bridge.toml"),
        f.policy
            .replace("on_unknown=\"warn\"", "on_unknown=\"block\""),
    )
    .unwrap();
    refused(start(&f, None, &[]), "no eligible worker lane");
    assert!(!f.repo.join(".csr/bridge-runs").exists());
}

#[test]
fn astra_worker_launch_is_refused_before_creating_a_run_or_starting_codex() {
    let f = Fixture::new();
    let config = f.keep.join("bridge.toml");
    fs::write(
        f.root.join("brief"),
        "Owner-approved complex architecture design",
    )
    .unwrap();
    for (lane, policy) in [
        ("astra", f.policy.replace("[lanes.sol]", "[lanes.astra]")),
        (
            "sol",
            f.policy.replace(
                "model=\"gpt-6.2-sol\"",
                "model={resolve=[\"/bin/echo\",\"gpt-6.2-astra\"]}",
            ),
        ),
        (
            "sol",
            f.policy
                .replace("\"agents.enabled=false\"", "\"model='gpt-6.2-astra'\""),
        ),
    ] {
        fs::write(&config, policy).unwrap();
        refused(
            start(&f, Some(lane), &["--label", "owner-approved"]),
            "Astra worker launch refused",
        );
        assert!(!f.root.join("codex.argv").exists());
        assert!(!f.repo.join(".csr/bridge-runs").exists());
    }
}

#[test]
fn matching_astra_permit_under_a_redirected_home_has_no_authority() {
    let f = Fixture::new();
    let policy = f
        .policy
        .replace("[lanes.sol]", "[lanes.astra]")
        .replace("allow_unguarded=true", "allow_unguarded=false")
        .replace("model=\"gpt-6.2-sol\"", "model=\"gpt-6.2-astra\"");
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();
    fs::write(f.root.join("kit"), "Work in {worktree}.").unwrap();
    fs::create_dir(f.root.join(".codex")).unwrap();
    let denial = start(&f, Some("astra"), &[]);
    let (room, digest) = approval_diagnostic(&denial);
    let directory = f
        .keep
        .parent()
        .unwrap()
        .join("bridge-architecture-approvals");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).unwrap();
    let file = directory.join(format!("{digest}.json"));
    let expiry = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 60;
    let manifest = serde_json::json!({
        "purpose": "complex-architecture-design",
        "room": room,
        "request_sha256": digest,
        "nonce": uuid::Uuid::new_v4().to_string(),
        "expires_unix": expiry,
    });
    fs::write(&file, manifest.to_string()).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let denial = start(&f, Some("astra"), &[]);
    assert!(String::from_utf8_lossy(&denial.stderr).contains(&format!("request digest {digest}")));
    refused(denial, "Astra worker launch refused");
    assert!(!f.root.join("codex.argv").exists());
    assert!(!f.repo.join(".csr/bridge-runs").exists());
}

#[test]
fn astra_rejects_unguarded_lanes_before_requesting_approval() {
    let f = Fixture::new();
    let policy = f
        .policy
        .replace("[lanes.sol]", "[lanes.astra]")
        .replace("model=\"gpt-6.2-sol\"", "model=\"gpt-6.2-astra\"");
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();
    refused(
        start(&f, Some("astra"), &[]),
        "architecture requires a guarded Codex lane",
    );
    assert!(!f.root.join("codex.argv").exists());
    assert!(!f.repo.join(".csr/bridge-runs").exists());
}

#[test]
fn approval_cli_help_and_piped_confirmation_create_no_permit() {
    use std::io::Write;

    let f = Fixture::new();
    let directory = f
        .keep
        .parent()
        .unwrap()
        .join("bridge-architecture-approvals");
    let help = ok(f
        .cli()
        .args(["approve-architecture", "--help"])
        .output()
        .unwrap());
    let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(help.contains("deliberate consent"));
    assert!(help.contains("unrestricted process running as the same user"));
    assert!(!directory.exists());

    let digest = "a".repeat(64);
    let room = "r_123456789abc";
    let mut child = f
        .cli()
        .args(["approve-architecture", &digest, "--room", room])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Err(error) = child.stdin.take().unwrap().write_all(b"APPROVE\n") {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
    }
    let refusal = child.wait_with_output().unwrap();
    assert!(!refusal.status.success(), "{refusal:?}");
    let error = String::from_utf8_lossy(&refusal.stderr);
    assert!(
        error.contains("interactive standard input and error")
            || error.contains("owner's own terminal"),
        "{refusal:?}"
    );
    for marker in ["CSR_BRIDGE_RUN", "CSR_BRIDGE_SEAT"] {
        refused(
            f.cli()
                .args(["approve-architecture", &digest, "--room", room])
                .env(marker, "fixture-worker")
                .output()
                .unwrap(),
            "owner's own terminal",
        );
    }
    refused(
        f.cli()
            .args(["approve-architecture", &digest, "--room", room, "--yes"])
            .output()
            .unwrap(),
        "unexpected argument",
    );
    assert!(!directory.exists());
    assert!(!f.root.join("codex.argv").exists());
}

#[test]
fn legacy_astra_worker_cannot_resume() {
    let f = Fixture::new();
    let id = f.id("sol", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    let directory = f.keep.join("bridge-control").join(&id);
    // The supervisor can still update quota readings after marking the worker done.
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(directory.join("state.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let control = directory.join("state.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&control).unwrap()).unwrap();
    saved["model"] = Value::from("gpt-6.2-astra");
    fs::write(control, serde_json::to_vec(&saved).unwrap()).unwrap();
    drop(lock);
    let argv_path = f.root.join("codex.argv");
    fs::remove_file(&argv_path).unwrap();
    refused(
        f.cli().args(["resume", &id]).output().unwrap(),
        "Astra worker launch refused",
    );
    #[cfg(target_os = "macos")]
    {
        fs::write(
            f.keep.join("bridge.toml"),
            f.policy
                .replace("allow_unguarded=true", "allow_unguarded=false"),
        )
        .unwrap();
        fs::write(f.root.join("kit"), "Work in {worktree}.").unwrap();
        let output = Command::new("/usr/bin/getconf")
            .arg("DARWIN_USER_TEMP_DIR")
            .output()
            .expect("run getconf DARWIN_USER_TEMP_DIR");
        assert!(output.status.success(), "getconf failed");
        let parent = Path::new(std::str::from_utf8(&output.stdout).unwrap().trim_end());
        assert!(
            parent.is_absolute(),
            "DARWIN_USER_TEMP_DIR must be absolute"
        );
        let home = tempfile::tempdir_in(parent.canonicalize().unwrap()).unwrap();
        let codex_home = home.path().canonicalize().unwrap();
        let sessions = codex_home.join("sessions");
        fs::create_dir(&sessions).unwrap();
        fs::write(
            sessions.join("rollout-2026-12-15T12-00-00-codex-worker.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-worker\"}}\n",
        )
        .unwrap();
        let resume = |message| {
            f.cli()
                .env("CODEX_HOME", &codex_home)
                .args(["resume", &id, "--text", message])
                .output()
                .unwrap()
        };
        let first = resume("compare architecture alternatives");
        let second = resume("review failure modes");
        let (first_room, first_digest) = approval_diagnostic(&first);
        let (second_room, second_digest) = approval_diagnostic(&second);
        assert_eq!(first_room, second_room);
        assert_ne!(first_digest, second_digest);
    }
    assert!(!argv_path.exists());
}

#[test]
fn rejected_architecture_grant_and_steer_leave_run_files_byte_identical() {
    let f = Fixture::new();
    let id = f.id("sol", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    fs::remove_file(f.root.join("codex.argv")).unwrap();
    fs::write(
        f.keep.join("bridge.toml"),
        f.policy
            .replace("allow_unguarded=true", "allow_unguarded=false"),
    )
    .unwrap();
    fs::write(f.root.join("kit"), "Work in {worktree}.").unwrap();
    let control = f.keep.join("bridge-control").join(&id);
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(control.join("state.lock"))
        .unwrap();
    let state = control.join("state.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut saved = loop {
        let saved: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        if saved["window"]["settled"] == true {
            break saved;
        }
        assert!(std::time::Instant::now() < deadline, "{saved}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let run_dir = std::path::PathBuf::from(saved["directory"].as_str().unwrap());
    saved["model"] = Value::from("gpt-6.2-astra");
    let brief = run_dir.join("brief.md");
    let brief_before = fs::read(&brief).unwrap();
    for attempt in [0, 1] {
        saved["attempt"] = Value::from(attempt);
        saved["conversation"] = Value::Null;
        let before = serde_json::to_vec(&saved).unwrap();
        fs2::FileExt::lock_exclusive(&lock).unwrap();
        fs::write(&state, &before).unwrap();
        fs2::FileExt::unlock(&lock).unwrap();
        refused(
            f.cli()
                .args(["grant", &id, "command(echo proposed)"])
                .output()
                .unwrap(),
            "Astra worker launch refused",
        );
        refused(
            f.cli()
                .args(["steer", &id])
                .arg(f.root.join("brief"))
                .output()
                .unwrap(),
            "require owner-approved resume",
        );
        assert_eq!(fs::read(&state).unwrap(), before);
        assert_eq!(fs::read(&brief).unwrap(), brief_before);
    }
    assert!(!f.root.join("codex.argv").exists());
}

#[test]
fn linked_rework_caps_two_rounds_across_runs_and_lead_gets_one_blocker() {
    let f = Fixture::new();
    script(
        &f.root.join("codex"),
        r#"printf '{"type":"thread.started","thread_id":"%s"}\n' "$CSR_BRIDGE_RUN"
sleep 0.2"#,
    );
    let root = f.id("sol", &f.repo);
    assert_eq!(f.wait(&root)["state"], "done");
    let first = run_id(start(&f, Some("sol"), &["--rework-of", &root]));
    assert_eq!(f.wait(&first)["state"], "done");
    let contenders = ["left", "right"].map(|name| {
        let tree = f.repo.join(".testbed").join(name);
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["worktree", "add", "-qb", name])
            .arg(&tree)
            .output()
            .unwrap());
        tree
    });
    let children = contenders.map(|tree| {
        start_in(&f, &tree, Some("sol"), &["--rework-of", &first])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    });
    let [left, right] = children.map(|child| child.wait_with_output().unwrap());
    let (admitted, blocked) = if left.status.success() {
        (left, right)
    } else {
        (right, left)
    };
    let second = run_id(admitted);
    refused(blocked, "Rework cap reached (2/2)");
    assert_eq!(f.wait(&second)["state"], "done");

    let recovery = f.cli().args(["resume", &second]).output().unwrap();
    assert_eq!(run_id(recovery), second);
    assert_eq!(f.wait(&second)["attempt"], 2);
    for kind in [
        start(&f, Some("sol"), &["--rework-of", &second]),
        f.cli()
            .args(["resume", &second, "--rework"])
            .output()
            .unwrap(),
    ] {
        refused(kind, "Rework cap reached (2/2)");
    }
    assert_eq!(f.wait(&second)["attempt"], 2);
    let conn = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let blockers: i64 = conn
        .query_row(
            "SELECT count(*) FROM bridge_items i
             JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = i.to_session
             WHERE i.kind = 'blocker' AND b.recipient = 'test-lead'
             AND json_extract(i.data, '$.task_run') = ?1",
            [&root],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(blockers, 1);

    let next_task = f.id("sol", &f.repo);
    assert_eq!(f.wait(&next_task)["state"], "done");
}

#[test]
fn marked_resume_counts_and_invalid_rework_anchors_are_refused() {
    let f = Fixture::new();
    let id = f.id("sol", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    for attempt in 2..=3 {
        assert_eq!(
            run_id(f.cli().args(["resume", &id, "--rework"]).output().unwrap()),
            id
        );
        assert_eq!(f.wait(&id)["attempt"], attempt);
    }
    refused(
        start(&f, Some("sol"), &["--rework-of", &id]),
        "Rework cap reached (2/2)",
    );
    let log = f
        .repo
        .join(".csr/bridge-runs")
        .join(&id)
        .join("log/supervisor.log");
    let old_log = "old supervisor entry\n".repeat(512);
    fs::write(&log, &old_log).unwrap();
    refused(
        f.cli().args(["resume", &id, "--rework"]).output().unwrap(),
        "Rework cap reached (2/2)",
    );
    assert_eq!(fs::read_to_string(&log).unwrap(), old_log);

    let missing = "00000000-0000-4000-8000-000000000001";
    refused(
        start(&f, Some("sol"), &["--rework-of", missing]),
        "missing managed run for rework",
    );
    let id_in_other_room = "00000000-0000-4000-8000-000000000002";
    let other_control = f.keep.join("bridge-control").join(id_in_other_room);
    fs::create_dir(&other_control).unwrap();
    let mut in_other_room = f.wait(&id);
    in_other_room["room"] = Value::from("r_f00000000000");
    in_other_room["id"] = Value::from(id_in_other_room);
    fs::write(
        other_control.join("state.json"),
        serde_json::to_vec(&in_other_room).unwrap(),
    )
    .unwrap();
    refused(
        start(&f, Some("sol"), &["--rework-of", id_in_other_room]),
        "same-room managed worker run",
    );
}

#[test]
fn failed_resume_reports_current_gate_after_an_old_large_supervisor_log() {
    let f = Fixture::new();
    let id = f.id("sol", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    let log = f
        .repo
        .join(".csr/bridge-runs")
        .join(&id)
        .join("log/supervisor.log");
    fs::write(&log, "unrelated stale diagnostic\n".repeat(512)).unwrap();
    script(&f.root.join("gate"), "echo current-gate-fixture; exit 75");
    let result = f.cli().args(["resume", &id]).output().unwrap();
    let diagnostic = String::from_utf8_lossy(&result.stderr).into_owned();
    refused(result, "current-gate-fixture");
    assert!(
        !diagnostic.contains("unrelated stale diagnostic"),
        "{diagnostic}"
    );
}
