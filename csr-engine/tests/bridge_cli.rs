use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};
use tempfile::TempDir;
#[test]
fn verification_binds_the_installed_bytes_to_a_clean_commit_and_owner_exceptions() {
    let f = Fixture::new();
    for path in ["csr-engine/fixture", "installer/tests/fixture.test.js"] {
        let file = f.repo.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "fixture").unwrap();
    }
    ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["add", "csr-engine", "installer"])
        .output()
        .unwrap());
    ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@invalid",
            "commit",
            "-qm",
            "inputs",
        ])
        .output()
        .unwrap());
    let tip = ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap())
    .trim()
    .to_owned();
    let remote = f.root.join("builder-volume");
    fs::create_dir(&remote).unwrap();
    ok(Command::new("git")
        .args(["clone", "-q", "--bare"])
        .arg(&f.repo)
        .arg(remote.join("handed"))
        .output()
        .unwrap());
    fs::write(
        f.repo.join("csr-engine/unsynced"),
        "must not reach verification",
    )
    .unwrap();
    fs::create_dir_all(f.root.join(".cargo")).unwrap();
    fs::write(f.root.join(".cargo/env"), "").unwrap();
    script(
        &f.root.join("ssh"),
        r#"for last do :; done
case "$last" in "df -Pk "*) echo 'volume 100000000 0 80000000 0 /';; *) exec /bin/sh -ec "$last";; esac"#,
    );
    script(
        &f.root.join("slot"),
        r#"export PATH="$HOME:$PATH" FIXTURE_ROOT="$HOME" CARGO_TARGET_DIR="$HOME/target"
exec "$@""#,
    );
    script(
        &f.root.join("node"),
        r#"test "$HOME" != "$FIXTURE_ROOT"
test -d "$HOME" && test -f installer/tests/fixture.test.js
test "$1" = --test"#,
    );
    script(
        &f.root.join("cargo"),
        r#"test -f fixture && test ! -e unsynced
test "$(git rev-parse --abbrev-ref HEAD)" = HEAD
echo "$*" >> "$HOME/commands"
case "$1" in
test)
  echo 'running 1 test'
  if test -f "$HOME/failing"; then
    echo "test $(cat "$HOME/failing") ... FAILED"
    echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored'
    exit 101
  fi
  echo 'test fixture ... ok'
  echo 'test result: ok. 1 passed; 0 failed; 0 ignored';;
build) mkdir -p "$CARGO_TARGET_DIR/release"; git rev-parse HEAD > "$CARGO_TARGET_DIR/release/csr-engine";;
esac"#,
    );
    script(&f.root.join("scp"), r#"cp "${2#*:}" "$3""#);
    script(&f.root.join("codesign"), "exit 0");
    script(
        &f.root.join("launchctl"),
        r#"echo restart >> "$HOME/restarts""#,
    );
    script(
        &f.root.join("ps"),
        r#"if test "$1" = -axo; then exit 0; else exec /bin/ps "$@"; fi"#,
    );
    let recipe = format!(
        r#"
[recipes.install-csr-engine]
from_builder="test"
artifact="release_dir"
verify_sha256="from-report"
verify_embedded_sha=true
known_red=["approved_test"]
backup_dir="{root}/backups"
backup_name="before-{{label}}"
codesign_identity="Fixture"
codesign_id="example.fixture"
mode="0755"
target="{root}/installed"
restart=["launchctl","kickstart","fixture"]
wait_reload={{process="fixture-pane",timeout_secs=5}}
"#,
        root = f.root.display()
    );
    let policy = f
        .policy
        .replace("~/build", remote.to_str().unwrap())
        .replace(
            "slot=[\"true\"]",
            &format!("slot=[\"{}/slot\"]", f.root.display()),
        );
    fs::write(f.keep.join("bridge.toml"), format!("{policy}{recipe}")).unwrap();
    let installed = f.root.join("installed");
    fs::write(&installed, "old").unwrap();
    let install = ["recipe", "install-csr-engine"];
    let refuse = |reason: &str| {
        let o = f.cli().args(install).output().unwrap();
        assert!(
            !o.status.success() && String::from_utf8_lossy(&o.stderr).contains(reason),
            "{o:?}"
        );
        assert_eq!(fs::read_to_string(&installed).unwrap(), "old");
        assert!(!f.root.join("restarts").exists());
    };
    refuse("missing verification stamp");
    let stamp = f.keep.join("bridge-verifications").join(&tip);
    let green = f.call(&["verify"]);
    assert!(green.contains(&format!("verified {} sha256", &tip[..8])));
    let saved = fs::read(&stamp).unwrap();
    let mut data: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(data["steps"].as_array().unwrap().len(), 5);
    assert_eq!(
        fs::metadata(&stamp).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let artifact = PathBuf::from(data["artifact"]["path"].as_str().unwrap());
    data["tip"] = serde_json::json!("another commit");
    fs::write(&stamp, data.to_string()).unwrap();
    refuse("another commit");
    fs::write(&stamp, &saved).unwrap();
    fs::write(artifact, "wrong bytes").unwrap();
    refuse("digest mismatch");
    fs::write(f.root.join("failing"), "approved_test_extra").unwrap();
    let failed = f.cli().arg("verify").output().unwrap();
    assert!(
        !failed.status.success()
            && String::from_utf8_lossy(&failed.stdout)
                .contains("unexpected failed test approved_test_extra")
    );
    refuse("unexpected failed test approved_test_extra");
    fs::remove_file(f.root.join("failing")).unwrap();
    f.call(&["verify", "--tip", &tip]);
    f.call(&install);
    assert_eq!(fs::read_to_string(&installed).unwrap().trim(), tip);
    fs::write(f.root.join("failing"), "approved_test").unwrap();
    f.call(&["verify"]);
    assert!(f
        .call(&["recipe", "install-csr-engine", "--label", "allowed"])
        .contains("allowed known red approved_test"));
    let commands = fs::read_to_string(f.root.join("commands")).unwrap();
    for step in [
        "fmt --check",
        "clippy --release --lib --tests --locked -- -D warnings",
        "test --release --locked --no-fail-fast",
        "build --release --locked",
    ] {
        assert!(commands.lines().any(|s| s == step), "{commands}");
    }
}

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
            let capture = format!("env | grep -E '^(HERDR_(PANE|TAB|WORKSPACE)_ID|CSR_BRIDGE_RUN|CSR_NO_PANE)=' | sort > \"$HOME/{provider}.pane-env\"");
            script(&root.join(provider), &format!("{capture}\n{body}"));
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
allow_unguarded={unguarded}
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
                unguarded = provider == "codex",
                args = if provider == "codex" {
                    r#"["-c","agents.enabled=false","--json"]"#
                } else {
                    "[]"
                }
            ));
        }
        fs::write(keep.join("bridge.toml"), &policy).unwrap();
        let f = Self {
            _tmp: tmp,
            root,
            repo,
            keep,
            policy,
        };
        f.call(&["join", "--provider", "agy", "--session", "test-lead"]);
        f
    }
    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&self.repo)
            .args(["companion", "bridge"])
            .env("HOME", &self.root)
            .env("PATH", format!("{}:/usr/bin:/bin", self.root.display()))
            .env_remove("CSR_BRIDGE_RUN")
            .env("CODEX_HOME", self.root.join(".codex"))
            .env_remove("CSR_NO_BRIDGE")
            .env("HERDR_PANE_ID", "inherited-pane")
            .env("HERDR_TAB_ID", "inherited-tab")
            .env("HERDR_WORKSPACE_ID", "inherited-workspace")
            .env("CSR_NO_PANE", "0")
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
fn agy_checks_only_its_linked_tree_and_rechecks_the_run_directory() {
    let f = Fixture::new();
    fs::write(f.repo.join(".env"), "").unwrap();
    let w = f.repo.join(".testbed/linked");
    ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["worktree", "add", "-qb", "linked"])
        .arg(&w)
        .output()
        .unwrap());
    let id = f.id("neon", &w);
    assert!(f.call(&["watch", &id]).contains("done"));
    let directory = w.join(".csr/bridge-runs").join(&id);
    assert!(directory.join("state.json").is_file());
    assert!(!f.run_dir(&id).exists());
    for dir in [&directory, directory.parent().unwrap(), &w] {
        let env = dir.join(".env");
        fs::write(&env, "").unwrap();
        let denied = f.cli().args(["resume", &id]).output().unwrap();
        assert!(!denied.status.success());
        assert!(String::from_utf8_lossy(&denied.stderr).contains(env.to_str().unwrap()));
        fs::remove_file(env).unwrap();
    }
}

#[test]
fn codex_guard_checks_trust_and_only_denies_commands_inside_a_worker() {
    use sha2::{Digest, Sha256};
    use std::{io::Write, process::Stdio};
    let f = Fixture::new();
    let dir = f.root.join(".codex");
    let bin = Path::new(env!("CARGO_BIN_EXE_csr-engine"))
        .canonicalize()
        .unwrap();
    fs::write(
        f.keep.join("bridge.toml"),
        f.policy
            .replace("allow_unguarded=true", "allow_unguarded=false"),
    )
    .unwrap();
    let refuses = || {
        let output = f.start("astra", &f.repo);
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Codex PreToolUse guard unavailable")
        );
    };
    refuses();
    csr_engine::hooks::install_codex::install_into(&dir, &bin).unwrap();
    let key = format!("{}:pre_tool_use:0:0", dir.join("hooks.json").display());
    let trust = |hash: &str, enabled: bool| {
        fs::write(
            dir.join("config.toml"),
            format!("[hooks.state.{key:?}]\ntrusted_hash={hash:?}\nenabled={enabled}\n"),
        )
        .unwrap()
    };
    trust("sha256:stale", true);
    refuses();
    let hooks: Value = serde_json::from_slice(&fs::read(dir.join("hooks.json")).unwrap()).unwrap();
    let cmd = &hooks["hooks"]["PreToolUse"][0]["hooks"][0]["command"];
    let identity = format!(
        r#"{{"event_name":"pre_tool_use","hooks":[{{"async":false,"command":{cmd},"timeout":600,"type":"command"}}],"matcher":"Bash"}}"#
    );
    let digest: String = Sha256::digest(identity.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let hash = format!("sha256:{digest}");
    trust(&hash, false);
    refuses();
    trust(&hash, true);
    let run = f.id("astra", &f.repo);
    assert_eq!(f.wait(&run)["unguarded"], false);
    for inside in [true, false] {
        for (line, denied) in [
            ("git push origin main", true),
            ("bash -lc 'true && git push origin x'", true),
            ("gh pr create", true),
            ("pkill -f x", true),
            ("cargo test", false),
        ] {
            let mut cmd = f.cli();
            if inside {
                cmd.env("CSR_BRIDGE_RUN", &run);
            }
            let mut child = cmd
                .args(["hook", "codex", "pre-tool-use"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let event = serde_json::json!({"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":line}});
            let input = child
                .stdin
                .take()
                .unwrap()
                .write_all(event.to_string().as_bytes());
            // Outside a worker the hook can already have exited without reading stdin.
            if inside {
                input.unwrap();
            }
            let text = ok(child.wait_with_output().unwrap());
            if inside && denied {
                let v: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
                assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
                assert!(v["hookSpecificOutput"]["permissionDecisionReason"]
                    .as_str()
                    .unwrap()
                    .contains("bridge guard"));
            } else {
                assert!(text.is_empty(), "{line}");
            }
        }
    }
    trust("sha256:stale", true);
    fs::write(f.keep.join("bridge.toml"), &f.policy).unwrap();
    let unguarded = f.id("astra", &f.repo);
    assert_eq!(f.wait(&unguarded)["unguarded"], true);
    let rows: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert!(rows
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["run"] == unguarded && r["unguarded"] == true));
}

#[test]
fn agy_checks_new_revision_before_creating_a_branch_or_directory() {
    let f = Fixture::new();
    fs::write(f.repo.join(".env"), "").unwrap();
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(args)
            .output()
            .unwrap()
    };
    ok(git(&["add", "-f", ".env"]));
    ok(git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@invalid",
        "commit",
        "-qm",
        "fixture",
    ]));
    let tip = ok(git(&["rev-parse", "HEAD"]));
    let output = f
        .cli()
        .args([
            "run",
            "neon",
            "--new-worktree",
            "linked",
            "--from",
            tip.trim(),
            "--lead",
            "agy:test-lead",
            "--brief",
        ])
        .arg(f.root.join("brief"))
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("agy workdir refused"));
    assert!(!f.repo.join(".testbed/linked").exists());
    assert!(!git(&["show-ref", "--verify", "refs/heads/linked"])
        .status
        .success());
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
        let pane_env = f.root.join(format!("{provider}.pane-env"));
        let expected = format!("CSR_BRIDGE_RUN={run}\nCSR_NO_PANE=1\n");
        assert_eq!(fs::read_to_string(&pane_env).unwrap(), expected);
        fs::remove_file(&pane_env).unwrap();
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
        assert_eq!(fs::read_to_string(&pane_env).unwrap(), expected);
        let args = fs::read_to_string(f.root.join(format!("{provider}.argv"))).unwrap();
        assert!(args.contains(&format!("{flag}\n{id}\n")) && !args.contains("--last"));
        if provider == "codex" {
            assert!(args.contains("-m\ntest-model\n"));
        }
        // Pre-deliver the reply so the ask's normal four-minute wait finishes immediately.
        f.call(&[
            "answer",
            &run,
            match provider {
                "codex" => "1",
                "agy" => "01",
                _ => "001",
            },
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
fn codex_observation_keeps_the_worker_running_until_exit() {
    let f = Fixture::new();
    let marker = f.root.join("finish");
    let exe = f.root.join("codex");
    script(
        &exe,
        r#"echo '{"type":"thread.started","thread_id":"codex-worker"}'
echo '{"type":"item.completed","item":{"type":"command_execution","command":"gh pr create"}}'
for i in 1 2 3 4 5 6 7 8 9 10; do test ! -f "$HOME/finish" || exit 0; sleep 1; done"#,
    );
    let id = f.id("astra", &f.repo);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let rows: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
        if rows[0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("observed: ")
        {
            assert_eq!(rows[0]["state"], "running");
            break;
        }
        assert!(Instant::now() < deadline, "{rows}");
        std::thread::sleep(Duration::from_millis(40));
    }
    fs::write(marker, "").unwrap();
    assert_eq!(f.wait(&id)["state"], "denied");
}

#[test]
fn agy_worker_keeps_the_guard_matched_and_reports_a_missed_check_to_the_lead() {
    let f = Fixture::new();
    // Deliver a completed command before the supervisor learns the conversation id.
    let event = r#"{"conversationId":"agy-worker","toolCall":{"id":"call-1","name":"run_command","args":{"CommandLine":"zsh x.sh"}}}"#;
    let executable = env!("CARGO_BIN_EXE_csr-engine");
    script(&f.root.join("agy"), &format!(
        "printf '%s' '{event}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null\nprintf '%s\\n' '{{\"conversation_id\":\"agy-worker\"}}'\nprintf '%s' '{event}' | '{executable}' companion bridge hook agy post-tool-use >/dev/null"
    ));
    let run = f.id("neon", &f.repo);
    let s = f.wait(&run);
    let hooks: Value =
        serde_json::from_slice(&fs::read(f.run_dir(&run).join(".agents/hooks.json")).unwrap())
            .unwrap();
    let blocks = hooks.as_object().unwrap();
    assert_eq!(blocks.len(), 1);
    let events = blocks["bridge-guard"].as_object().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events["PreToolUse"][0]["matcher"], "run_command");
    assert_eq!(
        events["PostToolUse"][0]["matcher"],
        "edit_file|write_file|run_command"
    );
    for (name, entries) in events {
        let entries = entries.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0]["matcher"].as_str().is_some(), "{name}");
    }
    let reason = "unguarded: unsupported shell invocation";
    assert_eq!(s["unguarded"], true);
    assert!(f.call(&["watch", &run]).contains(reason));
    let ps: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert_eq!(ps[0]["reason"], reason);
    assert_eq!(ps[0]["unguarded"], true);
    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let blockers: i64 = db.query_row(
        "select count(*) from bridge_run_items where run=?1 and kind='blocker' and recipient='test-lead' and summary=?2",
        [&run, reason], |row|row.get(0)
    ).unwrap();
    assert_eq!(blockers, 1);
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

#[test]
fn agy_background_stall_is_terminal_and_resume_explains_the_lost_output() {
    let f = Fixture::new();
    let executable = f.root.join("agy");
    let agent = fs::read_to_string(&executable).unwrap();
    let marker = "root agent idle; waiting for 1 background task(s) to finish";
    fs::write(
        &executable,
        format!("{agent}\nprintf '%s' '{marker}' >&2\n"),
    )
    .unwrap();
    let id = f.id("neon", &f.repo);
    assert!(f
        .call(&["watch", &id])
        .contains(&format!("stalled-background {marker}")));
    let ps: Value = serde_json::from_str(&f.call(&["ps", "--json"])).unwrap();
    assert_eq!(ps[0]["state"], "stalled-background");
    fs::write(executable, agent).unwrap();
    f.call(&["resume", &id]);
    assert_eq!(f.wait(&id)["state"], "done");
    assert!(fs::read_to_string(f.root.join("agy.argv"))
        .unwrap()
        .contains("in the foreground with a long timeout"));
}

#[test]
#[ignore = "run on the Studio with stub signing, transport and launch services"]
fn studio_recipe_checks_before_install_and_sets_mode_after_signing() {
    use sha2::{Digest, Sha256};
    let hex = |data: &[u8]| -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let f = Fixture::new();
    let config = format!(
        r#"
[recipes.install]
from_builder="test"
artifact="release_dir"
verify_sha256="from-report"
verify_embedded_sha=true
backup_dir="{root}/backups"
backup_name="old-{{tip8}}"
codesign_identity="Fixture Identity"
codesign_id="example.fixture"
mode="0755"
target="{root}/installed"
restart=["launchctl","kickstart","gui/{{uid}}/fixture"]
wait_reload={{process="fixture-pane",timeout_secs=5}}
"#,
        root = f.root.display()
    );
    let invalid = config.replace("kickstart", "--dangerously-skip-permissions");
    fs::write(f.keep.join("bridge.toml"), format!("{}{invalid}", f.policy)).unwrap();
    f.refuse(&["config", "check"], 2, "recipes.install.restart");
    assert!(!f.start("neon", &f.repo).status.success());
    fs::write(f.keep.join("bridge.toml"), format!("{}{config}", f.policy)).unwrap();
    script(
        &f.root.join("scp"),
        "test \"$1\" = --\ncp \"$HOME/artifact\" \"$3\"\necho scp >> \"$HOME/steps\"",
    );
    script(
        &f.root.join("codesign"),
        "for file do :; done\nchmod 0700 \"$file\"\necho sign >> \"$HOME/steps\"",
    );
    script(
        &f.root.join("launchctl"),
        "test \"$(stat -f '%Lp' \"$HOME/installed\")\" = 755\necho restart >> \"$HOME/steps\"",
    );
    let tip = ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap())
    .trim()
    .to_string();
    let reports = f.keep.join("bridge-releases");
    // Two panes are on the replaced inode. The third predates it and never reloads.
    script(
        &f.root.join("ps"),
        r#"if test "$1" = -axo; then
        echo '4242 /example/fixture-pane'
        echo "$(cat "$HOME/rest-pid") /example/fixture-pane --dormant"
        echo '4244 /example/fixture-pane'
    elif test "$1" = -ww && test "$3" = "$(cat "$HOME/rest-pid")"; then echo '/example/fixture-pane --dormant'
    else exec /bin/ps "$@"; fi"#,
    );
    script(
        &f.root.join("lsof"),
        r#"test "$9" = "$HOME/installed"
    rest=$(cat "$HOME/rest-pid")
    case ",$4," in *,"$rest",*) ;; *) exit 2;; esac
    if test "$(cat "$9")" = previous; then
        case ",$4," in *,4244,*) ;; *) exit 2;; esac
        printf '%s\n' 4242 "$rest"
        exit 1
    else
        case ",$4," in *,4244,*) exit 2;; esac
        echo 4242
        if test -f "$HOME/probed" && test -f "$HOME/woken"; then echo "$rest"; else touch "$HOME/probed"; fi
    fi"#,
    );
    fs::create_dir_all(&reports).unwrap();
    let report = |sha: &str| {
        fs::write(
            reports.join(&tip),
            serde_json::json!({"tip":tip,"sha":sha,"path":"~/build/artifact","builder":"builder"})
                .to_string(),
        )
        .unwrap()
    };
    fs::write(f.root.join("installed"), "previous").unwrap();
    fs::write(f.root.join("artifact"), "wrong").unwrap();
    report(&"0".repeat(64));
    f.call(&["recipe", "install", "--dry-run"]);
    assert!(!f.root.join("steps").exists());
    let failed = f.cli().args(["recipe", "install"]).output().unwrap();
    assert!(
        !failed.status.success()
            && String::from_utf8_lossy(&failed.stderr).contains("verify_sha256")
    );
    report(&hex(b"wrong"));
    let failed = f.cli().args(["recipe", "install"]).output().unwrap();
    assert!(
        !failed.status.success()
            && String::from_utf8_lossy(&failed.stderr).contains("verify_embedded_sha")
    );
    assert_eq!(
        fs::read_to_string(f.root.join("installed")).unwrap(),
        "previous"
    );
    let artifact = format!("binary with embedded {tip}");
    fs::write(f.root.join("artifact"), &artifact).unwrap();
    report(&hex(artifact.as_bytes()));
    let mut sleeper = Command::new("/bin/sh")
        .env("HOME", &f.root)
        .args([
            "-c",
            r#"trap 'touch "$HOME/woken"' WINCH
        echo $$ > "$HOME/rest-pid"
        for i in $(seq 1 200); do sleep 0.1; done"#,
        ])
        .spawn()
        .unwrap();
    let ready = Instant::now() + Duration::from_secs(4);
    while !f.root.join("rest-pid").exists() {
        assert!(Instant::now() < ready);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(f
        .call(&["recipe", "install"])
        .contains("1 pane on an older build (PID 4244)"));
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();
    assert!(f.root.join("woken").is_file());
    assert_eq!(
        fs::read_to_string(f.root.join("installed")).unwrap(),
        artifact
    );
    assert_eq!(
        fs::read_to_string(f.root.join(format!("backups/old-{}", &tip[..8]))).unwrap(),
        "previous"
    );
    assert!(fs::read_to_string(f.root.join("steps"))
        .unwrap()
        .ends_with("sign\nsign\nrestart\n"));
    assert!(f.root.join("probed").exists());
}

#[test]
fn builder_round_trip_checks_hook_and_clean_release() {
    let f = Fixture::new();
    let remote = f.root.join("builder-volume");
    let handed = remote.join("handed");
    fs::create_dir(&remote).unwrap();
    ok(Command::new("git")
        .args(["clone", "-q"])
        .arg(&f.repo)
        .arg(&handed)
        .output()
        .unwrap());
    for (k, v) in [("user.name", "Builder"), ("user.email", "builder@invalid")] {
        ok(Command::new("git")
            .arg("-C")
            .arg(&handed)
            .args(["config", k, v])
            .output()
            .unwrap());
    }
    script(
        &handed.join(".git/hooks/pre-commit"),
        "echo hook >> \"$HOME/events\"",
    );
    fs::create_dir(f.root.join(".cargo")).unwrap();
    fs::write(f.root.join(".cargo/env"), "").unwrap();
    script(
        &f.root.join("ssh"),
        "for last do :; done\nexec /bin/sh -ec \"$last\"",
    );
    script(&f.root.join("sync"),"if test -d \"$HOME/builder-volume/repo/.git\"; then git -C \"$HOME/builder-volume/repo\" fetch \"$1\" HEAD && git -C \"$HOME/builder-volume/repo\" merge --ff-only FETCH_HEAD; else git clone -q \"$1\" \"$HOME/builder-volume/repo\"; fi\necho sync >> \"$HOME/events\"");
    script(&f.root.join("slot"),"echo slot >> \"$HOME/events\"\nexport PATH=\"$HOME:$PATH\" CARGO_TARGET_DIR=\"$HOME/target\"\nexec \"$@\"");
    script(&f.root.join("cargo"),"printf '%s\\n' \"$@\" > \"$HOME/cargo.argv\"\nmkdir -p \"$CARGO_TARGET_DIR/release\"\ngit rev-parse HEAD > \"$CARGO_TARGET_DIR/release/csr-engine\"");
    let policy = f
        .policy
        .replace("~/build/handed", handed.to_str().unwrap())
        .replace("~/build", remote.to_str().unwrap())
        .replace(
            "sync=[\"/usr/bin/true\"]",
            &format!("sync=[\"{}/sync\",\"{{worktree}}\"]", f.root.display()),
        )
        .replace(
            "slot=[\"true\"]",
            &format!("slot=[\"{}/slot\"]", f.root.display()),
        );
    fs::write(f.keep.join("bridge.toml"), policy).unwrap();
    let id = f.id("astra", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    let worker = || {
        let mut c = f.cli();
        c.env("CSR_BRIDGE_RUN", &id)
            .env("GIT_SSH_COMMAND", f.root.join("ssh"))
            .env("GIT_SSH_VARIANT", "ssh");
        c
    };
    ok(worker()
        .args(["build", "--", "cargo", "test", "two words"])
        .output()
        .unwrap());
    assert_eq!(
        fs::read_to_string(f.root.join("cargo.argv")).unwrap(),
        "test\ntwo words\n"
    );
    fs::write(f.repo.join("some file"), "payload\n").unwrap();
    fs::write(f.root.join("message"), "feat: fixture builder commit\n").unwrap();
    ok(worker()
        .args(["commit", "--message"])
        .arg(f.root.join("message"))
        .arg("some file")
        .output()
        .unwrap());
    assert_eq!(
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["show", "HEAD:some file"])
            .output()
            .unwrap()),
        "payload\n"
    );
    assert!(fs::read_to_string(f.root.join("events"))
        .unwrap()
        .contains("hook\n"));
    let report: Value = serde_json::from_str(
        ok(worker().arg("release").output().unwrap())
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(report["sha"].as_str().unwrap().len(), 64);
    assert!(Path::new(report["path"].as_str().unwrap()).is_file());
    fs::write(f.repo.join("some file"), "dirty").unwrap();
    let refused = worker().arg("release").output().unwrap();
    assert!(
        !refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("clean tip")
    );
}

#[test]
fn no_builder_lane_validates_only_with_studio_none_kit_and_no_builder_gates() {
    let f = Fixture::new();
    let plain_toml = format!(
        "{}\n[kits.plain]\nrules=\"{root}/kit\"\nstudio=\"none\"\nkickoff=\"{root}/kit\"\n[lanes.plain_codex]\nprovider=\"codex\"\nallow_unguarded=true\nbinary=\"{root}/codex\"\nmodel=\"test-model\"\nargs=[]\nenv_unset=[]\ngates=[\"quota\"]\nkit=\"plain\"\nmax_live=2\ngrants.command=[\"git -C {{worktree}} status\"]\n",
        f.policy,
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), &plain_toml).unwrap();
    assert!(f
        .call(&["config", "check"])
        .contains("kits.plain.studio = \"none\""));

    // No-builder lane with a studio="builder" kit fails.
    fs::write(
        f.keep.join("bridge.toml"),
        plain_toml.replace("kit=\"plain\"", "kit=\"test\""),
    )
    .unwrap();
    f.refuse(&["config", "check"], 2, "lanes.plain_codex.kit");

    // Builder lane with a studio="none" kit fails.
    fs::write(
        f.keep.join("bridge.toml"),
        plain_toml.replacen("kit=\"test\"", "kit=\"plain\"", 1),
    )
    .unwrap();
    f.refuse(&["config", "check"], 2, "lanes.neon.kit");

    // No-builder lane with a builder_free gate fails.
    fs::write(
        f.keep.join("bridge.toml"),
        plain_toml.replace(
            "gates=[\"quota\"]\nkit=\"plain\"",
            "gates=[\"quota\",\"disk\"]\nkit=\"plain\"",
        ),
    )
    .unwrap();
    f.refuse(&["config", "check"], 2, "lanes.plain_codex.gates");

    // Kit with invalid studio value fails.
    fs::write(
        f.keep.join("bridge.toml"),
        plain_toml.replace("studio=\"none\"", "studio=\"bogus\""),
    )
    .unwrap();
    f.refuse(&["config", "check"], 2, "kits.plain.studio");
}

#[test]
fn no_builder_run_writes_local_md_commits_locally_through_hooks_and_refuses_build_release() {
    let f = Fixture::new();
    let policy = format!(
        "{}\n[kits.plain]\nrules=\"{root}/kit\"\nstudio=\"none\"\nkickoff=\"{root}/kit\"\n[lanes.plain_astra]\nprovider=\"codex\"\nallow_unguarded=true\nbinary=\"{root}/codex\"\nmodel=\"test-model\"\nargs=[\"-c\",\"agents.enabled=false\",\"--json\"]\nenv_unset=[]\ngates=[\"quota\"]\nkit=\"plain\"\nmax_live=2\ngrants.command=[\"git -C {{worktree}} status\"]\n",
        f.policy.replace("gates=[\"quota\"]\nbuilder=\"test\"", "gates=[\"quota\",\"disk\"]\nbuilder=\"test\""),
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), &policy).unwrap();

    let id = f.id("plain_astra", &f.repo);
    let s = f.wait(&id);
    assert_eq!(s["state"], "done", "{s}");
    let dir = f.run_dir(&id);
    assert!(dir.join("LOCAL.md").is_file());
    assert!(!dir.join("STUDIO.md").exists());
    let local_md = fs::read_to_string(dir.join("LOCAL.md")).unwrap();
    assert!(local_md.contains("git -C") && local_md.contains("commit"));

    let worker = || {
        let mut c = f.cli();
        c.env("CSR_BRIDGE_RUN", &id);
        c
    };
    let refused_build = worker()
        .args(["build", "--", "cargo", "test"])
        .output()
        .unwrap();
    assert!(!refused_build.status.success());
    assert!(
        String::from_utf8_lossy(&refused_build.stderr).contains("no builder"),
        "{refused_build:?}"
    );
    let refused_release = worker().arg("release").output().unwrap();
    assert!(!refused_release.status.success());
    assert!(
        String::from_utf8_lossy(&refused_release.stderr).contains("no builder"),
        "{refused_release:?}"
    );

    script(
        &f.repo.join(".git/hooks/pre-commit"),
        "if test -f \"$HOME/block-hook\"; then echo 'blocked by local hook' >&2; exit 1; fi\necho local-hook >> \"$HOME/hook.log\"",
    );
    fs::write(f.repo.join("local.txt"), "hello local\n").unwrap();
    fs::write(f.root.join("msg"), "feat: local commit test\n").unwrap();

    let head_before = ok(Command::new("git")
        .arg("-C")
        .arg(&f.repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap());
    fs::write(f.root.join("block-hook"), "").unwrap();
    let blocked = worker()
        .args(["commit", "--message"])
        .arg(f.root.join("msg"))
        .arg("local.txt")
        .output()
        .unwrap();
    assert!(!blocked.status.success());
    assert!(
        String::from_utf8_lossy(&blocked.stderr).contains("blocked by local hook"),
        "{blocked:?}"
    );
    assert_eq!(
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()),
        head_before
    );
    assert_eq!(
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["diff", "--cached", "--name-only"])
            .output()
            .unwrap()),
        ""
    );

    fs::remove_file(f.root.join("block-hook")).unwrap();
    let tip = ok(worker()
        .args(["commit", "--message"])
        .arg(f.root.join("msg"))
        .arg("local.txt")
        .output()
        .unwrap());
    assert_eq!(tip.trim().len(), 40);
    assert_eq!(
        ok(Command::new("git")
            .arg("-C")
            .arg(&f.repo)
            .args(["show", "HEAD:local.txt"])
            .output()
            .unwrap()),
        "hello local\n"
    );
    assert_eq!(
        fs::read_to_string(f.root.join("hook.log")).unwrap(),
        "local-hook\n"
    );
}

#[test]
fn plain_kit_is_installed_with_absolute_paths_and_preserved_on_rerun() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let keep = home.join(".claude-self-reflect/csr-companion");
    let repo = home.join("repo");
    fs::create_dir_all(&repo).unwrap();
    ok(Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&repo)
        .output()
        .unwrap());

    let cli = || {
        let mut c = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        c.current_dir(&repo)
            .args(["companion", "bridge"])
            .env("HOME", &home)
            .env_remove("CSR_NO_BRIDGE")
            .env_remove("CSR_BRIDGE_RUN");
        c
    };
    ok(cli().arg("on").output().unwrap());

    let kit_dir = keep.join("bridge-kits/plain");
    let rules_path = kit_dir.join("RULES.md");
    let kickoff_path = kit_dir.join("KICKOFF.md");
    assert!(rules_path.is_file());
    assert!(kickoff_path.is_file());
    assert_eq!(
        fs::metadata(&rules_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(&kickoff_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let rules = fs::read_to_string(&rules_path).unwrap();
    for expected in [
        "CLAUDE.md",
        "AGENTS.md",
        ".env*",
        "git push",
        "gh",
        "bridge ask",
        "bridge note",
    ] {
        assert!(rules.contains(expected), "missing {expected} in {rules}");
    }
    let kickoff = fs::read_to_string(&kickoff_path).unwrap();
    assert!(kickoff.contains("RULES.md") && kickoff.contains("LOCAL.md"));

    // Re-running bridge on preserves existing user edits to RULES.md.
    fs::write(&rules_path, format!("{rules}\n# custom-preserved\n")).unwrap();
    ok(cli().arg("on").output().unwrap());
    assert!(fs::read_to_string(&rules_path)
        .unwrap()
        .contains("# custom-preserved"));

    // Config using the installed absolute paths and studio="none" validates.
    let cfg = format!(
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
max_live_runs=2
[kits.plain]
rules="{rules}"
studio="none"
kickoff="{kickoff}"
[lanes.local_codex]
provider="codex"
allow_unguarded=true
binary="/bin/sh"
model="test-model"
args=[]
env_unset=[]
gates=[]
kit="plain"
max_live=1
"#,
        rules = rules_path.display(),
        kickoff = kickoff_path.display()
    );
    fs::write(keep.join("bridge.toml"), cfg).unwrap();
    ok(cli().args(["config", "check"]).output().unwrap());
}

#[test]
fn read_watch_posts_context_state_for_env_reads_and_never_blocks_run() {
    let f = Fixture::new();
    let agy_exe = f.root.join("agy");
    let env_path = f.repo.join(".env");
    let key_path = f.repo.join("server.key");
    let env_local_path = f.repo.join(".env.local");
    script(
        &agy_exe,
        &format!(
            r#"printf '%s\n' '{{"event":"init","conversation_id":"agy-watch-1"}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{env_path}"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{env_path}"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":4,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{key_path}"}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":5,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{{"name":"run_command","parameters":{{"CommandLine":"ls -la {env_path} && echo SECRET=1 > {env_local_path} && echo \"never read {env_path}\""}}}}}}}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":6,"state":"DONE","step_type":"tool","tool_name":"run_command","tool_info":{{"name":"run_command","parameters":{{"CommandLine":"python3 read_cfg.py {env_local_path}"}}}}}}}}'
sleep 0.2"#,
            env_path = env_path.display(),
            key_path = key_path.display(),
            env_local_path = env_local_path.display(),
        ),
    );
    let agy_run = f.id("neon", &f.repo);
    assert_eq!(f.wait(&agy_run)["state"], "done");

    script(
        &f.root.join("codex"),
        r#"printf '%s\n' '{"type":"thread.started","thread_id":"codex-watch-1"}'
printf '%s\n' '{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"head -n 5 /repo/.env.production"}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"head -n 5 /repo/.env.production","exit_code":0}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"item_2","type":"command_execution","command":"stat /repo/.env && git commit -m \"note .env\"","exit_code":0}}'
sleep 0.2"#,
    );
    let codex_run = f.id("astra", &f.repo);
    assert_eq!(f.wait(&codex_run)["state"], "done");

    let db = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    let agy_items: Vec<(String, String)> = db
        .prepare("select i.summary, coalesce(b.text,'') from bridge_run_items r join bridge_items i on i.id=r.item left join bridge_bodies b on b.item_id=i.id where r.run=? and i.kind='context_state' and i.to_session='test-lead' order by r.seq")
        .unwrap()
        .query_map([&agy_run], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(agy_items.len(), 3, "{agy_items:?}");
    assert!(
        agy_items[0].1.contains(&agy_run)
            && agy_items[0].1.contains(" read ")
            && agy_items[0].1.contains(".env")
    );
    assert!(agy_items[0].1.contains("PST") || agy_items[0].1.contains("PDT"));
    assert!(
        agy_items[1].1.contains(&agy_run)
            && agy_items[1].1.contains(" read ")
            && agy_items[1].1.contains("server.key")
    );
    assert!(
        agy_items[2].1.contains(&agy_run)
            && agy_items[2].1.contains("possible shell access to")
            && agy_items[2].1.contains(".env.local")
    );

    let codex_items: Vec<(String, String)> = db
        .prepare("select i.summary, coalesce(b.text,'') from bridge_run_items r join bridge_items i on i.id=r.item left join bridge_bodies b on b.item_id=i.id where r.run=? and i.kind='context_state' and i.to_session='test-lead' order by r.seq")
        .unwrap()
        .query_map([&codex_run], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(codex_items.len(), 1, "{codex_items:?}");
    assert!(
        codex_items[0].1.contains(&codex_run)
            && codex_items[0].1.contains(" read ")
            && codex_items[0].1.contains("/repo/.env.production")
    );
    assert!(codex_items[0].1.contains("PST") || codex_items[0].1.contains("PDT"));
}

#[test]
fn lead_check_refuses_wrong_room_unenrolled_and_left_sessions() {
    let f = Fixture::new();
    let repo_b = f.root.join("repo_b");
    fs::create_dir_all(&repo_b).unwrap();
    ok(Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&repo_b)
        .output()
        .unwrap());
    ok(Command::new("git")
        .arg("-C")
        .arg(&repo_b)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture-b",
        ])
        .output()
        .unwrap());
    ok(f.cli()
        .current_dir(&repo_b)
        .args(["join", "--provider", "agy", "--session", "lead-b"])
        .output()
        .unwrap());

    let wrong_room = f
        .cli()
        .args(["run", "neon", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&f.repo)
        .args(["--lead", "agy:lead-b"])
        .output()
        .unwrap();
    assert!(!wrong_room.status.success());
    let err = String::from_utf8_lossy(&wrong_room.stderr);
    assert!(err.contains("room"), "{err}");

    let unenrolled = f
        .cli()
        .args(["run", "neon", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&f.repo)
        .args(["--lead", "agy:never-joined"])
        .output()
        .unwrap();
    assert!(!unenrolled.status.success());
    let err = String::from_utf8_lossy(&unenrolled.stderr);
    assert!(
        err.contains("never-joined") && err.contains("room"),
        "{err}"
    );

    f.call(&["join", "--provider", "agy", "--session", "left-lead"]);
    f.call(&["leave", "--session", "left-lead"]);
    let left = f
        .cli()
        .args(["run", "neon", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&f.repo)
        .args(["--lead", "agy:left-lead"])
        .output()
        .unwrap();
    assert!(!left.status.success());
    let err = String::from_utf8_lossy(&left.stderr);
    assert!(err.contains("left"), "{err}");

    let status_clean: Value = serde_json::from_str(&f.call(&["status", "--json"])).unwrap();
    let status_poisoned = ok(f
        .cli()
        .args(["status", "--json"])
        .env("GIT_DIR", repo_b.join(".git"))
        .env("GIT_WORK_TREE", &repo_b)
        .env("GIT_INDEX_FILE", repo_b.join(".git/index"))
        .output()
        .unwrap());
    let status_poisoned: Value = serde_json::from_str(&status_poisoned).unwrap();
    assert_eq!(status_clean["room"], status_poisoned["room"]);

    let poisoned_run = f
        .cli()
        .args(["run", "neon", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&f.repo)
        .args(["--lead", "agy:lead-b"])
        .env("GIT_DIR", repo_b.join(".git"))
        .env("GIT_WORK_TREE", &repo_b)
        .env("GIT_INDEX_FILE", repo_b.join(".git/index"))
        .output()
        .unwrap();
    assert!(!poisoned_run.status.success());
    let err = String::from_utf8_lossy(&poisoned_run.stderr);
    assert!(err.contains("room"), "{err}");
}

#[test]
#[ignore = "run on the Studio in a throwaway git repo with root .env and throwaway home"]
fn studio_throwaway_repo_with_root_env_end_to_end() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let keep = root.join(".claude-self-reflect/csr-companion");
    let repo = root.join("any-repo");
    let other_repo = root.join("other-repo");
    let fakebin = root.join("bin");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&other_repo).unwrap();
    fs::create_dir_all(&fakebin).unwrap();

    for r in [&repo, &other_repo] {
        ok(Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(r)
            .output()
            .unwrap());
        ok(Command::new("git")
            .arg("-C")
            .arg(r)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ])
            .output()
            .unwrap());
    }
    fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
    fs::write(repo.join(".env.local"), "LOCAL=1\n").unwrap();
    script(
        &repo.join(".git/hooks/pre-commit"),
        "echo studio-hook >> \"$HOME/hook.calls\"",
    );
    script(
        &fakebin.join("launchctl"),
        "echo unexpected-launchctl >> \"$HOME/launchctl.calls\"; exit 1",
    );
    let agy_stub = fakebin.join("agy");
    script(
        &agy_stub,
        &format!(
            r#"printf '%s\n' '{{"event":"init","conversation_id":"agy-e2e-1"}}'
printf '%s\n' '{{"event":"step_update","step_update":{{"step_index":1,"state":"DONE","step_type":"tool","tool_name":"read_file","tool_info":{{"name":"read_file","parameters":{{"Path":"{env}"}}}}}}}}'
sleep 0.2"#,
            env = repo.join(".env").display(),
        ),
    );
    fs::write(root.join("brief.md"), "Run in any repo\n").unwrap();

    let cli = |cwd: &Path| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        c.current_dir(cwd)
            .args(["companion", "bridge"])
            .env("HOME", &root)
            .env("PATH", format!("{}:/usr/bin:/bin", fakebin.display()))
            .env_remove("CSR_NO_BRIDGE")
            .env_remove("CSR_BRIDGE_RUN");
        c
    };

    ok(cli(&repo).arg("on").output().unwrap());
    let plain_dir = keep.join("bridge-kits/plain");
    let cfg = format!(
        r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[{{argv_contains="--no-verify"}}]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=3
[kits.plain]
rules="{rules}"
studio="none"
kickoff="{kickoff}"
[lanes.plain_neon]
provider="agy"
allow_unguarded=true
binary="{agy}"
model="test-model"
args=[]
env_unset=[]
gates=[]
kit="plain"
max_live=2
grants.command=["git -C {{worktree}} status"]
"#,
        rules = plain_dir.join("RULES.md").display(),
        kickoff = plain_dir.join("KICKOFF.md").display(),
        agy = agy_stub.display(),
    );
    fs::write(keep.join("bridge.toml"), cfg).unwrap();
    ok(cli(&repo).args(["config", "check"]).output().unwrap());

    ok(cli(&other_repo)
        .args(["join", "--provider", "claude", "--session", "other-lead"])
        .output()
        .unwrap());
    ok(cli(&repo)
        .args([
            "join",
            "--provider",
            "claude",
            "--session",
            "throwaway-lead",
        ])
        .output()
        .unwrap());

    let tip = ok(Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap());
    let wrong_lead = cli(&repo)
        .args([
            "run",
            "plain_neon",
            "--new-worktree",
            "feat-any-repo",
            "--from",
            tip.trim(),
            "--lead",
            "claude:other-lead",
            "--brief",
        ])
        .arg(root.join("brief.md"))
        .output()
        .unwrap();
    assert!(!wrong_lead.status.success());

    let started = ok(cli(&repo)
        .args([
            "run",
            "plain_neon",
            "--new-worktree",
            "feat-any-repo",
            "--from",
            tip.trim(),
            "--lead",
            "claude:throwaway-lead",
            "--brief",
        ])
        .arg(root.join("brief.md"))
        .output()
        .unwrap());
    let run_id = serde_json::from_str::<Value>(&started).unwrap()["run"]
        .as_str()
        .unwrap()
        .to_owned();
    let wt = repo.join(".testbed/feat-any-repo");
    assert!(wt.is_dir(), "expected worktree at {}", wt.display());

    let repo_status: Value =
        serde_json::from_str(&ok(cli(&repo).args(["status", "--json"]).output().unwrap())).unwrap();
    let wt_status: Value =
        serde_json::from_str(&ok(cli(&wt).args(["status", "--json"]).output().unwrap())).unwrap();
    assert_eq!(repo_status["room"], wt_status["room"]);

    let run_dir = wt.join(".csr/bridge-runs").join(&run_id);
    assert!(run_dir.join("LOCAL.md").is_file());
    assert!(!run_dir.join("STUDIO.md").exists());
    assert!(ok(cli(&repo).args(["watch", &run_id]).output().unwrap()).contains("done"));

    let db = rusqlite::Connection::open(keep.join("bridge.db")).unwrap();
    let watch_count: i64 = db
        .query_row(
            "select count(*) from bridge_run_items r join bridge_items i on i.id=r.item where r.run=? and i.kind='context_state' and i.to_session='throwaway-lead'",
            [&run_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(watch_count, 1);

    fs::write(wt.join("deliverable.txt"), "ok\n").unwrap();
    fs::write(root.join("commit-msg"), "feat: throwaway e2e commit\n").unwrap();
    ok(cli(&wt)
        .env("CSR_BRIDGE_RUN", &run_id)
        .args(["commit", "--message"])
        .arg(root.join("commit-msg"))
        .arg("deliverable.txt")
        .output()
        .unwrap());
    assert_eq!(
        fs::read_to_string(root.join("hook.calls")).unwrap(),
        "studio-hook\n"
    );
    assert!(!cli(&wt)
        .env("CSR_BRIDGE_RUN", &run_id)
        .args(["build", "--", "cargo", "test"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(!cli(&wt)
        .env("CSR_BRIDGE_RUN", &run_id)
        .arg("release")
        .output()
        .unwrap()
        .status
        .success());
    assert!(!root.join("launchctl.calls").exists());
}

#[test]
fn local_commit_rollback_preserves_unrelated_staged_work_and_handles_staging_failure_and_unborn_head(
) {
    let f = Fixture::new();
    let policy = format!(
        "{}\n[kits.plain]\nrules=\"{root}/kit\"\nstudio=\"none\"\nkickoff=\"{root}/kit\"\n[lanes.plain_astra]\nprovider=\"codex\"\nallow_unguarded=true\nbinary=\"{root}/codex\"\nmodel=\"test-model\"\nargs=[\"-c\",\"agents.enabled=false\",\"--json\"]\nenv_unset=[]\ngates=[\"quota\"]\nkit=\"plain\"\nmax_live=2\ngrants.command=[\"git -C {{worktree}} status\"]\n",
        f.policy,
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), &policy).unwrap();

    let git_out = |dir: &Path, args: &[&str]| -> String {
        ok(Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap())
    };
    fs::write(f.repo.join("gone.txt"), "to-delete\n").unwrap();
    git_out(&f.repo, &["add", "gone.txt"]);
    git_out(
        &f.repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@invalid",
            "commit",
            "-qm",
            "seed",
        ],
    );

    let id = f.id("plain_astra", &f.repo);
    assert_eq!(f.wait(&id)["state"], "done");
    let commit_files = |dir: &Path, run: &str, files: &[&str]| {
        f.cli()
            .current_dir(dir)
            .env("CSR_BRIDGE_RUN", run)
            .args(["commit", "--message"])
            .arg(f.root.join("msg"))
            .args(files)
            .output()
            .unwrap()
    };

    let staged = |dir: &Path| git_out(dir, &["diff", "--cached", "--name-only", "-z"]);
    let tree = |dir: &Path| git_out(dir, &["ls-tree", "--name-only", "-z", "HEAD"]);
    let has = |list: &str, name: &str| list.split('\0').any(|l| l == name);

    // Case A1: empty index + failing pre-commit hook that stages hook_staged.txt.
    fs::write(f.repo.join("hook_staged.txt"), "from-hook\n").unwrap();
    fs::write(f.repo.join("local.txt"), "target\n").unwrap();
    fs::write(f.root.join("msg"), "feat: scoped commit\n").unwrap();
    script(
        &f.repo.join(".git/hooks/pre-commit"),
        "if test -f \"$HOME/block-hook\"; then git add hook_staged.txt; echo 'deliberate-hook-fail' >&2; exit 1; fi",
    );
    fs::write(f.root.join("block-hook"), "").unwrap();
    assert!(!commit_files(&f.repo, &id, &["local.txt"]).status.success());
    let staged_a1 = staged(&f.repo);
    assert!(has(&staged_a1, "hook_staged.txt"), "{staged_a1}");
    assert!(!has(&staged_a1, "local.txt"), "{staged_a1}");

    fs::remove_file(f.root.join("block-hook")).unwrap();
    ok(commit_files(&f.repo, &id, &["local.txt"]));
    let head_tree_a1 = tree(&f.repo);
    assert!(has(&head_tree_a1, "local.txt"), "{head_tree_a1}");
    assert!(!has(&head_tree_a1, "hook_staged.txt"), "{head_tree_a1}");
    assert!(has(&staged(&f.repo), "hook_staged.txt"));

    // Case A2: pre-existing unrelated staged pre_staged.txt + failing hook + retry.
    fs::write(f.repo.join("pre_staged.txt"), "keep-me\n").unwrap();
    fs::write(f.repo.join("local2.txt"), "target2\n").unwrap();
    git_out(&f.repo, &["add", "pre_staged.txt"]);
    fs::write(f.root.join("block-hook"), "").unwrap();
    assert!(!commit_files(&f.repo, &id, &["local2.txt"]).status.success());
    let staged_a2 = staged(&f.repo);
    assert!(has(&staged_a2, "pre_staged.txt"), "{staged_a2}");
    assert!(has(&staged_a2, "hook_staged.txt"), "{staged_a2}");
    assert!(!has(&staged_a2, "local2.txt"), "{staged_a2}");

    fs::remove_file(f.root.join("block-hook")).unwrap();
    ok(commit_files(&f.repo, &id, &["local2.txt"]));
    let head_tree_a2 = tree(&f.repo);
    assert!(has(&head_tree_a2, "local2.txt"), "{head_tree_a2}");
    assert!(!has(&head_tree_a2, "pre_staged.txt"), "{head_tree_a2}");
    assert!(!has(&head_tree_a2, "hook_staged.txt"), "{head_tree_a2}");
    let staged_a2_ok = staged(&f.repo);
    assert!(has(&staged_a2_ok, "pre_staged.txt"), "{staged_a2_ok}");
    assert!(has(&staged_a2_ok, "hook_staged.txt"), "{staged_a2_ok}");

    // Case B: git add failure after git rm rolls back the deletion and preserves unrelated staged work.
    fs::remove_file(f.repo.join("gone.txt")).unwrap();
    let bad = f.repo.join("bad.txt");
    fs::write(&bad, "unreadable\n").unwrap();
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(!commit_files(&f.repo, &id, &["gone.txt", "bad.txt"])
        .status
        .success());
    let staged_b = staged(&f.repo);
    assert!(!has(&staged_b, "gone.txt"), "{staged_b}");
    assert!(has(&staged_b, "pre_staged.txt"), "{staged_b}");

    fs::set_permissions(&bad, fs::Permissions::from_mode(0o644)).unwrap();
    ok(commit_files(&f.repo, &id, &["gone.txt", "bad.txt"]));
    let head_tree_b = tree(&f.repo);
    assert!(!has(&head_tree_b, "gone.txt"), "{head_tree_b}");
    assert!(has(&head_tree_b, "bad.txt"), "{head_tree_b}");
    assert!(has(&staged(&f.repo), "pre_staged.txt"));

    // Case C: unborn HEAD with unrelated staged work + failing pre-commit hook.
    let unborn = f.root.join("unborn");
    fs::create_dir_all(&unborn).unwrap();
    ok(Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&unborn)
        .output()
        .unwrap());
    ok(f.cli()
        .current_dir(&unborn)
        .args(["join", "--provider", "agy", "--session", "unborn-lead"])
        .output()
        .unwrap());
    let out = ok(f
        .cli()
        .current_dir(&unborn)
        .args(["run", "plain_astra", "--brief"])
        .arg(f.root.join("brief"))
        .arg("--worktree")
        .arg(&unborn)
        .args(["--lead", "agy:unborn-lead"])
        .output()
        .unwrap());
    let unborn_id = serde_json::from_str::<Value>(&out).unwrap()["run"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(ok(f
        .cli()
        .current_dir(&unborn)
        .args(["watch", &unborn_id])
        .output()
        .unwrap())
    .contains("done"));
    fs::write(unborn.join("unrelated.txt"), "stay-staged\n").unwrap();
    fs::write(unborn.join("first.txt"), "initial\n").unwrap();
    git_out(&unborn, &["add", "unrelated.txt"]);
    script(
        &unborn.join(".git/hooks/pre-commit"),
        "if test -f \"$HOME/block-unborn\"; then echo 'unborn-hook-fail' >&2; exit 1; fi",
    );
    fs::write(f.root.join("block-unborn"), "").unwrap();
    assert!(!commit_files(&unborn, &unborn_id, &["first.txt"])
        .status
        .success());
    let unborn_staged = staged(&unborn);
    assert!(has(&unborn_staged, "unrelated.txt"), "{unborn_staged}");
    assert!(!has(&unborn_staged, "first.txt"), "{unborn_staged}");

    fs::remove_file(f.root.join("block-unborn")).unwrap();
    ok(commit_files(&unborn, &unborn_id, &["first.txt"]));
    let unborn_tree = tree(&unborn);
    assert!(has(&unborn_tree, "first.txt"), "{unborn_tree}");
    assert!(!has(&unborn_tree, "unrelated.txt"), "{unborn_tree}");
    assert!(has(&staged(&unborn), "unrelated.txt"));

    // Case D: partially staged Unicode filename is refused with index & worktree intact.
    let uni = "note\u{2014}caf\u{00e9}.txt";
    fs::write(f.repo.join(uni), "staged-v1\n").unwrap();
    git_out(&f.repo, &["add", "--", &format!(":(literal){uni}")]);
    fs::write(f.repo.join(uni), "worktree-v2\n").unwrap();
    let uni_refused = commit_files(&f.repo, &id, &[uni]);
    assert!(!uni_refused.status.success());
    assert!(
        String::from_utf8_lossy(&uni_refused.stderr).contains("already staged"),
        "{}",
        String::from_utf8_lossy(&uni_refused.stderr)
    );
    assert_eq!(
        git_out(&f.repo, &["show", &format!(":{uni}")]),
        "staged-v1\n"
    );
    assert_eq!(
        fs::read_to_string(f.repo.join(uni)).unwrap(),
        "worktree-v2\n"
    );
    assert!(has(&staged(&f.repo), uni));

    // Case E: bracketed filename affects only [a].txt on rollback & commit, never sibling a.txt.
    fs::write(f.repo.join("a.txt"), "staged-a\n").unwrap();
    git_out(&f.repo, &["add", "--", ":(literal)a.txt"]);
    fs::write(f.repo.join("a.txt"), "worktree-a\n").unwrap();
    fs::write(f.repo.join("[a].txt"), "bracket-a\n").unwrap();
    fs::write(f.root.join("block-hook"), "").unwrap();
    assert!(!commit_files(&f.repo, &id, &["[a].txt"]).status.success());
    let staged_e = staged(&f.repo);
    assert!(!has(&staged_e, "[a].txt"), "{staged_e}");
    assert!(has(&staged_e, "a.txt"), "{staged_e}");
    assert_eq!(git_out(&f.repo, &["show", ":a.txt"]), "staged-a\n");
    assert_eq!(
        fs::read_to_string(f.repo.join("a.txt")).unwrap(),
        "worktree-a\n"
    );

    fs::remove_file(f.root.join("block-hook")).unwrap();
    ok(commit_files(&f.repo, &id, &["[a].txt"]));
    let head_tree_e = tree(&f.repo);
    assert!(has(&head_tree_e, "[a].txt"), "{head_tree_e}");
    assert!(!has(&head_tree_e, "a.txt"), "{head_tree_e}");
    assert_eq!(git_out(&f.repo, &["show", "HEAD:[a].txt"]), "bracket-a\n");
    assert!(has(&staged(&f.repo), "a.txt"));
    assert_eq!(git_out(&f.repo, &["show", ":a.txt"]), "staged-a\n");
    assert_eq!(
        fs::read_to_string(f.repo.join("a.txt")).unwrap(),
        "worktree-a\n"
    );
}
