//! Run in its own process with no real terminal or agent.
#[path = "support/exec_script.rs"]
mod exec_script;
use csr_engine::companion::send::{herdr, send_text};
use std::{env, fs};
#[test]
fn rune_review_has_no_legacy_prompt_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("capture");
    let calls = tmp.path().join("calls");
    exec_script::write_executable(
        &bin,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$CAPTURE_LOG"
"#,
    );
    env::set_var("CSR_COMPANION_RENDERER", "rune-v3-test");
    env::set_var("HERDR_BIN_PATH", &bin);
    env::set_var("CAPTURE_LOG", &calls);
    for (scope, verb, payload) in [
        ("pane", "send-text", "x"),
        ("pane", "send-keys", "enter"),
        ("pane", "send-keys", "ctrl+j"),
        ("pane", "run", "x"),
        ("agent", "prompt", "x"),
        ("agent", "send-keys", "x"),
    ] {
        assert!(
            herdr(&[scope, verb, "offline", payload]).is_none(),
            "{scope} {verb}"
        );
    }
    assert!(herdr(&["pane", "send-keys", "offline", "ctrl+g", "enter"]).is_none());
    assert!(!send_text(Some("offline"), "harmless"));
    assert!(!send_text(Some("offline"), "a\nb"));
    assert!(!calls.exists());
    assert!(herdr(&["pane", "send-keys", "offline", "ctrl+g"]).is_some());
    assert_eq!(
        fs::read_to_string(calls).unwrap(),
        "pane send-keys offline ctrl+g\n"
    );
}
