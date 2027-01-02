//! `csr-engine daemon` re-executes itself once with macOS malloc's large-block
//! cache off; no other entry point does. These run the real binary against a
//! temp HOME. The daemon cases hold the daemon lock first, so the daemon exits
//! right after the start-up step under test, before it opens anything.
#![cfg(target_os = "macos")]

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use csr_engine::daemon_start::{GUARD, OFF_SWITCH, VARIABLE};

fn engine(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
    command
        .arg("--db-path")
        .arg(home.join(".claude-self-reflect/csr-engine.db"))
        .arg("--projects-dir")
        .arg(home.join("projects"))
        .env("HOME", home)
        .env_remove(VARIABLE)
        .env_remove(GUARD)
        .env_remove(OFF_SWITCH)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

/// Wait up to `limit` for the child to exit (killing it after), then return
/// its stderr.
fn stderr_within(mut child: Child, limit: Duration) -> String {
    let deadline = Instant::now() + limit;
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    let mut text = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

#[test]
fn the_prompt_hook_and_the_mcp_server_never_set_it() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".claude-self-reflect")).unwrap();
    let mut hook = engine(home.path())
        .args(["hook", "prompt-submit"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let input = serde_json::json!({
        "prompt": "how does the daemon schedule enrichment",
        "cwd": home.path(),
        "session_id": "malloc-test",
    });
    hook.stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let stderr = stderr_within(hook, Duration::from_secs(10));
    assert!(!stderr.contains("CSR daemon malloc"), "{stderr}");

    // The MCP server is the default command. Its start-up step would print
    // within milliseconds; it is stopped long before it could load a model.
    let mcp = engine(home.path()).stdin(Stdio::piped()).spawn().unwrap();
    let stderr = stderr_within(mcp, Duration::from_secs(2));
    assert!(!stderr.contains("CSR daemon malloc"), "{stderr}");
}
