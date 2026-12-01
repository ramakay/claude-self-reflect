//! A side-agent note the person forwards on its own is a machine prompt: the prompt-submit client
//! leaves before any handler runs. The note must still be kept, from the real hook process.
#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Stdio};

const FORWARD: &str = "Here is a note offered by a side agent:\n\n> Heads up · The new setup question about model limits is skipped whenever setup runs without a terminal.\n>\n> **Many users may never be asked about model limits**\n> - It only asks when setup runs in a terminal.";

fn prompt_submit(dir: &std::path::Path, session: &str, prompt: &str, extra: &[(&str, &str)]) {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(dir.join("projects")).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
    command
        .args(["hook", "prompt-submit", "--db-path"])
        .arg(dir.join("csr-engine.db"))
        .arg("--projects-dir")
        .arg(dir.join("projects"))
        .env("HOME", &home)
        .env("CSR_TIMING_LOG", dir.join("timing.log"))
        .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
        .env_remove("CSR_NO_YSK_WATCH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in extra {
        command.env(key, value);
    }
    let mut child = command.spawn().unwrap();
    let input = serde_json::json!({"session_id": session, "cwd": "/w/ysk-probe/repo",
        "prompt": prompt, "hook_event_name": "UserPromptSubmit"});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// The `ysk_watch` option on, in the settings.json of the home `prompt_submit` runs under.
fn watch_on(dir: &std::path::Path) {
    let claude = dir.join("home/.claude");
    std::fs::create_dir_all(&claude).unwrap();
    let settings = serde_json::json!({"pluginConfigs":
        {"csr-companion@here": {"options": {"ysk_watch": true}}}});
    std::fs::write(claude.join("settings.json"), settings.to_string()).unwrap();
}

fn kept(dir: &std::path::Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("csr-companion/side-notes.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn a_pure_forward_through_the_real_hook_is_kept_as_the_watchers_words() {
    let dir = tempfile::tempdir().unwrap();
    // With the watch off (no `ysk_watch` option), a forward is kept nowhere.
    let unwatched = tempfile::tempdir().unwrap();
    prompt_submit(unwatched.path(), "ysk-cap-0", FORWARD, &[]);
    assert!(kept(unwatched.path()).is_empty());
    watch_on(dir.path());
    prompt_submit(dir.path(), "ysk-cap-1", FORWARD, &[]);
    let notes = kept(dir.path());
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0]["session"], "ysk-cap-1");
    assert_eq!(notes[0]["source"], "ysk");
    assert_eq!(notes[0]["tag"], "Heads up");
    assert!(notes[0]["text"]
        .as_str()
        .unwrap()
        .contains("**Many users may never be asked about model limits**"));
    // Sent again, it is not kept twice.
    prompt_submit(dir.path(), "ysk-cap-1", FORWARD, &[]);
    assert_eq!(kept(dir.path()).len(), 1);
    // An ordinary prompt keeps nothing.
    let other = tempfile::tempdir().unwrap();
    watch_on(other.path());
    prompt_submit(other.path(), "ysk-cap-2", "please run the tests again", &[]);
    assert!(kept(other.path()).is_empty());
    // The kill switch keeps nothing, even with the watch on.
    let off = tempfile::tempdir().unwrap();
    watch_on(off.path());
    prompt_submit(
        off.path(),
        "ysk-cap-3",
        FORWARD,
        &[("CSR_NO_YSK_WATCH", "1")],
    );
    assert!(kept(off.path()).is_empty());
}
