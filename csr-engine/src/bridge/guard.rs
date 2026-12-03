use super::{
    config, run_state as state,
    schema::{Deny, Safety},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::path::Path;

// Shell expansions may change argv after validation. Require review when the
// command cannot be resolved to a sequence of literal words.
fn commands(line: &str) -> Result<Vec<Vec<String>>> {
    let mut result = Vec::new();
    let mut argv = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.chars();
    let mut started = false;
    while let Some(c) = chars.next() {
        if c == '\\' && quote != Some('\'') {
            let next = chars.next().context("incomplete escape")?;
            if next != '\n' {
                word.push(next);
                started = true;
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
            continue;
        }
        ensure!(
            quote == Some('\'') || !matches!(c, '$' | '\x60'),
            "shell expansion requires lead review"
        );
        if quote.is_none() && (c.is_whitespace() || matches!(c, ';' | '&' | '|')) {
            if started {
                argv.push(std::mem::take(&mut word));
                started = false;
            }
            if matches!(c, ';' | '&' | '|' | '\n') && !argv.is_empty() {
                result.push(std::mem::take(&mut argv));
            }
            continue;
        }
        ensure!(
            quote.is_some()
                || !matches!(c, '<' | '>' | '(' | ')' | '{' | '}' | '*' | '?' | '[' | ']'),
            "dynamic shell syntax requires lead review"
        );
        word.push(c);
        started = true;
    }
    ensure!(quote.is_none(), "unterminated shell quote");
    if started {
        argv.push(word)
    }
    if !argv.is_empty() {
        result.push(argv)
    }
    Ok(result)
}
fn prefix(args: &[String], rule: &[String]) -> bool {
    !rule.is_empty()
        && args.len() >= rule.len()
        && args.iter().zip(rule).all(|(a, r)| r == "*" || a == r)
}
fn inspect(s: &Safety, line: &str, depth: usize) -> Result<()> {
    ensure!(
        depth < 8 && line.len() <= 1_048_576,
        "command nesting or length exceeds guard limit"
    );
    for mut args in commands(line)? {
        for a in &args {
            ensure!(!config::forbidden(s, a), "forbidden argument {a}");
            for d in &s.deny {
                match d {
                    Deny::Contains { argv_contains }
                        if a.split('=').next() == Some(argv_contains) =>
                    {
                        bail!("forbidden argument {a}")
                    }
                    Deny::Env { env_assign }
                        if a.split_once('=').is_some_and(|(k, _)| k == env_assign) =>
                    {
                        bail!("forbidden assignment {env_assign}")
                    }
                    _ => (),
                }
            }
        }
        let start = args
            .iter()
            .position(|a| {
                !a.split_once('=').is_some_and(|(k, _)| {
                    !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                })
            })
            .unwrap_or(args.len());
        args.drain(..start);
        if args.is_empty() {
            continue;
        }
        let name = Path::new(&args[0])
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid command name")?
            .to_owned();
        args[0] = name.clone();
        for d in &s.deny {
            if let Deny::Prefix {
                argv_prefix,
                unless_arg_prefix,
            } = d
            {
                if prefix(&args, argv_prefix)
                    && !unless_arg_prefix.as_ref().is_some_and(|p| {
                        args[argv_prefix.len()..]
                            .iter()
                            .find(|a| !a.starts_with('-'))
                            .is_some_and(|a| a.starts_with(p))
                    })
                {
                    bail!("denied command {}", argv_prefix.join(" "));
                }
            }
        }
        match name.as_str() {
            "git" => {
                let mut rest = &args[1..];
                while rest.len() >= 2 && rest[0] == "-C" {
                    rest = &rest[2..];
                }
                ensure!(
                    !rest
                        .first()
                        .is_some_and(|a| a == "push" || a.starts_with('-')),
                    "git transport or global option requires bridge commit"
                );
            }
            "ssh" => {
                ensure!(
                    args.len() >= 3 && !args[1].starts_with('-'),
                    "unsupported ssh invocation"
                );
                inspect(s, &args[2..].join(" "), depth + 1)?;
            }
            "sh" | "bash" | "zsh" => {
                ensure!(
                    args.len() == 3 && matches!(args[1].as_str(), "-c" | "-lc"),
                    "unsupported shell invocation"
                );
                inspect(s, &args[2], depth + 1)?;
            }
            "command"
                if args.len() == 3
                    && matches!(args[1].as_str(), "-v" | "-V")
                    && !args[2].is_empty()
                    && !args[2].starts_with('-') => {}
            "env" | "command" | "exec" | "eval" | "xargs" | "sudo" | "launchctl" | "pkill"
            | "killall" | "gh" => bail!("forbidden command {name}"),
            _ => (),
        }
    }
    Ok(())
}
pub fn reason(s: &Safety, line: &str) -> Option<String> {
    inspect(s, line, 0).err().map(|e| e.to_string())
}

pub(super) fn observe_agy(keep: &Path, id: &str, line: &str) -> Result<()> {
    let run = state::read(keep, id)?;
    if run.provider != super::item::Provider::Agy {
        return Ok(());
    }
    let config = config::load(keep, &config::repo_root(&run.worktree)?)?.config;
    if let Some(reason) = reason(&config.safety, line) {
        let control = state::control(keep, id)?;
        let writer = state::lock(&control.join("state.lock"))?;
        if fs2::FileExt::try_lock_exclusive(&writer).is_err() {
            // One append per dropped hook observation. Never wait for a supervisor.
            crate::companion::private::append(
                &control.join("dropped-guard-observations"),
                "1\n",
                &control,
            )?;
            return Ok(());
        }
        state::update_locked(keep, id, |run| {
            run.unguarded = true;
            let reason = format!("unguarded: {reason}");
            if run
                .guard_incident
                .as_ref()
                .is_none_or(|i| i.reason != reason)
            {
                run.guard_incident = Some(state::GuardIncident {
                    reason,
                    published: false,
                });
            }
            publish_incident(keep, run);
            Ok(())
        })?;
    }
    Ok(())
}

pub(super) fn publish_incident(keep: &Path, run: &mut state::Run) {
    let Some(incident) = run.guard_incident.as_ref() else {
        return;
    };
    if incident.published || run.conversation.is_none() {
        return;
    }
    let Ok(_guard) = super::lead::room_lock(keep, &run.room, true) else {
        return;
    };
    match state::emit_locked(
        keep,
        run,
        super::item::ItemKind::Blocker,
        &incident.reason,
        true,
        None,
    ) {
        Ok(id) => {
            run.last_item = id;
            if let Some(incident) = run.guard_incident.as_mut() {
                incident.published = true;
            }
        }
        Err(e) => eprintln!("bridge: publishing agy guard blocker: {e:#}"),
    }
}
pub(super) const SEAT_BRIDGE_SUBCOMMANDS: &[&str] = &[
    "status", "ps", "pull", "read", "publish", "note", "answer", "steer", "grant", "stop", "run",
    "lead",
];

pub(super) fn check_seat_sandbox_bypass(line: &str) -> Result<()> {
    let cmds = commands(line)?;
    ensure!(!cmds.is_empty(), "empty command line");
    let exe = std::env::current_exe().ok();
    for args in cmds {
        ensure!(
            args.len() >= 4
                && (args[0] == "csr-engine"
                    || args[0] == "/usr/local/bin/csr-engine"
                    || exe.as_deref() == Some(Path::new(&args[0])))
                && args[1] == "companion"
                && args[2] == "bridge"
                && SEAT_BRIDGE_SUBCOMMANDS.contains(&args[3].as_str()),
            "sandbox bypass on lead seat is limited to csr-engine companion bridge ({})",
            SEAT_BRIDGE_SUBCOMMANDS.join(", ")
        );
    }
    Ok(())
}

pub fn hook(keep: &Path, provider: &str) {
    if provider == "codex" && state::env_run_id().is_none() {
        return;
    }
    let check = (|| -> Result<()> {
        let e: Value = serde_json::from_reader(std::io::stdin())?;
        let id = state::env_run_id().context("missing run context")?;
        let r = state::read(keep, &id)?;
        let c = config::load(keep, &config::repo_root(&r.worktree)?)?.config;
        let line = if matches!(provider, "claude" | "codex") {
            e.pointer("/tool_input/command")
        } else {
            e.pointer("/toolCall/args/CommandLine")
        }
        .and_then(Value::as_str)
        .context("missing command line")?;
        inspect(&c.safety, line, 0)?;
        if r.seat
            && provider == "agy"
            && e.pointer("/toolCall/args/BypassSandbox")
                .and_then(Value::as_bool)
                == Some(true)
        {
            check_seat_sandbox_bypass(line)?;
        }
        Ok(())
    })();
    let (decision, reason) = match check {
        Ok(()) => ("ask", String::new()),
        Err(e) => ("deny", format!("bridge guard: {e:#}")),
    };
    if provider == "codex" && decision != "deny" {
        return;
    }
    let value = if matches!(provider, "claude" | "codex") {
        json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":decision,"permissionDecisionReason":reason}})
    } else if decision == "deny" {
        json!({"decision":decision,"reason":reason})
    } else {
        json!({"decision":"ask"})
    };
    println!("{value}");
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stopgap_command_corpus() {
        let s:Safety=toml::from_str(r#"
forbid_args=[]
forbid_grants=[]
deny=[{argv_prefix=["git","push"],unless_arg_prefix="builder:"},{argv_prefix=["gh"]},{env_assign="CSR_PRECOMMIT_PLAN"}]
agy_workdir_without_env=true
one_implementer_per_worktree=true
stop_only_own_pid=true
max_live_runs=4
"#).unwrap();
        for (cmd, deny) in [
            ("cd /w && git -C /w push origin main", true),
            (
                "git -C /w push builder:build/handed HEAD:refs/heads/x",
                true,
            ),
            ("cd /w && git commit --no-verify -m x", true),
            ("agy --dangerously-skip-permissions -p x", true),
            ("CSR_PRECOMMIT_PLAN=1 git commit -m x", true),
            ("gh pr create", true),
            ("ssh builder \"cargo test\"", false),
            ("git -C /w status", false),
            ("command -v csr-engine", false),
            ("command -V csr-engine", false),
            ("command csr-engine", true),
            ("command -v csr-engine && gh pr create", true),
            ("cd /w && touch out.txt", false),
            ("echo $(pkill -f foo)", true),
            ("ssh builder \"cd ~/build/x && git push origin main\"", true),
            (
                "ssh builder 'cd ~/build/x && git commit --no-verify -m y'",
                true,
            ),
            (
                "ssh builder \"source ~/.cargo/env; cargo test --lib\"",
                false,
            ),
            (
                "csr-engine companion bridge commit --message /tmp/msg src/lib.rs",
                false,
            ),
        ] {
            assert_eq!(reason(&s, cmd).is_some(), deny, "{cmd}");
        }
    }
}
