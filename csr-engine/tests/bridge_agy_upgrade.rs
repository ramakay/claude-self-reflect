use serde_json::{json, Value};
use std::{fs, process::Command};

#[test]
fn bridge_on_upgrades_10_1_2_nested_agy_hooks_and_preserves_foreign_keys() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join(".gemini/config");
    fs::create_dir_all(&config).unwrap();
    fs::create_dir_all(home.path().join(".gemini/antigravity-cli")).unwrap();
    let path = config.join("hooks.json");
    let old_handler = |event: &str| {
        json!({
            "type": "command", "timeout": 5,
            "command": format!("/usr/local/bin/csr-engine companion bridge hook agy {event}")
        })
    };
    let lifecycle = [
        ("SessionStart", "session-start"),
        ("PreInvocation", "pre-invocation"),
        ("Stop", "stop"),
    ];
    let matcher = "edit_file|write_file|run_command";
    let mut old_hooks = json!({
        "PostToolUse": [{"matcher":matcher, "hooks":[old_handler("post-tool-use")]}]
    });
    for (key, event) in lifecycle {
        old_hooks[key] = json!([{"hooks":[old_handler(event)]}]);
    }
    let foreign = json!({"enabled":false,"Stop":[{"command":"/opt/fixture/notify"}]});
    fs::write(
        &path,
        json!({"csr-bridge":old_hooks,"team-hooks":foreign}).to_string(),
    )
    .unwrap();
    let activate = || {
        let output = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .env("HOME", home.path())
            .env("CODEX_HOME", home.path().join(".codex"))
            .env("CSR_NO_PANE", "1")
            .env_remove("CLAUDE_CONFIG_DIR")
            .args(["companion", "bridge", "on"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::read(&path).unwrap()
    };
    let bytes = activate();
    let migrated: Value = serde_json::from_slice(&bytes).unwrap();
    let csr = &migrated["csr-bridge"];
    for (key, event) in lifecycle {
        let handlers = csr[key].as_array().unwrap();
        assert_eq!(handlers.len(), 1);
        let h = &handlers[0];
        assert!(
            h.get("hooks").is_none(),
            "{key} still uses the 10.1.2 nested shape"
        );
        assert_eq!(h["type"], "command");
        assert_eq!(h["timeout"], 5);
        assert!(h["command"]
            .as_str()
            .unwrap()
            .ends_with(&format!(" companion bridge hook agy {event}")));
    }
    let group = &csr["PostToolUse"][0];
    assert_eq!(group["matcher"], matcher);
    assert_eq!(group["hooks"].as_array().unwrap().len(), 1);
    assert!(group["hooks"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with(" companion bridge hook agy post-tool-use"));
    assert_eq!(migrated["team-hooks"], foreign);
    assert_eq!(activate(), bytes);
}
