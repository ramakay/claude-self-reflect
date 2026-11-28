use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};
use tempfile::TempDir;

fn ok(o: Output) -> String {
    assert!(
        o.status.success(),
        "{}: {} {}",
        o.status,
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8(o.stdout).unwrap()
}
fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    policy: String,
}
impl Fixture {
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
            &root.join("ssh"),
            "case \"$*\" in *df\\ -Pk*) echo 'volume 1000000 0 1048576 0 /';; esac",
        );
        for (provider, event) in [
            ("agy", r#"{"event":"init","conversation_id":"agy-worker"}"#),
            (
                "codex",
                r#"{"type":"thread.started","thread_id":"codex-worker"}"#,
            ),
            (
                "claude",
                r#"{"type":"system","session_id":"claude-worker"}"#,
            ),
        ] {
            let body=format!("printf '%s\\n' \"$@\" > \"$HOME/{provider}.argv\"\nenv | grep -E '^((CLAUDE_CODE|CODEX_COMPANION)_SESSION_ID)=' > \"$HOME/{provider}.env\" || true\nprintf '%s\\n' '{event}'\nsleep 0.25\nif test -f \"$HOME/deny\"; then printf '%s\\n' '{{\"event\":\"step_update\",\"step_update\":{{\"tool_info\":{{\"error\":{{\"message\":\"permission check failed for mcp(test/tool)\"}}}}}}}}' '{{\"result\":{{\"status\":\"SUCCESS\",\"denied_actions\":[{{\"action\":\"mcp\"}}]}}}}'; fi\nif test -f \"$HOME/hold\"; then sleep 3; fi");
            script(&root.join(provider), &body);
        }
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
max_live_runs=5
[gates.quota]
kind="command"
argv=["{root}/gate","{{label}}"]
block_exit=75
unknown_exit=69
on_unknown="warn"
when=["before","after"]
[gates.disk]
kind="builder_free"
builder="test"
min_free_gb=30
[builders.test]
host="builder"
remote_root="~/build"
sync=["/usr/bin/true"]
slot=["true"]
commit_repo="~/build/handed"
commit_branch_prefix="{{name}}-base"
release_dir="~/build/out/{{tip12}}/csr-engine"
[kits.test]
rules="{root}/kit"
studio="builder"
kickoff="{root}/kit"
"#,
            root = root.display()
        );
        let mut policy = policy;
        for (name, provider) in [("neon", "agy"), ("astra", "codex"), ("writer", "claude")] {
            policy.push_str(&format!(
                r#"[lanes.{name}]
provider="{provider}"
binary="{root}/{provider}"
model="test-model"
args={args}
env_unset=["CLAUDE_CODE_SESSION_ID","CODEX_COMPANION_SESSION_ID"]
gates=["quota"]
builder="test"
kit="test"
max_live=3
grants.command=["git -C {{worktree}} status"]
"#,
                root = root.display(),
                args = if provider == "codex" {
                    r#"["-c","agents.enabled=false","--json"]"#
                } else {
                    "[]"
                }
            ));
        }
        fs::write(keep.join("bridge.toml"), &policy).unwrap();
        Self {
            _tmp: tmp,
            root,
            repo,
            keep,
            policy,
        }
    }
    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&self.repo)
            .args(["companion", "bridge"])
            .env("HOME", &self.root)
            .env("PATH", format!("{}:/usr/bin:/bin", self.root.display()))
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CSR_NO_BRIDGE")
            .env("CLAUDE_CODE_SESSION_ID", "must-be-unset")
            .env("CODEX_COMPANION_SESSION_ID", "must-be-unset");
        cmd
    }
    fn call(&self, args: &[&str]) -> String {
        ok(self.cli().args(args).output().unwrap())
    }
    fn start(&self, lane: &str, w: &Path) -> Output {
        self.cli()
            .args(["run", lane, "--brief"])
            .arg(self.root.join("brief"))
            .arg("--worktree")
            .arg(w)
            .args(["--lead", "agy:test-lead"])
            .output()
            .unwrap()
    }
    fn id(&self, lane: &str, w: &Path) -> String {
        serde_json::from_str::<Value>(&ok(self.start(lane, w))).unwrap()["run"]
            .as_str()
            .unwrap()
            .into()
    }
    fn run_dir(&self, id: &str) -> PathBuf {
        self.repo.join(".csr/bridge-runs").join(id)
    }
    fn wait(&self, id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let s: Value =
                serde_json::from_slice(&fs::read(self.run_dir(id).join("state.json")).unwrap())
                    .unwrap();
            if s["after"].as_array().is_some_and(|a| !a.is_empty()) || s["state"] == "error" {
                return s;
            }
            assert!(Instant::now() < deadline, "worker did not finish: {s}");
            std::thread::sleep(Duration::from_millis(40));
        }
    }
    fn refuse(&self, args: &[&str], code: i32, part: &str) {
        let o = self.cli().args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(code));
        assert!(String::from_utf8_lossy(&o.stderr).contains(part), "{o:?}");
    }
}
#[test]
fn config_refusals_and_sources() {
    let f = Fixture::new();
    assert!(f.call(&["config", "check"]).contains("bridge.toml:"));
    for (needle, replacement, key) in [
        (
            "\nargs=[]",
            "\nargs=['--dangerously-skip-permissions']",
            "lanes.neon.args",
        ),
        ("git -C {worktree} status", "*", "grants.command"),
        ("kickoff=", "unknown_key=", "unknown_key"),
    ] {
        fs::write(
            f.keep.join("bridge.toml"),
            f.policy.replacen(needle, replacement, 1),
        )
        .unwrap();
        f.refuse(&["config", "check"], 2, key);
        assert!(!f.start("neon", &f.repo).status.success());
    }
    fs::write(f.keep.join("bridge.toml"), &f.policy).unwrap();
    fs::create_dir_all(f.repo.join(".csr")).unwrap();
    let overlay = f.repo.join(".csr/bridge.toml");
    fs::write(&overlay, "[lanes.neon]\ngrants.command=['extra']\n").unwrap();
    f.refuse(
        &["config", "check"],
        2,
        "bridge.toml:2: lanes.neon.grants.command",
    );
    fs::write(&overlay, "[lanes.neon]\ngrants.command=[]\nmax_live=1\n").unwrap();
    assert!(f
        .call(&["config", "check"])
        .contains("lanes.neon.max_live = 1"));
}
#[test]
fn gates_and_workdir_refusals() {
    let f = Fixture::new();
    let gate = f.call(&["gate", "quota"]);
    assert!(gate.contains("gate unknown") && (gate.contains("PST") || gate.contains("PDT")));
    let disk = f.cli().args(["gate", "disk"]).output().unwrap();
    assert!(!disk.status.success());
    assert!(String::from_utf8_lossy(&disk.stderr).contains("1 GB free"));
    fs::write(f.repo.join(".env"), "").unwrap();
    assert!(String::from_utf8_lossy(&f.start("neon", &f.repo).stderr).contains(".env"));
    fs::write(
        f.keep.join("bridge.toml"),
        f.policy
            .replace("on_unknown=\"warn\"", "on_unknown=\"block\""),
    )
    .unwrap();
    let denied = f.start("astra", &f.repo);
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("gate unknown"));
}
#[test]
fn providers_resume_and_route_to_agy_lead() {
    let f = Fixture::new();
    for (lane, provider, flag, id) in [
        ("astra", "codex", "resume", "codex-worker"),
        ("writer", "claude", "--resume", "claude-worker"),
        ("neon", "agy", "--conversation", "agy-worker"),
    ] {
        let run = f.id(lane, &f.repo);
        let s = f.wait(&run);
        assert_eq!(s["state"], "done", "{s}");
        assert_eq!(s["lead"]["provider"], "agy");
        assert_eq!(s["conversation"], id);
        assert_eq!(s["before"][0]["message"], "gate unknown");
        assert_eq!(s["after"][0]["message"], "gate unknown");
        let dir = f.run_dir(&run);
        let argv = fs::read_to_string(f.root.join(format!("{provider}.argv"))).unwrap();
        assert!(argv.contains("Read ") && argv.contains(" for agy"));
        let env = fs::read_to_string(f.root.join(format!("{provider}.env"))).unwrap();
        assert!(
            !env.contains("CLAUDE_CODE_SESSION_ID=")
                && !env.contains("CODEX_COMPANION_SESSION_ID=")
        );
        if provider == "claude" {
            let settings = fs::read_to_string(dir.join("claude-settings.json")).unwrap();
            assert!(
                settings.contains("--dangerously-skip-permissions")
                    && settings.contains("git push origin")
                    && settings.contains("PreToolUse")
            );
        }
        if provider == "agy" {
            assert!(!argv.contains("--effort"));
            assert!(dir.join(".agents/hooks.json").exists() && dir.join("settings.json").exists());
        }
        if provider == "codex" {
            assert!(
                argv.contains("-c\nagents.enabled=false\n--json\n")
                    && argv.contains("-m\ntest-model\n")
            );
        }
        f.call(&[
            "resume",
            &run,
            "--message",
            f.root.join("brief").to_str().unwrap(),
        ]);
        assert_eq!(f.wait(&run)["state"], "done");
        let args = fs::read_to_string(f.root.join(format!("{provider}.argv"))).unwrap();
        assert!(args.contains(&format!("{flag}\n{id}\n")) && !args.contains("--last"));
        if provider == "codex" {
            assert!(args.contains("-m\ntest-model\n"));
        }
        // Pre-deliver the reply so the ask's normal four-minute wait finishes immediately.
        f.call(&[
            "answer",
            &run,
            "001",
            f.root.join("brief").to_str().unwrap(),
        ]);
        ok(f.cli()
            .env("CSR_BRIDGE_RUN", &run)
            .args(["ask", "question"])
            .arg(f.root.join("brief"))
            .output()
            .unwrap());
        let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
        let count:i64=db.query_row("select count(*) from bridge_run_items i join bridge_inbox b on b.item_id=i.item where i.run=? and i.kind='ask' and b.recipient='test-lead'",[&run],|r|r.get(0)).unwrap();
        assert_eq!(count, 1);
        let count:i64=db.query_row("select count(*) from bridge_participants where run=? and role in ('lead','worker')",[&run],|r|r.get(0)).unwrap();
        assert_eq!(count, 2);
        assert!(f.call(&["ps", "--json"]).contains("test-lead"));
    }
}
#[test]
fn linked_worktree_lock_and_pid_mismatch() {
    let f = Fixture::new();
    let w = f.root.join("linked");
    ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["worktree", "add", "-qb", "linked"])
        .arg(&w)
        .output()
        .unwrap());
    fs::write(f.root.join("hold"), "").unwrap();
    let id = f.id("astra", &w);
    let refusal = f.start("astra", &w);
    assert!(
        !refusal.status.success() && String::from_utf8_lossy(&refusal.stderr).contains(&id),
        "{refusal:?}"
    );
    let state = f.keep.join("bridge-control").join(&id).join("state.json");
    let mut actual: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    actual["argv"] = "different process".into();
    fs::write(state, actual.to_string()).unwrap();
    let o = f.cli().args(["stop", &id]).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("argv changed"));
    f.wait(&id);
}
#[test]
fn denied_result_beats_success() {
    let f = Fixture::new();
    fs::write(f.root.join("deny"), "").unwrap();
    let run = f.id("neon", &f.repo);
    let output = f.call(&["watch", &run]);
    assert!(
        output.contains("denied") && output.contains("mcp(test/tool)"),
        "{output}"
    );
}
