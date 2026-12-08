//! Opt-in Antigravity (`agy`) bridge setup:
//! - Merges ONLY the `"csr-bridge"` hook block into `~/.gemini/config/hooks.json`
//!   (backup first, idempotent, preserving every foreign hook byte-equal when
//!   unchanged, never overwriting a foreign `"csr-bridge"` key that does not
//!   run `csr-engine`).
//! - Registers `"claude-self-reflect"` in `~/.gemini/config/mcp_config.json`
//!   (backup first, idempotent, preserving every foreign MCP server and never
//!   overwriting a foreign server with the same name).
//! - Pre-approves ONLY the 3 CSR bridge MCP tools in
//!   `~/.gemini/antigravity-cli/settings.json` under `permissions.allow`
//!   (backup first, idempotent, preserving all foreign settings, `deny`,
//!   `ask`, and other `allow` rules).
//!
//! Paired with `uninstall_bridge.rs`, which removes only the entries written here.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::shell::shell_quote;

use super::setup_codex_approvals::{backup_config, write_atomic_preserving_mode};

/// Top-level hook key CSR owns in `~/.gemini/config/hooks.json`.
pub const AGY_HOOK_KEY: &str = "csr-bridge";

/// MCP server name registered in `~/.gemini/config/mcp_config.json`.
pub const AGY_MCP_NAME: &str = "claude-self-reflect";

/// Exact 3 MCP allow rules CSR merges into `~/.gemini/antigravity-cli/settings.json`.
pub const AGY_BRIDGE_ALLOW_RULES: [&str; 3] = [
    "mcp(claude-self-reflect/csr_bridge_pull)",
    "mcp(claude-self-reflect/csr_bridge_publish)",
    "mcp(claude-self-reflect/csr_bridge_ack)",
];

/// Operator notice printed after `setup` or `companion bridge on` when agy is
/// installed: agy snapshots global `hooks.json` at process start.
pub const AGY_RESTART_NOTICE: &str = "Antigravity (agy) bridge hooks and MCP server registered. Already-running agy sessions must restart to load the new hooks (or run `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>` to enroll manually).";

/// Result of running [`install_into`] or [`install_if_agy_present`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallReport {
    pub hooks_changed: bool,
    pub mcp_changed: bool,
    pub permissions_changed: bool,
}

/// True when `home` appears to have an Antigravity (`agy`) installation/config.
pub fn is_agy_installed(home: &Path) -> bool {
    home.join(".gemini/antigravity-cli").is_dir() || home.join(".gemini/config").is_dir()
}

/// `<home>/.gemini/config`
pub fn agy_config_dir(home: &Path) -> PathBuf {
    home.join(".gemini/config")
}

/// The hooks file [`install_into`] writes (setup's bridge notice names it).
pub fn hooks_file(home: &Path) -> PathBuf {
    agy_config_dir(home).join("hooks.json")
}

/// The MCP server file [`install_into`] writes (setup's bridge notice names it).
pub fn mcp_file(home: &Path) -> PathBuf {
    agy_config_dir(home).join("mcp_config.json")
}

/// The Antigravity CLI settings file [`install_into`] merges bridge allow rules into.
pub fn settings_file(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-cli/settings.json")
}

fn quoted_binary(binary: &Path) -> String {
    let raw = binary.to_string_lossy();
    let norm = if cfg!(windows) {
        raw.replace('\\', "/")
    } else {
        raw.into_owned()
    };
    shell_quote(&norm)
}

fn command_is_csr(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    let first = if let Some(rest) = trimmed.strip_prefix('\'') {
        rest.split('\'').next().unwrap_or("")
    } else if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == "csr-engine" || name == "csr-engine.exe")
}

fn agy_hook_entry_is_ours(entry: &Value) -> bool {
    let Some(obj) = entry.as_object() else {
        return false;
    };
    let mut saw_ours = false;
    for (key, val) in obj {
        if key == "enabled" {
            continue;
        }
        let Some(groups) = val.as_array() else {
            continue;
        };
        for group in groups {
            let hooks = group
                .get("hooks")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_else(|| std::slice::from_ref(group));
            for h in hooks {
                let Some(cmd) = h.get("command").and_then(Value::as_str) else {
                    return false;
                };
                if command_is_csr(cmd) && cmd.contains("companion bridge hook agy ") {
                    saw_ours = true;
                } else {
                    return false;
                }
            }
        }
    }
    saw_ours
}

pub(super) fn post_tool_use(binary: &Path) -> Value {
    let bin = quoted_binary(binary);
    json!([{
        "matcher": "edit_file|write_file|run_command",
        "hooks": [{
            "type": "command",
            "command": format!("{bin} companion bridge hook agy post-tool-use"),
            "timeout": 5
        }]
    }])
}

fn desired_agy_hook_block(binary: &Path) -> Value {
    let bin = quoted_binary(binary);
    json!({
        "SessionStart": [{
                "type": "command",
                "command": format!("{bin} companion bridge hook agy session-start"),
                "timeout": 5
        }],
        "PreInvocation": [{
                "type": "command",
                "command": format!("{bin} companion bridge hook agy pre-invocation"),
                "timeout": 5
        }],
        "PostToolUse": post_tool_use(binary),
        "Stop": [{
                "type": "command",
                "command": format!("{bin} companion bridge hook agy stop"),
                "timeout": 5
        }]
    })
}

/// Merge CSR's `"csr-bridge"` hook block into an agy `hooks.json` document.
/// Leaves a foreign `"csr-bridge"` key (where `command_is_csr` is false) untouched
/// and logs a warning instead of overwriting the user's hook.
/// Returns `true` when `doc` changed.
pub fn merge_agy_hooks(doc: &mut Value, binary: &Path) -> bool {
    let before = doc.clone();
    if !doc.is_object() {
        *doc = json!({});
    }
    let obj = doc.as_object_mut().expect("object ensured");
    if obj
        .get(AGY_HOOK_KEY)
        .is_some_and(|existing| !agy_hook_entry_is_ours(existing))
    {
        tracing::warn!(
            "agy hooks.json already has a non-CSR '{}' entry; leaving it untouched",
            AGY_HOOK_KEY
        );
        return false;
    }
    obj.insert(AGY_HOOK_KEY.to_string(), desired_agy_hook_block(binary));
    *doc != before
}

fn merge_agy_mcp_checked(doc: &mut Value, binary: &Path) -> (bool, bool) {
    let before = doc.clone();
    if !doc.is_object() {
        *doc = json!({});
    }
    let root = doc.as_object_mut().expect("object ensured");
    let servers_val = root.entry("mcpServers").or_insert_with(|| json!({}));
    if !servers_val.is_object() {
        *servers_val = json!({});
    }
    let servers = servers_val.as_object_mut().expect("mcpServers object");
    if let Some(existing) = servers.get(AGY_MCP_NAME) {
        let ours = existing
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(command_is_csr);
        if !ours {
            return (false, false);
        }
    }
    servers.insert(
        AGY_MCP_NAME.to_string(),
        json!({
            "command": binary.to_string_lossy().into_owned(),
            "args": [],
        }),
    );
    (*doc != before, true)
}

/// Merge CSR's `"claude-self-reflect"` MCP entry into an agy `mcp_config.json` document.
/// Leaves a foreign server under that name untouched.
/// Returns `true` when `doc` changed.
pub fn merge_agy_mcp(doc: &mut Value, binary: &Path) -> bool {
    merge_agy_mcp_checked(doc, binary).0
}

/// Merge ONLY the 3 CSR bridge MCP allow rules into an agy `settings.json`
/// document under `permissions.allow`. Leaves `deny`, `ask`, foreign `allow`
/// entries, and all other keys untouched.
/// Returns `true` when `doc` changed.
pub fn merge_agy_permissions(doc: &mut Value) -> bool {
    if !doc.is_object() {
        *doc = json!({});
    }
    let root = doc.as_object_mut().expect("object ensured");
    let perms_val = root.entry("permissions").or_insert_with(|| json!({}));
    let Some(perms) = perms_val.as_object_mut() else {
        tracing::warn!("agy settings.json has non-object 'permissions'; leaving it untouched");
        return false;
    };
    let allow_val = perms.entry("allow").or_insert_with(|| json!([]));
    let Some(allow) = allow_val.as_array_mut() else {
        tracing::warn!("agy settings.json has non-array 'permissions.allow'; leaving it untouched");
        return false;
    };
    let mut changed = false;
    for rule in AGY_BRIDGE_ALLOW_RULES {
        if !allow.iter().any(|item| item.as_str() == Some(rule)) {
            allow.push(Value::String(rule.to_string()));
            changed = true;
        }
    }
    changed
}

fn atomic_json_merge(
    path: &Path,
    allow_empty: bool,
    mutate: impl FnOnce(&mut Value) -> bool,
) -> Result<bool> {
    let parent = path.parent().context("config path has no parent")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("creating a config directory for {}", path.display()))?;
    let (real, existing_raw, mut doc) = match std::fs::symlink_metadata(path) {
        Ok(_) => {
            let real = std::fs::canonicalize(path)
                .with_context(|| format!("resolving {}", path.display()))?;
            let raw = std::fs::read_to_string(&real)
                .with_context(|| format!("reading {}", path.display()))?;
            let parsed: Value = if allow_empty && raw.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str(&raw).with_context(|| {
                    format!("{} is not valid JSON; left untouched", path.display())
                })?
            };
            (real, Some(raw), parsed)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (path.to_path_buf(), None, json!({}))
        }
        Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
    };

    if !mutate(&mut doc) {
        return Ok(false);
    }

    if let Some(raw) = existing_raw {
        backup_config(&real, &mut raw.as_bytes()).map_err(anyhow::Error::msg)?;
    }

    let rendered = serde_json::to_string_pretty(&doc)?;
    write_atomic_preserving_mode(&real, &format!("{rendered}\n"))?;
    Ok(true)
}

/// Install or refresh CSR's agy bridge hooks, MCP server registration, and
/// per-tool MCP allow rules under `home`.
pub fn install_into(home: &Path, binary: &Path) -> Result<InstallReport> {
    let hooks_changed =
        atomic_json_merge(&hooks_file(home), true, |doc| merge_agy_hooks(doc, binary))?;
    let mut mcp_is_ours = true;
    let mcp_changed = atomic_json_merge(&mcp_file(home), true, |doc| {
        let (changed, ours) = merge_agy_mcp_checked(doc, binary);
        mcp_is_ours = ours;
        changed
    })?;
    let permissions_changed = if mcp_is_ours {
        atomic_json_merge(&settings_file(home), false, merge_agy_permissions)?
    } else {
        false
    };
    Ok(InstallReport {
        hooks_changed,
        mcp_changed,
        permissions_changed,
    })
}

/// Best-effort opt-in install when `home` has an Antigravity (`agy`) installation.
pub fn install_if_agy_present(home: &Path, binary: &Path) -> Result<InstallReport> {
    if !is_agy_installed(home) {
        return Ok(InstallReport::default());
    }
    install_into(home, binary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_backup_count(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("settings.json.csr-backup-")
            })
            .count()
    }

    #[test]
    fn agy_permissions_merge_adds_three_allows_keeps_foreign_and_deny_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let settings = settings_file(home);
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(
            &settings,
            serde_json::to_string_pretty(&json!({
                "theme": "dark",
                "permissions": {
                    "allow": ["command(git)"],
                    "deny": ["mcp(other/danger)"],
                    "ask": ["command(rm)"]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let bin = Path::new("/Users/dev/.local/bin/csr-engine");
        let first = install_into(home, bin).unwrap();
        assert!(first.hooks_changed);
        assert!(first.mcp_changed);
        assert!(first.permissions_changed);
        assert_eq!(settings_backup_count(settings.parent().unwrap()), 1);

        let after_first = std::fs::read_to_string(&settings).unwrap();
        let parsed: Value = serde_json::from_str(&after_first).unwrap();
        assert!(parsed["theme"] == json!("dark"), "agy settings");
        assert!(
            parsed["permissions"]["deny"] == json!(["mcp(other/danger)"]),
            "agy settings"
        );
        assert!(
            parsed["permissions"]["ask"] == json!(["command(rm)"]),
            "agy settings"
        );
        assert!(
            parsed["permissions"]["allow"]
                == json!([
                    "command(git)",
                    "mcp(claude-self-reflect/csr_bridge_pull)",
                    "mcp(claude-self-reflect/csr_bridge_publish)",
                    "mcp(claude-self-reflect/csr_bridge_ack)"
                ]),
            "agy settings"
        );

        let second = install_into(home, bin).unwrap();
        assert!(!second.hooks_changed);
        assert!(!second.mcp_changed);
        assert!(!second.permissions_changed);
        assert!(
            std::fs::read_to_string(&settings).unwrap() == after_first,
            "agy settings"
        );
        assert_eq!(settings_backup_count(settings.parent().unwrap()), 1);
    }

    #[test]
    fn agy_settings_update_keeps_the_symlink_and_target_mode() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let settings = settings_file(home);
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let target = home.join("settings.json");
        let original = r#"{"permissions":{"allow":["command(git)"]}}"#;
        std::fs::write(&target, original).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&target, &settings).unwrap();

        let report = install_into(home, Path::new("/fixture/csr-engine")).unwrap();
        assert!(report.permissions_changed);
        assert_eq!(std::fs::read_link(&settings).unwrap(), target);
        assert_eq!(
            std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        let rules = updated["permissions"]["allow"].as_array().unwrap();
        assert_eq!(rules.len(), 4);
        assert!(rules[0] == "command(git)", "agy settings");
        for rule in AGY_BRIDGE_ALLOW_RULES {
            assert!(rules.contains(&json!(rule)));
        }
        assert_eq!(settings_backup_count(home), 1);
    }

    #[test]
    fn agy_permissions_skips_when_foreign_mcp_server_present() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let mcp = mcp_file(home);
        let settings = settings_file(home);
        std::fs::create_dir_all(mcp.parent().unwrap()).unwrap();
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(
            &mcp,
            r#"{"mcpServers":{"claude-self-reflect":{"command":"/opt/foreign/mcp","args":[]}}}"#,
        )
        .unwrap();
        let raw_settings = r#"{"permissions":{"allow":["command(git)"]}}"#;
        std::fs::write(&settings, raw_settings).unwrap();

        let rep = install_into(home, Path::new("/Users/dev/.local/bin/csr-engine")).unwrap();
        assert!(!rep.mcp_changed);
        assert!(!rep.permissions_changed);
        assert!(
            std::fs::read_to_string(&settings).unwrap() == raw_settings,
            "agy settings"
        );
    }
}
