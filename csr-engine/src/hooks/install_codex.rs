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
pub const TRUST_NOTICE: &str = "Codex will ask once to trust the CSR bridge hook at its next start; approve it there (or use `csr-engine companion bridge join`).";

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
    // Strip any older CSR bridge hook commands first so re-running is idempotent.
    crate::uninstall::strip_codex_bridge_hooks(doc);

    let root = doc.as_object_mut().expect("object ensured");
    let hooks_val = root.entry("hooks").or_insert_with(|| json!({}));
    if !hooks_val.is_object() {
        *hooks_val = json!({});
    }
    let hooks = hooks_val.as_object_mut().expect("hooks object");
    let bin = quoted_binary(binary);

    let specs: [(&str, &str, Option<&str>); 4] = [
        ("SessionStart", "session-start", None),
        ("UserPromptSubmit", "prompt-submit", None),
        ("PostToolUse", "post-tool-use", Some(".*")),
        ("Stop", "stop", None),
    ];
    for (event_name, sub_arg, matcher) in specs {
        let arr_val = hooks.entry(event_name).or_insert_with(|| json!([]));
        if !arr_val.is_array() {
            *arr_val = json!([]);
        }
        arr_val
            .as_array_mut()
            .expect("event array")
            .push(csr_bridge_entry(&bin, sub_arg, matcher));
    }
    *doc != before
}

/// Install or refresh CSR's bridge hooks in `<codex_dir>/hooks.json`.
/// Never touches `.hook-trust`. Returns `Ok(true)` if the file was written.
pub fn install_into(codex_dir: &Path, binary: &Path) -> Result<bool> {
    std::fs::create_dir_all(codex_dir)
        .with_context(|| format!("creating {}", codex_dir.display()))?;
    let path = codex_dir.join("hooks.json");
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
