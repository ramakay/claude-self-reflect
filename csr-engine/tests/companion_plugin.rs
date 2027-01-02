//! `csr-engine companion plugin install`: the marketplace the binary writes and the plugin it
//! installs from it. The first tests drive the real binary against a fake `claude`; the last
//! two run the real Claude Code plugin CLI under a throwaway HOME and skip without it.

#[path = "support/exec_script.rs"]
mod exec_script;

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ID: &str = "csr-companion@claude-self-reflect";
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn engine() -> &'static str {
    env!("CARGO_BIN_EXE_csr-engine")
}

fn marketplace_dir(home: &Path) -> PathBuf {
    home.join(".claude-self-reflect/csr-companion/marketplace")
}

fn install(home: &Path, path: Option<&Path>) -> Output {
    let mut cmd = Command::new(engine());
    cmd.env("HOME", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .args(["companion", "plugin", "install"]);
    if let Some(dir) = path {
        let old = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{}:{old}", dir.display()));
    }
    cmd.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn claude_available() -> bool {
    let home = tempfile::tempdir().unwrap();
    Command::new("claude")
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

fn claude_in(home: &Path, args: &[&str]) -> Output {
    Command::new("claude")
        .env("HOME", home)
        .env_remove("CLAUDE_CONFIG_DIR")
        .args(args)
        .output()
        .unwrap()
}

/// The plugin entry `claude plugin list --json` shows for this plugin.
fn listed(home: &Path) -> serde_json::Value {
    let out = claude_in(home, &["plugin", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    list.as_array()
        .and_then(|l| l.iter().find(|e| e["id"] == ID))
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn cached_relay(entry: &serde_json::Value) -> String {
    let dir = entry["installPath"].as_str().unwrap();
    fs::read_to_string(Path::new(dir).join("hooks/register.js")).unwrap()
}

#[test]
fn claude_update_moves_the_cache_when_the_marketplace_version_and_relay_change() {
    if !claude_available() {
        eprintln!("claude is not on PATH: skipped");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    assert!(install(home.path(), None).status.success());
    let before = listed(home.path());
    // Drift the marketplace the way a newer engine would, then let Claude update from it.
    let market = marketplace_dir(home.path());
    let manifest = market.join("plugins/csr-companion/.claude-plugin/plugin.json");
    let relay = market.join("plugins/csr-companion/hooks/register.js");
    let listing = market.join(".claude-plugin/marketplace.json");
    for file in [&manifest, &listing] {
        let body = fs::read_to_string(file).unwrap();
        fs::write(file, body.replace(VERSION, "99.0.0")).unwrap();
    }
    let body = fs::read_to_string(&relay).unwrap();
    fs::write(&relay, format!("{body}// changed by the harness\n")).unwrap();
    let update = claude_in(home.path(), &["plugin", "update", ID, "--json"]);
    assert!(update.status.success(), "{}", text(&update.stdout));
    let after = listed(home.path());
    assert_eq!(after["version"], "99.0.0", "{after}");
    assert_ne!(after["installPath"], before["installPath"]);
    assert!(cached_relay(&after).contains("// changed by the harness"));
    // and the next install puts the engine's own plugin back
    let out = install(home.path(), None);
    assert!(
        out.status.success(),
        "{}{}",
        text(&out.stdout),
        text(&out.stderr)
    );
    assert_eq!(listed(home.path())["version"], VERSION);
}
