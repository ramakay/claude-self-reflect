//! Run as a separate integration binary, with one test and a private offline sink.
//! This is a release contract. The historical implementation is expected to fail it.
#[path = "support/exec_script.rs"]
mod exec_script;
use csr_engine::companion::send::send_text;
use std::{env, fs};

#[test]
fn ask_preserves_draft_or_refuses_before_transport() {
    let sink = tempfile::tempdir().unwrap();
    let program = sink.path().join("capture");
    let bytes = sink.path().join("payload");
    exec_script::write_executable(
        &program,
        r#"#!/bin/sh
set -eu
printf 'call\n' >> "$PROBE_CALLS"
test "$#" = 4 && test "$1" = pane && test "$2" = send-text && test "$3" = offline-test || exit 9
printf '%s' "$4" > "$PROBE_BYTES"
"#,
    );
    env::set_var("HERDR_BIN_PATH", &program);
    env::set_var("PROBE_BYTES", &bytes);
    let mut failures = Vec::new();
    let long = "z".repeat(4100);
    for (name, input, allow) in [
        ("plain", "simple", true),
        ("empty", "", false),
        ("blank", "  \n", false),
        ("del", "a\u{7f}", false),
        ("c1", "a\u{85}", false),
        ("line-separator", "a\u{2028}b", false),
        ("para-separator", "a\u{2029}b", false),
        ("bidi", "\u{2066}rtl\u{2069}", false),
        ("nul", "embedded\0nul", false),
        ("invisible", "a\u{200b}", false),
        ("tab", "tab\ttext", false),
        ("trailing", "a\n  b\n", true),
        ("at-limit", &"🌊".repeat(4000), true),
        ("above-limit", &"a".repeat(4001), false),
        ("unicode", "नमस्ते café 🌊", true),
        ("spacing", "  two  spaces  ", true),
        ("multiline", "one\n  two\nthree", true),
        ("oversize", long.as_str(), false),
        ("carriage-return", "a\rb", false),
        ("escape", "a\u{1b}b", false),
        ("paste-end", "a\u{1b}[201~b", false),
    ] {
        let calls = sink.path().join(name);
        env::set_var("PROBE_CALLS", &calls);
        fs::write(&bytes, []).unwrap();
        let sent = send_text(Some("offline-test"), input);
        let actual = fs::read(&bytes).unwrap();
        let n = fs::read_to_string(calls)
            .unwrap_or_default()
            .lines()
            .count();
        let exact = actual == input.as_bytes();
        let ok = if allow {
            sent && n == 1 && exact
        } else {
            !sent && n == 0 && actual.is_empty()
        };
        eprintln!(
            "{name} allow={allow} sent={sent} calls={n} input={} output={} exact={exact} pass={ok}",
            input.len(),
            actual.len()
        );
        if !ok {
            failures.push(name);
        }
    }
    assert!(failures.is_empty(), "draft contract failures: {failures:?}");
}
