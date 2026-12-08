//! T9: `bridge ps` tests. Included by `tests/bridge_subagents_pane.rs`; uses its `Fx` rig.

use super::*;

// T9: `bridge ps`.

fn cli_command(fx: &Fx, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
    command
        .env("HOME", fx.home.path())
        .env("CODEX_HOME", fx.home.path().join(".codex"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CSR_BRIDGE_RUN")
        .env_remove("CSR_NO_BRIDGE")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .current_dir(&fx.repo)
        .args(["companion", "bridge"])
        .args(args);
    command
}

fn cli(fx: &Fx, args: &[&str]) -> std::process::Output {
    cli_command(fx, args).output().unwrap()
}

fn ps_json(fx: &Fx) -> Vec<Value> {
    let out = cli(fx, &["ps", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// One Codex run launched by the viewer.
fn write_run(fx: &Fx, state: &str) {
    let proc = scope::proc_info(std::process::id()).unwrap();
    let dir = fx.home.path().join("run");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("brief.md"), "## Build\n1. Build the pane\n").unwrap();
    let run = json!({
        "id": RUN, "lane": "sol", "worktree": fx.repo, "directory": dir, "label": "BRX2",
        "room": fx.room, "lead": fx.origin(VIEWER), "task_key": "fixture",
        "conversation": "peer-codex", "provider": "codex", "model": "", "created": fx.now - 2400.,
        "pid": if state == "running" { proc.pid } else { 0 }, "start": proc.started_at_us,
        "argv": "", "state": state,
        "detail": "", "last_item": "", "grants": [], "before": [], "after": [], "attempt": 1
    });
    for path in [
        dir.join("state.json"),
        fx.keep()
            .join("bridge-control")
            .join(RUN)
            .join("state.json"),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, run.to_string()).unwrap();
    }
}

#[test]
fn ps_names_the_launcher_of_a_run_finished_before_the_room_transfer() {
    let fx = Fx::new(&[("next-lead", Provider::Claude)]);
    fx.viewer_leads();
    write_run(&fx, "done");
    fx.set_lead("next-lead");

    let out = cli(&fx, &["ps"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let row = text.lines().find(|line| line.contains(RUN)).unwrap();
    let (_, lead) = row.split_once(" lead=").unwrap_or_else(|| panic!("{row}"));
    let session = lead
        .split_whitespace()
        .take_while(|word| !word.contains('='))
        .last();
    assert_eq!(session, Some(VIEWER), "{row}");
    assert!(!row.contains(" room_lead="), "{row}");
}

#[test]
fn t9_ps_lists_children_after_the_runs_and_leaves_run_rows_alone() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    write_run(&fx, "running");
    let before = ps_json(&fx);
    assert_eq!(before.len(), 1, "{before:?}");
    assert!(
        before[0].get("kind").is_none(),
        "run rows stay as they were"
    );
    let text_before = String::from_utf8(cli(&fx, &["ps"]).stdout).unwrap();
    assert!(!text_before.lines().any(|l| l.starts_with("sub ")));

    for (i, state) in [WORKING, WORKING, QUIET, DONE, DONE]
        .into_iter()
        .enumerate()
    {
        fx.child(&format!("agent-{i}"), &format!("Worker {i}"), state);
    }
    let rows = ps_json(&fx);
    let (subs, runs): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r["kind"] == "subagent");
    assert_eq!(subs.len(), 5, "{rows:?}");
    let [run] = runs.as_slice() else {
        panic!("expected one run row, got {runs:?}");
    };
    let mut before_fields = before[0].as_object().unwrap().clone();
    let mut after_fields = run.as_object().unwrap().clone();
    // The two ps calls sample the clock independently.
    for fields in [&mut before_fields, &mut after_fields] {
        let age = fields.remove("age_secs").expect("missing age_secs");
        assert!(age.is_u64(), "invalid age_secs: {age}");
    }
    assert_eq!(after_fields, before_fields, "run rows changed");
    // Children come after the runs.
    assert!(rows[..1].iter().all(|r| r["kind"] != "subagent"));
    // Every key a run row has is on every child, so an old reader of the array does not fail.
    let keys: BTreeSet<_> = before[0].as_object().unwrap().keys().cloned().collect();
    for sub in &subs {
        let have: BTreeSet<_> = sub.as_object().unwrap().keys().cloned().collect();
        assert!(
            keys.is_subset(&have),
            "missing {:?}",
            keys.difference(&have)
        );
        assert_eq!(sub["lead"]["session"], VIEWER);
        assert_eq!(sub["worker"], "claude");
        assert!(sub["worker_label"].as_str().unwrap().starts_with(SUB));
    }
    let live: Vec<_> = subs.iter().filter(|s| s["live"] == true).collect();
    assert_eq!(live.len(), 3, "done children are not live");
    assert!(subs.iter().any(|s| s["state"] == "done"));
    assert!(runs.iter().all(|r| r["live"] == true));

    let text = String::from_utf8(cli(&fx, &["ps"]).stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    let first_sub = lines.iter().position(|l| l.starts_with("sub ")).unwrap();
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("sub ")).count(),
        5,
        "{text}"
    );
    assert!(
        lines[..first_sub].iter().all(|l| l.starts_with("sol ")),
        "{text}"
    );
    assert!(lines[first_sub].contains("agent-"), "{text}");
    assert!(
        lines[first_sub].contains(SUB.trim_end_matches(" · ")),
        "{text}"
    );
}

#[test]
fn t9_ps_with_no_database_prints_the_runs_and_creates_nothing() {
    let fx = Fx::new(&[]);
    write_run(&fx, "running");
    let db = store::default_path(fx.keep());
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.clone().into_os_string();
        name.push(suffix);
        let _ = fs::remove_file(name);
    }
    let rows = ps_json(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(!db.exists(), "ps must not create bridge.db");
}

#[test]
fn t9_ps_keeps_run_output_when_the_child_database_is_locked() {
    let fx = Fx::new(&[]);
    write_run(&fx, "running");
    fx.child("locked-child", "Child behind the lock", WORKING);
    let mut text_cmd = cli_command(&fx, &["ps"]);
    let mut json_cmd = cli_command(&fx, &["ps", "--json"]);
    let db = store::default_path(fx.keep());
    drop(fx.db);
    let locker = rusqlite::Connection::open(db).unwrap();
    locker
        .execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             BEGIN EXCLUSIVE;
             INSERT INTO bridge_maintenance(name) VALUES ('held-lock');",
        )
        .unwrap();

    // Hold the lock until both subprocesses exit, beyond their SQLite busy timeout.
    for (command, as_json) in [(&mut text_cmd, false), (&mut json_cmd, true)] {
        let out = command.output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.starts_with("bridge ps: could not read child agents"),
            "{stderr}"
        );
        assert!(stderr.contains("database is locked"), "{stderr}");
        if as_json {
            let rows: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0]["run"], RUN);
        } else {
            let stdout = String::from_utf8(out.stdout).unwrap();
            assert!(
                stdout.starts_with("sol ") && stdout.contains(RUN),
                "{stdout}"
            );
            assert!(!stdout.lines().any(|line| line.starts_with("sub ")));
        }
    }
}

fn scan_metadata(fx: &Fx, id: &str) -> PathBuf {
    let project = fx.home.path().join(".claude/projects/proj");
    let subagents = project.join(VIEWER).join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(project.join(format!("{VIEWER}.jsonl")), "{}\n").unwrap();
    let path = subagents.join(format!("agent-{id}.meta.json"));
    fs::write(
        &path,
        r#"{"agentType":"Explore","description":"Scanned child"}"#,
    )
    .unwrap();
    path
}

#[test]
fn t9_ps_writable_persists_scanned_children() {
    let fx = Fx::new(&[]);
    let metadata = scan_metadata(&fx, "scanned-child");
    let child_present = || {
        ps_json(&fx)
            .iter()
            .any(|row| row["agent_id"] == "scanned-child")
    };
    assert!(child_present(), "first ps should discover the child");
    fs::remove_file(metadata).unwrap();
    assert!(child_present(), "second ps should read the persisted child");
}

#[cfg(unix)]
struct RestorePerms(Vec<(PathBuf, u32)>);

#[cfg(unix)]
impl Drop for RestorePerms {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in &self.0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(*mode));
        }
    }
}

#[cfg(unix)]
fn chmod_keep_readonly(keep: &Path, db_path: &Path) -> RestorePerms {
    use std::os::unix::fs::PermissionsExt;
    let mut restore = vec![(keep.to_path_buf(), 0o700)];
    let mut targets = vec![db_path.to_path_buf()];
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = db_path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        if sidecar_path.exists() {
            targets.push(sidecar_path);
        }
    }
    for file in &targets {
        fs::set_permissions(file, fs::Permissions::from_mode(0o400)).unwrap();
        restore.push((file.clone(), 0o600));
    }
    fs::set_permissions(keep, fs::Permissions::from_mode(0o500)).unwrap();
    RestorePerms(restore)
}

#[cfg(unix)]
#[test]
fn t9_ps_readonly_sandbox_shows_recorded_and_scanned_children_without_persisting() {
    if unsafe { libc::geteuid() == 0 } {
        return;
    }
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    fx.child("recorded-1", "Recorded one", WORKING);
    fx.child("recorded-2", "Recorded two", Age(2400., 31. * 60., None));
    let refreshed = scan_metadata(&fx, "recorded-2");
    let modified = std::time::UNIX_EPOCH + Duration::from_secs_f64(fx.now - 3. * 60.);
    fs::File::open(refreshed)
        .unwrap()
        .set_modified(modified)
        .unwrap();

    // Also stage a third scan-discovered Claude subagent on disk without calling scan_claude.
    let proj = fx.home.path().join(".claude/projects/proj");
    let subagents = proj.join(VIEWER).join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(proj.join(format!("{VIEWER}.jsonl")), "{}\n").unwrap();
    fs::write(
        subagents.join("agent-scanned-3.meta.json"),
        json!({
            "agentType": "Explore",
            "description": "Scanned three",
            "model": "claude-opus-5-5",
            "spawnDepth": 1,
        })
        .to_string(),
    )
    .unwrap();

    let db_path = store::default_path(fx.keep());
    let _restore = chmod_keep_readonly(fx.keep(), &db_path);

    let run_probe = |args: &[&str]| -> Output {
        #[cfg(target_os = "macos")]
        {
            let csr_dir = fx
                .home
                .path()
                .canonicalize()
                .unwrap()
                .join(".claude-self-reflect");
            let profile = fx.home.path().join("deny.sb");
            fs::write(
                &profile,
                format!(
                    "(version 1)\n(allow default)\n(deny file-write* (subpath \"{}\"))\n",
                    csr_dir.display()
                ),
            )
            .unwrap();
            let mut cmd = Command::new("/usr/bin/sandbox-exec");
            cmd.arg("-f")
                .arg(&profile)
                .arg(env!("CARGO_BIN_EXE_csr-engine"));
            cmd.env("HOME", fx.home.path())
                .env("CODEX_HOME", fx.home.path().join(".codex"))
                .env_remove("CLAUDE_CONFIG_DIR")
                .env_remove("CSR_BRIDGE_RUN")
                .env_remove("CSR_NO_BRIDGE")
                .env_remove("CLAUDE_CODE_SESSION_ID")
                .current_dir(&fx.repo)
                .args(["companion", "bridge"])
                .args(args)
                .output()
                .unwrap()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Command::new(env!("CARGO_BIN_EXE_csr-engine"))
                .env("HOME", fx.home.path())
                .env("CODEX_HOME", fx.home.path().join(".codex"))
                .env_remove("CLAUDE_CONFIG_DIR")
                .env_remove("CSR_BRIDGE_RUN")
                .env_remove("CSR_NO_BRIDGE")
                .env_remove("CLAUDE_CODE_SESSION_ID")
                .current_dir(&fx.repo)
                .args(["companion", "bridge"])
                .args(args)
                .output()
                .unwrap()
        }
    };
    use std::process::Output;

    for args in [
        &["status"][..],
        &["team"][..],
        &["brief"][..],
        &["lead", "elect"][..],
        &["lead", "elect", "--stats"][..],
    ] {
        let out = run_probe(args);
        assert!(
            out.status.success(),
            "{args:?} failed under sandbox: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let ps_out = run_probe(&["ps", "--json"]);
    assert!(
        ps_out.status.success(),
        "ps --json failed under sandbox: {}",
        String::from_utf8_lossy(&ps_out.stderr)
    );
    let rows: Vec<Value> = serde_json::from_slice::<Value>(&ps_out.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let sub_ids: BTreeSet<String> = rows
        .iter()
        .filter(|r| r["kind"] == "subagent")
        .filter_map(|r| r["agent_id"].as_str().map(str::to_owned))
        .collect();
    for expected in ["recorded-1", "recorded-2", "scanned-3"] {
        assert!(
            sub_ids.contains(expected),
            "missing child {expected} in sandboxed ps output: {rows:?}"
        );
    }

    drop(_restore);
    let persisted: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM bridge_agents", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        persisted, 2,
        "scan-discovered child must be merged in memory without persisting"
    );

    let refreshed_row = |rows: &[Value]| {
        let mut row = rows
            .iter()
            .find(|row| row["agent_id"] == "recorded-2")
            .unwrap()
            .clone();
        // The subprocesses sample the clock independently.
        row.as_object_mut().unwrap().remove("age_secs");
        row
    };
    let readonly = refreshed_row(&rows);
    let writable = refreshed_row(&ps_json(&fx));
    assert_eq!(readonly["state"], "quiet");
    assert_eq!(readonly["live"], true);
    assert_eq!(readonly, writable);
}
