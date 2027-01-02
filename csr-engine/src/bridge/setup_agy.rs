//! Opt-in Antigravity (`agy`) bridge setup:
//! - Merges ONLY the `"csr-bridge"` hook block into `~/.gemini/config/hooks.json`
//!   (backup first, idempotent, preserving every foreign hook byte-equal when
//!   unchanged, never overwriting a foreign `"csr-bridge"` key that does not
//!   run `csr-engine`).
//! - Registers `"claude-self-reflect"` in `~/.gemini/config/mcp_config.json`
//!   (backup first, idempotent, preserving every foreign MCP server and never
//!   overwriting a foreign server with the same name).
//! - Pre-approves the CSR bridge and read-only memory MCP tools in
//!   `~/.gemini/antigravity-cli/settings.json` under `permissions.allow`
//!   (backup first, idempotent, preserving all foreign settings, `deny`,
//!   `ask`, and other `allow` rules).
//!
//! Paired with `uninstall_bridge.rs`, which removes only the entries written here.

use std::{
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::shell::shell_quote;

use super::item::Provider;
use super::setup_codex_approvals::{backup_config, write_atomic_preserving_mode};

/// Top-level hook key CSR owns in `~/.gemini/config/hooks.json`.
pub const AGY_HOOK_KEY: &str = "csr-bridge";

/// MCP server name registered in `~/.gemini/config/mcp_config.json`.
pub const AGY_MCP_NAME: &str = "claude-self-reflect";

/// Uninstall compatibility with releases that did not record a receipt.
pub(crate) const LEGACY_ALLOW_RULES: [&str; 3] = [
    "mcp(claude-self-reflect/csr_bridge_pull)",
    "mcp(claude-self-reflect/csr_bridge_publish)",
    "mcp(claude-self-reflect/csr_bridge_ack)",
];

/// MCP allow rules CSR merges into `~/.gemini/antigravity-cli/settings.json`.
pub const AGY_BRIDGE_ALLOW_RULES: [&str; 19] = [
    LEGACY_ALLOW_RULES[0],
    LEGACY_ALLOW_RULES[1],
    LEGACY_ALLOW_RULES[2],
    "mcp(claude-self-reflect/csr_bridge_take_lead)",
    "mcp(claude-self-reflect/csr_bridge_mute)",
    "mcp(claude-self-reflect/csr_transcript)",
    "mcp(claude-self-reflect/csr_reflect_on_past)",
    "mcp(claude-self-reflect/csr_quick_check)",
    "mcp(claude-self-reflect/search_by_recency)",
    "mcp(claude-self-reflect/get_recent_work)",
    "mcp(claude-self-reflect/get_timeline)",
    "mcp(claude-self-reflect/csr_search_by_file)",
    "mcp(claude-self-reflect/csr_search_by_concept)",
    "mcp(claude-self-reflect/csr_search_insights)",
    "mcp(claude-self-reflect/csr_get_more)",
    "mcp(claude-self-reflect/get_full_conversation)",
    "mcp(claude-self-reflect/get_session_learnings)",
    "mcp(claude-self-reflect/csr_code_graph)",
    "mcp(claude-self-reflect/csr_why)",
];

/// Operator notice printed after `setup` or `companion bridge on` when agy is
/// installed: agy snapshots global `hooks.json` at process start.
pub const AGY_RESTART_NOTICE: &str = "Antigravity (agy) bridge hooks and MCP server registered. Already-running agy sessions must restart to load the new hooks (or run `csr-engine companion bridge join --provider agy --session <id> --cwd <repo>` to enroll manually).";

/// Result of running [`install_into`] or [`install_if_agy_present`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InstallReport {
    pub foreign_server: bool,
    pub hooks_changed: bool,
    pub mcp_changed: bool,
    pub permissions_changed: bool,
}

/// True when `home` appears to have an Antigravity (`agy`) installation/config.
pub fn is_agy_installed(home: &Path) -> bool {
    is_agy_installed_on(home, std::env::var_os("PATH").as_deref())
}

fn is_agy_installed_on(home: &Path, path: Option<&std::ffi::OsStr>) -> bool {
    use std::os::unix::fs::PermissionsExt;
    home.join(".gemini/antigravity-cli").is_dir()
        || path
            .into_iter()
            .flat_map(std::env::split_paths)
            .chain([home.join(".local/bin")])
            .any(|dir| {
                dir.join("agy")
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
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

pub(crate) fn permission_receipt(home: &Path) -> PathBuf {
    crate::companion::paths::Paths::new(home.to_owned())
        .keep
        .join("agy-allow-rules.json")
}

#[path = "setup_agy_transaction.rs"]
mod transaction;
pub(crate) use transaction::{guard_receipt_purge, uninstall};

pub(super) fn permission_lock_path(home: &Path) -> PathBuf {
    home.join(".claude-self-reflect/agy-allow-rules.lock")
}

fn permission_lock(home: &Path, allow_read_only_root: bool) -> Result<Option<std::fs::File>> {
    let path = permission_lock_path(home);
    std::fs::create_dir_all(path.parent().context("missing receipt directory")?)?;
    let lock = match super::run_state::lock(&path) {
        Ok(lock) => lock,
        Err(error)
            if allow_read_only_root
                && error.downcast_ref::<io::Error>().is_some_and(|e| {
                    matches!(
                        e.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
                    )
                })
                && matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound) =>
        {
            eprintln!(
                "Warning: agy setup could not create the data-root lock. Continuing without it."
            );
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    fs2::FileExt::lock_exclusive(&lock)?;
    Ok(Some(lock))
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

fn memory_hook_block(binary: &Path, include_bridge_stop: bool) -> Value {
    let mut hooks = desired_agy_hook_block(binary);
    for (key, arg) in [
        ("SessionStart", "session-start-memory"),
        ("PreInvocation", "pre-invocation-memory"),
    ] {
        hooks[key][0]["command"] = json!(format!(
            "{} companion bridge hook agy {arg}",
            quoted_binary(binary)
        ));
    }
    hooks["PostToolUse"][0]["hooks"][0]["command"] = json!(format!(
        "{} companion bridge hook agy post-tool-use-local",
        quoted_binary(binary)
    ));
    if !include_bridge_stop {
        hooks["Stop"][0]["command"] = json!(format!(
            "{} companion bridge hook agy stop-what-if",
            quoted_binary(binary)
        ));
    }
    hooks
}

fn old_memory_hook_block(binary: &Path) -> Value {
    let mut hooks = memory_hook_block(binary, false);
    hooks
        .as_object_mut()
        .expect("generated hook map")
        .remove("Stop");
    hooks
}

fn reader_hook_block(binary: &Path) -> Value {
    json!({"Stop": memory_hook_block(binary, false)["Stop"]})
}

fn local_memory_block(binary: &Path, reader_on: bool) -> Value {
    if reader_on {
        memory_hook_block(binary, false)
    } else {
        old_memory_hook_block(binary)
    }
}

/// Merge CSR's `"csr-bridge"` hook block into an agy `hooks.json` document.
/// Recognizes the exact nested lifecycle handlers written by 10.1.2.
/// Returns `true` when `doc` changed.
pub fn merge_agy_hooks(doc: &mut Value, binary: &Path) -> bool {
    let Some(obj) = doc.as_object_mut() else {
        return false;
    };
    if let Some(existing) = obj.get(AGY_HOOK_KEY) {
        let legacy = |binary: &Path| {
            let mut block = desired_agy_hook_block(binary);
            for key in ["SessionStart", "PreInvocation", "Stop"] {
                block[key] = json!([{"hooks":block[key]}]);
            }
            block
        };
        if existing != &legacy(binary)
            && existing != &legacy(Path::new("/usr/local/bin/csr-engine"))
        {
            return false;
        }
    }
    obj.insert(AGY_HOOK_KEY.to_string(), desired_agy_hook_block(binary));
    true
}

fn command_path(entry: &Value) -> Option<&Path> {
    let command = entry.get("command")?.as_str()?;
    let unquoted = ['\'', '"']
        .iter()
        .find_map(|q| command.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(command);
    let path = Path::new(unquoted);
    path.is_absolute().then_some(path)
}

pub(crate) fn resolved_command(entry: &Value) -> Option<PathBuf> {
    std::fs::canonicalize(command_path(entry)?).ok()
}

fn merge_agy_mcp_checked(doc: &mut Value, binary: &Path) -> (bool, bool) {
    let Some(root) = doc.as_object_mut() else {
        return (false, false);
    };
    let Some(servers) = root
        .entry("mcpServers")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return (false, false);
    };
    if let Some(entry) = servers.get(AGY_MCP_NAME) {
        return (false, resolved_command(entry).as_deref() == Some(binary));
    }
    servers.insert(AGY_MCP_NAME.into(), json!({"command":binary,"args":[]}));
    (true, true)
}

/// Merge CSR's `"claude-self-reflect"` MCP entry into an agy `mcp_config.json` document.
/// Leaves a foreign server under that name untouched.
/// Returns `true` when `doc` changed.
pub fn merge_agy_mcp(doc: &mut Value, binary: &Path) -> bool {
    merge_agy_mcp_checked(doc, binary).0
}

/// Merge the CSR MCP allow rules into an agy `settings.json`
/// document under `permissions.allow`. Leaves `deny`, `ask`, foreign `allow`
/// entries, and all other keys untouched.
/// Returns `true` when `doc` changed.
pub fn merge_agy_permissions(doc: &mut Value) -> bool {
    merge_permissions_recording(doc, &mut Vec::new())
}

fn merge_permissions_recording(doc: &mut Value, owned: &mut Vec<String>) -> bool {
    if !doc.is_object() {
        *doc = json!({});
    }
    let root = doc.as_object_mut().expect("object ensured");
    let perms_val = root.entry("permissions").or_insert_with(|| json!({}));
    let Some(perms) = perms_val.as_object_mut() else {
        tracing::warn!("agy settings.json has non-object 'permissions'; leaving it untouched");
        return false;
    };
    let allow_rules: Vec<_> = AGY_BRIDGE_ALLOW_RULES
        .into_iter()
        .filter(|rule| {
            !["deny", "ask"].into_iter().any(|policy| {
                perms
                    .get(policy)
                    .and_then(Value::as_array)
                    .is_some_and(|rules| rules.iter().any(|entry| entry.as_str() == Some(rule)))
            })
        })
        .collect();
    let allow_val = perms.entry("allow").or_insert_with(|| json!([]));
    let Some(allow) = allow_val.as_array_mut() else {
        tracing::warn!("agy settings.json has non-array 'permissions.allow'; leaving it untouched");
        return false;
    };
    let mut changed = false;
    for rule in allow_rules {
        if !allow.iter().any(|item| item.as_str() == Some(rule)) {
            allow.push(Value::String(rule.to_string()));
            owned.push(rule.to_owned());
            changed = true;
        }
    }
    changed
}

/// Install the agy integration under the receipt lock.
pub fn install_into(home: &Path, binary: &Path) -> Result<InstallReport> {
    transaction::install(home, binary)
}

/// Register local memory hooks without changing agy MCP registration or permissions.
pub fn install_memory_into(home: &Path, binary: &Path) -> Result<bool> {
    let paths = crate::companion::paths::Paths::new(home.to_path_buf());
    transaction::install_memory(
        home,
        binary,
        crate::companion::neon::native::enabled(&paths, Provider::Agy),
    )
}

/// Register the standalone search server, with no native permission grants.
pub fn install_search_into(home: &Path, binary: &Path) -> Result<bool> {
    transaction::install_search(home, binary)
}

pub(crate) fn remove_memory_from(home: &Path) -> Result<bool> {
    let paths = crate::companion::paths::Paths::new(home.to_path_buf());
    transaction::remove_memory(
        home,
        crate::companion::neon::native::enabled(&paths, Provider::Agy),
    )
}

pub(crate) fn set_reader_hook(home: &Path, binary: &Path, on: bool) -> Result<bool> {
    transaction::set_reader(home, binary, on)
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

    #[test]
    fn search_upgrade_moves_owned_registration_and_preserves_bridge_permissions() {
        let home = tempfile::tempdir().unwrap();
        let previous = home.path().join("old/csr-engine");
        let current = home.path().join("new/csr-engine");
        for binary in [&previous, &current] {
            std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
            std::fs::write(binary, "fixture executable").unwrap();
        }
        install_into(home.path(), &previous).unwrap();
        let permissions = std::fs::read(settings_file(home.path())).unwrap();
        std::fs::remove_file(previous).unwrap();
        assert!(install_search_into(home.path(), &current).unwrap());
        assert!(install_memory_into(home.path(), &current).unwrap());
        assert_eq!(
            std::fs::read(settings_file(home.path())).unwrap(),
            permissions
        );
        let mcp: Value =
            serde_json::from_slice(&std::fs::read(mcp_file(home.path())).unwrap()).unwrap();
        assert_eq!(
            resolved_command(&mcp["mcpServers"][AGY_MCP_NAME]),
            Some(current.canonicalize().unwrap())
        );
        let hooks: Value =
            serde_json::from_slice(&std::fs::read(hooks_file(home.path())).unwrap()).unwrap();
        assert_eq!(
            hooks[AGY_HOOK_KEY],
            memory_hook_block(&current.canonicalize().unwrap(), true)
        );
        assert!(!install_search_into(home.path(), &current).unwrap());
        assert!(!install_memory_into(home.path(), &current).unwrap());
    }
}
