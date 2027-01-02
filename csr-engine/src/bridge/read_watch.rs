//! Non-blocking read-watch scanner for `.env*` and credential-file accesses in worker event logs.

use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;

use super::{
    gates,
    item::{ItemKind, Provider},
    run_state as state, store,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccessKind {
    ConfirmedRead,
    PossibleShellAccess,
}

#[derive(Default)]
pub(super) struct ReadWatch {
    seen: HashSet<(String, String)>,
    pending: Vec<(String, AccessKind, String)>,
    seq: usize,
    sandbox: super::sandbox_watch::SandboxWatch,
}

/// Match `.env*` and common credential-file paths (aligns with `hooks::post_tool_use`).
fn is_sensitive_path(token: &str) -> bool {
    if token.is_empty() || token.len() > 256 || token.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    let name = token.rsplit('/').next().unwrap_or("");
    name == ".env"
        || name.starts_with(".env.")
        || name == ".envrc"
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".p12")
        || matches!(
            name,
            "id_rsa"
                | "id_ed25519"
                | "id_ecdsa"
                | ".npmrc"
                | ".netrc"
                | ".pypirc"
                | "credentials.json"
        )
        || token == ".aws/credentials"
        || token.ends_with("/.aws/credentials")
}

#[derive(Clone, Debug)]
struct ShellTok {
    text: String,
    quoted: bool,
    has_expansion: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Redir {
    None,
    Read,
    Write,
}

fn split_shell_segments(command: &str) -> Option<Vec<Vec<ShellTok>>> {
    let mut segments = Vec::new();
    let mut current = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut has_expansion = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();

    let flush_word = |current: &mut Vec<ShellTok>,
                      word: &mut String,
                      started: &mut bool,
                      quoted: &mut bool,
                      has_expansion: &mut bool| {
        if *started {
            current.push(ShellTok {
                text: std::mem::take(word),
                quoted: *quoted,
                has_expansion: *has_expansion,
            });
            *started = false;
            *quoted = false;
            *has_expansion = false;
        }
    };

    while let Some(c) = chars.next() {
        if c == '\\' && quote != Some('\'') {
            if let Some(next) = chars.next() {
                if next != '\n' {
                    word.push(next);
                    started = true;
                }
            }
            continue;
        }
        if quote == Some(c) {
            quote = None;
            continue;
        }
        if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
            started = true;
            quoted = true;
            continue;
        }
        if quote != Some('\'') && (c == '`' || (c == '$' && chars.peek() == Some(&'('))) {
            has_expansion = true;
        }
        if quote.is_none() && (c.is_whitespace() || matches!(c, ';' | '&' | '|' | '\n')) {
            flush_word(
                &mut current,
                &mut word,
                &mut started,
                &mut quoted,
                &mut has_expansion,
            );
            if matches!(c, ';' | '&' | '|') && chars.peek() == Some(&c) {
                chars.next();
            }
            if matches!(c, ';' | '&' | '|' | '\n') && !current.is_empty() {
                segments.push(std::mem::take(&mut current));
            }
            continue;
        }
        if quote.is_none() && matches!(c, '<' | '>') {
            let redirect_is_fd =
                started && word.bytes().all(|b| b.is_ascii_digit()) && !quoted && !has_expansion;
            if redirect_is_fd {
                word.push(c);
            } else {
                flush_word(
                    &mut current,
                    &mut word,
                    &mut started,
                    &mut quoted,
                    &mut has_expansion,
                );
                word.push(c);
                started = true;
            }
            while chars.peek() == Some(&c) {
                word.push(chars.next().unwrap());
            }
            flush_word(
                &mut current,
                &mut word,
                &mut started,
                &mut quoted,
                &mut has_expansion,
            );
            continue;
        }
        word.push(c);
        started = true;
    }
    if quote.is_some() {
        return None;
    }
    flush_word(
        &mut current,
        &mut word,
        &mut started,
        &mut quoted,
        &mut has_expansion,
    );
    if !current.is_empty() {
        segments.push(current);
    }
    Some(segments)
}

fn redirect_kind(tok: &str) -> Option<(Redir, &str)> {
    let stripped = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    if let Some(rest) = stripped.strip_prefix(">>") {
        Some((Redir::Write, rest))
    } else if let Some(rest) = stripped.strip_prefix('>') {
        Some((Redir::Write, rest))
    } else if let Some(rest) = tok.strip_prefix("&>>") {
        Some((Redir::Write, rest))
    } else if let Some(rest) = tok.strip_prefix("&>") {
        Some((Redir::Write, rest))
    } else if stripped.starts_with("<<<") || stripped.starts_with("<<") {
        Some((Redir::None, ""))
    } else if let Some(rest) = stripped.strip_prefix('<') {
        Some((Redir::Read, rest))
    } else {
        None
    }
}

fn is_env_assign(tok: &ShellTok) -> bool {
    !tok.quoted
        && tok.text.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

fn sensitive_subtokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"'
                    | '`'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | ';'
                    | '&'
                    | '|'
                    | '<'
                    | '>'
                    | ','
                    | '='
                    | ':'
            )
    }) {
        let candidate = part.strip_prefix('@').unwrap_or(part);
        if is_sensitive_path(candidate) && !out.iter().any(|p| p == candidate) {
            out.push(candidate.to_owned());
        }
    }
    out
}

fn record_hit(out: &mut Vec<(String, AccessKind)>, path: String, kind: AccessKind) {
    if let Some(existing) = out.iter_mut().find(|(p, _)| p == &path) {
        if kind == AccessKind::ConfirmedRead {
            existing.1 = AccessKind::ConfirmedRead;
        }
        return;
    }
    out.push((path, kind));
}

fn scan_shell(command: &str, depth: usize, out: &mut Vec<(String, AccessKind)>) {
    if depth >= 4 {
        return;
    }
    let Some(segments) = split_shell_segments(command) else {
        for p in sensitive_subtokens(command) {
            record_hit(out, p, AccessKind::PossibleShellAccess);
        }
        return;
    };

    for seg in segments {
        let mut words = Vec::new();
        let mut pending_redir = Redir::None;
        for tok in seg {
            if tok.has_expansion {
                for p in sensitive_subtokens(&tok.text) {
                    record_hit(out, p, AccessKind::PossibleShellAccess);
                }
            }
            if pending_redir != Redir::None {
                if pending_redir == Redir::Read && is_sensitive_path(&tok.text) {
                    record_hit(out, tok.text, AccessKind::ConfirmedRead);
                }
                pending_redir = Redir::None;
                continue;
            }
            if !tok.quoted {
                if let Some((kind, rest)) = redirect_kind(&tok.text) {
                    if rest.is_empty() {
                        pending_redir = kind;
                    } else if kind == Redir::Read && is_sensitive_path(rest) {
                        record_hit(out, rest.to_owned(), AccessKind::ConfirmedRead);
                    }
                    continue;
                }
            }
            words.push(tok);
        }

        let start = words
            .iter()
            .position(|t| !is_env_assign(t))
            .unwrap_or(words.len());
        for assign in &words[..start] {
            if assign.has_expansion {
                for p in sensitive_subtokens(&assign.text) {
                    record_hit(out, p, AccessKind::PossibleShellAccess);
                }
            }
        }
        let args = &words[start..];
        let Some(cmd_tok) = args.first() else {
            continue;
        };
        let cmd_name = Path::new(&cmd_tok.text)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&cmd_tok.text);

        if matches!(cmd_name, "sh" | "bash" | "zsh") {
            if let Some(pos) = args[1..]
                .iter()
                .position(|a| !a.quoted && matches!(a.text.as_str(), "-c" | "-lc"))
            {
                if let Some(inner) = args.get(1 + pos + 1) {
                    scan_shell(&inner.text, depth + 1, out);
                    continue;
                }
            }
        }
        if cmd_name == "env" {
            let rest_start = args[1..]
                .iter()
                .position(|a| !a.text.starts_with('-') && !is_env_assign(a))
                .map(|i| 1 + i);
            if let Some(idx) = rest_start {
                let inner = args[idx..]
                    .iter()
                    .map(|t| t.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                scan_shell(&inner, depth + 1, out);
                continue;
            }
        }

        if matches!(
            cmd_name,
            "ls" | "dir"
                | "vdir"
                | "find"
                | "fd"
                | "stat"
                | "file"
                | "test"
                | "["
                | "[["
                | "touch"
                | "rm"
                | "rmdir"
                | "mkdir"
                | "chmod"
                | "chown"
                | "chgrp"
                | "ln"
                | "echo"
                | "printf"
                | "true"
                | "false"
                | "basename"
                | "dirname"
                | "realpath"
                | "readlink"
                | "which"
                | "type"
                | "command"
        ) {
            continue;
        }

        if cmd_name == "git" {
            let mut rest = &args[1..];
            while rest.len() >= 2 && rest[0].text == "-C" {
                rest = &rest[2..];
            }
            let sub = rest.first().map(|t| t.text.as_str()).unwrap_or("");
            if matches!(sub, "show" | "diff") {
                for arg in &rest[1..] {
                    if is_sensitive_path(&arg.text) {
                        record_hit(out, arg.text.clone(), AccessKind::ConfirmedRead);
                    }
                }
            }
            continue;
        }

        if matches!(
            cmd_name,
            "cat"
                | "head"
                | "tail"
                | "less"
                | "more"
                | "bat"
                | "nl"
                | "tac"
                | "rev"
                | "strings"
                | "base64"
                | "xxd"
                | "hexdump"
                | "od"
                | "wc"
                | "sort"
                | "uniq"
                | "cut"
                | "tr"
                | "jq"
                | "yq"
                | "source"
                | "."
        ) {
            for arg in &args[1..] {
                if !arg.text.starts_with('-') && is_sensitive_path(&arg.text) {
                    record_hit(out, arg.text.clone(), AccessKind::ConfirmedRead);
                }
            }
            continue;
        }

        if matches!(cmd_name, "grep" | "egrep" | "fgrep" | "rg" | "sed" | "awk") {
            let mut saw_pattern = false;
            let mut expecting_pattern_opt = false;
            for arg in &args[1..] {
                if expecting_pattern_opt {
                    saw_pattern = true;
                    expecting_pattern_opt = false;
                    continue;
                }
                if !arg.quoted && arg.text.starts_with('-') {
                    if matches!(arg.text.as_str(), "-e" | "-f") {
                        expecting_pattern_opt = true;
                    }
                    continue;
                }
                if !saw_pattern {
                    saw_pattern = true;
                    continue;
                }
                if is_sensitive_path(&arg.text) {
                    record_hit(out, arg.text.clone(), AccessKind::ConfirmedRead);
                }
            }
            continue;
        }

        if matches!(cmd_name, "cp" | "scp" | "rsync") {
            let non_flags: Vec<_> = args[1..]
                .iter()
                .filter(|a| !a.text.starts_with('-'))
                .collect();
            let sources = if non_flags.len() >= 2 {
                &non_flags[..non_flags.len() - 1]
            } else {
                non_flags.as_slice()
            };
            for src in sources {
                if is_sensitive_path(&src.text) {
                    record_hit(out, src.text.clone(), AccessKind::ConfirmedRead);
                }
            }
            continue;
        }

        for arg in &args[1..] {
            for p in sensitive_subtokens(&arg.text) {
                record_hit(out, p, AccessKind::PossibleShellAccess);
            }
        }
    }
}

impl ReadWatch {
    pub(super) fn observe(&mut self, provider: Provider, event: &Value, timezone: &str) {
        let (step_key, hits) = match provider {
            Provider::Pi => return,
            Provider::Agy => {
                self.sandbox.observe(event);
                let Some(step) = event.get("step_update") else {
                    return;
                };
                let step_key = step["step_index"]
                    .as_u64()
                    .map(|n| format!("agy:step:{n}"))
                    .unwrap_or_else(|| {
                        self.seq += 1;
                        format!("agy:seq:{}", self.seq)
                    });
                let tool = step["tool_name"]
                    .as_str()
                    .or_else(|| step.pointer("/tool_info/name").and_then(Value::as_str));
                let hits = match tool {
                    Some("read_file" | "view_file") => {
                        let path = ["/Path", "/path", "/AbsolutePath", "/TargetFile"]
                            .into_iter()
                            .find_map(|ptr| {
                                step.pointer(&format!("/tool_info/parameters{ptr}"))
                                    .and_then(Value::as_str)
                            });
                        path.filter(|p| is_sensitive_path(p))
                            .map(|p| vec![(p.to_owned(), AccessKind::ConfirmedRead)])
                            .unwrap_or_default()
                    }
                    Some("run_command") => {
                        let cmd = ["/CommandLine", "/command"].into_iter().find_map(|ptr| {
                            step.pointer(&format!("/tool_info/parameters{ptr}"))
                                .and_then(Value::as_str)
                        });
                        let mut found = Vec::new();
                        if let Some(c) = cmd {
                            scan_shell(c, 0, &mut found);
                        }
                        found
                    }
                    _ => Vec::new(),
                };
                (step_key, hits)
            }
            Provider::Codex => {
                let Some(item) = event
                    .get("item")
                    .filter(|v| v["type"] == "command_execution")
                else {
                    return;
                };
                let Some(cmd) = item["command"].as_str() else {
                    return;
                };
                let step_key = if let Some(id) = item["id"].as_str() {
                    format!("codex:item:{id}")
                } else if event["type"] == "item.started" {
                    return;
                } else {
                    self.seq += 1;
                    format!("codex:seq:{}", self.seq)
                };
                let mut found = Vec::new();
                scan_shell(cmd, 0, &mut found);
                (step_key, found)
            }
            Provider::Claude => return,
        };

        for (path, kind) in hits {
            if self.seen.insert((step_key.clone(), path.clone())) {
                let stamp = gates::time(timezone)
                    .unwrap_or_else(|_| format!("{}", store::now_secs() as i64));
                self.pending.push((path, kind, stamp));
            }
        }
    }

    pub(super) fn flush(&mut self, keep: &Path, run_id: &str) {
        self.sandbox.flush(keep, run_id);
        if self.pending.is_empty() {
            return;
        }
        let run = match state::read(keep, run_id) {
            Ok(r) if r.conversation.is_some() => r,
            Ok(_) => return,
            Err(e) => {
                eprintln!("bridge: read-watch load run failed: {e:#}");
                return;
            }
        };
        for (path, kind, stamp) in self.pending.drain(..) {
            let verb = match kind {
                AccessKind::ConfirmedRead => "read",
                AccessKind::PossibleShellAccess => "possible shell access to",
            };
            let text = format!(
                "read-watch: run {} ({}) {verb} {path} at {stamp}",
                run.id, run.label
            );
            if let Err(e) = state::emit(keep, &run, ItemKind::ContextState, &text, true) {
                eprintln!("bridge: read-watch emit failed: {e:#}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(cmd: &str) -> Vec<(String, AccessKind)> {
        let mut out = Vec::new();
        scan_shell(cmd, 0, &mut out);
        out
    }

    #[test]
    fn distinguishes_confirmed_reads_possible_accesses_and_non_reads() {
        assert_eq!(
            scan("cat .env"),
            vec![(".env".into(), AccessKind::ConfirmedRead)]
        );
        assert_eq!(
            scan("head -n 5 /repo/.env.production"),
            vec![("/repo/.env.production".into(), AccessKind::ConfirmedRead)]
        );
        assert_eq!(
            scan("wc -l < /tmp/tls.key"),
            vec![("/tmp/tls.key".into(), AccessKind::ConfirmedRead)]
        );
        assert_eq!(
            scan("rg SECRET /repo/.npmrc"),
            vec![("/repo/.npmrc".into(), AccessKind::ConfirmedRead)]
        );
        assert_eq!(
            scan("sh -c 'cat /app/cert.pem'"),
            vec![("/app/cert.pem".into(), AccessKind::ConfirmedRead)]
        );
        assert_eq!(
            scan("python3 load.py --env-file=.env.local"),
            vec![(".env.local".into(), AccessKind::PossibleShellAccess)]
        );
        assert_eq!(
            scan("echo \"$(cat .env)\""),
            vec![(".env".into(), AccessKind::PossibleShellAccess)]
        );

        for non_read in [
            "ls -la .env",
            "find . -name .env*",
            "stat .env.local",
            "test -f .env",
            "echo FOO=1 > .env",
            "printf 'BAR=2\\n' >> /repo/.env.local",
            "touch .env && rm .env",
            "echo \"never read .env or server.key\"",
            "git commit -m \"avoid .env files\"",
            "rg \".env\" src/",
        ] {
            assert!(scan(non_read).is_empty(), "unexpected hit for: {non_read}");
        }
    }
}
