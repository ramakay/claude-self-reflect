//! Opt-in Codex `hooks.json` installer for the CSR live bridge.
//!
//! Merges ONLY CSR bridge hook entries (`csr-engine companion bridge hook codex ...`)
//! into `$CODEX_HOME/hooks.json` (else `<home>/.codex/hooks.json`), preserving
//! every foreign hook, matcher, event, and top-level key intact. Writes a
//! timestamped backup before modifying an existing file.
//!
//! NEVER writes `~/.codex/.hook-trust` and NEVER bypasses Codex hook trust:
//! prints a one-line notice telling the user Codex will ask once to trust the
//! hook at its next start.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use crate::shell::shell_quote;

/// One-line user notice printed when Codex hooks are installed (never automates trust).
pub const TRUST_NOTICE: &str =
    "Codex will ask once to trust the new CSR PreToolUse hook at its next start.";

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
    let before = doc.clone();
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
        ("PostToolUse", "post-tool-use", Some(".*")),
        ("Stop", "stop", None),
        ("PreToolUse", "pre-tool-use", Some("Bash")),
    ];
    for (event_name, sub_arg, matcher) in specs {
        let arr_val = hooks.entry(event_name).or_insert_with(|| json!([]));
        if !arr_val.is_array() {
            *arr_val = json!([]);
        }
        let groups = arr_val.as_array_mut().expect("event array");
        let entry = csr_bridge_entry(&bin, sub_arg, matcher);
        let suffix = format!(" companion bridge hook codex {sub_arg}");
        let mut found = false;
        for group in groups.iter_mut() {
            if group["matcher"] != entry["matcher"] {
                continue;
            }
            for handler in group["hooks"].as_array_mut().into_iter().flatten() {
                if handler["command"].as_str().is_some_and(|cmd| {
                    cmd.ends_with(&suffix) && crate::uninstall::is_csr_bridge_hook_command(cmd)
                }) {
                    // Keep existing group and handler indices, which are part of the trust key.
                    handler["command"] = entry["hooks"][0]["command"].clone();
                    found = true;
                }
            }
        }
        if !found {
            groups.push(entry);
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

    if !merge_codex_hooks(&mut doc, binary) {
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
