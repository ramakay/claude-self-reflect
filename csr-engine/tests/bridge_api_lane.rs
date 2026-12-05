//! `bridge run` on a `billing = "api"` lane with a stub `claude`: the worker gets the key in its
//! environment only, its cost lands in the api-lanes ledger, and the room names it as an API
//! worker.
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

#[path = "support/exec_script.rs"]
mod exec_script;

const KEY: &str = "sk-ant-test-fixture-0123456789";

fn script(path: &Path, body: &str) {
    exec_script::write_executable(path, format!("#!/bin/sh\nset -eu\n{body}\n"));
}

fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", o.status);
    String::from_utf8(o.stdout).unwrap()
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    lanes: PathBuf,
}

impl Fixture {
    fn new(credit: f64) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (repo, lanes) = (root.join("repo"), root.join("lanes"));
        let keep = root.join(".claude-self-reflect/csr-companion");
        for dir in [&keep, &repo, &lanes] {
            fs::create_dir_all(dir).unwrap();
        }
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
            ])
            .args(["commit", "--allow-empty", "-qm", "fixture"])
            .output()
            .unwrap());
        fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
        fs::write(root.join("brief"), "Test the API lane").unwrap();
        fs::write(root.join("kit"), "Read {run_dir}/brief.md").unwrap();
        fs::write(root.join("keys.env"), format!("FIXTURE_KEY={KEY}\n")).unwrap();
        fs::write(
            lanes.join("credit.json"),
            format!(r#"{{"amount": {credit}, "since": "2000-01-01"}}"#),
        )
        .unwrap();
        script(&root.join("security"), "exit 44");
        script(
            &root.join("claude"),
            concat!(
                "printf '%s\\n' \"$@\" > \"$HOME/claude.argv\"\n",
                "if [ -n \"${ANTHROPIC_API_KEY:-}\" ]; then echo yes; else echo no; fi > \"$HOME/claude.key\"\n",
                "printf '%s\\n' '{\"type\":\"system\",\"session_id\":\"claude-worker\"}'\n",
                "printf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"total_cost_usd\":0.4321,",
                "\"duration_api_ms\":1200,\"num_turns\":3,",
                "\"modelUsage\":{\"claude-sonnet-5-5\":{\"costUSD\":0.4321}}}'"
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
max_live_runs=5
[gates.api-credit]
kind="credit"
min_left_usd=5
[kits.test]
rules="{root}/kit"
studio="none"
kickoff="{root}/kit"
[lanes.api-sonnet]
provider="claude"
billing="api"
cap_usd=3
binary="{root}/claude"
gates=["api-credit"]
kit="test"
max_live=2
grants.command=["git -C {{worktree}} status"]
[api]
api_key_env_file="{root}/keys.env"
api_key_var="FIXTURE_KEY"
"#,
            root = root.display()
        );
        fs::write(keep.join("bridge.toml"), policy).unwrap();
        let f = Self {
            _tmp: tmp,
            root,
            repo,
            keep,
            lanes,
        };
        ok(f.cli()
            .args(["join", "--provider", "agy", "--session", "test-lead"])
            .output()
            .unwrap());
        let conn = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO bridge_session_models (session, model) VALUES ('test-lead', 'gemini-4-neon-high')",
            [],
        )
        .unwrap();
        f
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        cmd.current_dir(&self.repo)
            .args(["companion", "bridge"])
            .env("HOME", &self.root)
            .env("PATH", format!("{}:/usr/bin:/bin", self.root.display()))
            .env("API_LANES_HOME", &self.lanes)
            .env("CSR_SECURITY_BIN", self.root.join("security"))
            .env("CSR_NO_PANE", "1")
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CSR_NO_BRIDGE")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("ANTHROPIC_API_KEY")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@invalid");
        cmd
    }

    fn start(&self) -> String {
        let out = ok(self
            .cli()
            .args(["run", "api-sonnet", "--brief"])
            .arg(self.root.join("brief"))
            .arg("--worktree")
            .arg(&self.repo)
            .args(["--lead", "agy:test-lead"])
            .output()
            .unwrap());
        let v: Value = serde_json::from_str(&out).unwrap();
        v["run"].as_str().unwrap().to_owned()
    }

    fn state(&self, id: &str) -> Value {
        let path = self
            .repo
            .join(".csr/bridge-runs")
            .join(id)
            .join("state.json");
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn ledger(&self) -> Vec<Value> {
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let text = fs::read_to_string(self.lanes.join("ledger.jsonl")).unwrap_or_default();
            let rows: Vec<Value> = text
                .lines()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            if !rows.is_empty() {
                return rows;
            }
            assert!(Instant::now() < deadline, "no ledger row");
            std::thread::sleep(Duration::from_millis(40));
        }
    }
}

#[test]
fn an_api_worker_gets_the_key_in_its_environment_and_leaves_one_ledger_row() {
    let f = Fixture::new(50.);
    let id = f.start();
    let rows = f.ledger();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["run"], "csr-bridge");
    assert_eq!(row["id"], id.as_str());
    assert_eq!(row["lane"], "api-sonnet");
    assert_eq!(row["cost"], 0.4321);
    assert_eq!(row["subtype"], "success");
    assert_eq!(row["exit"], 0);
    assert_eq!(row["turns"], 3);
    assert_eq!(row["cap"], 3.0);
    assert_eq!(row["model"], "claude-sonnet-5-5");
    assert_eq!(row["advisor"], "claude-opus-5-5");
    assert_eq!(row["runner"], "claude");
    assert_eq!(row["models"]["claude-sonnet-5-5"], 0.4321);

    // The key reached the child's environment and nothing else.
    assert_eq!(
        fs::read_to_string(f.root.join("claude.key"))
            .unwrap()
            .trim(),
        "yes"
    );
    let argv = fs::read_to_string(f.root.join("claude.argv")).unwrap();
    for part in [
        "--bare",
        "--max-budget-usd",
        "3",
        "--advisor",
        "claude-opus-5-5",
    ] {
        assert!(argv.lines().any(|l| l == part), "argv lacks {part}");
    }
    assert!(!argv.contains(KEY));
    let leaked = Command::new("grep")
        .args(["-rl", KEY])
        .arg(&f.repo)
        .arg(&f.keep)
        .arg(&f.lanes)
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&leaked.stdout).trim().is_empty());

    // The room: the worker is named with its lane and API, and its task item went out.
    let state = f.state(&id);
    assert_eq!(state["label"], "api-sonnet (API)");
    assert!(!state["last_item"].as_str().unwrap().is_empty());
    assert!(!f.lanes.join("live").join(format!("csr-{id}.json")).exists());
}
