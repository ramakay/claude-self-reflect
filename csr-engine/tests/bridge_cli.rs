use serde_json::Value;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};
use tempfile::TempDir;

#[path = "support/exec_script.rs"]
mod exec_script;
#[path = "support/bridge_cli_handles.rs"]
mod handles;
#[path = "support/bridge_cli_worker_routing.rs"]
mod worker_routing;
#[path = "support/bridge_cli_worker_stream.rs"]
mod worker_stream;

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
/// A stand-in program; as agy it answers `login --status` with "signed in".
fn script(path: &Path, body: &str) {
    let signed_in = r#"[ "${1-}" != login ] || exit 0"#;
    exec_script::write_executable(path, format!("#!/bin/sh\nset -eu\n{signed_in}\n{body}\n"));
}
struct Fixture {
    _tmp: TempDir,
    root: PathBuf,
    repo: PathBuf,
    keep: PathBuf,
    policy: String,
}

#[path = "support/bridge_cli_messages.rs"]
mod messages;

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
            let body=format!("printf '%s\\n' \"$@\" > \"$HOME/{provider}.argv\"\nenv | grep -E '^((CLAUDE_CODE|CODEX_COMPANION)_SESSION_ID)=' > \"$HOME/{provider}.env\" || true\nprintf '%s\\n' '{event}'\nsleep 0.25\nif test -f \"$HOME/deny\"; then printf '%s\\n' '{{\"event\":\"step_update\",\"step_update\":{{\"tool_info\":{{\"error\":{{\"message\":\"permission check failed for mcp(test/tool)\"}}}}}}}}' '{{\"result\":{{\"status\":\"SUCCESS\",\"denied_actions\":[{{\"action\":\"mcp\"}}]}}}}'; fi\nwhile test -f \"$HOME/hold\"; do sleep 0.1; done");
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
        for (name, provider) in [("neon", "agy"), ("sol", "codex"), ("writer", "claude")] {
            policy.push_str(&format!(
                r#"[lanes.{name}]
provider="{provider}"
allow_unguarded={unguarded}
binary="{root}/{provider}"
model="{model}"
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
                model = if provider == "codex" {
                    "gpt-6.2-sol"
                } else {
                    "test-model"
                },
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
            .env_remove("CSR_BRIDGE_RUN")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("CODEX_HOME", self.root.join(".codex"))
            .env_remove("CSR_NO_BRIDGE")
            .env("HERDR_PANE_ID", "inherited-pane")
            .env("HERDR_TAB_ID", "inherited-tab")
            .env("HERDR_WORKSPACE_ID", "inherited-workspace")
            .env("CSR_NO_PANE", "0")
            // A CI runner has no git identity, and HOME here is the fixture root.
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@invalid")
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
    let id = f.id("sol", &f.repo);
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
fn no_builder_run_writes_local_md_commits_locally_through_hooks_and_refuses_build_release() {
    let f = Fixture::new();
    let policy = format!(
        "{}\n[kits.plain]\nrules=\"{root}/kit\"\nstudio=\"none\"\nkickoff=\"{root}/kit\"\n[lanes.plain_sol]\nprovider=\"codex\"\nallow_unguarded=true\nbinary=\"{root}/codex\"\nmodel=\"test-model\"\nargs=[\"-c\",\"agents.enabled=false\",\"--json\"]\nenv_unset=[]\ngates=[\"quota\"]\nkit=\"plain\"\nmax_live=2\ngrants.command=[\"git -C {{worktree}} status\"]\n",
        f.policy.replace("gates=[\"quota\"]\nbuilder=\"test\"", "gates=[\"quota\",\"disk\"]\nbuilder=\"test\""),
        root = f.root.display()
    );
    fs::write(f.keep.join("bridge.toml"), &policy).unwrap();

    let id = f.id("plain_sol", &f.repo);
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
fn local_commit_rollback_preserves_unrelated_staged_work_and_handles_staging_failure_and_unborn_head(
) {
    let f = Fixture::new();
    let policy = format!(
        "{}\n[kits.plain]\nrules=\"{root}/kit\"\nstudio=\"none\"\nkickoff=\"{root}/kit\"\n[lanes.plain_sol]\nprovider=\"codex\"\nallow_unguarded=true\nbinary=\"{root}/codex\"\nmodel=\"test-model\"\nargs=[\"-c\",\"agents.enabled=false\",\"--json\"]\nenv_unset=[]\ngates=[\"quota\"]\nkit=\"plain\"\nmax_live=2\ngrants.command=[\"git -C {{worktree}} status\"]\n",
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

    let id = f.id("plain_sol", &f.repo);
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
    let conn = rusqlite::Connection::open(f.keep.join("bridge.db")).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO bridge_session_models (session, model) VALUES ('unborn-lead', 'gemini-4-neon-high')",
        [],
    )
    .unwrap();
    let out = ok(f
        .cli()
        .current_dir(&unborn)
        .args(["run", "plain_sol", "--brief"])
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
