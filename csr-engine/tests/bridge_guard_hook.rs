use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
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

fn write_script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct HookFixture {
    _tmp: TempDir,
    root: PathBuf,
    repo: PathBuf,
    run_id: String,
}

impl HookFixture {
    fn new() -> Self {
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
                "init",
            ])
            .output()
            .unwrap());

        fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
        fs::write(root.join("brief"), "Run git rev-parse HEAD").unwrap();
        fs::write(root.join("kit"), "Read {run_dir}/brief.md").unwrap();
        write_script(
            &root.join("claude"),
            "printf '%s\\n' '{\"type\":\"system\",\"session_id\":\"claude-worker\"}'\nsleep 0.25\n",
        );

        let policy = format!(
            r#"schema=1
[defaults]
timezone="America/Los_Angeles"
watch_poll_secs=1
[safety]
forbid_args=[]
forbid_grants=[]
deny=[{{argv_contains="--no-verify"}},{{argv_prefix=["git","push"],unless_arg_prefix="studio:"}},{{argv_prefix=["gh"]}},{{env_assign="CSR_PRECOMMIT_PLAN"}}]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.claude]
provider="claude"
binary="{root}/claude"
model="sonnet"
args=[]
env_unset=["CLAUDE_CODE_SESSION_ID"]
gates=[]
kit="test"
max_live=1
grants.command=["git rev-parse","csr-engine companion bridge note"]
"#,
            root = root.display()
        );
        fs::write(keep.join("bridge.toml"), policy).unwrap();

        let fx = Self {
            _tmp: tmp,
            root,
            repo,
            run_id: String::new(),
        };
        ok(fx
            .cli()
            .args(["join", "--provider", "agy", "--session", "test-lead"])
            .output()
            .unwrap());
        let db = rusqlite::Connection::open(keep.join("bridge.db")).unwrap();
        db.execute(
            "INSERT OR REPLACE INTO bridge_session_models (session, model) VALUES ('test-lead', 'gemini-4-neon-high')",
            [],
        )
        .unwrap();

        let started = ok(fx
            .cli()
            .args(["run", "claude", "--brief"])
            .arg(fx.root.join("brief"))
            .arg("--worktree")
            .arg(&fx.repo)
            .args(["--lead", "agy:test-lead"])
            .output()
            .unwrap());
        let run_id = serde_json::from_str::<Value>(&started).unwrap()["run"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(ok(fx.cli().args(["watch", &run_id]).output().unwrap()).contains("done"));
        Self { run_id, ..fx }
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&self.repo)
            .args(["companion", "bridge"])
            .env("HOME", &self.root)
            .env("PATH", format!("{}:/usr/bin:/bin", self.root.display()))
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CSR_BRIDGE_SEAT")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("CODEX_HOME", self.root.join(".codex"))
            .env_remove("CSR_NO_BRIDGE");
        cmd
    }

    fn hook(&self, provider: &str, inside: bool, payload: &str) -> String {
        let mut cmd = self.cli();
        if inside {
            cmd.env("CSR_BRIDGE_RUN", &self.run_id);
        }
        let mut child = cmd
            .args(["hook", provider, "pre-tool-use"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let write = child.stdin.take().unwrap().write_all(payload.as_bytes());
        if inside || provider != "codex" {
            write.unwrap();
        }
        ok(child.wait_with_output().unwrap())
    }
}

#[test]
fn claude_hook_passes_silently_while_preserving_denials_and_other_providers() {
    let fx = HookFixture::new();

    let settings: Value = serde_json::from_slice(
        &fs::read(
            fx.repo
                .join(".csr/bridge-runs")
                .join(&fx.run_id)
                .join("claude-settings.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(settings["permissions"]["allow"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "Bash(git rev-parse:*)"));
    let hook_cmd = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(hook_cmd.contains("companion bridge hook claude pre-tool-use"));

    for cmd in [
        "git rev-parse HEAD",
        "csr-engine companion bridge note ready-for-review /tmp/n.md",
    ] {
        let event = json!({
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": cmd }
        })
        .to_string();
        let out = fx.hook("claude", true, &event);
        assert!(out.is_empty(), "expected no output for {cmd}, got {out}");
    }

    for (inside, payload) in [
        (
            true,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git push origin main"}}"#,
        ),
        (
            true,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git commit --no-verify -m x"}}"#,
        ),
        (
            true,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"gh pr create"}}"#,
        ),
        (true, "{malformed"),
        (true, "{}"),
        (
            false,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git rev-parse HEAD"}}"#,
        ),
    ] {
        let out = fx.hook("claude", inside, payload);
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(v["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("bridge guard"));
    }

    // Codex stays silent on pass and outside runs, and denies inside runs.
    assert!(fx
        .hook(
            "codex",
            true,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"git rev-parse HEAD"}}"#,
        )
        .is_empty());
    assert!(fx
        .hook(
            "codex",
            false,
            r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"gh pr create"}}"#,
        )
        .is_empty());
    let codex_deny: Value = serde_json::from_str(&fx.hook(
        "codex",
        true,
        r#"{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"gh pr create"}}"#,
    ))
    .unwrap();
    assert_eq!(
        codex_deny["hookSpecificOutput"]["permissionDecision"],
        "deny"
    );

    // Agy keeps {"decision":"ask"} on pass and {"decision":"deny",...} on policy failure or missing run.
    let agy_pass: Value = serde_json::from_str(&fx.hook(
        "agy",
        true,
        r#"{"toolCall":{"args":{"CommandLine":"git rev-parse HEAD"}}}"#,
    ))
    .unwrap();
    assert_eq!(agy_pass, json!({"decision": "ask"}));
    for (inside, payload) in [
        (
            true,
            r#"{"toolCall":{"args":{"CommandLine":"gh pr create"}}}"#,
        ),
        (
            false,
            r#"{"toolCall":{"args":{"CommandLine":"git rev-parse HEAD"}}}"#,
        ),
    ] {
        let v: Value = serde_json::from_str(&fx.hook("agy", inside, payload)).unwrap();
        assert_eq!(v["decision"], "deny");
    }
}
