//! Rune in the panel may put an unsent draft in its own agent's prompt, inside a press, and
//! nothing else. Run in its own process with no real terminal or agent (`rune_block.rs` holds
//! the separate window, which types nothing).
#[path = "support/exec_script.rs"]
mod exec_script;
use csr_engine::companion::send::{herdr, send_draft, send_text, with_drafts};
use std::{env, fs, path::Path};

const OWN: &str = "w1:p1";
const OTHER: &str = "w9:p9";

/// What was asked of herdr since the last look, one call a line.
fn calls(log: &Path) -> Vec<String> {
    let said = fs::read_to_string(log).unwrap_or_default();
    let _ = fs::remove_file(log);
    said.lines().map(str::to_owned).collect()
}
fn typed(calls: &[String]) -> Vec<&String> {
    calls
        .iter()
        .filter(|c| !c.contains("process-info"))
        .collect()
}

#[test]
fn a_press_in_the_panel_drafts_for_its_own_agent_and_never_submits() {
    let tmp = tempfile::tempdir().unwrap();
    let (bin, log, who) = (
        tmp.path().join("herdr"),
        tmp.path().join("calls"),
        tmp.path().join("who"),
    );
    exec_script::write_executable(
        &bin,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$CAPTURE_LOG"
if [ "$2" = process-info ]; then
  w=$(cat "$CAPTURE_WHO")
  printf '{"result":{"process_info":{"foreground_process_group_id":7,"foreground_processes":[{"pid":7,"argv0":"%s","argv":["%s"]}]}}}' "$w" "$w"
fi
"#,
    );
    fs::write(&who, "claude").unwrap();
    env::set_var("CSR_COMPANION_RENDERER", "rune-v3-test");
    env::set_var("HERDR_BIN_PATH", &bin);
    env::set_var("CAPTURE_LOG", &log);
    env::set_var("CAPTURE_WHO", &who);

    // A person's key or click: the draft goes in, line by line, and stays unsent.
    let draft = "Pick up a quiet thread:\n\n- check the text\n  \ndone";
    assert!(with_drafts(Some(OWN), || send_draft(
        Some(OWN),
        draft,
        Some(OWN)
    )));
    let said = calls(&log);
    assert_eq!(
        typed(&said),
        [
            "pane send-text w1:p1 Pick up a quiet thread:",
            "pane send-keys w1:p1 ctrl+j",
            "pane send-keys w1:p1 ctrl+j",
            "pane send-text w1:p1 - check the text",
            "pane send-keys w1:p1 ctrl+j",
            "pane send-keys w1:p1 ctrl+j",
            "pane send-text w1:p1 done",
        ]
    );
    assert!(
        said[0].contains("process-info"),
        "who is in front comes first"
    );

    // The same call with no press, as the window or a timer would make it.
    assert!(!send_draft(Some(OWN), draft, Some(OWN)));
    assert!(!send_text(Some(OWN), "one line"));
    // Another pane, named or not; and a panel that knows no agent.
    with_drafts(Some(OWN), || {
        assert!(!send_draft(Some(OTHER), "x", Some(OTHER)));
        assert!(!send_draft(Some(OTHER), "x", Some(OWN)));
        assert!(!send_text(Some(OTHER), "x"));
        assert!(herdr(&["pane", "send-keys", OTHER, "ctrl+j"]).is_none());
    });
    assert!(!with_drafts(None, || send_draft(Some(OWN), "x", Some(OWN))));
    // A character a reader would not see refuses the whole draft: no part of it is typed.
    assert!(!with_drafts(Some(OWN), || send_draft(
        Some(OWN),
        "fine\nnot\u{200b}fine",
        Some(OWN)
    )));
    assert_eq!(typed(&calls(&log)), Vec::<&String>::new());

    // Nothing that submits, even inside a press and for the right pane.
    with_drafts(Some(OWN), || {
        for args in [
            &["pane", "send-keys", OWN, "enter"][..],
            &["pane", "send-keys", OWN, "ctrl+m"],
            &["pane", "send-keys", OWN, "return"],
            &["pane", "send-keys", OWN, "ctrl+j", "enter"],
            &["pane", "send-keys", OWN, "ctrl+g", "enter"],
            &["pane", "send-text", OWN, "a\nb"],
            &["pane", "send-text", OWN, "a\rb"],
            &["pane", "run", OWN, "x"],
            &["agent", "prompt", OWN, "x"],
            &["agent", "send-keys", OWN, "x"],
        ] {
            assert!(herdr(args).is_none(), "{args:?}");
        }
    });
    assert_eq!(calls(&log), Vec::<String>::new());

    // Claude ended and its shell is in front: nothing is typed into the shell.
    fs::write(&who, "-zsh").unwrap();
    assert!(!with_drafts(Some(OWN), || send_draft(
        Some(OWN),
        draft,
        Some(OWN)
    )));
    assert_eq!(typed(&calls(&log)), Vec::<&String>::new());

    // A press that fails does not leave the door open.
    fs::write(&who, "claude").unwrap();
    let failed = std::panic::catch_unwind(|| with_drafts(Some(OWN), || panic!("a press failed")));
    assert!(failed.is_err());
    assert!(!send_draft(Some(OWN), "x", Some(OWN)));
}
