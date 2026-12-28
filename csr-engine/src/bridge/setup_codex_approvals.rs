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

use super::{item::Provider, scope};
use crate::setup::{self, CodexMcpOutcome};

/// MCP server name CSR registers in Codex.
pub const MCP_SERVER_NAME: &str = "claude-self-reflect";

/// Exact 3 bridge tools pre-approved in Codex. Never add write/admin
/// tools such as `store_reflection`, `csr_resolve`, `csr_bridge_take_lead`, or
/// `csr_bridge_mute`.
pub const BRIDGE_APPROVED_TOOLS: [&str; 3] =
    ["csr_bridge_pull", "csr_bridge_publish", "csr_bridge_ack"];

/// Codex per-tool `approval_mode` value that skips interactive prompts.
pub const APPROVAL_MODE_APPROVE: &str = "approve";

/// Outcome of [`ensure_approvals`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalsOutcome {
    /// Appended all 3 bridge tool tables after backing up first.
    Added { backup: PathBuf },
    /// All 3 tools already had entries in `config.toml`; nothing written.
    AlreadyPresent,
    /// Config missing, server missing, server disabled, or unappendable shape.
    Skipped { reason: String },
}

/// Copy the Codex config before asking the CLI to replace the entry.
pub(crate) fn backup_codex_config(config: &Path) -> std::result::Result<Option<PathBuf>, String> {
    let mut source = match std::fs::File::open(config) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not back up {}: {e}", config.display())),
    };
    backup_config(config, &mut source).map(Some)
}

/// Save a private, exclusively created backup beside the config.
pub(super) fn backup_config(
    config: &Path,
    source: &mut impl std::io::Read,
) -> std::result::Result<PathBuf, String> {
    let fail = |e: std::io::Error| format!("could not back up {}: {e}", config.display());
    let name = config.file_name().unwrap_or_default().to_string_lossy();
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    for n in 0..100 {
        let backup_name = if n == 0 {
            format!("{name}.csr-backup-{secs}")
        } else {
            format!("{name}.csr-backup-{secs}-{n}")
        };
        let backup = config.with_file_name(backup_name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&backup)
        {
            Ok(mut out) => {
                if let Err(e) = std::io::copy(source, &mut out).and_then(|_| out.sync_all()) {
                    let _ = std::fs::remove_file(&backup);
                    return Err(fail(e));
                }
                return Ok(backup);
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

/// True when the entry holds nothing but a stdio command, so `codex mcp add` loses nothing.
pub(crate) fn codex_entry_is_bare(entry: &serde_json::Value) -> bool {
    let empty = |v: Option<&serde_json::Value>| match v {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Array(a)) => a.is_empty(),
        Some(serde_json::Value::Object(o)) => o.is_empty(),
        Some(serde_json::Value::String(s)) => s.is_empty(),
        Some(_) => false,
    };
    let Some(transport) = entry.get("transport") else {
        return false;
    };
    transport.get("type").and_then(|t| t.as_str()) == Some("stdio")
        && ["args", "env", "env_vars", "cwd"]
            .iter()
            .all(|k| empty(transport.get(*k)))
        // An allowlist, even an empty one, is a restriction; the add would drop it.
        && entry.get("enabled_tools").is_none_or(|v| v.is_null())
        && [
            "disabled_tools",
            "startup_timeout_sec",
            "tool_timeout_sec",
        ]
        .iter()
        .all(|k| empty(entry.get(*k)))
        && tools_are_bare(entry)
}

/// True when a `codex mcp get --json` entry carries no tool settings other than
/// CSR's own 3 bridge tool approvals (`approval_mode = "approve"`).
fn tools_are_bare(entry: &serde_json::Value) -> bool {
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

pub(super) fn write_atomic_preserving_mode(real: &Path, body: &str) -> Result<()> {
    write_atomic_if(real, body, || Ok(true))?;
    Ok(())
}

pub(super) fn write_atomic_if(
    real: &Path,
    body: &str,
    can_replace: impl FnOnce() -> std::io::Result<bool>,
) -> Result<bool> {
    let name = real
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.toml");
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let existing_perms = match std::fs::metadata(real) {
        Ok(meta) => Some(meta.permissions()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading mode of {}", real.display())),
    };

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
                match can_replace() {
                    Ok(true) => {}
                    other => {
                        let _ = std::fs::remove_file(&tmp);
                        return other
                            .with_context(|| format!("checking config {}", real.display()));
                    }
                }
                if let Err(error) = std::fs::rename(&tmp, real) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(error)
                        .with_context(|| format!("replacing config {}", real.display()));
                }
                return Ok(true);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e).with_context(|| format!("creating temp config {}", tmp.display()));
            }
        }
    }
    anyhow::bail!("could not pick a free temp name beside {}", real.display());
}

fn server_entry(doc: &toml::Value) -> Option<&toml::Value> {
    doc.get("mcp_servers")?.get(MCP_SERVER_NAME)
}

fn custom_approval_setting(server: &toml::Table) -> Option<String> {
    if server.contains_key("default_tools_approval_mode") {
        return Some("default_tools_approval_mode".into());
    }
    let tools = server.get("tools")?;
    let Some(tools) = tools.as_table() else {
        return Some("tools".into());
    };
    for (name, tool) in tools {
        let is_csr_approval = BRIDGE_APPROVED_TOOLS.contains(&name.as_str())
            && tool.as_table().is_some_and(|table| {
                table.len() == 1
                    && table.get("approval_mode").and_then(toml::Value::as_str)
                        == Some(APPROVAL_MODE_APPROVE)
            });
        if !is_csr_approval {
            return Some(format!("tools.{name}"));
        }
    }
    // CSR appends the full set in one write. A partial set may be the user's policy.
    if tools.len() != BRIDGE_APPROVED_TOOLS.len() {
        return Some("tools".into());
    }
    None
}

/// The CLI's JSON omits approval settings and can normalize explicit defaults.
pub(crate) fn repoint_blocker(
    config: &Path,
    can_restore_approvals: bool,
) -> Result<Option<String>> {
    let raw = match std::fs::read_to_string(config) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", config.display())),
    };
    let doc: toml::Value = toml::from_str(&raw)
        .with_context(|| format!("{} is not valid TOML; left untouched", config.display()))?;
    let Some(entry) = server_entry(&doc) else {
        return Ok(None);
    };
    let Some(server) = entry.as_table() else {
        return Ok(Some(format!(
            "MCP server '{MCP_SERVER_NAME}' is not a table"
        )));
    };
    let key = custom_approval_setting(server).or_else(|| {
        server
            .keys()
            .find(|key| *key != "command" && (*key != "tools" || !can_restore_approvals))
            .cloned()
    });
    Ok(key.map(|key| {
        format!(
            "{key} in {} would be dropped by `codex mcp add`",
            config.display()
        )
    }))
}

fn command_matches_binary(command: &str, binary: &Path) -> bool {
    let command = Path::new(command);
    command == binary
        || (command.is_absolute()
            && std::fs::canonicalize(command)
                .ok()
                .zip(std::fs::canonicalize(binary).ok())
                .is_some_and(|(command, binary)| command == binary))
}

/// Append the three approvals only to a CSR server with no user approval policy.
pub fn ensure_approvals(config: &Path, binary: &Path) -> Result<ApprovalsOutcome> {
    ensure_approvals_with(config, binary, || {})
}

fn ensure_approvals_with(
    config: &Path,
    binary: &Path,
    mut before_check: impl FnMut(),
) -> Result<ApprovalsOutcome> {
    if !config.is_file() {
        return Ok(ApprovalsOutcome::Skipped {
            reason: format!("{} does not exist", config.display()),
        });
    }
    let real = std::fs::canonicalize(config)
        .with_context(|| format!("resolving Codex config {}", config.display()))?;
    // Lock a stable sibling inode for other CSR writers. Codex and editors may
    // replace the config without taking that lock, so also compare its bytes
    // after syncing the staged update. An editor can still save between this
    // last comparison and rename, a smaller window than in 10.1.5.
    let mut name = real.file_name().unwrap_or_default().to_os_string();
    name.push(".csr-approvals.lock");
    let lock_path = real.with_file_name(name);
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .with_context(|| format!("opening approvals lock {}", lock_path.display()))?;
    fs2::FileExt::lock_exclusive(&lock)
        .with_context(|| format!("locking approvals for {}", real.display()))?;

    for _ in 0..3 {
        if let Some(outcome) = try_ensure_approvals(config, &real, binary, &mut before_check)? {
            return Ok(outcome);
        }
    }
    anyhow::bail!(
        "{} kept changing during approval setup; left untouched",
        config.display()
    );
}

fn try_ensure_approvals(
    config: &Path,
    real: &Path,
    binary: &Path,
    before_check: impl FnOnce(),
) -> Result<Option<ApprovalsOutcome>> {
    let raw = std::fs::read_to_string(real)
        .with_context(|| format!("reading Codex config {}", config.display()))?;
    let doc: toml::Value = toml::from_str(&raw)
        .with_context(|| format!("{} is not valid TOML; left untouched", config.display()))?;

    let Some(server) = server_entry(&doc).and_then(toml::Value::as_table) else {
        return Ok(Some(ApprovalsOutcome::Skipped {
            reason: format!(
                "MCP server '{MCP_SERVER_NAME}' is not registered in {}",
                config.display()
            ),
        }));
    };
    if server.get("enabled").and_then(toml::Value::as_bool) == Some(false) {
        return Ok(Some(ApprovalsOutcome::Skipped {
            reason: format!(
                "MCP server '{MCP_SERVER_NAME}' is disabled in {}",
                config.display()
            ),
        }));
    }
    if !server
        .get("command")
        .and_then(toml::Value::as_str)
        .is_some_and(|command| command_matches_binary(command, binary))
    {
        return Ok(Some(ApprovalsOutcome::Skipped {
            reason: format!(
                "MCP server '{MCP_SERVER_NAME}' in {} does not run this csr-engine binary",
                config.display()
            ),
        }));
    }
    if let Some(key) = custom_approval_setting(server) {
        return Ok(Some(ApprovalsOutcome::Skipped {
            reason: format!("{key} is configured in {}", config.display()),
        }));
    }
    if server.contains_key("tools") {
        return Ok(Some(ApprovalsOutcome::AlreadyPresent));
    }

    let newline = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let blank = format!("{newline}{newline}");
    let mut updated = raw.clone();
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push_str(newline);
    }
    for tool in BRIDGE_APPROVED_TOOLS {
        if !updated.is_empty() && !updated.ends_with(&blank) {
            updated.push_str(newline);
        }
        updated.push_str(&format!(
            "[mcp_servers.{MCP_SERVER_NAME}.tools.{tool}]{newline}approval_mode = \"{APPROVAL_MODE_APPROVE}\"{newline}"
        ));
    }

    if toml::from_str::<toml::Value>(&updated).is_err() {
        return Ok(Some(ApprovalsOutcome::Skipped {
            reason: format!(
                "existing tools entry for '{MCP_SERVER_NAME}' in {} cannot be extended by text append",
                config.display()
            ),
        }));
    }

    let backup = backup_config(config, &mut raw.as_bytes()).map_err(anyhow::Error::msg)?;
    if write_atomic_if(real, &updated, || {
        before_check();
        if std::fs::canonicalize(config)? != real {
            return Err(std::io::Error::other(
                "config target changed during approval setup",
            ));
        }
        Ok(std::fs::read_to_string(real)? == raw)
    })? {
        return Ok(Some(ApprovalsOutcome::Added { backup }));
    }
    std::fs::remove_file(&backup)
        .with_context(|| format!("removing unused backup {}", backup.display()))?;
    Ok(None)
}

/// Report approval changes and problems without failing vendor setup.
pub(super) fn ensure_with_notice(config: &Path, binary: &Path, mut notice: impl FnMut(&str)) {
    match ensure_approvals(config, binary) {
        Ok(ApprovalsOutcome::Added { backup }) => notice(&format!(
            "Added Codex bridge tool approvals for {} to {} (backup {})",
            BRIDGE_APPROVED_TOOLS.join(", "),
            config.display(),
            backup.display()
        )),
        Ok(ApprovalsOutcome::AlreadyPresent) => {}
        Ok(ApprovalsOutcome::Skipped { reason }) => {
            if config.is_file() {
                notice(&format!("Codex bridge tool approvals skipped: {reason}"));
            }
        }
        Err(err) => notice(&format!(
            "Warning: Codex bridge tool approvals failed. {err:#}"
        )),
    }
}

pub(crate) fn register_for_setup(
    codex: &Path,
    config: Option<&Path>,
    binary: &str,
    timeout: std::time::Duration,
    keep: &Path,
) -> CodexMcpOutcome {
    let allowed = scope::is_provider_enabled(keep, Provider::Codex);
    let outcome = setup::register_codex_mcp(codex, config, binary, timeout, allowed);
    if allowed
        && matches!(
            &outcome,
            CodexMcpOutcome::Registered { .. } | CodexMcpOutcome::AlreadyCurrent
        )
    {
        if let Some(path) = config {
            ensure_with_notice(path, Path::new(binary), |notice| eprintln!("  {notice}"));
        }
    }
    outcome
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

pub(crate) enum StripApprovals {
    Unchanged,
    InvalidWithoutApprovals,
    Removed { text: String, count: usize },
}

/// Remove ONLY CSR's `[mcp_servers.claude-self-reflect.tools.<tool>]` +
/// `approval_mode = "approve"` sections from `raw`, keeping all comments,
/// foreign servers, and custom/non-matching tool sections untouched.
pub(crate) fn strip_approvals_text(raw: &str) -> std::result::Result<StripApprovals, String> {
    let lines: Vec<&str> = raw.split_inclusive('\n').collect();
    let mut in_multiline_at_start = vec![false; lines.len()];
    let mut state = MultilineState::None;
    for (idx, line) in lines.iter().enumerate() {
        in_multiline_at_start[idx] = state != MultilineState::None;
        state = advance_multiline_state(line, state);
    }

    let mut drop = vec![false; lines.len()];
    let mut removed = 0usize;
    let mut saw_approval = false;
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

        saw_approval |= content_indices
            .iter()
            .any(|&idx| !in_multiline_at_start[idx] && is_csr_approve_assignment(lines[idx]));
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

    if let Err(error) = toml::from_str::<toml::Value>(raw) {
        return if saw_approval {
            Err(error.to_string())
        } else {
            Ok(StripApprovals::InvalidWithoutApprovals)
        };
    }
    if removed == 0 {
        return Ok(StripApprovals::Unchanged);
    }

    let out: String = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| (!drop[idx]).then_some(*line))
        .collect();
    toml::from_str::<toml::Value>(&out).map_err(|e| e.to_string())?;
    Ok(StripApprovals::Removed {
        text: out,
        count: removed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const BIN: &str = "/usr/local/bin/csr-engine";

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
    fn concurrent_codex_config_replacement_is_merged_and_backed_up() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = format!("[mcp_servers.claude-self-reflect]\ncommand = {BIN:?}\n");
        let concurrent = format!("# changed by another writer\nmodel = \"custom\"\n{original}");
        std::fs::write(&config, &original).unwrap();

        let replacement = tmp.path().join("replacement.toml");
        std::fs::write(&replacement, &concurrent).unwrap();
        let mut replace = Some(|| std::fs::rename(&replacement, &config).unwrap());
        let outcome = ensure_approvals_with(&config, Path::new(BIN), || {
            if let Some(replace) = replace.take() {
                std::thread::scope(|scope| scope.spawn(replace).join().unwrap());
            }
        })
        .unwrap();

        let ApprovalsOutcome::Added { backup } = outcome else {
            panic!("expected approvals after merging concurrent update");
        };
        let updated = std::fs::read_to_string(&config).unwrap();
        assert!(updated.starts_with(&concurrent));
        assert_eq!(std::fs::read_to_string(backup).unwrap(), concurrent);
        assert_eq!(backup_count(tmp.path()), 1);
        assert_eq!(
            ensure_approvals(&config, Path::new(BIN)).unwrap(),
            ApprovalsOutcome::AlreadyPresent
        );
    }

    #[test]
    fn editor_disabling_the_server_cancels_pending_approvals() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = format!("[mcp_servers.claude-self-reflect]\ncommand = {BIN:?}\n");
        let disabled = format!("{original}enabled = false\n");
        std::fs::write(&config, original).unwrap();
        let outcome = ensure_approvals_with(&config, Path::new(BIN), || {
            std::fs::write(&config, &disabled).unwrap();
        })
        .unwrap();
        assert!(
            matches!(outcome, ApprovalsOutcome::Skipped { reason } if reason.contains("disabled"))
        );
        assert_eq!(std::fs::read_to_string(config).unwrap(), disabled);
        assert_eq!(backup_count(tmp.path()), 0);
    }

    #[test]
    fn repeated_editor_saves_leave_the_latest_policy_active() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = format!("[mcp_servers.claude-self-reflect]\ncommand = {BIN:?}\n");
        std::fs::write(&config, &original).unwrap();
        let mut revision = 0;
        let err = ensure_approvals_with(&config, Path::new(BIN), || {
            revision += 1;
            std::fs::write(&config, format!("# revision {revision}\n{original}")).unwrap();
        })
        .unwrap_err();
        assert!(err.to_string().contains("kept changing"));
        assert_eq!(revision, 3);
        assert_eq!(
            std::fs::read_to_string(config).unwrap(),
            format!("# revision 3\n{original}")
        );
        assert_eq!(backup_count(tmp.path()), 0);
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

        let outcome = ensure_approvals(&config, Path::new(BIN)).unwrap();
        let ApprovalsOutcome::Added { backup } = outcome else {
            panic!("expected approvals to be added");
        };
        assert!(
            std::fs::read_to_string(backup).unwrap() == original,
            "Codex approval settings"
        );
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
            assert!(
                tools_tbl[tool]["approval_mode"].as_str() == Some("approve"),
                "Codex approval settings"
            );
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
            ensure_approvals(&config, Path::new(BIN)).unwrap(),
            ApprovalsOutcome::Added { .. }
        ));
        let after_first = std::fs::read_to_string(&config).unwrap();
        assert_eq!(backup_count(tmp.path()), 1);

        let second = ensure_approvals(&config, Path::new(BIN)).unwrap();
        assert!(
            second == ApprovalsOutcome::AlreadyPresent,
            "Codex approval settings"
        );
        assert!(
            std::fs::read_to_string(&config).unwrap() == after_first,
            "Codex approval settings"
        );
        assert_eq!(backup_count(tmp.path()), 1);
    }

    #[test]
    fn disabled_or_missing_server_is_skipped_with_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let missing_file = tmp.path().join("absent.toml");
        let missing_outcome = ensure_approvals(&missing_file, Path::new(BIN)).unwrap();
        assert!(matches!(
            missing_outcome,
            ApprovalsOutcome::Skipped { ref reason } if reason.contains("does not exist")
        ));

        let no_server = tmp.path().join("no_server.toml");
        let no_server_raw = "[mcp_servers.other]\ncommand = \"/bin/echo\"\n";
        std::fs::write(&no_server, no_server_raw).unwrap();
        let no_server_outcome = ensure_approvals(&no_server, Path::new(BIN)).unwrap();
        assert!(matches!(
            no_server_outcome,
            ApprovalsOutcome::Skipped { ref reason } if reason.contains("not registered")
        ));
        assert!(
            std::fs::read_to_string(&no_server).unwrap() == no_server_raw,
            "Codex approval settings"
        );

        let disabled = tmp.path().join("config.toml");
        let disabled_raw =
            "[mcp_servers.claude-self-reflect]\ncommand = \"/usr/local/bin/csr-engine\"\nenabled = false\n";
        std::fs::write(&disabled, disabled_raw).unwrap();
        let disabled_outcome = ensure_approvals(&disabled, Path::new(BIN)).unwrap();
        assert!(matches!(
            disabled_outcome,
            ApprovalsOutcome::Skipped { ref reason } if reason.contains("disabled")
        ));
        assert!(
            std::fs::read_to_string(&disabled).unwrap() == disabled_raw,
            "Codex approval settings"
        );
        assert_eq!(backup_count(tmp.path()), 0);
    }

    #[test]
    fn codex_json_checks_still_protect_tool_settings_if_exposed() {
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
        assert!(codex_entry_is_bare(&initial_entry));

        let mut fourth_tool = initial_entry.clone();
        fourth_tool["tools"]["store_reflection"] =
            serde_json::json!({ "approval_mode": "approve" });
        assert!(!codex_entry_is_bare(&fourth_tool));

        let mut prompt_mode = initial_entry.clone();
        prompt_mode["tools"]["csr_bridge_pull"]["approval_mode"] = serde_json::json!("prompt");
        assert!(!codex_entry_is_bare(&prompt_mode));

        let mut default_mode = initial_entry.clone();
        default_mode["default_tools_approval_mode"] = serde_json::json!("approve");
        assert!(!codex_entry_is_bare(&default_mode));
    }

    fn fake_codex(dir: &Path, command: &str) -> PathBuf {
        let entry = serde_json::json!({
            "name": MCP_SERVER_NAME,
            "enabled": true,
            "disabled_reason": null,
            "transport": {
                "type": "stdio",
                "command": command,
                "args": [],
                "env": null,
                "env_vars": [],
                "cwd": null
            },
            "enabled_tools": null,
            "disabled_tools": null,
            "startup_timeout_sec": null,
            "tool_timeout_sec": null
        });
        std::fs::write(dir.join("entry.json"), entry.to_string()).unwrap();
        let d = dir.display();
        let script = format!(
            r#"#!/bin/sh
D='{d}'
case "$2" in
  get)
    cat "$D/entry.json" ;;
  add)
    touch "$D/add.called"
    printf '{{"name":"%s","enabled":true,"disabled_reason":null,"transport":{{"type":"stdio","command":"%s","args":[],"env":null,"env_vars":[],"cwd":null}},"enabled_tools":null,"disabled_tools":null,"startup_timeout_sec":null,"tool_timeout_sec":null}}' "$3" "$5" > "$D/entry.json"
    printf '[mcp_servers.%s]\ncommand = "%s"\n' "$3" "$5" > "$D/config.toml"
    echo "Added global MCP server '$3'." ;;
esac
"#
        );
        let codex = dir.join("codex");
        crate::exec_script::write_executable(&codex, script);
        codex
    }

    const CURRENT: &str =
        "[mcp_servers.claude-self-reflect]\ncommand = \"/usr/local/bin/csr-engine\"\n";
    const OLD: &str = "/old/path/csr-engine";

    #[test]
    fn binary_repoint_with_bridge_tables_succeeds_and_keeps_each_table_once() {
        let _kill = scope::KillSwitchForTest::set(false);
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let config = tmp.path().join("config.toml");
        let codex = fake_codex(tmp.path(), OLD);
        std::fs::write(&config, CURRENT.replace(BIN, OLD)).unwrap();
        ensure_approvals(&config, Path::new(OLD)).unwrap();
        let original = std::fs::read_to_string(&config).unwrap();

        scope::set_enabled(&keep, false, "test", &[Provider::Codex]).unwrap();
        let outcome =
            register_for_setup(&codex, Some(&config), BIN, Duration::from_secs(10), &keep);
        assert!(matches!(outcome, CodexMcpOutcome::LeftAlone { .. }));
        assert!(!tmp.path().join("add.called").exists());
        assert!(
            std::fs::read_to_string(&config).unwrap() == original,
            "Codex approval settings"
        );

        scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
        let outcome =
            register_for_setup(&codex, Some(&config), BIN, Duration::from_secs(10), &keep);
        assert!(matches!(
            outcome,
            CodexMcpOutcome::Registered {
                repointed_from: Some(ref old),
                backup: Some(_),
            } if old == OLD
        ));
        assert!(tmp.path().join("add.called").is_file());

        let final_raw = std::fs::read_to_string(&config).unwrap();
        let parsed: toml::Value = toml::from_str(&final_raw).unwrap();
        let server = &parsed["mcp_servers"][MCP_SERVER_NAME];
        assert!(
            server["command"].as_str() == Some(BIN),
            "Codex approval settings"
        );
        assert_eq!(server["tools"].as_table().unwrap().len(), 3);
        for tool in BRIDGE_APPROVED_TOOLS {
            let header = format!("[mcp_servers.{MCP_SERVER_NAME}.tools.{tool}]");
            assert_eq!(final_raw.matches(&header).count(), 1);
            assert!(
                server["tools"][tool]["approval_mode"].as_str() == Some("approve"),
                "Codex approval settings"
            );
        }
    }

    #[test]
    fn repoint_preserves_toml_settings_absent_from_codex_get() {
        let _kill = scope::KillSwitchForTest::set(false);
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
        let config = tmp.path().join("config.toml");
        let codex = fake_codex(tmp.path(), OLD);
        let prompt = "\n[mcp_servers.claude-self-reflect.tools.csr_bridge_publish]\napproval_mode = \"prompt\"\n";
        for (settings, key) in [
            (
                format!("default_tools_approval_mode = \"prompt\"\n{prompt}"),
                "default_tools_approval_mode",
            ),
            (prompt.to_owned(), "tools.csr_bridge_publish"),
            ("args = []\n".to_owned(), "args"),
        ] {
            let original = format!("{}{settings}", CURRENT.replace(BIN, OLD));
            std::fs::write(&config, &original).unwrap();
            let outcome =
                register_for_setup(&codex, Some(&config), BIN, Duration::from_secs(10), &keep);
            assert!(
                matches!(&outcome, CodexMcpOutcome::LeftAlone { reason, .. } if reason.starts_with(key))
            );
            assert!(!tmp.path().join("add.called").exists());
            assert!(
                std::fs::read_to_string(&config).unwrap() == original,
                "Codex approval settings"
            );
            assert_eq!(backup_count(tmp.path()), 0);
        }
    }

    #[test]
    fn setup_preserves_current_entry_with_server_approval_default() {
        let _kill = scope::KillSwitchForTest::set(false);
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        scope::set_enabled(&keep, true, "test", &[Provider::Codex]).unwrap();
        let config = tmp.path().join("config.toml");
        let codex = fake_codex(tmp.path(), BIN);
        let original = format!("{CURRENT}default_tools_approval_mode = \"prompt\"\n");
        std::fs::write(&config, &original).unwrap();

        assert!(
            register_for_setup(&codex, Some(&config), BIN, Duration::from_secs(10), &keep)
                == CodexMcpOutcome::AlreadyCurrent,
            "Codex approval settings"
        );
        assert!(
            std::fs::read_to_string(&config).unwrap() == original,
            "Codex approval settings"
        );
        assert_eq!(backup_count(tmp.path()), 0);
        assert!(!tmp.path().join("add.called").exists());
    }

    #[test]
    fn setup_needs_active_codex_vendor_consent_to_write_approvals() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let config = tmp.path().join("config.toml");
        let codex = fake_codex(tmp.path(), BIN);
        std::fs::write(&config, CURRENT).unwrap();

        for (on, vendor, killed) in [
            (false, Provider::Codex, false),
            (true, Provider::Claude, false),
            (true, Provider::Codex, true),
        ] {
            let _kill = scope::KillSwitchForTest::set(killed);
            scope::set_enabled(&keep, on, "test", &[vendor]).unwrap();
            assert!(
                register_for_setup(&codex, Some(&config), BIN, Duration::from_secs(10), &keep)
                    == CodexMcpOutcome::AlreadyCurrent,
                "Codex approval settings"
            );
            assert!(
                std::fs::read_to_string(&config).unwrap() == CURRENT,
                "Codex approval settings"
            );
            assert_eq!(backup_count(tmp.path()), 0);
        }
        assert!(!tmp.path().join("add.called").exists());
    }

    #[test]
    fn hand_approved_tool_is_not_duplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        for approval_mode in ["approve", "prompt"] {
            let original = format!(
                "{CURRENT}\n[mcp_servers.{MCP_SERVER_NAME}.tools.csr_bridge_pull]\napproval_mode = \"{approval_mode}\"\n"
            );
            std::fs::write(&config, &original).unwrap();
            let outcome = ensure_approvals(&config, Path::new(BIN)).unwrap();
            assert!(matches!(outcome, ApprovalsOutcome::Skipped { .. }));
            assert!(
                std::fs::read_to_string(&config).unwrap() == original,
                "Codex approval settings"
            );
            assert_eq!(backup_count(tmp.path()), 0);
        }
    }

    #[test]
    fn foreign_server_command_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        for command in ["/tmp/other", "/tmp/other/csr-engine"] {
            let original = CURRENT.replace(BIN, command);
            std::fs::write(&config, &original).unwrap();
            let outcome = ensure_approvals(&config, Path::new(BIN)).unwrap();
            assert!(
                matches!(outcome, ApprovalsOutcome::Skipped { ref reason } if reason.contains("this csr-engine binary"))
            );
            assert!(
                std::fs::read_to_string(&config).unwrap() == original,
                "Codex approval settings"
            );
            assert_eq!(backup_count(tmp.path()), 0);
        }
    }

    #[test]
    fn appended_approvals_preserve_crlf() {
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config.toml");
        let original = CURRENT.replace('\n', "\r\n");
        std::fs::write(&config, &original).unwrap();
        assert!(matches!(
            ensure_approvals(&config, Path::new(BIN)).unwrap(),
            ApprovalsOutcome::Added { .. }
        ));
        let after = std::fs::read_to_string(config).unwrap();
        assert!(after.starts_with(&original));
        assert!(!after.replace("\r\n", "").contains('\n'));
    }
}
