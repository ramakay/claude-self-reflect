use std::{
    fs::{self, File},
    os::fd::FromRawFd,
    process::{Command, Stdio},
};

#[path = "support/exec_script.rs"]
mod exec_script;

// The provider owns the terminal. The hook itself always receives JSON on a pipe.
#[test]
#[ignore = "invoked as the provider process by the pane test"]
fn fixture_provider_host() {
    let Ok(provider) = std::env::var("CSR_TEST_PROVIDER") else {
        return;
    };
    let event = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("event");
    for _ in 0..2 {
        assert!(Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .args(["companion", "bridge", "hook", &provider, "session-start"])
            .stdin(File::open(&event).unwrap())
            .status()
            .unwrap()
            .success());
    }
}

fn start(
    provider: &str,
    mode: Option<&str>,
    tty: bool,
    reader: bool,
    indexed: bool,
    cols: Option<u16>,
) -> (String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let data = home.join(".claude-self-reflect");
    let repo = if reader {
        data.join("csr-companion/neon/work")
    } else {
        home.join("repo with spaces")
    };
    fs::create_dir_all(&data).unwrap();
    fs::create_dir_all(&repo).unwrap();
    let db = rusqlite::Connection::open(data.join("csr-engine.db")).unwrap();
    db.execute_batch(
        "create table code_nodes(repo_root text); create table import_state(file_path text)",
    )
    .unwrap();
    if indexed {
        db.execute(
            "insert into code_nodes values(?1)",
            [repo.to_str().unwrap()],
        )
        .unwrap();
    }
    let mut event =
        serde_json::json!({"session_id":"fixture", "conversationId":"fixture", "cwd":repo});
    if provider == "codex" {
        // Codex reads an interactive session from its rollout's `session_meta.originator`
        // (NEWSESSION1 design M6); the pane opens only for `codex-tui`.
        let rollout = home.join("rollout-fixture.jsonl");
        let meta = serde_json::json!({"type":"session_meta",
            "payload":{"id":"fixture","originator":"codex-tui","cwd":repo}});
        fs::write(&rollout, format!("{meta}\n")).unwrap();
        event["transcript_path"] = serde_json::json!(rollout);
    }
    fs::write(home.join("event"), event.to_string()).unwrap();
    let shell = home.join(provider);
    // Both programs are written by a child process: a parallel test's fork cannot hold a write
    // handle on them (ETXTBSY on the Linux runners).
    exec_script::copy_executable(&std::env::current_exe().unwrap(), &shell);
    let herdr = home.join("herdr");
    exec_script::write_executable(
        &herdr,
        r#"#!/bin/sh
echo "$(date +%T) $2" >> "$HOME/calls"
case "$2" in
get) echo '{"result":{"pane":{"tab_id":"tab","workspace_id":"space"}}}';;
list) if test -f "$HOME/split"; then echo '{"result":{"panes":[{"tab_id":"tab","label":"CSR"}]}}'; else echo '{"result":{"panes":[]}}'; fi;;
layout) echo "{\"result\":{\"layout\":{\"area\":{\"width\":$COLS}}}}";;
split) touch "$HOME/split"; echo split >> "$HOME/log"; echo '{"result":{"pane":{"pane_id":"new"}}}';;
rename) exit 0;;
run) printf '%s\n' "$@" >> "$HOME/log";;
esac"#,
    );
    let mut cmd = Command::new(shell);
    cmd.args([
        "--ignored",
        "--exact",
        "--nocapture",
        "--",
        "fixture_provider_host",
    ])
    .args(mode)
    .env("HOME", &home)
    .env("CSR_TEST_PROVIDER", provider)
    .env("HERDR_BIN_PATH", &herdr)
    .env_remove("HERDR_PANE_ID")
    .env_remove("HERDR_SOCKET_PATH")
    .env_remove("CSR_NO_PANE")
    .env_remove("CSR_BRIDGE_RUN");
    if let Some(cols) = cols {
        // The seat finder takes the hook's own pane only with both herdr variables set; a run
        // outside herdr must not depend on the caller's.
        cmd.env("HERDR_PANE_ID", "parent")
            .env("HERDR_SOCKET_PATH", home.join("herdr.sock"))
            .env("COLS", cols.to_string());
    }
    let mut master = -1;
    let mut slave = -1;
    // Keep the master open until the provider exits.
    let _master = if tty {
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            },
            0
        );
        cmd.stdin(unsafe { File::from_raw_fd(slave) });
        Some(unsafe { File::from_raw_fd(master) })
    } else {
        cmd.stdin(Stdio::null());
        None
    };
    let begun = std::time::Instant::now();
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let log = fs::read_to_string(home.join("log")).unwrap_or_default();
    // What herdr was asked, and when: the reason when no pane came.
    let calls = fs::read_to_string(home.join("calls")).unwrap_or_default();
    if !log.is_empty() {
        assert!(log.contains(&format!(
            "--repo\n{}\n--watch\n--sid\n{provider}:fixture\n--agent\nparent\n",
            repo.display()
        )));
        assert_eq!(log.lines().filter(|line| *line == "split").count(), 1);
    }
    let said = String::from_utf8_lossy(&out.stderr);
    let took = begun.elapsed();
    (log, format!("{said}\nin {took:?}, herdr calls:\n{calls}"))
}

#[test]
fn only_interactive_indexed_provider_sessions_split_once() {
    for (provider, headless) in [("codex", "exec"), ("agy", "-p")] {
        let (log, err) = start(provider, None, true, false, true, Some(160));
        assert!(!log.is_empty(), "{provider}: {err}");
        // NEWSESSION1: no width gate; a 108-column herdr tab gets the pane too.
        let (log, err) = start(provider, None, true, false, true, Some(108));
        assert!(!log.is_empty(), "{provider} at 108 columns: {err}");
        let (log, err) = start(provider, None, true, false, true, None);
        assert!(log.is_empty());
        assert!(err.contains(&format!(
            "csr-engine companion pane --watch --sid {provider}:fixture"
        )));
        for (mode, tty, reader, indexed, width) in [
            (Some(headless), true, false, true, 160),
            (None, false, false, true, 160),
            (None, true, true, true, 160),
            (None, true, false, false, 160),
        ] {
            assert!(
                start(provider, mode, tty, reader, indexed, Some(width))
                    .0
                    .is_empty(),
                "{provider} {mode:?} tty={tty} reader={reader} indexed={indexed}"
            );
        }
    }
}
