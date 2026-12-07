//! Pre-approve the 3 CSR bridge MCP tools in Codex (`~/.codex/config.toml` or
//! `$CODEX_HOME/config.toml`):
//! - `csr_bridge_pull`
//! - `csr_bridge_publish`
//! - `csr_bridge_ack`
//!
//! Writes per-tool `[mcp_servers.claude-self-reflect.tools.<tool>]` tables with
//! `approval_mode = "approve"` by text append only so existing comments,
//! formatting, and foreign server entries remain byte-equal. Never sets
//! `default_tools_approval_mode`.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// MCP server name CSR registers in Codex.
pub const MCP_SERVER_NAME: &str = "claude-self-reflect";

/// Exact 3 bridge tools pre-approved in Codex and agy. Never add write/admin
/// tools such as `store_reflection`, `csr_resolve`, `csr_bridge_take_lead`, or
/// `csr_bridge_mute`.
pub const BRIDGE_APPROVED_TOOLS: [&str; 3] =
    ["csr_bridge_pull", "csr_bridge_publish", "csr_bridge_ack"];

/// Codex per-tool `approval_mode` value that skips interactive prompts.
pub const APPROVAL_MODE_APPROVE: &str = "approve";

/// Outcome of [`ensure_approvals`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalsOutcome {
    /// Appended one or more missing bridge tool tables after backing up first.
    Added {
        tools: Vec<&'static str>,
        backup: Option<PathBuf>,
    },
    /// All 3 tools already had entries in `config.toml`; nothing written.
    AlreadyPresent,
    /// Config missing, server missing, server disabled, or unappendable shape.
    Skipped { reason: String },
}

/// Copy `config` to a new `config.toml.csr-backup-<unix secs>[-n]` beside it, owner-only.
/// The file is created exclusively, so an earlier backup is never overwritten and a link
/// planted at the name is never followed. None when there is no file to copy.
pub(crate) fn backup_codex_config(config: &Path) -> std::result::Result<Option<PathBuf>, String> {
    if !config.is_file() {
        return Ok(None);
    }
    let fail = |e: std::io::Error| format!("could not back up {}: {e}", config.display());
    let mut source = std::fs::File::open(config).map_err(fail)?;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for n in 0..100 {
        let name = match n {
            0 => format!("config.toml.csr-backup-{secs}"),
            n => format!("config.toml.csr-backup-{secs}-{n}"),
        };
        let backup = config.with_file_name(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&backup)
        {
            Ok(mut out) => {
                std::io::copy(&mut source, &mut out).map_err(fail)?;
                out.sync_all().map_err(fail)?;
                return Ok(Some(backup));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fail(e)),
        }
    }
    Err(format!(
        "could not back up {}: no free backup name",
        config.display()
    ))
}

/// True when a `codex mcp get --json` entry carries no tool settings other than
/// CSR's own 3 bridge tool approvals (`approval_mode = "approve"`).
pub(crate) fn tools_are_bare(entry: &serde_json::Value) -> bool {
    let default_empty = match entry.get("default_tools_approval_mode") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::String(s)) => s.is_empty(),
        Some(_) => false,
    };
    if !default_empty {
        return false;
    }
    match entry.get("tools") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Object(map)) => map.iter().all(|(name, cfg)| {
            if !BRIDGE_APPROVED_TOOLS.contains(&name.as_str()) {
                return false;
            }
            let Some(obj) = cfg.as_object() else {
                return false;
            };
            obj.get("approval_mode").and_then(serde_json::Value::as_str)
                == Some(APPROVAL_MODE_APPROVE)
                && obj.iter().all(|(k, v)| k == "approval_mode" || v.is_null())
        }),
        Some(_) => false,
    }
}

fn write_atomic_preserving_mode(target: &Path, body: &str) -> Result<()> {
    let real = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    let name = real
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let existing_perms = std::fs::metadata(&real).ok().map(|m| m.permissions());

    for n in 0..100u32 {
        let tmp = real.with_file_name(format!(
            ".{name}.csr-{}-{stamp}-{n}.tmp",
            std::process::id()
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
        {
            Ok(mut file) => {
                let write_res = (|| -> std::io::Result<()> {
                    if let Some(perms) = existing_perms {
                        file.set_permissions(perms)?;
                    } else {
                        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
                    }
                    file.write_all(body.as_bytes())?;
                    file.sync_all()
                })();
                if let Err(err) = write_res {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err)
                        .with_context(|| format!("writing temp config {}", tmp.display()));
                }
                if let Err(err) = std::fs::rename(&tmp, &real) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err)
                        .with_context(|| format!("replacing Codex config {}", real.display()));
                }
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e).with_context(|| format!("creating temp config {}", tmp.display()));
            }
        }
    }
    anyhow::bail!("could not pick a free temp name beside {}", real.display());
}

/// Append per-tool `approval_mode = "approve"` tables for any missing CSR
/// bridge tools in `config` (`config.toml`).
///
/// - Text-append only: preserves all comments, whitespace, and foreign servers.
/// - Idempotent: when all 3 tools already have a table, writes nothing and takes
///   no backup.
/// - Skips with a reason when `config` is missing, `[mcp_servers.claude-self-reflect]`
///   is absent, or `enabled = false`.
pub fn ensure_approvals(config: &Path) -> Result<ApprovalsOutcome> {
    if !config.is_file() {
        return Ok(ApprovalsOutcome::Skipped {
            reason: format!("{} does not exist", config.display()),
        });
    }
    let raw = std::fs::read_to_string(config)
        .with_context(|| format!("reading Codex config {}", config.display()))?;
    let doc: toml::Value = toml::from_str(&raw)
        .with_context(|| format!("{} is not valid TOML; left untouched", config.display()))?;

    let Some(server) = doc
        .get("mcp_servers")
        .and_then(toml::Value::as_table)
        .and_then(|servers| servers.get(MCP_SERVER_NAME))
        .and_then(toml::Value::as_table)
    else {
        return Ok(ApprovalsOutcome::Skipped {
            reason: format!(
                "MCP server '{MCP_SERVER_NAME}' is not registered in {}",
                config.display()
            ),
        });
    };

    if server.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
        return Ok(ApprovalsOutcome::Skipped {
            reason: format!(
                "MCP server '{MCP_SERVER_NAME}' is disabled in {}",
                config.display()
            ),
        });
    }

    let existing_tools = match server.get("tools") {
        None => None,
        Some(v) => match v.as_table() {
            Some(t) => Some(t),
            None => {
                return Ok(ApprovalsOutcome::Skipped {
                    reason: format!(
                        "MCP server '{MCP_SERVER_NAME}' has a non-table tools field in {}",
                        config.display()
                    ),
                });
            }
        },
    };

    let missing: Vec<&'static str> = BRIDGE_APPROVED_TOOLS
        .iter()
        .copied()
        .filter(|tool| existing_tools.is_none_or(|t| !t.contains_key(*tool)))
        .collect();
    if missing.is_empty() {
        return Ok(ApprovalsOutcome::AlreadyPresent);
    }

    let mut updated = raw;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    for tool in &missing {
        if !updated.is_empty() && !updated.ends_with("\n\n") {
            updated.push('\n');
        }
        updated.push_str(&format!(
            "[mcp_servers.{MCP_SERVER_NAME}.tools.{tool}]\napproval_mode = \"{APPROVAL_MODE_APPROVE}\"\n"
        ));
    }

    if toml::from_str::<toml::Value>(&updated).is_err() {
        return Ok(ApprovalsOutcome::Skipped {
            reason: format!(
                "existing tools entry for '{MCP_SERVER_NAME}' in {} cannot be extended by text append",
                config.display()
            ),
        });
    }

    let backup = backup_codex_config(config).map_err(anyhow::Error::msg)?;
    write_atomic_preserving_mode(config, &updated)?;
    Ok(ApprovalsOutcome::Added {
        tools: missing,
        backup,
    })
}

/// Best-effort helper for `register_codex_mcp`: logs skips/errors without failing setup.
pub(crate) fn ensure_for_optional_config(config: Option<&Path>) {
    let Some(path) = config else {
        return;
    };
    match ensure_approvals(path) {
        Ok(ApprovalsOutcome::Added { .. } | ApprovalsOutcome::AlreadyPresent) => {}
        Ok(ApprovalsOutcome::Skipped { reason }) => {
            tracing::info!("codex bridge tool approvals skipped: {reason}");
        }
        Err(err) => {
            tracing::warn!("codex bridge tool approvals failed: {err:#}");
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MultilineState {
    None,
    Basic,
    Literal,
}

fn advance_multiline_state(line: &str, mut state: MultilineState) -> MultilineState {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match state {
            MultilineState::Basic => {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i..].starts_with(b"\"\"\"") {
                    let mut quotes = 3;
                    while i + quotes < bytes.len() && bytes[i + quotes] == b'"' && quotes < 5 {
                        quotes += 1;
                    }
                    i += quotes;
                    state = MultilineState::None;
                    continue;
                }
                i += 1;
            }
            MultilineState::Literal => {
                if bytes[i..].starts_with(b"'''") {
                    let mut quotes = 3;
                    while i + quotes < bytes.len() && bytes[i + quotes] == b'\'' && quotes < 5 {
                        quotes += 1;
                    }
                    i += quotes;
                    state = MultilineState::None;
                    continue;
                }
                i += 1;
            }
            MultilineState::None => match bytes[i] {
                b'#' => break,
                b'"' if bytes[i..].starts_with(b"\"\"\"") => {
                    state = MultilineState::Basic;
                    i += 3;
                }
                b'\'' if bytes[i..].starts_with(b"'''") => {
                    state = MultilineState::Literal;
                    i += 3;
                }
                b'"' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == b'\\' {
                            i += 2;
                        } else if bytes[i] == b'"' {
                            i += 1;
                            break;
                        } else {
                            i += 1;
                        }
                    }
                }
                b'\'' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == b'\'' {
                            i += 1;
                            break;
                        }
                        i += 1;
                    }
                }
                _ => i += 1,
            },
        }
    }
    state
}

fn csr_bridge_tool_header(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let val: toml::Value = toml::from_str(line).ok()?;
    let root = val.as_table()?;
    if root.len() != 1 {
        return None;
    }
    let servers = root.get("mcp_servers")?.as_table()?;
    if servers.len() != 1 {
        return None;
    }
    let server = servers.get(MCP_SERVER_NAME)?.as_table()?;
    if server.len() != 1 {
        return None;
    }
    let tools = server.get("tools")?.as_table()?;
    if tools.len() != 1 {
        return None;
    }
    let (tool_name, inner) = tools.iter().next()?;
    let inner_table = inner.as_table()?;
    if !inner_table.is_empty() {
        return None;
    }
    BRIDGE_APPROVED_TOOLS
        .iter()
        .copied()
        .find(|t| *t == tool_name.as_str())
}

fn is_csr_approve_assignment(line: &str) -> bool {
    let Ok(val) = toml::from_str::<toml::Value>(line) else {
        return false;
    };
    let Some(table) = val.as_table() else {
        return false;
    };
    table.len() == 1
        && table.get("approval_mode").and_then(toml::Value::as_str) == Some(APPROVAL_MODE_APPROVE)
}

/// Remove ONLY CSR's `[mcp_servers.claude-self-reflect.tools.<tool>]` +
/// `approval_mode = "approve"` sections from `raw`, keeping all comments,
/// foreign servers, and custom/non-matching tool sections untouched.
pub(crate) fn strip_approvals_text(raw: &str) -> std::result::Result<(String, usize), String> {
    toml::from_str::<toml::Value>(raw).map_err(|e| e.to_string())?;
    if raw.is_empty() {
        return Ok((String::new(), 0));
    }
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let mut in_multiline_at_start = vec![false; lines.len()];
    let mut state = MultilineState::None;
    for (idx, line) in lines.iter().enumerate() {
        in_multiline_at_start[idx] = state != MultilineState::None;
        state = advance_multiline_state(line, state);
    }

    let mut drop = vec![false; lines.len()];
    let mut removed = 0usize;
    let mut i = 0usize;
    while i < lines.len() {
        if in_multiline_at_start[i] || csr_bridge_tool_header(lines[i]).is_none() {
            i += 1;
            continue;
        }
        let mut section_end = i + 1;
        while section_end < lines.len() {
            if !in_multiline_at_start[section_end]
                && lines[section_end].trim_start().starts_with('[')
            {
                break;
            }
            section_end += 1;
        }

        let content_indices: Vec<usize> = ((i + 1)..section_end)
            .filter(|&k| {
                in_multiline_at_start[k]
                    || (!lines[k].trim().is_empty() && !lines[k].trim_start().starts_with('#'))
            })
            .collect();

        if content_indices.len() == 1 {
            let kv_idx = content_indices[0];
            if !in_multiline_at_start[kv_idx] && is_csr_approve_assignment(lines[kv_idx]) {
                drop[i] = true;
                drop[kv_idx] = true;
                for item in drop.iter_mut().take(kv_idx).skip(i + 1) {
                    if lines[i + 1..kv_idx].iter().all(|l| l.trim().is_empty()) {
                        *item = true;
                    }
                }
                if i > 0 && !drop[i - 1] && lines[i - 1].trim().is_empty() {
                    drop[i - 1] = true;
                } else if kv_idx + 1 < lines.len()
                    && !drop[kv_idx + 1]
                    && lines[kv_idx + 1].trim().is_empty()
                {
                    drop[kv_idx + 1] = true;
                }
                removed += 1;
            }
        }
        i = section_end;
    }

    if removed == 0 {
        return Ok((raw.to_string(), 0));
    }

    let out: String = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (!drop[idx]).then_some(*line))
        .collect();
    toml::from_str::<toml::Value>(&out).map_err(|e| e.to_string())?;
    Ok((out, removed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn backup_count(dir: &Path) -> usize {
        std::fs::read_dir(dir)
            .unwrap()
            .filter(|entry| {
                entry
                    .as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("config.toml.csr-backup-")
            })
            .count()
    }

    #[test]
    fn fresh_codex_config_appends_three_tables_preserving_comments_and_foreign_servers() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = "\
# User top-level comment
model = \"gpt-5-codex\"

# Keep foreign MCP untouched
[mcp_servers.foreign_tool]
command = \"/usr/local/bin/foreign\"
args = [\"--serve\"]

[mcp_servers.claude-self-reflect]
command = \"/usr/local/bin/csr-engine\"
";
        std::fs::write(&config, original).unwrap();

        let outcome = ensure_approvals(&config).unwrap();
        let ApprovalsOutcome::Added { tools, backup } = outcome else {
            panic!("expected Added, got {outcome:?}");
        };
        assert_eq!(tools, BRIDGE_APPROVED_TOOLS);
        assert!(backup.is_some());
        assert_eq!(backup_count(tmp.path()), 1);

        let after = std::fs::read_to_string(&config).unwrap();
        assert!(
            after.starts_with(original),
            "existing comments and foreign servers must stay byte-equal"
        );
        let parsed: toml::Value = toml::from_str(&after).unwrap();
        let csr = parsed["mcp_servers"]["claude-self-reflect"]
            .as_table()
            .unwrap();
        assert!(csr.get("default_tools_approval_mode").is_none());
        let tools_tbl = csr["tools"].as_table().unwrap();
        assert_eq!(tools_tbl.len(), 3);
        for tool in BRIDGE_APPROVED_TOOLS {
            assert_eq!(tools_tbl[tool]["approval_mode"].as_str(), Some("approve"));
        }
    }

    #[test]
    fn second_run_is_idempotent_with_no_new_backup() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        std::fs::write(
            &config,
            "[mcp_servers.claude-self-reflect]\ncommand = \"/usr/local/bin/csr-engine\"\n",
        )
        .unwrap();

        assert!(matches!(
            ensure_approvals(&config).unwrap(),
            ApprovalsOutcome::Added { .. }
        ));
        let after_first = std::fs::read_to_string(&config).unwrap();
        assert_eq!(backup_count(tmp.path()), 1);

        let second = ensure_approvals(&config).unwrap();
        assert_eq!(second, ApprovalsOutcome::AlreadyPresent);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), after_first);
        assert_eq!(backup_count(tmp.path()), 1);
    }

    #[test]
    fn disabled_or_missing_server_is_skipped_with_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let missing_file = tmp.path().join("absent.toml");
        let missing_outcome = ensure_approvals(&missing_file).unwrap();
        assert!(matches!(
            missing_outcome,
            ApprovalsOutcome::Skipped { ref reason } if reason.contains("does not exist")
        ));

        let no_server = tmp.path().join("no_server.toml");
        let no_server_raw = "[mcp_servers.other]\ncommand = \"/bin/echo\"\n";
        std::fs::write(&no_server, no_server_raw).unwrap();
        let no_server_outcome = ensure_approvals(&no_server).unwrap();
        assert!(matches!(
            no_server_outcome,
            ApprovalsOutcome::Skipped { ref reason } if reason.contains("not registered")
        ));
        assert_eq!(std::fs::read_to_string(&no_server).unwrap(), no_server_raw);

        let disabled = tmp.path().join("config.toml");
        let disabled_raw =
            "[mcp_servers.claude-self-reflect]\ncommand = \"/usr/local/bin/csr-engine\"\nenabled = false\n";
        std::fs::write(&disabled, disabled_raw).unwrap();
        let disabled_outcome = ensure_approvals(&disabled).unwrap();
        assert!(matches!(
            disabled_outcome,
            ApprovalsOutcome::Skipped { ref reason } if reason.contains("disabled")
        ));
        assert_eq!(std::fs::read_to_string(&disabled).unwrap(), disabled_raw);
        assert_eq!(backup_count(tmp.path()), 0);
    }

    #[test]
    fn binary_repoint_with_bridge_tables_succeeds_and_keeps_each_table_once() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let entry_path = tmp.path().join("entry.json");
        let initial_entry = serde_json::json!({
            "name": "claude-self-reflect",
            "enabled": true,
            "transport": {
                "type": "stdio",
                "command": "/old/csr-engine",
                "args": [],
                "env": null,
                "env_vars": [],
                "cwd": null
            },
            "enabled_tools": null,
            "disabled_tools": null,
            "startup_timeout_sec": null,
            "tool_timeout_sec": null,
            "tools": {
                "csr_bridge_pull": { "approval_mode": "approve", "output_token_limit": null },
                "csr_bridge_publish": { "approval_mode": "approve" },
                "csr_bridge_ack": { "approval_mode": "approve" }
            }
        });
        assert!(crate::setup::codex_entry_is_bare(&initial_entry));

        let mut fourth_tool = initial_entry.clone();
        fourth_tool["tools"]["store_reflection"] =
            serde_json::json!({ "approval_mode": "approve" });
        assert!(!crate::setup::codex_entry_is_bare(&fourth_tool));

        let mut prompt_mode = initial_entry.clone();
        prompt_mode["tools"]["csr_bridge_pull"]["approval_mode"] = serde_json::json!("prompt");
        assert!(!crate::setup::codex_entry_is_bare(&prompt_mode));

        let mut default_mode = initial_entry.clone();
        default_mode["default_tools_approval_mode"] = serde_json::json!("approve");
        assert!(!crate::setup::codex_entry_is_bare(&default_mode));

        std::fs::write(&entry_path, initial_entry.to_string()).unwrap();
        std::fs::write(
            &config,
            "\
# User comment
[mcp_servers.claude-self-reflect]
command = \"/old/csr-engine\"

[mcp_servers.claude-self-reflect.tools.csr_bridge_pull]
approval_mode = \"approve\"

[mcp_servers.claude-self-reflect.tools.csr_bridge_publish]
approval_mode = \"approve\"

[mcp_servers.claude-self-reflect.tools.csr_bridge_ack]
approval_mode = \"approve\"
",
        )
        .unwrap();

        let d = tmp.path().display();
        let script = format!(
            r#"#!/bin/sh
D='{d}'
case "$2" in
  get)
    cat "$D/entry.json" ;;
  add)
    printf '{{"name":"%s","enabled":true,"transport":{{"type":"stdio","command":"%s","args":[],"env":null,"env_vars":[],"cwd":null}},"enabled_tools":null,"disabled_tools":null,"startup_timeout_sec":null,"tool_timeout_sec":null}}' "$3" "$5" > "$D/entry.json"
    printf '[mcp_servers.%s]\ncommand = "%s"\n' "$3" "$5" > "$D/config.toml"
    echo "Added global MCP server '$3'." ;;
esac
"#
        );
        let codex = tmp.path().join("codex");
        crate::exec_script::write_executable(&codex, script);

        let outcome = crate::setup::register_codex_mcp(
            &codex,
            Some(&config),
            "/new/csr-engine",
            Duration::from_secs(10),
        );
        assert!(
            matches!(
                outcome,
                crate::setup::CodexMcpOutcome::Registered {
                    repointed_from: Some(ref old),
                    backup: Some(_),
                } if old == "/old/csr-engine"
            ),
            "{outcome:?}"
        );

        let final_raw = std::fs::read_to_string(&config).unwrap();
        let parsed: toml::Value = toml::from_str(&final_raw).unwrap();
        assert_eq!(
            parsed["mcp_servers"]["claude-self-reflect"]["command"].as_str(),
            Some("/new/csr-engine")
        );
        for tool in BRIDGE_APPROVED_TOOLS {
            let header = format!("[mcp_servers.claude-self-reflect.tools.{tool}]");
            assert_eq!(final_raw.matches(&header).count(), 1, "{final_raw}");
            assert_eq!(
                parsed["mcp_servers"]["claude-self-reflect"]["tools"][tool]["approval_mode"]
                    .as_str(),
                Some("approve")
            );
        }
    }

    #[test]
    fn hand_approved_tool_is_not_duplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        std::fs::write(
            &config,
            "\
[mcp_servers.claude-self-reflect]
command = \"/usr/local/bin/csr-engine\"

[mcp_servers.claude-self-reflect.tools.csr_bridge_pull]
approval_mode = \"approve\"
",
        )
        .unwrap();

        let outcome = ensure_approvals(&config).unwrap();
        let ApprovalsOutcome::Added { tools, .. } = outcome else {
            panic!("expected Added, got {outcome:?}");
        };
        assert_eq!(tools, vec!["csr_bridge_publish", "csr_bridge_ack"]);

        let after = std::fs::read_to_string(&config).unwrap();
        let parsed: toml::Value = toml::from_str(&after).unwrap();
        for tool in BRIDGE_APPROVED_TOOLS {
            let header = format!("[mcp_servers.claude-self-reflect.tools.{tool}]");
            assert_eq!(after.matches(&header).count(), 1, "{after}");
            assert_eq!(
                parsed["mcp_servers"]["claude-self-reflect"]["tools"][tool]["approval_mode"]
                    .as_str(),
                Some("approve")
            );
        }

        // User who explicitly chose "prompt" for one tool keeps their choice without duplication.
        let custom = tmp.path().join("custom.toml");
        std::fs::write(
            &custom,
            "\
[mcp_servers.claude-self-reflect]
command = \"/usr/local/bin/csr-engine\"

[mcp_servers.claude-self-reflect.tools.csr_bridge_pull]
approval_mode = \"prompt\"
",
        )
        .unwrap();
        let custom_outcome = ensure_approvals(&custom).unwrap();
        assert!(matches!(custom_outcome, ApprovalsOutcome::Added { .. }));
        let custom_parsed: toml::Value =
            toml::from_str(&std::fs::read_to_string(&custom).unwrap()).unwrap();
        assert_eq!(
            custom_parsed["mcp_servers"]["claude-self-reflect"]["tools"]["csr_bridge_pull"]
                ["approval_mode"]
                .as_str(),
            Some("prompt")
        );
    }
}
