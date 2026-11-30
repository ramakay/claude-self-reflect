//! Opt-in Antigravity (`agy`) bridge setup:
//! - Merges ONLY the `"csr-bridge"` hook block into `~/.gemini/config/hooks.json`
//!   (backup first, idempotent, preserving every foreign hook byte-equal when
//!   unchanged, never overwriting a foreign `"csr-bridge"` key that does not
//!   run `csr-engine`).
//! - Registers `"claude-self-reflect"` in `~/.gemini/config/mcp_config.json`
//!   (backup first, idempotent, preserving every foreign MCP server and never
//!   overwriting a foreign server with the same name).
//!
//! Paired with `uninstall_bridge.rs`, which removes only the entries written here.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::shell::shell_quote;

/// Top-level hook key CSR owns in `~/.gemini/config/hooks.json`.
pub const AGY_HOOK_KEY: &str = "csr-bridge";

/// MCP server name registered in `~/.gemini/config/mcp_config.json`.
pub const AGY_MCP_NAME: &str = "claude-self-reflect";

/// Operator notice printed after `setup` or `companion bridge on` when agy is
/// installed: agy snapshots global `hooks.json` at process start.
pub const AGY_RESTART_NOTICE: &str = "Antigravity (agy) bridge hooks and MCP server registered. Already-running agy sessions must restart to load the new hooks (or run `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>` to enroll manually).";

/// Result of running [`install_into`] or [`install_if_agy_present`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallReport {
    pub hooks_changed: bool,
    pub mcp_changed: bool,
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

/// Merge CSR's `"claude-self-reflect"` MCP entry into an agy `mcp_config.json` document.
/// Leaves a foreign server under that name untouched.
/// Returns `true` when `doc` changed.
pub fn merge_agy_mcp(doc: &mut Value, binary: &Path) -> bool {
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
            return false;
        }
    }
    servers.insert(
        AGY_MCP_NAME.to_string(),
        json!({
            "command": binary.to_string_lossy().into_owned(),
            "args": [],
        }),
    );
    *doc != before
}

fn atomic_json_merge(
    path: &Path,
    backup_prefix: &str,
    mutate: impl FnOnce(&mut Value) -> bool,
) -> Result<bool> {
    let parent = path.parent().context("config path has no parent")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("creating a config directory for {}", path.display()))?;
    let (existing_raw, mut doc) = if path.exists() {
        let raw =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let parsed: Value = if raw.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&raw)
                .with_context(|| format!("{} is not valid JSON; left untouched", path.display()))?
        };
        (Some(raw), parsed)
    } else {
        (None, json!({}))
    };

    if !mutate(&mut doc) {
        return Ok(false);
    }

    if let Some(raw) = existing_raw {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = parent.join(format!("{backup_prefix}.csr-backup-{ts}"));
        let _ = std::fs::write(&backup, raw);
    }

    let rendered = serde_json::to_string_pretty(&doc)?;
    let tmp = parent.join(format!(".{backup_prefix}.csr-{}.tmp", std::process::id()));
    std::fs::write(&tmp, format!("{rendered}\n"))
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(true)
}

/// Install or refresh CSR's agy bridge hooks and MCP server registration under `home`.
pub fn install_into(home: &Path, binary: &Path) -> Result<InstallReport> {
    let hooks_changed = atomic_json_merge(&hooks_file(home), "hooks.json", |doc| {
        merge_agy_hooks(doc, binary)
    })?;
    let mcp_changed = atomic_json_merge(&mcp_file(home), "mcp_config.json", |doc| {
        merge_agy_mcp(doc, binary)
    })?;
    Ok(InstallReport {
        hooks_changed,
        mcp_changed,
    })
}

/// Best-effort opt-in install when `home` has an Antigravity (`agy`) installation.
pub fn install_if_agy_present(home: &Path, binary: &Path) -> Result<InstallReport> {
    if !is_agy_installed(home) {
        return Ok(InstallReport::default());
    }
    install_into(home, binary)
}
