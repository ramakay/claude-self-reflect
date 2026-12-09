//! Uninstall cleanup for live-bridge hooks and registrations in Codex and agy:
//! - `$CODEX_HOME/hooks.json` (else `~/.codex/hooks.json`): removes ONLY hook
//!   commands invoking `csr-engine companion bridge ...`, preserving every
//!   foreign hook and key byte-equal when none of ours exist.
//! - `~/.gemini/config/hooks.json`: removes ONLY the `"csr-bridge"` hook entry
//!   when its commands invoke `csr-engine`, preserving all foreign hooks.
//! - `~/.gemini/config/mcp_config.json`: removes ONLY the `"claude-self-reflect"`
//!   server when its `command` runs `csr-engine`, preserving all foreign servers.
//! - `~/.gemini/antigravity-cli/settings.json`: removes ONLY the 3 CSR bridge
//!   `mcp(claude-self-reflect/csr_bridge_*)` rules from `permissions.allow`,
//!   preserving all foreign `allow`, `deny`, `ask`, and other keys.
//! - `$CODEX_HOME/config.toml` (else `~/.codex/config.toml`): removes ONLY CSR's
//!   3 `[mcp_servers.claude-self-reflect.tools.csr_bridge_*]` `approval_mode = "approve"`
//!   tables, preserving comments, foreign servers, and custom tool settings.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    codex_config, command_is_csr_engine, edit_json, mcp_entry, mcp_entry_is_ours, read_config,
    write_backup, write_temp, Edited, CONFIG_CAP, MCP_NAME,
};

/// Top-level key CSR writes in `~/.gemini/config/hooks.json`.
pub const AGY_HOOK_KEY: &str = "csr-bridge";

/// Codex's hooks file: `$CODEX_HOME/hooks.json`, else `<home>/.codex/hooks.json`.
fn codex_hooks_path(home: &Path) -> PathBuf {
    match std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("hooks.json"),
        None => home.join(".codex/hooks.json"),
    }
}

/// agy's user-level hooks file: `<home>/.gemini/config/hooks.json`.
fn agy_hooks_path(home: &Path) -> PathBuf {
    home.join(".gemini/config/hooks.json")
}

/// agy's user-level MCP config: `<home>/.gemini/config/mcp_config.json`.
fn agy_mcp_path(home: &Path) -> PathBuf {
    home.join(".gemini/config/mcp_config.json")
}

/// agy's user-level settings/permissions file: `<home>/.gemini/antigravity-cli/settings.json`.
fn agy_settings_path(home: &Path) -> PathBuf {
    crate::bridge::setup_agy::settings_file(home)
}

/// Parse the leading words of a POSIX-quoted hook command line.
fn command_words(command: &str, max: usize) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = command.trim().chars().peekable();
    while words.len() < max {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            break;
        }
        let mut word = String::new();
        while let Some(c) = chars.next_if(|c| !matches!(c, ' ' | '\t')) {
            if c == '\'' || c == '"' {
                loop {
                    match chars.next() {
                        Some(q) if q == c => break,
                        Some(other) => word.push(other),
                        None => return Vec::new(),
                    }
                }
            } else {
                word.push(c);
            }
        }
        words.push(word);
    }
    words
}

/// True when a hook command invokes `<csr-engine> companion bridge ...`.
pub(crate) fn is_csr_bridge_hook_command(command: &str) -> bool {
    let words = command_words(command, 3);
    let [binary, sub1, sub2] = words.as_slice() else {
        return false;
    };
    command_is_csr_engine(binary) && sub1 == "companion" && sub2 == "bridge"
}

/// Remove only CSR bridge hook entries from a Codex `hooks.json` document.
/// Returns the count of removed hook commands.
pub(crate) fn strip_codex_bridge_hooks(doc: &mut Value) -> usize {
    let Some(hooks_obj) = doc.get_mut("hooks").and_then(Value::as_object_mut) else {
        return 0;
    };
    let mut removed = 0usize;
    let mut empty_events = Vec::new();
    for (event, entries_val) in hooks_obj.iter_mut() {
        let Some(entries) = entries_val.as_array_mut() else {
            continue;
        };
        for entry in entries.iter_mut() {
            if let Some(inner) = entry.get_mut("hooks").and_then(Value::as_array_mut) {
                let before = inner.len();
                inner.retain(|h| {
                    !h.get("command")
                        .and_then(Value::as_str)
                        .is_some_and(is_csr_bridge_hook_command)
                });
                removed += before - inner.len();
            }
        }
        entries.retain(|entry| {
            entry
                .get("hooks")
                .and_then(Value::as_array)
                .is_none_or(|inner| !inner.is_empty())
        });
        if entries.is_empty() {
            empty_events.push(event.clone());
        }
    }
    for event in empty_events {
        hooks_obj.remove(&event);
    }
    removed
}

/// True when an agy named hook object (`hooks.json["csr-bridge"]`) contains at
/// least one command invoking `csr-engine companion bridge ...` (and no foreign commands).
fn agy_named_hook_is_ours(entry: &Value) -> bool {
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
                if is_csr_bridge_hook_command(cmd) {
                    saw_ours = true;
                } else {
                    return false;
                }
            }
        }
    }
    saw_ours
}

/// Remove CSR bridge hook entries from `$CODEX_HOME/hooks.json` (or `~/.codex/hooks.json`).
pub(super) fn codex_bridge_hooks_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    let path = codex_hooks_path(home);
    if !apply {
        return match read_config(&path) {
            Ok(None) => true,
            Ok(Some((_, mut doc))) => {
                let n = strip_codex_bridge_hooks(&mut doc);
                if n > 0 {
                    out.push(format!(
                        "codex hooks: would remove {n} CSR bridge hook(s) from {} (backup first)",
                        path.display()
                    ));
                }
                true
            }
            Err(e) => {
                out.push(format!("codex hooks: {e}"));
                false
            }
        };
    }
    let mut removed = 0usize;
    match edit_json(&path, |doc| {
        removed = strip_codex_bridge_hooks(doc);
        removed > 0
    }) {
        Ok(Edited::Missing | Edited::Unchanged) => true,
        Ok(Edited::Written(backup)) => {
            out.push(format!(
                "codex hooks: removed {removed} CSR bridge hook(s) from {} (backup {})",
                path.display(),
                backup.display()
            ));
            true
        }
        Err(e) => {
            out.push(format!("codex hooks: {e}; left untouched"));
            false
        }
    }
}

/// Remove CSR's agy bridge hook (`~/.gemini/config/hooks.json["csr-bridge"]`),
/// agy MCP registration (`~/.gemini/config/mcp_config.json["mcpServers"]["claude-self-reflect"]`),
/// and the 3 CSR bridge MCP allow rules from `~/.gemini/antigravity-cli/settings.json`.
pub(super) fn agy_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    let hooks_ok = agy_hooks_step(home, apply, out);
    let mcp_ok = agy_mcp_step(home, apply, out);
    let perms_ok = agy_permissions_step(home, apply, out);
    hooks_ok && mcp_ok && perms_ok
}

/// Remove ONLY CSR's 3 `mcp(claude-self-reflect/csr_bridge_*)` rules from
/// `permissions.allow`, returning the count removed.
pub(crate) fn strip_agy_bridge_permissions(doc: &mut Value) -> usize {
    let Some(root) = doc.as_object_mut() else {
        return 0;
    };
    let Some(perms) = root.get_mut("permissions").and_then(Value::as_object_mut) else {
        return 0;
    };
    let Some(allow) = perms.get_mut("allow").and_then(Value::as_array_mut) else {
        return 0;
    };
    let before = allow.len();
    allow.retain(|entry| {
        !entry
            .as_str()
            .is_some_and(|rule| crate::bridge::setup_agy::AGY_BRIDGE_ALLOW_RULES.contains(&rule))
    });
    let removed = before - allow.len();
    if removed == 0 {
        return 0;
    }
    if allow.is_empty() {
        perms.remove("allow");
    }
    if perms.is_empty() {
        root.remove("permissions");
    }
    removed
}

fn agy_permissions_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    let path = agy_settings_path(home);
    if !apply {
        return match read_config(&path) {
            Ok(None) => true,
            Ok(Some((_, mut doc))) => {
                let n = strip_agy_bridge_permissions(&mut doc);
                if n > 0 {
                    out.push(format!(
                        "agy permissions: would remove {n} CSR bridge allow rule(s) from {} (backup first)",
                        path.display()
                    ));
                }
                true
            }
            Err(e) => {
                out.push(format!("agy permissions: {e}"));
                false
            }
        };
    }
    let mut removed = 0usize;
    match edit_json(&path, |doc| {
        removed = strip_agy_bridge_permissions(doc);
        removed > 0
    }) {
        Ok(Edited::Missing | Edited::Unchanged) => true,
        Ok(Edited::Written(backup)) => {
            out.push(format!(
                "agy permissions: removed {removed} CSR bridge allow rule(s) from {} (backup {})",
                path.display(),
                backup.display()
            ));
            true
        }
        Err(e) => {
            out.push(format!("agy permissions: {e}; left untouched"));
            false
        }
    }
}

/// Remove CSR's 3 bridge tool approval tables from `$CODEX_HOME/config.toml`
/// (or `<home>/.codex/config.toml`).
pub(super) fn codex_bridge_approvals_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    codex_bridge_approvals_step_at(&codex_config(home), apply, out)
}

pub(super) fn codex_bridge_approvals_step_at(
    path: &Path,
    apply: bool,
    out: &mut Vec<String>,
) -> bool {
    use crate::bridge::setup_codex_approvals::{self, StripApprovals};

    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let meta = match std::fs::metadata(&real) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(e) => {
            out.push(format!(
                "codex approvals: could not read {}: {e}",
                path.display()
            ));
            return false;
        }
    };
    if !meta.is_file() || meta.len() > CONFIG_CAP {
        out.push(format!(
            "codex approvals: {} is not a regular file under 32 MiB",
            path.display()
        ));
        return false;
    }
    let text = match std::fs::read_to_string(&real) {
        Ok(t) => t,
        Err(e) => {
            out.push(format!(
                "codex approvals: could not read {}: {e}",
                path.display()
            ));
            return false;
        }
    };
    let (updated, removed) = match setup_codex_approvals::strip_approvals_text(&text) {
        Ok(StripApprovals::Unchanged) => return true,
        Ok(StripApprovals::InvalidWithoutApprovals) => {
            out.push(format!(
                "codex approvals: skipped {} (invalid TOML, no CSR approval sections)",
                path.display()
            ));
            return true;
        }
        Ok(StripApprovals::Removed { text, count }) => (text, count),
        Err(e) => {
            out.push(format!(
                "codex approvals: {} is not valid TOML ({e}); left untouched",
                path.display()
            ));
            return false;
        }
    };
    if !apply {
        out.push(format!(
            "codex approvals: would remove {removed} CSR bridge tool approval(s) from {} (backup first)",
            path.display()
        ));
        return true;
    }
    let backup = match write_backup(path, &text) {
        Ok(b) => b,
        Err(e) => {
            out.push(format!("codex approvals: {e}; left untouched"));
            return false;
        }
    };
    let tmp = match write_temp(&real, &updated) {
        Ok(t) => t,
        Err(e) => {
            let _ = std::fs::remove_file(&backup);
            out.push(format!("codex approvals: {e}; left untouched"));
            return false;
        }
    };
    if let Err(e) = std::fs::rename(&tmp, &real) {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&backup);
        out.push(format!(
            "codex approvals: could not replace {}: {e}; left untouched",
            real.display()
        ));
        return false;
    }
    out.push(format!(
        "codex approvals: removed {removed} CSR bridge tool approval(s) from {} (backup {})",
        path.display(),
        backup.display()
    ));
    true
}

fn agy_hooks_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    let path = agy_hooks_path(home);
    if !apply {
        return match read_config(&path) {
            Ok(None) => true,
            Ok(Some((_, doc))) => {
                if let Some(entry) = doc.get(AGY_HOOK_KEY) {
                    if agy_named_hook_is_ours(entry) {
                        out.push(format!(
                            "agy hooks: would remove '{AGY_HOOK_KEY}' from {} (backup first)",
                            path.display()
                        ));
                    } else {
                        out.push(format!(
                            "agy hooks: '{AGY_HOOK_KEY}' in {} does not run csr-engine; left in place",
                            path.display()
                        ));
                    }
                }
                true
            }
            Err(e) => {
                out.push(format!("agy hooks: {e}"));
                false
            }
        };
    }
    let mut foreign = false;
    match edit_json(&path, |doc| {
        let Some(obj) = doc.as_object_mut() else {
            return false;
        };
        let Some(entry) = obj.get(AGY_HOOK_KEY) else {
            return false;
        };
        if !agy_named_hook_is_ours(entry) {
            foreign = true;
            return false;
        }
        obj.remove(AGY_HOOK_KEY).is_some()
    }) {
        Ok(Edited::Missing) => true,
        Ok(Edited::Unchanged) => {
            if foreign {
                out.push(format!(
                    "agy hooks: '{AGY_HOOK_KEY}' in {} does not run csr-engine; left in place",
                    path.display()
                ));
            }
            true
        }
        Ok(Edited::Written(backup)) => {
            out.push(format!(
                "agy hooks: removed '{AGY_HOOK_KEY}' from {} (backup {})",
                path.display(),
                backup.display()
            ));
            true
        }
        Err(e) => {
            out.push(format!("agy hooks: {e}; left untouched"));
            false
        }
    }
}

fn agy_mcp_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    let path = agy_mcp_path(home);
    if !apply {
        return match read_config(&path) {
            Ok(None) => true,
            Ok(Some((_, doc))) => {
                if let Some(entry) = mcp_entry(&doc) {
                    if mcp_entry_is_ours(entry) {
                        out.push(format!(
                            "agy mcp: would remove '{MCP_NAME}' from {} (backup first)",
                            path.display()
                        ));
                    } else {
                        out.push(format!(
                            "agy mcp: '{MCP_NAME}' in {} does not run csr-engine; left in place",
                            path.display()
                        ));
                    }
                }
                true
            }
            Err(e) => {
                out.push(format!("agy mcp: {e}"));
                false
            }
        };
    }
    let mut foreign = false;
    match edit_json(&path, |doc| {
        let Some(entry) = mcp_entry(doc) else {
            return false;
        };
        if !mcp_entry_is_ours(entry) {
            foreign = true;
            return false;
        }
        doc.get_mut("mcpServers")
            .and_then(Value::as_object_mut)
            .is_some_and(|servers| servers.remove(MCP_NAME).is_some())
    }) {
        Ok(Edited::Missing) => true,
        Ok(Edited::Unchanged) => {
            if foreign {
                out.push(format!(
                    "agy mcp: '{MCP_NAME}' in {} does not run csr-engine; left in place",
                    path.display()
                ));
            }
            true
        }
        Ok(Edited::Written(backup)) => {
            out.push(format!(
                "agy mcp: removed '{MCP_NAME}' from {} (backup {})",
                path.display(),
                backup.display()
            ));
            true
        }
        Err(e) => {
            out.push(format!("agy mcp: {e}; left untouched"));
            false
        }
    }
}

/// Remove the managed bridge block (`<!-- csr:bridge:start -->` ... `end`) from the global
/// instruction files of Claude Code, Codex and agy, whatever the bridge consent says. Text outside
/// the markers is untouched and a backup copy is written first. Plan-only mode writes nothing.
pub(super) fn instructions_step(home: &Path, apply: bool, out: &mut Vec<String>) -> bool {
    instructions_step_in(
        &crate::bridge::instructions::Targets::resolve(home),
        apply,
        out,
    )
}

pub(super) fn instructions_step_in(
    targets: &crate::bridge::instructions::Targets,
    apply: bool,
    out: &mut Vec<String>,
) -> bool {
    use crate::bridge::{instructions, item::Provider};
    let mut ok = true;
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        for path in targets.of(provider) {
            let has_block =
                std::fs::read_to_string(path).is_ok_and(|text| text.contains(instructions::START));
            if !has_block {
                continue;
            }
            let name = provider.as_str();
            if !apply {
                out.push(format!(
                    "{name} instructions: would remove the CSR bridge block from {} (backup first)",
                    path.display()
                ));
                continue;
            }
            match instructions::remove_block_in(std::slice::from_ref(path)) {
                Ok(_) => out.push(format!(
                    "{name} instructions: removed the CSR bridge block from {} (backup beside it)",
                    path.display()
                )),
                Err(e) => {
                    out.push(format!("{name} instructions: {e}"));
                    ok = false;
                }
            }
        }
    }
    ok
}

/// Absolute `csr-engine` binary path from `~/.gemini/config/mcp_config.json`, if ours.
pub(super) fn agy_registered_binary(home: &Path) -> Option<PathBuf> {
    let Ok(Some((_, doc))) = read_config(&agy_mcp_path(home)) else {
        return None;
    };
    let cmd = mcp_entry(&doc)?.get("command")?.as_str()?;
    (Path::new(cmd).is_absolute() && command_is_csr_engine(cmd)).then(|| PathBuf::from(cmd))
}

#[cfg(test)]
mod instructions_tests {
    use super::*;
    use crate::bridge::instructions::{self, Targets};

    fn throwaway() -> (tempfile::TempDir, Targets) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let targets = Targets {
            claude: vec![home.join(".claude/CLAUDE.md")],
            codex: vec![home.join(".codex/AGENTS.md")],
            agy: vec![home.join(".gemini/GEMINI.md")],
        };
        (tmp, targets)
    }

    #[test]
    fn uninstall_removes_only_the_block_and_plan_mode_writes_nothing() {
        let (_tmp, targets) = throwaway();
        let mut originals = Vec::new();
        for (i, paths) in [&targets.claude, &targets.codex, &targets.agy]
            .into_iter()
            .enumerate()
        {
            let path = &paths[0];
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let original = format!("# rules {i}\nmine\n");
            std::fs::write(path, &original).unwrap();
            instructions::write_block_in(paths).unwrap();
            originals.push(original);
        }
        let with_blocks: Vec<String> = [&targets.claude, &targets.codex, &targets.agy]
            .into_iter()
            .map(|p| std::fs::read_to_string(&p[0]).unwrap())
            .collect();

        let mut out = Vec::new();
        assert!(instructions_step_in(&targets, false, &mut out));
        assert_eq!(out.len(), 3, "{out:?}");
        assert!(out.iter().all(|l| l.contains("would remove")));
        for (paths, text) in [&targets.claude, &targets.codex, &targets.agy]
            .into_iter()
            .zip(&with_blocks)
        {
            assert_eq!(&std::fs::read_to_string(&paths[0]).unwrap(), text);
        }

        let mut out = Vec::new();
        assert!(instructions_step_in(&targets, true, &mut out));
        assert_eq!(out.len(), 3, "{out:?}");
        for (paths, original) in [&targets.claude, &targets.codex, &targets.agy]
            .into_iter()
            .zip(&originals)
        {
            assert_eq!(&std::fs::read_to_string(&paths[0]).unwrap(), original);
        }
        let mut out = Vec::new();
        assert!(instructions_step_in(&targets, true, &mut out));
        assert!(out.is_empty());
    }

    #[test]
    fn a_damaged_block_is_reported_and_left_in_place() {
        let (_tmp, targets) = throwaway();
        let path = &targets.codex[0];
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let broken = format!("{}\nno end\n", instructions::START);
        std::fs::write(path, &broken).unwrap();
        let mut out = Vec::new();
        assert!(!instructions_step_in(&targets, true, &mut out));
        assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
    }
}

#[cfg(test)]
mod tool_approval_cleanup_tests {
    use super::*;
    use crate::bridge::setup_agy;
    use serde_json::json;

    #[test]
    fn uninstall_removes_only_codex_bridge_approvals_keeping_comments_and_other_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let base = "\
# Personal Codex configuration
model = \"gpt-5-codex\"

[mcp_servers.foreign]
command = \"/usr/local/bin/foreign\"

[mcp_servers.claude-self-reflect]
command = \"/usr/local/bin/csr-engine\"

[mcp_servers.claude-self-reflect.tools.store_reflection]
approval_mode = \"prompt\"
";
        // Model approvals from an earlier install followed by a user tool setting.
        let mut fixture = base.to_owned();
        for tool in crate::bridge::setup_codex_approvals::BRIDGE_APPROVED_TOOLS {
            fixture.push_str(&format!(
                "\n[mcp_servers.claude-self-reflect.tools.{tool}]\napproval_mode = \"approve\"\n"
            ));
        }
        std::fs::write(&config, fixture).unwrap();

        // Dry-run leaves the file untouched.
        let before_dry = std::fs::read_to_string(&config).unwrap();
        let mut dry_out = Vec::new();
        assert!(codex_bridge_approvals_step_at(&config, false, &mut dry_out));
        assert_eq!(dry_out.len(), 1);
        assert!(dry_out[0].contains("would remove 3"));
        assert!(
            std::fs::read_to_string(&config).unwrap() == before_dry,
            "preserved bridge configuration"
        );

        // Apply removes only the 3 bridge tool tables and restores the rest cleanly.
        let mut apply_out = Vec::new();
        assert!(codex_bridge_approvals_step_at(
            &config,
            true,
            &mut apply_out
        ));
        assert_eq!(apply_out.len(), 1);
        assert!(apply_out[0].contains("removed 3"));
        assert!(
            std::fs::read_to_string(&config).unwrap() == base,
            "preserved bridge configuration"
        );

        // Second run is a no-op with no new backup.
        let backup_count = || {
            std::fs::read_dir(tmp.path())
                .unwrap()
                .filter(|e| {
                    e.as_ref()
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("config.toml.csr-uninstall-")
                })
                .count()
        };
        assert_eq!(backup_count(), 1);
        let mut second_out = Vec::new();
        assert!(codex_bridge_approvals_step_at(
            &config,
            true,
            &mut second_out
        ));
        assert!(second_out.is_empty());
        assert_eq!(backup_count(), 1);
    }

    #[test]
    fn uninstall_skips_invalid_codex_config_without_approval_sections() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let invalid = "[mcp_servers.foreign\ncommand = \"/tmp/other\"\n";
        std::fs::write(&config, invalid).unwrap();
        for apply in [false, true] {
            let mut out = Vec::new();
            assert!(codex_bridge_approvals_step_at(&config, apply, &mut out));
            assert_eq!(out.len(), 1);
            assert!(out[0].contains("skipped"));
            assert!(
                std::fs::read_to_string(&config).unwrap() == invalid,
                "preserved bridge configuration"
            );
        }
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
    }

    #[test]
    fn uninstall_removes_only_agy_bridge_allow_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let settings = setup_agy::settings_file(home);
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(
            &settings,
            serde_json::to_string_pretty(&json!({
                "theme": "dark",
                "permissions": {
                    "allow": ["command(git)", "mcp(claude-self-reflect/store_reflection)"],
                    "deny": ["mcp(other/danger)"]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let rep =
            setup_agy::install_into(home, Path::new("/Users/dev/.local/bin/csr-engine")).unwrap();
        assert!(rep.permissions_changed);

        let mut dry_out = Vec::new();
        assert!(agy_permissions_step(home, false, &mut dry_out));
        assert_eq!(dry_out.len(), 1);
        assert!(dry_out[0].contains("would remove 3"));

        let mut apply_out = Vec::new();
        assert!(agy_permissions_step(home, true, &mut apply_out));
        assert_eq!(apply_out.len(), 1);
        assert!(apply_out[0].contains("removed 3"));

        let after: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert!(
            after["theme"] == json!("dark"),
            "preserved bridge configuration"
        );
        assert!(
            after["permissions"]["deny"] == json!(["mcp(other/danger)"]),
            "preserved bridge configuration"
        );
        assert!(
            after["permissions"]["allow"]
                == json!(["command(git)", "mcp(claude-self-reflect/store_reflection)"]),
            "preserved bridge configuration"
        );

        let mut second_out = Vec::new();
        assert!(agy_permissions_step(home, true, &mut second_out));
        assert!(second_out.is_empty());
    }
}
