//! Retire the CSR status line wrapper during `hook install --apply`.
//!
//! `/csr statusline on` (now gone) rewrote the user's `statusLine.command` to
//! `node "<HOME>/.claude-self-reflect/csr-companion/statusline.cjs" --sh '<original>'`.
//! The pane now reads context and rate-limit figures from the Claude Code mod, so
//! the wrapper has no job left. This module puts the original command back in the
//! settings value `hook install` is already rewriting, then deletes the leftovers.
//!
//! The parsing is a port of `unwrapCommand` / `unquote` in the removed TypeScript companion, the
//! code that wrote the wrapped form and read it back.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// What the settings file held, and what was done about it.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No wrapped status line: nothing to do, nothing to say.
    NotWrapped,
    /// `statusLine.command` now holds this original command.
    Restored(String),
    /// Wrapped, but the original could not be found: settings are left alone.
    Unresolved,
}

/// The kept copy of the settings as they were before `/csr statusline on`.
fn backup_path(home: &Path) -> PathBuf {
    companion_dir(home).join("settings.before-statusline.json")
}

fn companion_dir(home: &Path) -> PathBuf {
    home.join(".claude-self-reflect").join("csr-companion")
}

/// True for a command that runs the CSR wrapper (`IS_WRAPPED` in the TypeScript companion:
/// `csr-companion/statusline.cjs`, `csr-companion/statusline.js` or
/// `csr-pane-statusline.js`).
pub fn is_wrapped(command: &str) -> bool {
    command.contains("csr-companion/statusline.cjs")
        || command.contains("csr-companion/statusline.js")
        || command.contains("csr-pane-statusline.js")
}

/// The command a wrapped one runs: the `--sh` word unquoted, or, in the argv form
/// set up by hand (`node csr-pane-statusline.js <command...>`), the words after
/// the wrapper. None when neither reads back.
pub fn unwrap_command(command: &str) -> Option<String> {
    if let Some(word) = sh_word(command) {
        return unquote(word.trim());
    }
    let (token, rest) = argv_form(command)?;
    if !is_wrapped(token) {
        return None;
    }
    let rest = rest.trim();
    (!rest.is_empty() && rest != "--sh").then(|| rest.to_string())
}

/// Everything after the first whitespace-delimited `--sh`: `/\s--sh\s+([\s\S]*)$/`.
fn sh_word(command: &str) -> Option<&str> {
    for (i, c) in command.char_indices() {
        if !c.is_whitespace() {
            continue;
        }
        let Some(after) = command[i + c.len_utf8()..].strip_prefix("--sh") else {
            continue;
        };
        let trimmed = after.trim_start();
        if trimmed.len() < after.len() {
            return Some(trimmed);
        }
    }
    None
}

/// `/^\s*node\s+("[^"]*"|'[^']*'|\S+)\s+([\s\S]+)$/`: the wrapper token and the
/// text after it, alternatives tried in the regex's order.
fn argv_form(command: &str) -> Option<(&str, &str)> {
    let after_node = command.trim_start().strip_prefix("node")?;
    let body = after_node.trim_start();
    if body.len() == after_node.len() {
        return None;
    }
    let first = body.chars().next()?;
    if first == '"' || first == '\'' {
        if let Some(close) = body[1..].find(first) {
            let (token, rest) = body.split_at(close + 2);
            if let Some(tail) = split_after_space(rest) {
                return Some((token, tail));
            }
        }
    }
    let end = body.find(char::is_whitespace)?;
    let (token, rest) = body.split_at(end);
    split_after_space(rest).map(|tail| (token, tail))
}

/// `\s+([\s\S]+)$` on `rest`: at least one whitespace char, then at least one more
/// char. Returns the text after the leading whitespace run, or the last
/// whitespace char when the run reaches the end (it then trims to nothing).
fn split_after_space(rest: &str) -> Option<&str> {
    let first = rest.chars().next().filter(|c| c.is_whitespace())?;
    let tail = &rest[first.len_utf8()..];
    if tail.is_empty() {
        return None;
    }
    let stripped = tail.trim_start();
    Some(if stripped.is_empty() { tail } else { stripped })
}

/// One shell word back to its text: `'...'` runs, `\`-escapes and bare characters.
/// None for anything else: an open quote, a second word, or an empty result.
pub fn unquote(word: &str) -> Option<String> {
    let chars: Vec<char> = word.chars().collect();
    let mut text = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            let end = chars[i + 1..].iter().position(|&q| q == '\'')? + i + 1;
            text.extend(&chars[i + 1..end]);
            i = end;
        } else if c == '\\' && i + 1 < chars.len() {
            i += 1;
            text.push(chars[i]);
        } else if c.is_whitespace() {
            return None;
        } else {
            text.push(c);
        }
        i += 1;
    }
    (!text.is_empty()).then_some(text)
}

/// The settings' `statusLine.command`, when it is a non-blank string.
fn command_of(settings: &Value) -> Option<&str> {
    settings
        .get("statusLine")?
        .get("command")?
        .as_str()
        .filter(|command| !command.trim().is_empty())
}

/// The command "on" saved, when the kept settings parse and are not wrapped too.
fn backup_command(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(backup_path(home)).ok()?;
    let kept: Value = serde_json::from_str(&text).ok()?;
    command_of(&kept)
        .filter(|command| !is_wrapped(command))
        .map(str::to_string)
}

/// Put the original command back in `settings`. Only `statusLine.command`
/// changes; its other keys stay. The original is read off the wrapped command,
/// else taken from the settings "on" kept.
pub fn restore_in_place(settings: &mut Value, home: &Path) -> Outcome {
    let Some(command) = command_of(settings).filter(|command| is_wrapped(command)) else {
        return Outcome::NotWrapped;
    };
    let Some(original) = unwrap_command(command).or_else(|| backup_command(home)) else {
        return Outcome::Unresolved;
    };
    settings["statusLine"]["command"] = Value::String(original.clone());
    Outcome::Restored(original)
}

/// The line `hook install` prints about the status line, if any. `would` words the
/// dry run, which writes nothing.
pub fn report(outcome: &Outcome, settings_path: &Path, would: bool) -> Option<String> {
    match outcome {
        Outcome::NotWrapped => None,
        Outcome::Restored(original) if would => Some(format!(
            "CSR: --apply would restore your status line to your own command \
             (the CSR wrapper is retired): {original}"
        )),
        Outcome::Restored(original) => Some(format!(
            "CSR: status line restored to your own command \
             (the CSR wrapper is retired): {original}"
        )),
        Outcome::Unresolved => Some(format!(
            "CSR: the status line in {} still runs the retired CSR wrapper and its original \
             command could not be found. Set statusLine.command there to your own command by hand.",
            settings_path.display()
        )),
    }
}

/// True for a regular file; a symlink is never one, so it is never followed.
fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

fn remove_file(path: &Path, failures: &mut Vec<String>) {
    if !is_regular_file(path) {
        return;
    }
    if let Err(e) = std::fs::remove_file(path) {
        failures.push(format!("could not delete {}: {e}", path.display()));
    }
}

/// Delete what "on" left behind: the wrapper copy, the kept settings, and the kept
/// status-line files with their empty folder. Call after the settings write
/// succeeded. Returns one line per failed delete; a failure is never fatal.
pub fn delete_leftovers(home: &Path) -> Vec<String> {
    let mut failures = Vec::new();
    let companion = companion_dir(home);
    remove_file(&companion.join("statusline.cjs"), &mut failures);
    remove_file(&backup_path(home), &mut failures);
    let base = home.join(".claude-self-reflect");
    for keep in [base.join("csr-shifts"), companion] {
        let dir = keep.join("statusline");
        // A symlinked folder is someone's own arrangement: leave it and what it holds.
        if !std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.file_type().is_dir()) {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json") {
                    remove_file(&path, &mut failures);
                }
            }
        }
        // Only an empty folder goes; anything else in it is not ours to remove.
        if let Err(e) = std::fs::remove_dir(&dir) {
            if !matches!(
                e.kind(),
                std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
            ) {
                failures.push(format!("could not delete {}: {e}", dir.display()));
            }
        }
    }
    failures
}
