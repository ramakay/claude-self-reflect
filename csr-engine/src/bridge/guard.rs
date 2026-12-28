use super::{
    config, run_state as state,
    schema::{Deny, Safety},
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::io::{Read, Write};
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

const OBSERVATIONS_FILE: &str = "guard-observations";
const PUBLISHED_OBSERVATIONS_FILE: &str = "guard-observations-published";

fn apply(keep: &Path, run: &mut state::Run, reason: &str) {
    run.unguarded = true;
    let reason = format!("unguarded: {reason}");
    if run
        .guard_incident
        .as_ref()
        .is_none_or(|i| i.reason != reason)
    {
        let published = already_published(keep, &run.id, &reason);
        run.guard_incident = Some(state::GuardIncident { reason, published });
    }
    publish_incident(keep, run);
}

fn already_published(keep: &Path, id: &str, reason: &str) -> bool {
    let Ok(control) = state::control(keep, id) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(control.join(PUBLISHED_OBSERVATIONS_FILE)) else {
        return false;
    };
    text.lines().any(|line| line == reason)
}

fn record_published(keep: &Path, id: &str, reason: &str) {
    let Ok(control) = state::control(keep, id) else {
        return;
    };
    if !control.is_dir() {
        return;
    }
    let line = format!("{}\n", reason.replace(['\r', '\n'], " "));
    let _ = crate::companion::private::append(
        &control.join(PUBLISHED_OBSERVATIONS_FILE),
        &line,
        &control,
    );
}

pub(super) fn replay_observations(keep: &Path, run: &mut state::Run) {
    let Ok(control) = state::control(keep, &run.id) else {
        return;
    };
    let text = match std::fs::read_to_string(control.join(OBSERVATIONS_FILE)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            eprintln!("bridge: reading guard observations for {}: {e:#}", run.id);
            return;
        }
    };
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        if line.is_empty() || !seen.insert(line) {
            continue;
        }
        apply(keep, run, line);
    }
}

pub(super) fn clear_observations(keep: &Path, id: &str) -> Result<()> {
    let control = state::control(keep, id)?;
    for name in [OBSERVATIONS_FILE, PUBLISHED_OBSERVATIONS_FILE] {
        match std::fs::remove_file(control.join(name)) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub(super) fn observe_agy(keep: &Path, id: &str, line: &str) -> Result<()> {
    let run = state::read(keep, id)?;
    if run.provider != super::item::Provider::Agy {
        return Ok(());
    }
    let config = config::load(keep, &config::repo_root(&run.worktree)?)?.config;
    if let Some(reason) = reason(&config.safety, line) {
        let reason = reason.replace(['\r', '\n'], " ");
        let control = state::control(keep, id)?;
        // Always persist the observation before trying the lock; the hook must never wait.
        crate::companion::private::append(
            &control.join(OBSERVATIONS_FILE),
            &format!("{reason}\n"),
            &control,
        )?;
        let writer = state::lock(&control.join("state.lock"))?;
        if fs2::FileExt::try_lock_exclusive(&writer).is_err() {
            return Ok(());
        }
        let _writer = super::HeldFlock(writer);
        state::update_locked(keep, id, |run| {
            apply(keep, run, &reason);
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
            let published_reason = if let Some(incident) = run.guard_incident.as_mut() {
                incident.published = true;
                Some(incident.reason.clone())
            } else {
                None
            };
            if let Some(reason) = published_reason {
                record_published(keep, &run.id, &reason);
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
    let run_id = state::env_run_id();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    hook_io(
        keep,
        provider,
        run_id.as_deref(),
        std::io::stdin().lock(),
        &mut out,
    )
    .expect("failed writing bridge guard decision");
}

fn hook_io(
    keep: &Path,
    provider: &str,
    run_id: Option<&str>,
    reader: impl Read,
    writer: &mut impl Write,
) -> std::io::Result<()> {
    if provider == "codex" && run_id.is_none() {
        return Ok(());
    }
    let check = (|| -> Result<()> {
        let e: Value = serde_json::from_reader(reader)?;
        let id = run_id.context("missing run context")?;
        let r = state::read(keep, id)?;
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
    if matches!(provider, "claude" | "codex") && decision != "deny" {
        return Ok(());
    }
    let value = if matches!(provider, "claude" | "codex") {
        json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":decision,"permissionDecisionReason":reason}})
    } else if decision == "deny" {
        json!({"decision":decision,"reason":reason})
    } else {
        json!({"decision":"ask"})
    };
    writeln!(writer, "{value}")?;
    writer.flush()?;
    Ok(())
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

    fn agy_fixture() -> (tempfile::TempDir, std::path::PathBuf, state::Run) {
        use super::super::{item, scope, store};
        use std::process::Command;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let keep = root.join("keep");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&keep).unwrap();
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "init",
            ])
            .status()
            .unwrap()
            .success());
        scope::set_enabled(&keep, true, "test", &[item::Provider::Agy]).unwrap();
        let kit = root.join("kit");
        std::fs::write(&kit, "kit").unwrap();
        let cfg = format!(
            r#"schema = 1
[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
[safety]
forbid_args = []
forbid_grants = []
deny = [{{ argv_prefix = ["gh"] }}]
agy_workdir_without_env = false
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 4
[kits.test]
rules = "{kit}"
studio = "none"
kickoff = "{kit}"
[lanes.neon]
provider = "agy"
binary = "/usr/bin/true"
model = "test-model"
args = []
env_unset = []
gates = []
kit = "test"
max_live = 1
"#,
            kit = kit.display()
        );
        std::fs::write(keep.join("bridge.toml"), cfg).unwrap();
        let (room, _) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .unwrap();
        let lead = item::Origin {
            provider: item::Provider::Agy,
            session: "test-lead".into(),
            worktree: repo.to_string_lossy().into_owned(),
        };
        let db = store::BridgeStore::open(&store::default_path(&keep)).unwrap();
        store::explicit_join(&db, &room, &lead, None, store::now_secs()).unwrap();
        let task_key = uuid::Uuid::new_v4().to_string();
        let id = state::run_id(&room, &lead, &task_key);
        let run = state::Run {
            supervisor: None,
            id: id.clone(),
            lane: "neon".into(),
            worktree: repo.clone(),
            directory: repo.join(".csr/bridge-runs").join(&id),
            label: "neon".into(),
            room,
            lead,
            task_key,
            conversation: None,
            provider: item::Provider::Agy,
            model: "test-model".into(),
            created: store::now_secs(),
            pid: 0,
            start: 0,
            argv: String::new(),
            state: "running".into(),
            detail: String::new(),
            stopped_by: None,
            sandbox_bypasses: Default::default(),
            last_item: String::new(),
            grants: vec![],
            unguarded: false,
            guard_incident: None,
            budget: None,
            before: vec![],
            after: vec![],
            window: None,
            attempt: 1,
            seat: false,
            lead_term: 0,
        };
        state::save(&keep, &run).unwrap();
        (tmp, keep, run)
    }

    #[test]
    fn replay_observations_recovers_after_stale_save_and_deduplicates_blockers() {
        use super::super::{item, store};

        let (_tmp, keep, run) = agy_fixture();
        let stale = state::read(&keep, &run.id).unwrap();

        observe_agy(&keep, &run.id, "zsh x.sh").unwrap();
        let after_hook = state::read(&keep, &run.id).unwrap();
        assert!(after_hook.unguarded);
        assert!(after_hook.guard_incident.is_some());

        // Simulate an unlocked stale save wiping the hook's write.
        state::save(&keep, &stale).unwrap();
        let overwritten = state::read(&keep, &run.id).unwrap();
        assert!(!overwritten.unguarded);
        assert!(overwritten.guard_incident.is_none());

        state::update(&keep, &run.id, |r| {
            r.conversation = Some("agy-worker".into());
            r.last_item = state::emit(&keep, r, item::ItemKind::Task, "brief", false)?;
            replay_observations(&keep, r);
            Ok(())
        })
        .unwrap();

        let replayed = state::read(&keep, &run.id).unwrap();
        assert!(replayed.unguarded);
        let incident = replayed.guard_incident.as_ref().unwrap();
        assert!(
            incident.reason == "unguarded: unsupported shell invocation",
            "guard incident reason"
        );
        assert!(incident.published);

        let db = rusqlite::Connection::open(store::default_path(&keep)).unwrap();
        let count_blockers = || -> i64 {
            db.query_row(
                "select count(*) from bridge_run_items where run=?1 and kind='blocker'",
                [&run.id],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(count_blockers(), 1);

        // A repeated observation and second replay must not reset `published` or emit a duplicate.
        observe_agy(&keep, &run.id, "zsh x.sh").unwrap();
        state::update(&keep, &run.id, |r| {
            replay_observations(&keep, r);
            Ok(())
        })
        .unwrap();
        let after_second = state::read(&keep, &run.id).unwrap();
        assert!(after_second.guard_incident.as_ref().unwrap().published);
        assert_eq!(count_blockers(), 1);

        // A second distinct reason emits once, without re-emitting the first.
        observe_agy(&keep, &run.id, "gh pr create").unwrap();
        state::update(&keep, &run.id, |r| {
            replay_observations(&keep, r);
            Ok(())
        })
        .unwrap();
        let after_distinct = state::read(&keep, &run.id).unwrap();
        let distinct_incident = after_distinct.guard_incident.as_ref().unwrap();
        assert!(
            distinct_incident.reason == "unguarded: denied command gh",
            "guard incident reason"
        );
        assert!(distinct_incident.published);
        assert_eq!(count_blockers(), 2);
    }

    /// A program that another thread starts holds a copy of the state lock until
    /// it runs. The next observation must still find that lock free.
    #[test]
    fn an_observation_lands_while_another_program_is_starting() {
        use std::os::{fd::AsRawFd, unix::net::UnixStream, unix::process::CommandExt};

        let (_tmp, keep, run) = agy_fixture();
        let (mut forked, tell) = UnixStream::pair().unwrap();
        let fd = tell.as_raw_fd();
        let starting = state::update(&keep, &run.id, |_| {
            let mut program = std::process::Command::new("true");
            // SAFETY: `write` and `usleep` may both be called between fork and exec.
            unsafe {
                program.pre_exec(move || {
                    libc::write(fd, b"x".as_ptr().cast(), 1);
                    libc::usleep(900_000);
                    Ok(())
                });
            }
            let starting = std::thread::spawn(move || program.status());
            forked.read_exact(&mut [0])?;
            Ok(starting)
        })
        .unwrap();
        observe_agy(&keep, &run.id, "zsh x.sh").unwrap();
        assert!(state::read(&keep, &run.id).unwrap().unguarded);
        assert!(starting.join().unwrap().unwrap().success());
    }

    #[test]
    fn clear_observations_resets_file_so_replay_finds_nothing() {
        let (_tmp, keep, mut run) = agy_fixture();
        observe_agy(&keep, &run.id, "zsh x.sh").unwrap();
        let control = state::control(&keep, &run.id).unwrap();
        assert!(control.join(OBSERVATIONS_FILE).is_file());

        clear_observations(&keep, &run.id).unwrap();
        assert!(!control.join(OBSERVATIONS_FILE).exists());

        run.unguarded = false;
        run.guard_incident = None;
        replay_observations(&keep, &mut run);
        assert!(!run.unguarded);
        assert!(run.guard_incident.is_none());
    }

    #[test]
    fn replay_observations_preserves_published_after_stale_save_wipes_sent_incident() {
        use super::super::{item, store};

        let (_tmp, keep, run) = agy_fixture();
        state::update(&keep, &run.id, |r| {
            r.conversation = Some("agy-worker".into());
            r.last_item = state::emit(&keep, r, item::ItemKind::Task, "brief", false)?;
            Ok(())
        })
        .unwrap();
        let stale = state::read(&keep, &run.id).unwrap();
        assert!(!stale.unguarded);
        assert!(stale.guard_incident.is_none());

        observe_agy(&keep, &run.id, "zsh x.sh").unwrap();
        let sent = state::read(&keep, &run.id).unwrap();
        assert!(sent.unguarded);
        let sent_incident = sent.guard_incident.as_ref().unwrap();
        assert!(
            sent_incident.reason == "unguarded: unsupported shell invocation",
            "guard incident reason"
        );
        assert!(sent_incident.published);

        let db = rusqlite::Connection::open(store::default_path(&keep)).unwrap();
        let count_blockers = || -> i64 {
            db.query_row(
                "select count(*) from bridge_run_items where run=?1 and kind='blocker'",
                [&run.id],
                |row| row.get(0),
            )
            .unwrap()
        };
        assert_eq!(count_blockers(), 1);

        // Stale save wipes the sent incident from state.json.
        state::save(&keep, &stale).unwrap();
        let wiped = state::read(&keep, &run.id).unwrap();
        assert!(!wiped.unguarded);
        assert!(wiped.guard_incident.is_none());

        state::update(&keep, &run.id, |r| {
            replay_observations(&keep, r);
            Ok(())
        })
        .unwrap();

        let replayed = state::read(&keep, &run.id).unwrap();
        assert!(replayed.unguarded);
        let replayed_incident = replayed.guard_incident.as_ref().unwrap();
        assert!(
            replayed_incident.reason == "unguarded: unsupported shell invocation",
            "guard incident reason"
        );
        assert!(replayed_incident.published);
        assert_eq!(count_blockers(), 1);
    }

    fn hook_safety_fixture() -> (tempfile::TempDir, std::path::PathBuf, state::Run) {
        let (tmp, keep, run) = agy_fixture();
        let existing = std::fs::read_to_string(keep.join("bridge.toml")).unwrap();
        let updated = existing.replacen(
            "deny = [{ argv_prefix = [\"gh\"] }]",
            "deny = [{ argv_contains = \"--no-verify\" }, { argv_prefix = [\"git\", \"push\"], unless_arg_prefix = \"studio:\" }, { argv_prefix = [\"gh\"] }, { env_assign = \"CSR_PRECOMMIT_PLAN\" }]",
            1,
        );
        std::fs::write(keep.join("bridge.toml"), updated).unwrap();
        (tmp, keep, run)
    }

    fn run_hook_io(keep: &Path, provider: &str, run_id: Option<&str>, payload: &str) -> String {
        let mut out = Vec::new();
        hook_io(keep, provider, run_id, payload.as_bytes(), &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn hook_io_propagates_write_and_flush_failures_on_denial() {
        struct FailWriter {
            fail_flush: bool,
        }
        impl Write for FailWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.fail_flush {
                    Ok(buf.len())
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "write failed",
                    ))
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                if self.fail_flush {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "flush failed",
                    ))
                } else {
                    Ok(())
                }
            }
        }

        let (_tmp, keep, run) = hook_safety_fixture();
        let deny_payload = r#"{"tool_input":{"command":"git push origin main"}}"#;
        let pass_payload = r#"{"tool_input":{"command":"git rev-parse HEAD"}}"#;

        let write_err = hook_io(
            &keep,
            "claude",
            Some(&run.id),
            deny_payload.as_bytes(),
            &mut FailWriter { fail_flush: false },
        )
        .unwrap_err();
        assert_eq!(write_err.kind(), std::io::ErrorKind::BrokenPipe);

        let flush_err = hook_io(
            &keep,
            "claude",
            Some(&run.id),
            deny_payload.as_bytes(),
            &mut FailWriter { fail_flush: true },
        )
        .unwrap_err();
        assert_eq!(flush_err.kind(), std::io::ErrorKind::BrokenPipe);

        // Passing Claude commands emit no output and therefore succeed without writing.
        hook_io(
            &keep,
            "claude",
            Some(&run.id),
            pass_payload.as_bytes(),
            &mut FailWriter { fail_flush: false },
        )
        .unwrap();
    }

    #[test]
    fn claude_hook_emits_nothing_on_pass_and_never_auto_approves() {
        let (_tmp, keep, run) = hook_safety_fixture();
        for cmd in [
            "git rev-parse HEAD",
            "git -C /w status",
            "csr-engine companion bridge note ready-for-review /tmp/note.md",
        ] {
            let payload =
                json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}})
                    .to_string();
            let out = run_hook_io(&keep, "claude", Some(&run.id), &payload);
            assert!(out.is_empty(), "expected empty output for {cmd}, got {out}");
        }
    }

    #[test]
    fn claude_hook_preserves_denials_and_malformed_input_fail_closed() {
        let (_tmp, keep, run) = hook_safety_fixture();
        for cmd in [
            "git push origin main",
            "git commit --no-verify -m x",
            "gh pr create",
            "CSR_PRECOMMIT_PLAN=1 git commit -m x",
            "echo $(pkill -f foo)",
            "cat a > b.rs",
            "zsh x.sh",
        ] {
            let payload =
                json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": cmd}})
                    .to_string();
            let out = run_hook_io(&keep, "claude", Some(&run.id), &payload);
            let v: Value = serde_json::from_str(&out).expect("deny output must be JSON");
            assert_eq!(
                v["hookSpecificOutput"]["hookEventName"], "PreToolUse",
                "{cmd}"
            );
            assert_eq!(
                v["hookSpecificOutput"]["permissionDecision"], "deny",
                "{cmd}"
            );
            let reason = v["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap();
            assert!(reason.starts_with("bridge guard: "), "{cmd}: {reason}");
        }

        for (run_id, payload) in [
            (Some(run.id.as_str()), ""),
            (Some(run.id.as_str()), "{bad"),
            (Some(run.id.as_str()), "{}"),
            (Some(run.id.as_str()), r#"{"tool_input":{"command":42}}"#),
            (
                Some(run.id.as_str()),
                r#"{"toolCall":{"args":{"CommandLine":"git status"}}}"#,
            ),
            (None, r#"{"tool_input":{"command":"git rev-parse HEAD"}}"#),
            (
                Some("00000000-0000-0000-0000-000000000000"),
                r#"{"tool_input":{"command":"git rev-parse HEAD"}}"#,
            ),
        ] {
            let out = run_hook_io(&keep, "claude", run_id, payload);
            let v: Value =
                serde_json::from_str(&out).expect("fail-closed deny output must be JSON");
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
            assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
            let reason = v["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap();
            assert!(reason.starts_with("bridge guard: "), "{payload}: {reason}");
        }
    }

    #[test]
    fn codex_and_agy_hook_contracts_remain_unchanged() {
        let (_tmp, keep, mut run) = hook_safety_fixture();

        // Codex without run context emits nothing even for denied or malformed payloads.
        for payload in ["{bad", r#"{"tool_input":{"command":"gh pr create"}}"#] {
            assert!(run_hook_io(&keep, "codex", None, payload).is_empty());
        }

        // Codex with run context emits nothing on pass, PreToolUse deny JSON on fail.
        assert!(run_hook_io(
            &keep,
            "codex",
            Some(&run.id),
            r#"{"tool_input":{"command":"git rev-parse HEAD"}}"#,
        )
        .is_empty());
        for payload in [
            r#"{"tool_input":{"command":"gh pr create"}}"#,
            r#"{"tool_input":{"command":"git push origin main"}}"#,
            "{bad",
        ] {
            let out = run_hook_io(&keep, "codex", Some(&run.id), payload);
            let v: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
            assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        }

        // Agy emits {"decision":"ask"} on pass and {"decision":"deny",...} on fail/malformed/missing run.
        let agy_pass = run_hook_io(
            &keep,
            "agy",
            Some(&run.id),
            r#"{"toolCall":{"args":{"CommandLine":"git rev-parse HEAD"}}}"#,
        );
        let agy_pass_val: Value = serde_json::from_str(&agy_pass).unwrap();
        assert_eq!(agy_pass_val, json!({"decision": "ask"}));

        for (rid, payload) in [
            (
                Some(run.id.as_str()),
                r#"{"toolCall":{"args":{"CommandLine":"gh pr create"}}}"#,
            ),
            (
                Some(run.id.as_str()),
                r#"{"toolCall":{"args":{"CommandLine":"git push origin main"}}}"#,
            ),
            (Some(run.id.as_str()), "{bad"),
            (
                None,
                r#"{"toolCall":{"args":{"CommandLine":"git rev-parse HEAD"}}}"#,
            ),
        ] {
            let out = run_hook_io(&keep, "agy", rid, payload);
            let v: Value = serde_json::from_str(&out).unwrap();
            assert_eq!(v["decision"], "deny");
            assert!(v["reason"].as_str().unwrap().starts_with("bridge guard: "));
        }

        // Agy seat sandbox bypass check still governs BypassSandbox=true.
        run.seat = true;
        state::save(&keep, &run).unwrap();
        let seat_ok = run_hook_io(
            &keep,
            "agy",
            Some(&run.id),
            r#"{"toolCall":{"args":{"CommandLine":"csr-engine companion bridge ps","BypassSandbox":true}}}"#,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&seat_ok).unwrap(),
            json!({"decision": "ask"})
        );
        let seat_deny = run_hook_io(
            &keep,
            "agy",
            Some(&run.id),
            r#"{"toolCall":{"args":{"CommandLine":"git status","BypassSandbox":true}}}"#,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&seat_deny).unwrap()["decision"],
            "deny"
        );
    }
}
