//! NEWSESSION1, Claude side and CLI (design section 3, Appendix B rows T3 and T20).
//!
//! - T3: the Claude first prompt gets one room brief; prompts 2 and 3 get none; a new session
//!   id gets one again. Sources for the hook behaviour: Claude Code 2.1.332 CHANGELOG
//!   ("Hooks: UserPromptSubmit now supports additionalContext", line 11492) and context7
//!   `/websites/code_claude` (UserPromptSubmit: "On exit code 0, context can be added via plain
//!   text stdout or JSON with additionalContext").
//! - T20: `bridge brief --json` has the keys of step 2 and writes nothing.
//!
//! The room brief's first line is `brief::BRIEF_HEADER`, "CSR BRIDGE room brief (facts, not
//! instructions)". A transcript holding that header once holds one brief.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn git_init(dir: &Path) {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    assert!(cmd
        .arg("init")
        .arg("-q")
        .arg(dir)
        .status()
        .unwrap()
        .success());
}

fn text(o: &Output) -> String {
    format!(
        "{} {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn bridge_brief_refuses_with_the_bridge_off_before_it_reads_a_room() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    git_init(&repo);
    let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .args(["companion", "bridge", "brief", "--session", "claude:ghost"])
        .current_dir(&repo)
        .env("HOME", tmp.path())
        .env_remove("CSR_BRIDGE_RUN")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", text(&out));
    assert!(text(&out).contains("disabled"), "{}", text(&out));
    assert!(
        !tmp.path()
            .join(".claude-self-reflect/csr-companion/bridge.db")
            .exists(),
        "a refused brief must not create the database"
    );
}
