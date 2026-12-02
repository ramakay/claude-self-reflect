use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

fn ok(o: Output) -> String {
    assert!(o.status.success(), "command exited non-zero");
    String::from_utf8(o.stdout).unwrap()
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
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
        fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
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
fn resume_text_passes_inline_prompt_and_conversation_id() {
    let f = SeatFixture::new();
    let run = f.start("neon", &f.repo);
    assert!(f.call(&["watch", &run]).contains("done"));

    let _ = fs::remove_file(f.root.join("agy.argv"));
    let out = f
        .cli()
        .args(["resume", &run, "--text", "hello inline resume"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(f.call(&["watch", &run]).contains("done"));

    let argv = fs::read_to_string(f.root.join("agy.argv")).unwrap();
    assert!(argv.contains("--conversation"));
    assert!(argv.contains("agy-seat-conv-1"));
    assert!(argv.contains("hello inline resume"));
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
