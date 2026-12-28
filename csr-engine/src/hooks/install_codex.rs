//! Opt-in Codex `hooks.json` installer for the CSR live bridge.
//!
//! Merges ONLY CSR bridge hook entries (`csr-engine companion bridge hook codex ...`)
//! into `$CODEX_HOME/hooks.json` (else `<home>/.codex/hooks.json`), preserving
//! every foreign hook, matcher, event, and top-level key intact. Writes a
//! timestamped backup before modifying an existing file.
//!
//! NEVER writes `~/.codex/.hook-trust` and NEVER bypasses Codex hook trust:
//! reports that new or changed hooks wait for review in Codex.

use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

use crate::shell::shell_quote;

/// One-line user notice printed when Codex hooks are installed (never automates trust).
pub const TRUST_NOTICE: &str = "Codex hooks: waiting for your review in Codex (/hooks).";
pub const MEMORY_TRUST_NOTICE: &str = "waiting for your review in Codex (/hooks)";

/// Read native trust state without accepting or changing it. A matching hash
/// means the registration was reviewed, but does not prove a live session ran it.
pub(crate) fn memory_trust_status(dir: &Path) -> &'static str {
    use sha2::{Digest, Sha256};
    let unknown = "Codex hook trust could not be read; check /hooks";
    let Ok(raw) = std::fs::read(dir.join("hooks.json")) else {
        return unknown;
    };
    let Ok(doc) = serde_json::from_slice::<Value>(&raw) else {
        return unknown;
    };
    let config = match std::fs::read_to_string(dir.join("config.toml")) {
        Ok(raw) => match toml::from_str::<toml::Value>(&raw) {
            Ok(config) => config,
            Err(_) => return unknown,
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return MEMORY_TRUST_NOTICE,
        Err(_) => return unknown,
    };
    if config
        .get("features")
        .and_then(|v| v.get("hooks"))
        .and_then(toml::Value::as_bool)
        == Some(false)
    {
        return "Codex hooks are disabled in its settings";
    }
    let states = config.get("hooks").and_then(|v| v.get("state"));
    for (event, native, local) in [
        ("SessionStart", "session_start", "session-start-memory"),
        (
            "UserPromptSubmit",
            "user_prompt_submit",
            "prompt-submit-memory",
        ),
        ("PostToolUse", "post_tool_use", "post-tool-use-local"),
    ] {
        let Some(groups) = doc["hooks"][event].as_array() else {
            return unknown;
        };
        let mut found = false;
        for (i, group) in groups.iter().enumerate() {
            for (j, handler) in group["hooks"].as_array().into_iter().flatten().enumerate() {
                let Some(command) = handler["command"].as_str() else {
                    continue;
                };
                if !crate::uninstall::is_csr_bridge_hook_command(command)
                    || !command.ends_with(&format!(" hook codex {local}"))
                {
                    continue;
                }
                found = true;
                let key = format!("{}:{native}:{i}:{j}", dir.join("hooks.json").display());
                let Some(state) = states.and_then(|s| s.get(&key)) else {
                    return MEMORY_TRUST_NOTICE;
                };
                if state.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
                    return "Codex local hooks are disabled in /hooks";
                }
                let mut normalized = handler.clone();
                normalized["async"] = json!(false);
                normalized["timeout"] = json!(600);
                let mut identity =
                    json!({"event_name":native,"matcher":group["matcher"],"hooks":[normalized]});
                identity.sort_all_objects();
                let Ok(bytes) = serde_json::to_vec(&identity) else {
                    return unknown;
                };
                let digest: String = Sha256::digest(bytes)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                let hash = format!("sha256:{digest}");
                if state.get("trusted_hash").and_then(toml::Value::as_str) != Some(hash.as_str()) {
                    return MEMORY_TRUST_NOTICE;
                }
            }
        }
        if !found {
            return unknown;
        }
    }
    "Codex local hooks reviewed; start a new session to load them"
}

pub(crate) fn eprint_memory_status() {
    let Some(home) = dirs::home_dir() else { return };
    let dir = codex_home(&home);
    if crate::hooks::host_memory_settings::is_off(
        &crate::companion::private::default_root(),
        crate::bridge::item::Provider::Codex,
    ) {
        eprintln!("Codex local memory: off");
    } else {
        match std::fs::read_to_string(hooks_file(&dir)) {
            Ok(raw) if raw.contains("prompt-submit-memory") => {
                eprintln!("Codex local memory: {}", memory_trust_status(&dir))
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("Codex local memory: hook trust could not be read; check /hooks")
            }
            Ok(raw) if serde_json::from_str::<Value>(&raw).is_err() => {
                eprintln!("Codex local memory: hook trust could not be read; check /hooks")
            }
            _ => {}
        }
    }
}

const EDIT_MATCHER: &str = "^apply_patch$";

fn bridge_registered(doc: &Value) -> bool {
    doc["hooks"]["SessionEnd"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|group| {
            group["hooks"].as_array().into_iter().flatten().any(|hook| {
                hook["command"].as_str().is_some_and(|cmd| {
                    crate::uninstall::is_csr_bridge_hook_command(cmd)
                        && cmd.ends_with(" hook codex session-end")
                })
            })
        })
}

/// Resolve `$CODEX_HOME`, else `<home>/.codex`.
pub fn codex_home(home: &Path) -> PathBuf {
    match std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home.join(".codex"),
    }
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

fn csr_bridge_entry(binary_quoted: &str, event_arg: &str, matcher: Option<&str>) -> Value {
    let cmd = format!("{binary_quoted} companion bridge hook codex {event_arg}");
    match matcher {
        Some(m) => json!({
            "matcher": m,
            "hooks": [{ "type": "command", "command": cmd }]
        }),
        None => json!({
            "hooks": [{ "type": "command", "command": cmd }]
        }),
    }
}

/// Merge CSR's Codex bridge hooks into `doc` in-place, replacing any prior CSR
/// bridge commands while preserving all foreign hooks and top-level keys.
/// Returns `true` when `doc` changed.
pub fn merge_codex_hooks(doc: &mut Value, binary: &Path) -> bool {
    merge_hooks(doc, binary, false, None)
}

fn merge_hooks(
    doc: &mut Value,
    binary: &Path,
    memory_only: bool,
    bridge_active: Option<bool>,
) -> bool {
    let before = doc.clone();
    let broad_matcher = !memory_only || bridge_active.unwrap_or_else(|| bridge_registered(doc));
    if !doc.is_object() {
        *doc = json!({});
    }
    let root = doc.as_object_mut().expect("object ensured");
    let hooks_val = root.entry("hooks").or_insert_with(|| json!({}));
    if !hooks_val.is_object() {
        *hooks_val = json!({});
    }
    let hooks = hooks_val.as_object_mut().expect("hooks object");
    let bin = quoted_binary(binary);

    let specs = [
        ("SessionStart", "session-start", None),
        ("SessionEnd", "session-end", None),
        ("UserPromptSubmit", "prompt-submit", None),
        (
            "PostToolUse",
            "post-tool-use",
            Some(if broad_matcher { ".*" } else { EDIT_MATCHER }),
        ),
        ("Stop", "stop", None),
        ("PreToolUse", "pre-tool-use", Some("Bash")),
        // The compactor's (`companion::codex_compact`): no matcher, so both `manual` and `auto`.
        // Not part of local memory, whose choice names three hooks.
        ("PreCompact", "pre-compact", None),
        ("PostCompact", "post-compact", None),
    ];
    for (event_name, sub_arg, matcher) in specs {
        let local_arg = match event_name {
            "SessionStart" => Some("session-start-memory"),
            "UserPromptSubmit" => Some("prompt-submit-memory"),
            "PostToolUse" => Some("post-tool-use-local"),
            "Stop" => Some("stop-what-if"),
            _ => None,
        };
        if memory_only && local_arg.is_none() {
            continue;
        }
        let arr_val = hooks.entry(event_name).or_insert_with(|| json!([]));
        if !arr_val.is_array() {
            *arr_val = json!([]);
        }
        let groups = arr_val.as_array_mut().expect("event array");
        let entry = csr_bridge_entry(&bin, sub_arg, matcher);
        let memory_entry = local_arg.map(|arg| csr_bridge_entry(&bin, arg, matcher));
        let suffix = format!(" companion bridge hook codex {sub_arg}");
        let memory_suffix = local_arg.map(|arg| format!(" companion bridge hook codex {arg}"));
        let mut found = false;
        for group in groups.iter_mut() {
            if group["matcher"] != entry["matcher"] {
                // A memory-only edit matcher must expand when Bridge is installed.
                let own_edit_group = event_name == "PostToolUse"
                    && matches!(group["matcher"].as_str(), Some(".*" | EDIT_MATCHER))
                    && group["hooks"].as_array().is_some_and(|handlers| {
                        handlers.len() == 1
                            && handlers[0]["command"].as_str().is_some_and(|cmd| {
                                crate::uninstall::is_csr_bridge_hook_command(cmd)
                                    && (cmd.ends_with(&suffix)
                                        || memory_suffix
                                            .as_deref()
                                            .is_some_and(|s| cmd.ends_with(s)))
                            })
                    });
                if !own_edit_group {
                    continue;
                }
                group["matcher"] = entry["matcher"].clone();
            }
            for handler in group["hooks"].as_array_mut().into_iter().flatten() {
                let Some(command) = handler["command"].as_str() else {
                    continue;
                };
                let has_memory = memory_suffix
                    .as_deref()
                    .is_some_and(|suffix| command.ends_with(suffix));
                if (!has_memory && !command.ends_with(&suffix))
                    || !crate::uninstall::is_csr_bridge_hook_command(command)
                {
                    continue;
                }
                // Keep the full Stop hook when adding local memory. Installing the full Bridge
                // later upgrades the reader-only Stop to the existing Bridge event.
                if event_name == "Stop" && memory_only && !has_memory {
                    found = true;
                    continue;
                }
                let desired = if event_name == "Stop" && !memory_only {
                    &entry
                } else if has_memory || memory_only {
                    memory_entry.as_ref().unwrap_or(&entry)
                } else {
                    &entry
                };
                // Keep existing group and handler indices, which are part of the trust key.
                handler["command"] = desired["hooks"][0]["command"].clone();
                found = true;
            }
        }
        if !found {
            groups.push(if memory_only {
                memory_entry.unwrap_or(entry)
            } else {
                entry
            });
        }
    }
    *doc != before
}

/// Codex 0.170 hashes sorted JSON for the normalized TOML hook declaration.
/// The state key contains the source path and both zero-based list indices.
pub(crate) fn guard_trusted(dir: &Path, binary: &Path) -> Result<()> {
    use anyhow::{bail, ensure};
    use sha2::{Digest, Sha256};
    let path = dir.join("hooks.json");
    let hooks: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let canonical = binary.canonicalize()?;
    let expected = csr_bridge_entry(&quoted_binary(&canonical), "pre-tool-use", Some("Bash"));
    let installed = csr_bridge_entry(&quoted_binary(binary), "pre-tool-use", Some("Bash"));
    let groups = hooks["hooks"]["PreToolUse"]
        .as_array()
        .context("missing PreToolUse")?;
    let config: toml::Value = toml::from_str(&std::fs::read_to_string(dir.join("config.toml"))?)?;
    ensure!(
        config
            .get("features")
            .and_then(|f| f.get("hooks"))
            .and_then(toml::Value::as_bool)
            != Some(false),
        "Codex hooks disabled"
    );
    let states = config.get("hooks").and_then(|h| h.get("state"));
    for (i, group) in groups.iter().enumerate() {
        if group["matcher"] != expected["matcher"] {
            continue;
        }
        for (j, handler) in group["hooks"].as_array().into_iter().flatten().enumerate() {
            if handler != &expected["hooks"][0] && handler != &installed["hooks"][0] {
                continue;
            }
            let mut normalized = handler.clone();
            normalized["async"] = json!(false);
            normalized["timeout"] = json!(600);
            let mut identity =
                json!({"event_name":"pre_tool_use","matcher":"Bash","hooks":[normalized]});
            identity.sort_all_objects();
            let digest: String = Sha256::digest(serde_json::to_vec(&identity)?)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let hash = format!("sha256:{digest}");
            let key = format!("{}:pre_tool_use:{i}:{j}", path.display());
            if let Some(state) = states.and_then(|s| s.get(&key)) {
                if state.get("enabled").and_then(toml::Value::as_bool) != Some(false)
                    && state.get("trusted_hash").and_then(toml::Value::as_str)
                        == Some(hash.as_str())
                {
                    return Ok(());
                }
            }
        }
    }
    bail!(
        "missing, modified or untrusted CSR PreToolUse hook for {} in {}",
        binary.display(),
        path.display()
    )
}

/// The file [`install_into`] writes: `<codex_dir>/hooks.json` (setup's bridge notice names it).
pub fn hooks_file(codex_dir: &Path) -> PathBuf {
    codex_dir.join("hooks.json")
}

/// Install or refresh CSR's bridge hooks in `<codex_dir>/hooks.json`.
/// Never touches `.hook-trust`. Returns `Ok(true)` if the file was written.
pub fn install_into(codex_dir: &Path, binary: &Path) -> Result<bool> {
    install_hooks(codex_dir, false, |doc| {
        merge_hooks(doc, binary, false, None)
    })
}

/// Register automatic memory without changing Bridge consent or native trust.
pub fn install_memory_into(codex_dir: &Path, binary: &Path) -> Result<bool> {
    install_hooks(codex_dir, true, |doc| merge_hooks(doc, binary, true, None))
}

pub(crate) fn install_memory_for_setup(
    codex_dir: &Path,
    binary: &Path,
    bridge_active: bool,
    reader_on: bool,
) -> Result<bool> {
    install_hooks(codex_dir, true, |doc| {
        let before = doc.clone();
        merge_hooks(doc, binary, true, Some(bridge_active));
        update_reader_hook(doc, binary, reader_on);
        *doc != before
    })
}

// A full Bridge Stop covers what-if too. Only the independent reader hook
// is added or removed here; foreign and edited handlers are preserved.
fn update_reader_hook(doc: &mut Value, binary: &Path, on: bool) -> bool {
    if !on && doc["hooks"]["Stop"].is_null() {
        return false;
    }
    let before = doc.clone();
    if doc["hooks"].is_null() {
        doc["hooks"] = json!({});
    }
    let events = doc["hooks"].as_object_mut().expect("validated hooks map");
    let groups = events
        .entry("Stop")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .expect("validated Stop list");
    let mut present = false;
    groups.retain_mut(|group| {
        if !group["matcher"].is_null() {
            return true;
        }
        if let Some(handlers) = group["hooks"].as_array_mut() {
            let before = handlers.len();
            handlers.retain(|handler| {
                let Some(command) = handler["command"].as_str() else {
                    return true;
                };
                if !crate::uninstall::is_csr_bridge_hook_command(command) {
                    return true;
                }
                if command.ends_with(" hook codex stop") {
                    present = true;
                }
                if command.ends_with(" hook codex stop-what-if") {
                    if on {
                        present = true;
                    } else if handler == &json!({"type":"command","command":command}) {
                        return false;
                    }
                }
                true
            });
            return before == 0 || !handlers.is_empty();
        }
        true
    });
    if on && !present {
        groups.push(csr_bridge_entry(
            &quoted_binary(binary),
            "stop-what-if",
            None,
        ));
    }
    if groups.is_empty() {
        events.remove("Stop");
    }
    *doc != before
}

pub(crate) fn set_reader_hook(codex_dir: &Path, binary: &Path, on: bool) -> Result<bool> {
    if !on && !hooks_file(codex_dir).try_exists()? {
        return Ok(false);
    }
    install_hooks(codex_dir, true, |doc| update_reader_hook(doc, binary, on))
}

/// Remove the local handlers, or restore their Bridge-only form when that
/// registration also has lifecycle hooks. Leave foreign and edited handlers.
pub(crate) fn remove_memory_from(codex_dir: &Path) -> Result<bool> {
    let path = hooks_file(codex_dir);
    crate::uninstall::bridge_clean::edit_codex_memory(&path, |doc| {
        let combined = bridge_registered(doc);
        let Some(events) = doc.get_mut("hooks").and_then(Value::as_object_mut) else {
            return false;
        };
        let mut changed = false;
        for (event, local, bridge) in [
            ("SessionStart", "session-start-memory", "session-start"),
            ("UserPromptSubmit", "prompt-submit-memory", "prompt-submit"),
            ("PostToolUse", "post-tool-use-local", "post-tool-use"),
        ] {
            let Some(groups) = events.get_mut(event).and_then(Value::as_array_mut) else {
                continue;
            };
            for group in groups.iter_mut() {
                let matcher = group["matcher"].as_str();
                if (event == "PostToolUse" && !matches!(matcher, Some(".*" | EDIT_MATCHER)))
                    || (event != "PostToolUse" && matcher.is_some())
                {
                    continue;
                }
                let Some(handlers) = group["hooks"].as_array_mut() else {
                    continue;
                };
                let suffix = format!(" companion bridge hook codex {local}");
                handlers.retain_mut(|handler| {
                    let Some(command) = handler["command"].as_str() else {
                        return true;
                    };
                    if !command.ends_with(&suffix)
                        || !crate::uninstall::is_csr_bridge_hook_command(command)
                        || handler != &json!({"type":"command","command":command})
                    {
                        return true;
                    }
                    changed = true;
                    if combined {
                        handler["command"] = json!(format!(
                            "{} companion bridge hook codex {bridge}",
                            command.strip_suffix(&suffix).unwrap()
                        ));
                    }
                    combined
                });
            }
            groups.retain(|group| {
                group["hooks"]
                    .as_array()
                    .is_none_or(|handlers| !handlers.is_empty())
            });
            if groups.is_empty() {
                events.remove(event);
            }
        }
        changed
    })
}

fn install_hooks(
    codex_dir: &Path,
    memory_only: bool,
    merge: impl FnOnce(&mut Value) -> bool,
) -> Result<bool> {
    let path = hooks_file(codex_dir);
    std::fs::create_dir_all(codex_dir)
        .with_context(|| format!("creating a config directory for {}", path.display()))?;
    let (existing_raw, mut doc) = if path.exists() {
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let parsed: Value = serde_json::from_str(&raw)
            .with_context(|| format!("{} is not valid JSON; left untouched", path.display()))?;
        (Some(raw), parsed)
    } else {
        (None, json!({}))
    };

    if memory_only {
        ensure!(
            doc.is_object(),
            "{} must contain a JSON object",
            path.display()
        );
        if let Some(hooks) = doc.get("hooks") {
            ensure!(
                hooks.is_object(),
                "{} has an invalid hooks map",
                path.display()
            );
            for event in ["SessionStart", "UserPromptSubmit", "PostToolUse", "Stop"] {
                ensure!(
                    hooks.get(event).is_none_or(Value::is_array),
                    "{} has a non-array {event} entry",
                    path.display()
                );
            }
        }
    }
    if !merge(&mut doc) {
        return Ok(false);
    }

    if let Some(raw) = existing_raw {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let backup = codex_dir.join(format!("hooks.json.csr-backup-{ts}"));
        let _ = std::fs::write(&backup, raw);
    }

    let rendered = serde_json::to_string_pretty(&doc)?;
    let tmp = codex_dir.join(format!(".hooks.json.csr-{}.tmp", std::process::id()));
    std::fs::write(&tmp, format!("{rendered}\n"))
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, &path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(true)
}

/// Best-effort opt-in install for the current user's Codex directory.
pub fn install_if_codex_present(home: &Path, binary: &Path) -> Result<bool> {
    let dir = codex_home(home);
    if !dir.is_dir() {
        return Ok(false);
    }
    install_into(&dir, binary)
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn memory_edit_matcher_expands_with_bridge_and_off_restores_bridge() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let binary = Path::new("/fixture/csr-engine");
        let read = || {
            serde_json::from_str::<Value>(&std::fs::read_to_string(hooks_file(dir)).unwrap())
                .unwrap()
        };
        assert!(install_memory_into(dir, binary).unwrap());
        assert_eq!(read()["hooks"]["PostToolUse"][0]["matcher"], EDIT_MATCHER);
        assert_eq!(memory_trust_status(dir), MEMORY_TRUST_NOTICE);
        assert!(install_into(dir, binary).unwrap());
        assert_eq!(read()["hooks"]["PostToolUse"][0]["matcher"], ".*");
        assert_eq!(read()["hooks"]["PostToolUse"].as_array().unwrap().len(), 1);
        assert!(remove_memory_from(dir).unwrap());
        assert!(!read().to_string().contains("-memory"));
        assert!(read().to_string().contains("post-tool-use"));
        assert!(!remove_memory_from(dir).unwrap());
        assert!(install_memory_into(dir, binary).unwrap());
        assert_eq!(read()["hooks"]["PostToolUse"].as_array().unwrap().len(), 1);
        assert!(install_memory_for_setup(dir, binary, false, true).unwrap());
        assert_eq!(read()["hooks"]["PostToolUse"][0]["matcher"], EDIT_MATCHER);
        assert!(install_into(dir, binary).unwrap());
        assert_eq!(read()["hooks"]["PostToolUse"][0]["matcher"], ".*");
    }
}
