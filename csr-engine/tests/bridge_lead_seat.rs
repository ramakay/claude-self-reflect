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
