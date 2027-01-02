//! Hook installation — generates or applies Claude Code settings.json hook config.
//!
//! `csr-engine hook install` outputs the JSON config.
//! `csr-engine hook install --apply` auto-patches ~/.claude/settings.json.

use anyhow::Result;

use super::statusline_retire;

/// Handle the install subcommand.
pub fn handle(apply: bool) -> Result<()> {
    let binary_path = std::env::current_exe()?;
    let binary_str = shell_command_path(&binary_path);

    let config = generate_hook_config(&binary_str);

    if apply {
        let notes = apply_to_settings(&config)?;
        if let Some(path) = default_settings_path() {
            println!("Claude Code: local hooks installed in {} for recall, opening recap and edit tracking. Turn them off by removing CSR entries in Claude Code /hooks.", path.display());
        }
        for note in notes {
            println!("{note}");
        }
        println!("{}", serde_json::to_string_pretty(&config)?);
    } else {
        println!("Add the following to your ~/.claude/settings.json:\n");
        println!("{}", serde_json::to_string_pretty(&config)?);
        println!("\nOr run with --apply to auto-patch settings.json.");
        if let Some(note) = statusline_preview() {
            println!("\n{note}");
        }
    }

    Ok(())
}

/// Render the binary path for embedding in a hook command string.
///
/// Every hook entry is a single command string, which Claude Code runs through a
/// POSIX shell — and there `\` is an escape character, not a separator. A Windows
/// path is therefore delivered to the shell as `D:pathtocsr-engine.exe`, which
/// exits 127 with "command not found" before the process starts, so the failure
/// leaves no trace in hook-timing.log either. Forward slashes are accepted both by
/// the shell and by Windows itself. On Unix the separators are left alone, since a
/// backslash there is a legal filename character.
///
/// The result is then shell-quoted: an install under `/Users/me/CSR Tools/bin`
/// would otherwise produce a hook that runs `/Users/me/CSR`, and an apostrophe,
/// semicolon or `$(...)` in the path would change the command outright. Quoting
/// happens after the separator fix so a quoted Windows path keeps its slashes.
fn shell_command_path(binary: &std::path::Path) -> String {
    let rendered = binary.to_string_lossy();
    let normalized = if cfg!(windows) {
        rendered.replace('\\', "/")
    } else {
        rendered.into_owned()
    };
    crate::shell::shell_quote(&normalized)
}

/// Generate the hook configuration JSON (public for testing).
pub fn generate_hook_config_for_test(binary_path: &str) -> serde_json::Value {
    generate_hook_config(binary_path)
}

/// Generate the hook configuration JSON.
fn generate_hook_config(binary_path: &str) -> serde_json::Value {
    serde_json::json!({
        "hooks": {
            "SessionStart": [
                {
                    "matcher": "startup|resume|compact|clear",
                    "hooks": [{"type": "command", "command": format!("{} hook session-start", binary_path)}]
                },
                {
                    "matcher": "startup|resume",
                    "hooks": [{
                        "type": "command",
                        "command": format!("{} hook session-briefing", binary_path),
                        "async": true,
                        "timeout": 150,
                        "statusMessage": "CSR generating session briefing (async)..."
                    }]
                }
            ],
            "SessionEnd": [{
                "hooks": [{"type": "command", "command": format!("{} hook session-end", binary_path)}]
            }],
            "PreCompact": [{
                "hooks": [{"type": "command", "command": format!("{} hook precompact", binary_path)}]
            }],
            "PostCompact": [{
                "hooks": [{"type": "command", "command": format!("{} hook post-compact", binary_path)}]
            }],
            "Stop": [{
                "hooks": [
                    {"type": "command", "command": format!("{} hook stop", binary_path)},
                    {"type": "command", "command": format!("{} hook bridge-wait", binary_path),
                     "asyncRewake": true, "timeout": 86400}
                ]
            }],
            "PostToolUse": [{
                "matcher": "Edit|Write|MultiEdit|NotebookEdit|Bash",
                "hooks": [{"type": "command", "command": format!("{} hook post-tool-use", binary_path)}]
            }],
            "UserPromptSubmit": [{
                "hooks": [{"type": "command", "command": format!("{} hook prompt-submit", binary_path)}]
            }]
        }
    })
}

/// Split a hook command into shell words, undoing the quoting `shell_quote` (and
/// hand-written quoting) produces. Returns None unless the whole command reads
/// as one simple command: an unterminated quote, an unquoted newline, `;`, `&`,
/// `|`, `(`, `)`, a backslash-newline continuation, or a backtick / `$(`
/// substitution (even inside double quotes) means a compound or unreadable
/// line, which the caller must treat as someone else's. `<` and `>` are
/// rejected only in the first two words, so `... hook stop 2>/dev/null` still
/// reads as a CSR invocation.
fn shell_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut chars = command.trim().chars().peekable();
    loop {
        while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        if chars.peek().is_none() {
            return Some(words);
        }
        let mut word = String::new();
        while let Some(c) = chars.next_if(|c| !matches!(c, ' ' | '\t')) {
            match c {
                '\'' => loop {
                    match chars.next()? {
                        '\'' => break,
                        other => word.push(other),
                    }
                },
                '"' => loop {
                    match chars.next()? {
                        '"' => break,
                        '`' => return None,
                        '$' if chars.peek() == Some(&'(') => return None,
                        '\\' => match chars.next()? {
                            escaped @ ('"' | '\\' | '$' | '`') => word.push(escaped),
                            other => {
                                word.push('\\');
                                word.push(other);
                            }
                        },
                        other => word.push(other),
                    }
                },
                '\\' => match chars.next()? {
                    '\n' | '\r' => return None,
                    escaped => word.push(escaped),
                },
                '\n' | '\r' | ';' | '&' | '|' | '(' | ')' | '`' => return None,
                '$' if chars.peek() == Some(&'(') => return None,
                '<' | '>' if words.len() < 2 => return None,
                other => word.push(other),
            }
        }
        words.push(word);
    }
}

/// True for a command that is a single invocation of a csr-engine binary's
/// `hook` subcommand, with the binary path quoted or not. Deliberately narrower than a substring
/// match: a user's `notify.sh` under a claude-self-reflect checkout, or
/// `echo csr-engine down`, is not a CSR hook.
fn is_csr_hook_command(command: &str) -> bool {
    let Some(words) = shell_words(command) else {
        return false;
    };
    let [binary, subcommand, ..] = words.as_slice() else {
        return false;
    };
    let binary = binary.rsplit('/').next().unwrap_or_default();
    matches!(binary, "csr-engine" | "csr-engine.exe") && subcommand == "hook"
}

/// Legacy CSR agent-type hooks carry no command, so they are recognised by the
/// prompt they shipped with.
fn is_csr_agent_hook(hook: &serde_json::Value) -> bool {
    hook.get("type").and_then(|t| t.as_str()) == Some("agent")
        && hook
            .get("prompt")
            .and_then(|p| p.as_str())
            .is_some_and(|prompt| {
                prompt.contains("CSR Episode Analyst") || prompt.contains("session_episode")
            })
}

/// A single nested hook CSR registered, judged narrowly enough to run over
/// event groups CSR never wrote to.
fn is_csr_hook(hook: &serde_json::Value) -> bool {
    hook.get("command")
        .and_then(|c| c.as_str())
        .is_some_and(is_csr_hook_command)
        || is_csr_agent_hook(hook)
}

/// Remove CSR's hooks from each entry of an event group CSR no longer
/// registers. Filters the nested hooks one by one so a user's command and the
/// entry's matcher survive next to CSR's, in either order; an entry goes only
/// when CSR emptied it. Returns true if CSR removed anything and left the group
/// empty.
fn sweep_retired_group(entries: &mut Vec<serde_json::Value>) -> bool {
    let before = entries.len();
    let mut swept = false;
    entries.retain_mut(|entry| {
        let Some(hooks) = entry.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
            return true;
        };
        let had = hooks.len();
        hooks.retain(|hook| !is_csr_hook(hook));
        if hooks.len() == had {
            return true;
        }
        swept = true;
        !hooks.is_empty()
    });
    swept && before > 0 && entries.is_empty()
}

/// Returns true if a settings hook entry was registered by CSR — covers both
/// command-type hooks (matched by command path) and agent-type hooks (matched by
/// prompt content). Used by merge_hook_config to evict stale CSR entries before
/// appending fresh ones. Agent hooks lack a `command` field so the command check
/// alone misses them — a real bug we hit shipping v9.2 (stale agent hook left
/// behind, kept firing ToolUseContext errors).
fn is_csr_entry(entry: &serde_json::Value) -> bool {
    let first_hook = entry
        .get("hooks")
        .and_then(|h| h.as_array())
        .and_then(|arr| arr.first());

    let is_csr_command = first_hook
        .and_then(|h| h.get("command"))
        .and_then(|c| c.as_str())
        .is_some_and(|cmd| cmd.contains("csr-engine") || cmd.contains("claude-self-reflect"));

    let is_csr_agent = first_hook
        .and_then(|h| {
            if h.get("type").and_then(|t| t.as_str()) == Some("agent") {
                h.get("prompt").and_then(|p| p.as_str())
            } else {
                None
            }
        })
        .is_some_and(|prompt| {
            prompt.contains("CSR Episode Analyst") || prompt.contains("session_episode")
        });

    is_csr_command || is_csr_agent
}

/// Merge CSR hook config into existing settings JSON. Removes stale CSR entries,
/// appends fresh ones. Preserves non-CSR hooks (GSD, Moshi, etc).
///
/// Event groups the new config no longer registers (SubagentStop, retired) are
/// swept too: a CSR entry left there would keep spawning the binary on every
/// event. A group is deleted only when that sweep emptied it.
fn merge_hook_config(
    settings: &mut serde_json::Value,
    config: &serde_json::Value,
) -> anyhow::Result<()> {
    if let Some(new_hooks) = config.get("hooks").and_then(|h| h.as_object()) {
        let hooks_obj = settings
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("settings.json is not an object"))?
            .entry("hooks")
            .or_insert_with(|| serde_json::json!({}));

        for (hook_type, entries) in new_hooks {
            if let Some(existing_arr) = hooks_obj.get_mut(hook_type).and_then(|v| v.as_array_mut())
            {
                if hook_type == "Stop" {
                    sweep_retired_group(existing_arr);
                } else {
                    existing_arr.retain(|entry| !is_csr_entry(entry));
                }
                if let Some(new_arr) = entries.as_array() {
                    existing_arr.extend(new_arr.iter().cloned());
                }
            } else {
                hooks_obj[hook_type] = entries.clone();
            }
        }

        if let Some(existing) = hooks_obj.as_object_mut() {
            existing.retain(|hook_type, group| {
                if new_hooks.contains_key(hook_type) {
                    return true;
                }
                let Some(entries) = group.as_array_mut() else {
                    return true;
                };
                !sweep_retired_group(entries)
            });
        }
    }
    Ok(())
}

/// The legacy CSR agent hook, judged for removal: every prompt CSR shipped opens with
/// "You are CSR Episode Analyst". A user's own agent hook that merely mentions
/// `session_episode` or the analyst is not one of CSR's.
fn is_shipped_csr_agent_hook(hook: &serde_json::Value) -> bool {
    hook.get("type").and_then(|t| t.as_str()) == Some("agent")
        && hook
            .get("prompt")
            .and_then(|p| p.as_str())
            .is_some_and(|prompt| {
                prompt
                    .trim_start()
                    .starts_with("You are CSR Episode Analyst")
            })
}

/// Remove every hook CSR registered from `settings`, in every event group, and return how many.
///
/// Judged per nested hook (a single `csr-engine hook ...` command, or a legacy CSR agent hook
/// whose prompt opens as CSR's did), never per entry and never by substring, so a user's hook
/// that sits in the same entry, or whose path merely contains `claude-self-reflect`, stays. An
/// entry goes only when CSR emptied it, an event group only when CSR emptied it, and the `hooks`
/// object only when CSR emptied it. Nothing outside `hooks` is read or changed.
pub fn remove_csr_hooks(settings: &mut serde_json::Value) -> usize {
    let mut removed = 0;
    let mut hooks_emptied = false;
    if let Some(groups) = settings.get_mut("hooks").and_then(|h| h.as_object_mut()) {
        groups.retain(|_, group| {
            let Some(entries) = group.as_array_mut() else {
                return true;
            };
            let mut group_removed = 0;
            entries.retain_mut(|entry| {
                let Some(hooks) = entry.get_mut("hooks").and_then(|h| h.as_array_mut()) else {
                    return true;
                };
                let had = hooks.len();
                hooks.retain(|hook| {
                    !(hook
                        .get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(is_csr_hook_command)
                        || is_shipped_csr_agent_hook(hook))
                });
                group_removed += had - hooks.len();
                hooks.len() == had || !hooks.is_empty()
            });
            removed += group_removed;
            !(group_removed > 0 && entries.is_empty())
        });
        hooks_emptied = removed > 0 && groups.is_empty();
    }
    if hooks_emptied {
        if let Some(object) = settings.as_object_mut() {
            object.remove("hooks");
        }
    }
    removed
}

/// The path of the user settings file under `home`.
fn settings_path_in(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".claude").join("settings.json")
}

/// The settings file hooks are installed into: `~/.claude/settings.json`.
pub fn default_settings_path() -> Option<std::path::PathBuf> {
    dirs::home_dir().map(|home| settings_path_in(&home))
}

/// Every (event, subcommand) pair of CSR `hook ...` commands under `hooks`, a
/// settings `hooks` object or the install config's. Judged per nested command
/// with `is_csr_hook_command`, never by substring: a user's `csr-intent-narrator.sh`
/// next to CSR's Stop hook is not one of CSR's.
fn csr_hook_pairs(
    hooks: Option<&serde_json::Value>,
) -> std::collections::BTreeSet<(String, String)> {
    let mut pairs = std::collections::BTreeSet::new();
    let Some(events) = hooks.and_then(|h| h.as_object()) else {
        return pairs;
    };
    for (event, entries) in events {
        let nested = entries
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.get("hooks").and_then(|h| h.as_array()))
            .flatten();
        for hook in nested {
            let command = hook.get("command").and_then(|c| c.as_str()).unwrap_or("");
            if !is_csr_hook_command(command) {
                continue;
            }
            let subcommand = shell_words(command).and_then(|words| words.get(2).cloned());
            pairs.insert((event.clone(), subcommand.unwrap_or_default()));
        }
    }
    pairs
}

/// The events `hook install` registers that `settings` lacks, sorted. An event
/// counts as missing when any CSR command the install config puts on it is
/// absent (SessionStart carries two). The expected set is read from
/// `generate_hook_config`, so a hook added there is audited without a second list.
pub fn missing_csr_hook_events_in(settings: &serde_json::Value) -> Vec<String> {
    let have = csr_hook_pairs(settings.get("hooks"));
    let config = generate_hook_config("csr-engine");
    let want = csr_hook_pairs(config.get("hooks"));
    let events: std::collections::BTreeSet<String> = want
        .difference(&have)
        .map(|(event, _)| event.clone())
        .collect();
    events.into_iter().collect()
}

/// [`missing_csr_hook_events_in`] for the settings file at `path`. Read-only. A file
/// that does not exist registers nothing, so every event is missing. A file that
/// cannot be read or parsed says nothing: the answer is unknown, reported as none.
pub fn missing_csr_hook_events(path: &std::path::Path) -> Vec<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(|settings| missing_csr_hook_events_in(&settings))
            .unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            missing_csr_hook_events_in(&serde_json::json!({}))
        }
        Err(_) => Vec::new(),
    }
}

/// [`missing_csr_hook_events`] for `~/.claude/settings.json`.
pub fn missing_csr_hook_events_now() -> Vec<String> {
    default_settings_path()
        .map(|path| missing_csr_hook_events(&path))
        .unwrap_or_default()
}

/// Put `hooks_missing` into a status JSON object. Touches no other key, so
/// `healthy` keeps its meaning.
pub fn add_hooks_missing(report: &mut serde_json::Value, missing: &[String]) {
    if let Some(object) = report.as_object_mut() {
        object.insert("hooks_missing".into(), serde_json::json!(missing));
    }
}

/// The one line `telemetry` prints when a hook is missing; None when none is.
pub fn hooks_missing_line(missing: &[String]) -> Option<String> {
    (!missing.is_empty()).then(|| {
        format!(
            "  Hooks   MISSING {} (run `csr-engine hook install --apply`)",
            missing.join(", ")
        )
    })
}

/// What `--apply` would do to a retired CSR status line wrapper, for the dry run.
/// Reads only; an unreadable or non-JSON settings file says nothing here.
fn statusline_preview() -> Option<String> {
    let home = dirs::home_dir()?;
    let path = settings_path_in(&home);
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).ok()?).ok()?;
    let outcome = statusline_retire::restore_in_place(&mut settings, &home);
    statusline_retire::report(&outcome, &path, true)
}

/// Whether the PostToolUse entries in `settings_path` run CSR's
/// `hook post-tool-use` for Bash calls: the matcher selects `Bash` by Claude Code's
/// rules (see `matcher_covers`: every tool, an exact name in a `|`/`,` list, or a regex). A
/// missing or unreadable file, or one without such an entry, is false: the
/// live hook is not recording Bash yet.
pub fn post_tool_use_records_bash(settings_path: &std::path::Path) -> bool {
    let Ok(text) = std::fs::read_to_string(settings_path) else {
        return false;
    };
    let Ok(settings) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    let Some(entries) = settings
        .pointer("/hooks/PostToolUse")
        .and_then(|v| v.as_array())
    else {
        return false;
    };
    entries.iter().any(|entry| {
        let matcher = entry.get("matcher").and_then(|m| m.as_str()).unwrap_or("");
        matcher_covers(matcher, "Bash")
            && entry
                .get("hooks")
                .and_then(|h| h.as_array())
                .is_some_and(|hooks| {
                    hooks.iter().any(|hook| {
                        hook.get("command")
                            .and_then(|c| c.as_str())
                            .is_some_and(is_csr_post_tool_use_command)
                    })
                })
    })
}

/// Does a hook `matcher` select `tool`? Claude Code's rules: `*`, empty or missing match
/// every tool. A matcher of only letters, digits, `_`, `-`, spaces, `,` and `|` is an
/// exact name, or a list of exact names split on `|` or `,` (spaces around a name are
/// ignored). Anything else is a JavaScript regex tested unanchored. Claude Code runs the
/// pattern as JavaScript, but this reads it with Rust's `regex`, which has no lookaround or
/// backreferences: such a pattern does not compile here and counts as not selecting the
/// tool, so the caller waits (the replay stays `pending`). That safe side is deliberate; no
/// second regex engine is added for it.
fn matcher_covers(matcher: &str, tool: &str) -> bool {
    if matcher.is_empty() || matcher == "*" {
        return true;
    }
    let plain = matcher
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|'));
    if plain {
        return matcher.split(['|', ',']).any(|name| name.trim() == tool);
    }
    // JavaScript-only syntax fails to compile here and reads as "does not select the tool".
    regex::Regex::new(matcher).is_ok_and(|re| re.is_match(tool))
}

/// `is_csr_hook_command` narrowed to the `post-tool-use` subcommand.
fn is_csr_post_tool_use_command(command: &str) -> bool {
    is_csr_hook_command(command)
        && shell_words(command)
            .is_some_and(|words| words.get(2).map(String::as_str) == Some("post-tool-use"))
}

/// Apply hook config to ~/.claude/settings.json.
/// Merges new hooks into existing config (does not clobber user hooks).
/// Uses atomic write (write to .tmp then rename) and creates a .bak backup.
///
/// The same read and write also puts a retired CSR status line wrapper's original
/// command back; the leftovers are deleted only once that write has succeeded.
/// Returns the lines to print about the status line.
fn apply_to_settings(config: &serde_json::Value) -> Result<Vec<String>> {
    let home =
        dirs::home_dir().ok_or_else(|| anyhow::anyhow!("cannot determine home directory"))?;
    let settings_path = settings_path_in(&home);

    // Ensure parent directory exists
    if let Some(parent) = settings_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Read existing settings or create new
    let mut settings: serde_json::Value = if settings_path.exists() {
        // Create backup before modification
        let backup_path = settings_path.with_extension("json.bak");
        std::fs::copy(&settings_path, &backup_path)?;

        let content = std::fs::read_to_string(&settings_path)?;
        serde_json::from_str(&content)?
    } else {
        serde_json::json!({})
    };

    // Deep-merge hooks: add CSR hooks without clobbering existing user hooks
    merge_hook_config(&mut settings, config)?;

    // Put the original status line command back if the retired wrapper is still set
    let outcome = statusline_retire::restore_in_place(&mut settings, &home);

    // Atomic write: write to temp file then rename
    let tmp_path = settings_path.with_extension("json.tmp");
    std::fs::write(&tmp_path, serde_json::to_string_pretty(&settings)?)?;
    std::fs::rename(&tmp_path, &settings_path)?;

    let mut notes: Vec<String> = statusline_retire::report(&outcome, &settings_path, false)
        .into_iter()
        .collect();
    if matches!(outcome, statusline_retire::Outcome::Restored(_)) {
        notes.extend(
            statusline_retire::delete_leftovers(&home)
                .into_iter()
                .map(|failure| format!("CSR: {failure}")),
        );
    }
    Ok(notes)
}

#[cfg(test)]
#[path = "install_wait_tests.rs"]
mod wait_tests;
