use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

#[path = "support/exec_script.rs"]
mod exec_script;

fn ok(o: Output) -> String {
    if !o.status.success() {
        eprintln!("stderr: {}", String::from_utf8_lossy(&o.stderr));
    }
    assert!(o.status.success(), "command exited non-zero");
    String::from_utf8(o.stdout).unwrap()
}

/// A stand-in program; as agy it answers `login --status` with "signed in".
fn script(path: &Path, body: &str) {
    let signed_in = r#"[ "${1-}" != login ] || exit 0"#;
    exec_script::write_executable(path, format!("#!/bin/sh\nset -eu\n{signed_in}\n{body}\n"));
}

struct SeatFixture {
    _tmp: TempDir,
    root: PathBuf,
    repo: PathBuf,
    #[allow(dead_code)]
    keep: PathBuf,
}

impl SeatFixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let keep = root.join(".claude-self-reflect/csr-companion");
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&repo).unwrap();
        ok(Command::new("git")
            .arg("init")
            .arg("-q")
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
        fs::write(
            keep.join("bridge.json"),
            r#"{"on":true,"vendors":["claude","codex","agy"]}"#,
        )
        .unwrap();
        fs::write(root.join("brief"), "Test the bridge").unwrap();
        fs::write(
            root.join("kit"),
            "Read {run_dir}/brief.md for {lead_provider}",
        )
        .unwrap();
        script(&root.join("gate"), "exit 69");
        script(
            &root.join("agy"),
            r#"printf '%s\n' "$@" >> "$HOME/agy.argv"
printf '%s\n' '{"event":"init","conversation_id":"agy-seat-conv-1"}'
printf '%s\n' '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"stub reply"}}'
sleep 0.1"#,
        );
        let policy = format!(
            r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[{{argv_contains="--no-verify"}},{{argv_prefix=["git","push"],unless_arg_prefix="builder:"}}]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
[gates.quota]
kind="command"
argv=["{root}/gate","{{label}}"]
block_exit=75
unknown_exit=69
on_unknown="warn"
when=["before","after"]
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.neon]
provider="agy"
allow_unguarded=true
binary="{root}/agy"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=["quota"]
kit="test"
max_live=2
grants.command=["git -C {{worktree}} status"]
"#,
            root = root.display()
        );
        fs::write(keep.join("bridge.toml"), &policy).unwrap();
        let f = Self {
            _tmp: tmp,
            root,
            repo,
            keep,
        };
        fs::create_dir_all(f.keep.join("usage")).unwrap();
        fs::write(
            f.keep.join("usage/test-lead.json"),
            r#"{"at":9999999999.0,"model":{"id":"claude-opus-5-5"}}"#,
        )
        .unwrap();
        f.call(&["join", "--provider", "claude", "--session", "test-lead"]);
        f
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
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CSR_NO_BRIDGE");
        cmd
    }

    fn call(&self, args: &[&str]) -> String {
        ok(self.cli().args(args).output().unwrap())
    }

    fn start(&self, lane: &str, w: &Path) -> String {
        let out = ok(self
            .cli()
            .args(["run", lane, "--brief"])
            .arg(self.root.join("brief"))
            .arg("--worktree")
            .arg(w)
            .args(["--lead", "claude:test-lead"])
            .output()
            .unwrap());
        serde_json::from_str::<Value>(&out).unwrap()["run"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

/// Signed out, the real agy opens a browser on `-p`; here a start on `-p` is one line in a file.
#[test]
fn a_worker_on_a_signed_out_agy_does_not_start_and_says_how_to_sign_in() {
    let f = SeatFixture::new();
    exec_script::write_executable(
        &f.root.join("agy"),
        r#"#!/bin/sh
case "$1" in login)
  echo "Error: not signed in; run 'agy login' to sign in" >&2; exit 1;;
esac
echo opened >> "$HOME/browser"
exit 1
"#,
    );
    let out = f
        .cli()
        .args(["run", "neon", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&f.repo)
        .args(["--lead", "claude:test-lead"])
        .output()
        .unwrap();
    // A worker that did start writes its line just after the command returns.
    let browser = f.root.join("browser");
    let start = std::time::Instant::now();
    while !browser.exists() && start.elapsed().as_secs() < 3 {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(!browser.exists(), "a browser opened");
    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("agy is signed out"), "{said}");
    assert!(
        said.contains("Run `agy` in a terminal and sign in"),
        "{said}"
    );
}

#[test]
fn seat_off_lead_lane_launches_an_ordinary_worker_through_the_cli() {
    let f = SeatFixture::new();
    let config = f.keep.join("bridge.toml");
    let builder = fs::read_to_string(&config).unwrap();
    let lead_lane = builder.split_once("[lanes.neon]\n").unwrap().1;
    fs::write(
        &config,
        format!("{builder}\n[lanes.neon-lead]\njob=\"lead\"\n{lead_lane}"),
    )
    .unwrap();
    script(
        &f.root.join("agy"),
        r#"printf '%s\n' "$CSR_BRIDGE_RUN" "${CSR_BRIDGE_SEAT-}" "${CSR_LEAD_TERM-}" > "$HOME/agy.env"
printf '%s\n' "$@" > "$HOME/agy.argv"
printf '%s\n' '{"event":"init","conversation_id":"agy-worker-conv"}'
printf '%s\n' '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"agent_response","text_delta":"stub reply"}}'
sleep 0.1"#,
    );

    let run = f.start("neon-lead", &f.repo);
    assert!(f.call(&["watch", &run]).contains("done"));
    assert_eq!(
        fs::read_to_string(f.root.join("agy.env")).unwrap(),
        format!("{run}\n\n\n")
    );
    let dir = f.repo.join(".csr/bridge-runs").join(&run);
    assert_eq!(
        fs::read_to_string(dir.join("brief.md")).unwrap(),
        "Test the bridge"
    );
    let argv = fs::read_to_string(f.root.join("agy.argv")).unwrap();
    assert!(argv.contains(&format!("Read {}/brief.md for claude", dir.display())));
    assert!(!argv.contains("Lead seat instructions"));
    assert!(!f.keep.join("bridge-seats").exists());
}

#[test]
fn resume_message_with_spaces_names_file_and_suggests_text() {
    let f = SeatFixture::new();
    let run = f.start("neon", &f.repo);
    assert!(f.call(&["watch", &run]).contains("done"));

    let out = f
        .cli()
        .args(["resume", &run, "--message", "some inline words"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("some inline words"));
    assert!(stderr.contains("--text"));
}

#[test]
fn resume_with_missing_brief_passes_explicit_prompt_and_conversation_id() {
    let f = SeatFixture::new();
    let run = f.start("neon", &f.repo);
    assert!(f.call(&["watch", &run]).contains("done"));

    let brief = f.repo.join(".csr/bridge-runs").join(&run).join("brief.md");
    fs::remove_file(&brief).unwrap();
    let message = f.root.join("message");
    fs::write(&message, "hello from file").unwrap();
    for (flag, input, prompt) in [
        ("--text", "hello inline resume", "hello inline resume"),
        ("--message", message.to_str().unwrap(), "hello from file"),
    ] {
        fs::remove_file(f.root.join("agy.argv")).unwrap();
        f.call(&["resume", &run, flag, input]);
        let status = f.call(&["watch", &run]);
        assert!(status.contains("done"), "{status}");

        let argv = fs::read_to_string(f.root.join("agy.argv")).unwrap();
        assert!(argv.contains("--conversation"));
        assert!(argv.contains("agy-seat-conv-1"));
        assert!(argv.contains(prompt));
        assert!(!brief.exists());
    }
}

#[test]
fn resume_preserves_the_saved_goal_and_appended_lead_steer_byte_for_byte() {
    let f = SeatFixture::new();
    let run = f.start("neon", &f.repo);
    assert!(f.call(&["watch", &run]).contains("done"));
    let brief = f.repo.join(".csr/bridge-runs").join(&run).join("brief.md");
    let saved = format!(
        "Review parser.\n\n<!-- csr:shared-goal {run} -->\nShared goal · Review parser\n<!-- /csr:shared-goal {run} -->\n"
    );
    fs::write(&brief, &saved).unwrap();
    let steer = f.root.join("steer");
    fs::write(&steer, "Keep the legacy format.").unwrap();
    f.call(&["steer", &run, steer.to_str().unwrap()]);
    let steered = fs::read_to_string(&brief).unwrap();
    assert!(steered.starts_with(&saved) && steered.contains("Keep the legacy format."));

    f.call(&["resume", &run]);
    assert!(f.call(&["watch", &run]).contains("done"));
    assert_eq!(fs::read(brief).unwrap(), steered.as_bytes());
}

#[test]
fn resume_message_and_text_conflict() {
    let f = SeatFixture::new();
    let run = f.start("neon", &f.repo);
    assert!(f.call(&["watch", &run]).contains("done"));

    let out = f
        .cli()
        .args(["resume", &run, "--message", "a-file", "--text", "some text"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot be used with"));
}

#[ignore = "lead seat is off in 10.1.5"]
#[test]
fn seat_launch_take_env_sandbox_grants_and_capacity_exclusion() {
    let f = SeatFixture::new();
    let hold = f.root.join("seat.hold");
    let released = f.root.join("seat.done");
    fs::write(&hold, "hold").unwrap();

    let seat_wt = f.root.join("seat-wt");
    let worker_wt = f.root.join("worker-wt");
    for wt in [&seat_wt, &worker_wt] {
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["worktree", "add", "--detach"])
            .arg(wt)
            .output()
            .unwrap());
    }

    let worker_hold = f.root.join("worker.hold");
    fs::write(&worker_hold, "hold").unwrap();

    script(
        &f.root.join("agy-seat"),
        r#"printf '%s\n' "$@" > "$HOME/seat.argv"
printf 'CSR_BRIDGE_SEAT=%s\nCSR_BRIDGE_RUN=%s\nCSR_LEAD_TERM=%s\n' "${CSR_BRIDGE_SEAT:-}" "${CSR_BRIDGE_RUN:-}" "${CSR_LEAD_TERM:-}" > "$HOME/seat.env"
printf '%s\n' '{"event":"init","conversation_id":"agy-seat-live-1"}'
while [ -f "$HOME/seat.hold" ]; do sleep 0.05; done
printf '%s\n' '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"csr-engine companion bridge ps","BypassSandbox":true},"error":null}}}'
touch "$HOME/seat.done"
"#,
    );
    script(
        &f.root.join("agy-worker"),
        r#"printf '%s\n' '{"event":"init","conversation_id":"agy-worker-1"}'
while [ -f "$HOME/worker.hold" ]; do sleep 0.05; done
"#,
    );

    let policy = format!(
        r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[{{argv_contains="--no-verify"}},{{argv_prefix=["git","push"],unless_arg_prefix="builder:"}}]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=1
[gates.quota]
kind="command"
argv=["{root}/gate","{{label}}"]
block_exit=75
unknown_exit=69
on_unknown="warn"
when=["before","after"]
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.neon-lead]
provider="agy"
job="lead"
allow_unguarded=true
binary="{root}/agy-seat"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=["quota"]
kit="test"
max_live=1
[lanes.worker]
provider="agy"
allow_unguarded=true
binary="{root}/agy-worker"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=["quota"]
kit="test"
max_live=1
grants.command=["git -C {{worktree}} status"]
"#,
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();

    // Fill max_live_runs=1 with a worker first, then launch the seat while the worker is live.
    let worker_run = f.start("worker", &worker_wt);
    let mut worker_live = false;
    for _ in 0..80 {
        let ps: Vec<Value> = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
        if ps
            .iter()
            .any(|r| r["run"] == worker_run && r["live"] == true)
        {
            worker_live = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(worker_live);

    let seat_run = f.start("neon-lead", &seat_wt);
    let mut took = false;
    for _ in 0..80 {
        if f.root.join("seat.argv").exists() {
            let brief: Value = serde_json::from_str(&f.call(&[
                "brief",
                "--json",
                "--session",
                "claude:test-lead",
            ]))
            .unwrap();
            if brief["lead"]["session"].as_str() == Some("agy-seat-live-1") {
                took = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(took);

    let _ = fs::remove_file(&worker_hold);
    assert!(f.call(&["watch", &worker_run]).contains("done"));

    let _ = fs::remove_file(&hold);
    assert!(f.call(&["watch", &seat_run]).contains("done"));
    assert!(released.exists());

    let argv = fs::read_to_string(f.root.join("seat.argv")).unwrap();
    assert!(argv.contains("--sandbox"));

    let env = fs::read_to_string(f.root.join("seat.env")).unwrap();
    assert!(env.contains(&format!("CSR_BRIDGE_SEAT={seat_run}")));
    assert!(env.contains("CSR_BRIDGE_RUN=\n"));
    assert!(env.contains("CSR_LEAD_TERM=1\n"));

    let settings: Value = serde_json::from_str(
        &fs::read_to_string(
            seat_wt
                .join(".csr/bridge-runs")
                .join(&seat_run)
                .join("settings.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let allow = settings["permissions"]["allow"].as_array().unwrap();
    for sub in [
        "status", "ps", "pull", "read", "publish", "note", "answer", "steer", "grant", "stop",
        "run", "lead",
    ] {
        let expected = format!("command(csr-engine companion bridge {sub})");
        assert!(allow.iter().any(|v| v.as_str() == Some(expected.as_str())));
    }

    let ps: Vec<Value> = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    let row = ps.iter().find(|r| r["run"] == seat_run).unwrap();
    assert_eq!(row["seat"], true);
    assert!(row["worker_label"].as_str().unwrap().contains("lead seat"));
    assert!(row["sandbox_bypasses"].as_u64().unwrap() >= 1);

    let brief: Value =
        serde_json::from_str(&f.call(&["brief", "--json", "--session", "claude:test-lead"]))
            .unwrap();
    assert_eq!(brief["lead"]["mode"], "headless");
    assert_eq!(brief["lead"]["standing"], "between_turns");
}

#[ignore = "lead seat is off in 10.1.5"]
#[test]
fn seat_can_run_bridge_ps_and_bridge_run_while_worker_cannot() {
    let f = SeatFixture::new();
    let seat_wt = f.root.join("seat-wt");
    let worker_wt = f.root.join("worker-wt");
    let rogue_wt = f.root.join("rogue-wt");
    for wt in [&seat_wt, &worker_wt, &rogue_wt] {
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["worktree", "add", "--detach"])
            .arg(wt)
            .output()
            .unwrap());
    }

    let csr_bin = env!("CARGO_BIN_EXE_csr-engine");
    script(
        &f.root.join("agy-seat"),
        &format!(
            r#"printf '%s\n' '{{"event":"init","conversation_id":"agy-seat-nested-1"}}'
i=0
while [ $i -lt 60 ]; do
  if "{csr_bin}" companion bridge brief --json --session claude:test-lead | grep -q '"agy-seat-nested-1"'; then
    break
  fi
  i=$((i+1))
  sleep 0.05
done
"{csr_bin}" companion bridge ps > "$HOME/seat.ps.out"
"{csr_bin}" companion bridge run worker --brief "$HOME/brief" --worktree "{worker_wt}" > "$HOME/seat.run.out"
"#,
            worker_wt = worker_wt.display()
        ),
    );
    script(
        &f.root.join("agy-worker"),
        &format!(
            r#"printf '%s\n' '{{"event":"init","conversation_id":"agy-worker-nested-1"}}'
if "{csr_bin}" companion bridge run worker --brief "$HOME/brief" --worktree "{rogue_wt}" 2>"$HOME/worker.run.err"; then
  echo "UNEXPECTED_OK" > "$HOME/worker.run.status"
else
  echo "DENIED" > "$HOME/worker.run.status"
fi
"#,
            rogue_wt = rogue_wt.display()
        ),
    );

    let policy = format!(
        r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
[gates.quota]
kind="command"
argv=["{root}/gate","{{label}}"]
block_exit=75
unknown_exit=69
on_unknown="warn"
when=["before","after"]
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.neon-lead]
provider="agy"
job="lead"
allow_unguarded=true
binary="{root}/agy-seat"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=["quota"]
kit="test"
max_live=1
[lanes.worker]
provider="agy"
allow_unguarded=true
binary="{root}/agy-worker"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=["quota"]
kit="test"
max_live=2
"#,
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();

    let seat_run = f.start("neon-lead", &seat_wt);
    let watched = f.call(&["watch", &seat_run]);
    assert!(watched.contains("done") || watched.contains("unguarded"));
    assert!(f.root.join("seat.ps.out").exists());
    let spawned_val: Value =
        serde_json::from_str(&fs::read_to_string(f.root.join("seat.run.out")).unwrap()).unwrap();
    let worker_run = spawned_val["run"].as_str().unwrap().to_owned();
    assert!(f.call(&["watch", &worker_run]).contains("done"));
    let worker_status = fs::read_to_string(f.root.join("worker.run.status")).unwrap();
    assert_eq!(worker_status.trim(), "DENIED");
}

#[ignore = "lead seat is off in 10.1.5"]
#[test]
fn seat_guard_denies_git_push_and_out_of_list_sandbox_bypass() {
    let f = SeatFixture::new();
    let seat_wt = f.root.join("seat-wt");
    ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["worktree", "add", "--detach"])
        .arg(&seat_wt)
        .output()
        .unwrap());

    script(
        &f.root.join("agy-seat"),
        r#"printf '%s\n' '{"event":"init","conversation_id":"agy-seat-guard-1"}'
printf '%s\n' '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"git status","BypassSandbox":true},"error":null}}}'
sleep 0.1
"#,
    );

    let policy = format!(
        r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[{{argv_contains="--no-verify"}},{{argv_prefix=["git","push"],unless_arg_prefix="builder:"}}]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
[gates.quota]
kind="command"
argv=["{root}/gate","{{label}}"]
block_exit=75
unknown_exit=69
on_unknown="warn"
when=["before","after"]
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.neon-lead]
provider="agy"
job="lead"
allow_unguarded=true
binary="{root}/agy-seat"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=["quota"]
kit="test"
max_live=1
"#,
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();

    let seat_run = f.start("neon-lead", &seat_wt);
    let watched = f.call(&["watch", &seat_run]);
    assert!(watched.contains("done") || watched.contains("unguarded"));

    let hook_case = |payload: &str| -> Value {
        let mut child = f
            .cli()
            .args(["hook", "agy", "pre-tool-use"])
            .env("CSR_BRIDGE_SEAT", &seat_run)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let push = hook_case(r#"{"toolCall":{"args":{"CommandLine":"git push origin main"}}}"#);
    assert_eq!(push["decision"], "deny");

    let allowed_bypass = hook_case(
        r#"{"toolCall":{"args":{"CommandLine":"csr-engine companion bridge ps","BypassSandbox":true}}}"#,
    );
    assert_eq!(allowed_bypass["decision"], "ask");

    let disallowed_bypass =
        hook_case(r#"{"toolCall":{"args":{"CommandLine":"git status","BypassSandbox":true}}}"#);
    assert_eq!(disallowed_bypass["decision"], "deny");

    // Out-of-list BypassSandbox in the stream flags unguarded and records sandbox_bypasses.
    let ps: Vec<Value> = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    let row = ps.iter().find(|r| r["run"] == seat_run).unwrap();
    assert_eq!(row["unguarded"], true);
    assert!(row["sandbox_bypasses"].as_u64().unwrap() >= 1);
}

#[ignore = "lead seat is off in 10.1.5"]
#[test]
fn bridge_lead_say_and_wake_start_resumed_seat_turn() {
    let f = SeatFixture::new();
    let seat_wt = f.root.join("seat-wt");
    ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["worktree", "add", "--detach"])
        .arg(&seat_wt)
        .output()
        .unwrap());

    script(
        &f.root.join("agy-seat"),
        r#"printf '%s\n' "$@" >> "$HOME/seat.wake.argv"
printf '%s\n' '{"event":"init","conversation_id":"agy-seat-wake-1"}'
sleep 0.1
"#,
    );
    let policy = format!(
        r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
[gates.quota]
kind="command"
argv=["{root}/gate","{{label}}"]
block_exit=75
unknown_exit=69
on_unknown="warn"
when=["before","after"]
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.neon-lead]
provider="agy"
job="lead"
allow_unguarded=true
binary="{root}/agy-seat"
model="gemini-4-neon-high"
args=[]
env_unset=[]
gates=[]
kit="test"
max_live=1
"#,
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();

    let seat_run = f.start("neon-lead", &seat_wt);
    let watched = f.call(&["watch", &seat_run]);
    assert!(watched.contains("done") || watched.contains("unguarded"));

    // Bind test process PID via ~/.claude/sessions/<pid>.json for `bridge lead say`.
    let sessions_dir = f.root.join(".claude/sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    fs::write(
        sessions_dir.join(format!("{}.json", std::process::id())),
        serde_json::json!({
            "sessionId": "owner-say-1",
            "cwd": f.repo.display().to_string(),
        })
        .to_string(),
    )
    .unwrap();

    let say_out = f.call(&["lead", "say", "status check please"]);
    assert!(say_out.trim().starts_with("b1_"));

    let _ = fs::remove_file(f.root.join("seat.wake.argv"));
    let wake_out = f.call(&["lead", "wake"]);
    assert!(wake_out.contains("Woke"));
    assert!(f.call(&["watch", &seat_run]).contains("done"));

    let argv = fs::read_to_string(f.root.join("seat.wake.argv")).unwrap();
    assert!(argv.contains("--conversation"));
    assert!(argv.contains("agy-seat-wake-1"));
    assert!(argv.contains("status check please"));
}
