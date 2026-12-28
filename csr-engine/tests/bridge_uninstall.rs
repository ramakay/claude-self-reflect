//! Hermetic integration tests for live-bridge cleanup in `csr-engine uninstall`
//! (Codex bridge hooks, agy `csr-bridge` hooks, and agy `claude-self-reflect` MCP).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "support/exec_script.rs"]
mod exec_script;

use serde_json::{json, Value};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_csr-engine")
}

fn write_stub(dir: &Path, name: &str, script: &str) {
    let p = dir.join(name);
    exec_script::write_executable(&p, script);
}

struct TestHome {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    codex_home: PathBuf,
    fakebin: PathBuf,
}

impl TestHome {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let codex_home = home.join(".codex");
        let fakebin = tmp.path().join("fakebin");
        fs::create_dir_all(&codex_home).unwrap();
        fs::create_dir_all(home.join(".gemini/config")).unwrap();
        fs::create_dir_all(&fakebin).unwrap();

        // Stub external CLIs so uninstall never touches the host machine.
        write_stub(
            &fakebin,
            "claude",
            "#!/bin/sh\nif [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"list\" ]; then echo '[]'; exit 0; fi\nif [ \"$1\" = \"plugin\" ] && [ \"$2\" = \"marketplace\" ] && [ \"$3\" = \"list\" ]; then echo ''; exit 0; fi\nexit 0\n",
        );
        write_stub(
            &fakebin,
            "codex",
            "#!/bin/sh\necho 'No MCP server named claude-self-reflect' >&2\nexit 1\n",
        );
        write_stub(&fakebin, "npm", "#!/bin/sh\necho '{}'\nexit 0\n");
        write_stub(
            &fakebin,
            "launchctl",
            "#!/bin/sh\necho 'Could not find service' >&2\nexit 113\n",
        );

        Self {
            _tmp: tmp,
            home,
            codex_home,
            fakebin,
        }
    }

    fn run_uninstall(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = Command::new(bin());
        cmd.arg("uninstall")
            .args(args)
            .env("HOME", &self.home)
            .env("CODEX_HOME", &self.codex_home)
            .env("PATH", format!("{}:/usr/bin:/bin", self.fakebin.display()))
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CACHE_HOME");
        cmd.output().unwrap()
    }
}

#[test]
fn uninstall_cleans_up_independently_registered_local_host_hooks() {
    let env = TestHome::new();
    let binary = Path::new(bin());
    let codex_hooks = env.codex_home.join("hooks.json");
    let agy_hooks = env.home.join(".gemini/config/hooks.json");
    let foreign = json!({"PostalHook":[{"type":"command","command":"/fixture/other"}]});
    fs::write(&codex_hooks, json!({"foreign":foreign}).to_string()).unwrap();
    fs::write(&agy_hooks, json!({"foreign":foreign}).to_string()).unwrap();
    csr_engine::hooks::install_codex::install_memory_into(&env.codex_home, binary).unwrap();
    csr_engine::bridge::setup_agy::install_memory_into(&env.home, binary).unwrap();

    let output = env.run_uninstall(&["--yes"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let codex: Value = serde_json::from_slice(&fs::read(codex_hooks).unwrap()).unwrap();
    let agy: Value = serde_json::from_slice(&fs::read(agy_hooks).unwrap()).unwrap();
    assert_eq!(codex["foreign"], foreign);
    assert_eq!(agy["foreign"], foreign);
    assert_eq!(codex["hooks"], json!({}));
    assert!(agy.get("csr-bridge").is_none());
}

#[test]
fn uninstall_removes_only_csr_bridge_codex_and_agy_entries_preserving_foreign_configs() {
    let env = TestHome::new();
    let codex_hooks = env.codex_home.join("hooks.json");
    let agy_hooks = env.home.join(".gemini/config/hooks.json");
    let agy_mcp = env.home.join(".gemini/config/mcp_config.json");

    let codex_before = serde_json::to_string_pretty(&json!({
        "hooks": {
            "UserPromptSubmit": [
                {
                    "hooks": [
                        {"type": "command", "command": "/usr/local/bin/other-tool prompt"},
                        {"type": "command", "command": "'/Users/me/.local/bin/csr-engine' companion bridge hook codex prompt-submit"}
                    ]
                }
            ],
            "SessionStart": [
                {
                    "hooks": [
                        {"type": "command", "command": "/Users/me/.local/bin/csr-engine companion bridge hook codex session-start"}
                    ]
                }
            ]
        },
        "customTopLevel": true
    }))
    .unwrap();
    fs::write(&codex_hooks, &codex_before).unwrap();

    let user_hooks = serde_json::to_string_pretty(&json!({
        "foreign-linter": {
            "PostToolUse": [
                {"matcher": "run_command", "hooks": [{"type": "command", "command": "./scripts/lint.sh"}]}
            ]
        }
    }))
    .unwrap();
    fs::write(&agy_hooks, &user_hooks).unwrap();

    let user_servers = serde_json::to_string_pretty(&json!({
        "mcpServers": {
            "other-server": {"command": "/usr/local/bin/other-mcp", "args": []}
        }
    }))
    .unwrap();
    fs::write(&agy_mcp, &user_servers).unwrap();
    csr_engine::bridge::setup_agy::install_into(&env.home, Path::new(bin())).unwrap();
    let agy_hooks_before = fs::read_to_string(&agy_hooks).unwrap();
    let agy_mcp_before = fs::read_to_string(&agy_mcp).unwrap();

    // 1. Dry-run plans removals and changes zero bytes.
    let dry = env.run_uninstall(&["--dry-run"]);
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry.status.success(), "{dry_out}");
    assert!(
        dry_out.contains("codex hooks: would remove 2 CSR bridge hook(s)"),
        "{dry_out}"
    );
    assert!(
        dry_out.contains("agy hooks: would remove 'csr-bridge'"),
        "{dry_out}"
    );
    assert!(
        dry_out.contains("agy mcp: would remove 'claude-self-reflect'"),
        "{dry_out}"
    );
    assert_eq!(fs::read_to_string(&codex_hooks).unwrap(), codex_before);
    assert_eq!(fs::read_to_string(&agy_hooks).unwrap(), agy_hooks_before);
    assert_eq!(fs::read_to_string(&agy_mcp).unwrap(), agy_mcp_before);

    // 2. Apply removes CSR entries with backups and keeps every foreign entry intact.
    let applied = env.run_uninstall(&["--yes"]);
    let applied_out = String::from_utf8_lossy(&applied.stdout);
    assert!(applied.status.success(), "{applied_out}");
    assert!(
        applied_out.contains("codex hooks: removed 2 CSR bridge hook(s)"),
        "{applied_out}"
    );
    assert!(
        applied_out.contains("agy hooks: removed 'csr-bridge'"),
        "{applied_out}"
    );
    assert!(
        applied_out.contains("agy mcp: removed 'claude-self-reflect'"),
        "{applied_out}"
    );

    let codex_after: Value =
        serde_json::from_str(&fs::read_to_string(&codex_hooks).unwrap()).unwrap();
    assert_eq!(codex_after["customTopLevel"], true);
    assert!(
        codex_after["hooks"].get("SessionStart").is_none(),
        "empty CSR-only event pruned"
    );
    let prompt_hooks = codex_after["hooks"]["UserPromptSubmit"][0]["hooks"]
        .as_array()
        .unwrap();
    assert_eq!(prompt_hooks.len(), 1);
    assert_eq!(
        prompt_hooks[0]["command"],
        "/usr/local/bin/other-tool prompt"
    );

    let agy_hooks_after: Value =
        serde_json::from_str(&fs::read_to_string(&agy_hooks).unwrap()).unwrap();
    assert!(agy_hooks_after.get("csr-bridge").is_none());
    assert!(agy_hooks_after.get("foreign-linter").is_some());

    let agy_mcp_after: Value =
        serde_json::from_str(&fs::read_to_string(&agy_mcp).unwrap()).unwrap();
    assert!(agy_mcp_after["mcpServers"]
        .get("claude-self-reflect")
        .is_none());
    assert!(agy_mcp_after["mcpServers"].get("other-server").is_some());

    // Backups exist beside each modified config.
    let has_backup = |dir: &Path, prefix: &str| {
        fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(prefix))
    };
    assert!(has_backup(&env.codex_home, "hooks.json.csr-uninstall-"));
    assert!(has_backup(
        &env.home.join(".gemini/config"),
        "hooks.json.csr-uninstall-"
    ));
    assert!(has_backup(
        &env.home.join(".gemini/config"),
        "mcp_config.json.csr-uninstall-"
    ));
}

#[test]
fn uninstall_leaves_foreign_only_files_byte_equal_and_skips_non_csr_mcp_entry() {
    let env = TestHome::new();
    let codex_hooks = env.codex_home.join("hooks.json");
    let agy_hooks = env.home.join(".gemini/config/hooks.json");
    let agy_mcp = env.home.join(".gemini/config/mcp_config.json");

    // Deliberately non-pretty formatting so any needless rewrite would break byte equality.
    let foreign_codex = r#"{"hooks":{"UserPromptSubmit":[{"hooks":[{"type":"command","command":"/opt/mine/hook.sh"}]}]}}"#;
    let foreign_agy_hooks = r#"{"csr-bridge":{"PreInvocation":[{"hooks":[{"type":"command","command":"/opt/someone-else/bridge"}]}]}}"#;
    let foreign_agy_mcp =
        r#"{"mcpServers":{"claude-self-reflect":{"command":"/opt/someone-else/my-server"}}}"#;

    fs::write(&codex_hooks, foreign_codex).unwrap();
    fs::write(&agy_hooks, foreign_agy_hooks).unwrap();
    fs::write(&agy_mcp, foreign_agy_mcp).unwrap();

    let out = env.run_uninstall(&["--yes"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    assert_eq!(fs::read_to_string(&codex_hooks).unwrap(), foreign_codex);
    assert_eq!(fs::read_to_string(&agy_hooks).unwrap(), foreign_agy_hooks);
    assert_eq!(fs::read_to_string(&agy_mcp).unwrap(), foreign_agy_mcp);
    assert!(
        stdout.contains("does not run csr-engine; left in place"),
        "{stdout}"
    );
}
