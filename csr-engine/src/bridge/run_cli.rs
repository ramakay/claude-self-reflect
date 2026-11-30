use super::{
    config, gates,
    item::ItemKind,
    launch,
    run_state::{self as state, Run},
};
use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Debug, Args)]
pub struct Start {
    pub lane: String,
    #[arg(long)]
    pub brief: PathBuf,
    #[arg(
        long,
        required_unless_present = "new_worktree",
        conflicts_with = "new_worktree"
    )]
    pub worktree: Option<PathBuf>,
    #[arg(long, requires = "from")]
    pub new_worktree: Option<String>,
    #[arg(long, requires = "new_worktree")]
    pub from: Option<String>,
    #[arg(long)]
    pub label: Option<String>,
    /// Stop when the account's weekly meter rises by more than this many percentage points.
    #[arg(long, value_parser = super::budget::parse_points)]
    pub budget: Option<f64>,
    /// Override the enrolled provider ancestor with provider:session.
    #[arg(long)]
    pub lead: Option<String>,
}
#[derive(Debug, Clone, ValueEnum)]
pub enum Until {
    Note,
    Exit,
    Ready,
}
#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Manage the lead for this repository room.
    Lead {
        #[command(subcommand)]
        command: LeadCommand,
    },
    /// Print the room brief a session gets at its first prompt. Reads only: no enroll, no stamp.
    Brief {
        /// Print the parts as JSON: lead, owner, runs, tasks, asks and the next step.
        #[arg(long)]
        json: bool,
        /// The session to brief, as provider:session. Default: the agent this shell runs under.
        #[arg(long)]
        session: Option<String>,
    },
    /// Launch a detached worker in a dedicated worktree.
    Run(Start),
    /// Continue the same conversation by its captured id.
    Resume {
        run: String,
        #[arg(long)]
        message: Option<PathBuf>,
    },
    /// List runs, verified liveness, gates and the latest bridge item.
    Ps {
        #[arg(long)]
        json: bool,
    },
    /// Wait for a note, review file or worker exit.
    Watch {
        run: String,
        #[arg(long, value_enum, default_value = "exit")]
        until: Until,
    },
    /// Signal only the recorded process after checking its identity.
    Stop { run: String },
    /// Append a lead decision to the run brief.
    Steer { run: String, file: PathBuf },
    /// Reply to a numbered question.
    Answer {
        run: String,
        number: String,
        file: PathBuf,
    },
    /// Add a checked run-local permission and resume.
    Grant { run: String, grant: String },
    /// Read the named budget or builder gates.
    Gate {
        #[arg(required = true)]
        names: Vec<String>,
    },
    /// Export a read-only transcript or Git status into the run.
    Evidence {
        run: String,
        name: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    #[command(hide = true)]
    Supervise { run: String },
}
#[derive(Debug, Subcommand)]
pub enum LeadCommand {
    /// Take the lead and read the room handoff.
    Take {
        #[arg(long)]
        force: bool,
    },
}
fn main_tree() -> Result<PathBuf> {
    config::repo_root(&std::env::current_dir()?)
}
fn observed(r: &Run) -> &str {
    // A supervisor started by an older binary marked observations as denials immediately.
    if r.state == "denied" && r.detail.starts_with("observed Codex command:") && state::alive(r) {
        return "running";
    }
    if matches!(r.state.as_str(), "running" | "waiting on lead")
        && !state::alive(r)
        && !r
            .supervisor
            .is_some_and(|(pid, start)| super::scope::is_agent_process_alive(pid, Some(start)))
    {
        "error"
    } else {
        &r.state
    }
}
fn watch(keep: &Path, id: &str, until: &Until) -> Result<()> {
    let r = state::read(keep, id)?;
    let c = config::load(keep, &config::repo_root(&r.worktree)?)?.config;
    let out = r.directory.join("outbox");
    let initial = fs::read_dir(&out)?.count();
    let _duty = super::lead::Duty::start(keep, format!("Watch {} until {until:?}", r.label));
    let mut lead = r.lead;
    loop {
        let r = state::read(keep, id)?;
        if r.lead != lead {
            println!(
                "{} is now leading",
                super::lead::current(keep, &r.room)
                    .map_or_else(|| super::lead::label(r.lead.provider, None), |i| i.label)
            );
            lead = r.lead.clone();
        }
        let status = observed(&r);
        if let Some(incident) = r.guard_incident.as_ref().filter(|_| status != "stopped") {
            println!("{status} {}", incident.reason);
            return Ok(());
        }
        if (matches!(status, "done" | "denied" | "error" | "stalled-background")
            || state::supervisor_terminal(status))
            && !state::alive(&r)
        {
            if r.stopped_by.is_some() {
                println!("{}", r.detail);
            } else {
                println!("{status} {}", r.detail);
            }
            return Ok(());
        }
        if matches!(until, Until::Ready) && out.join("ready-for-review.md").is_file() {
            println!("ready");
            return Ok(());
        }
        if matches!(until, Until::Note) && fs::read_dir(&out)?.count() > initial {
            println!("note {}", r.last_item);
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(c.defaults.watch_poll_secs));
    }
}
fn evidence(r: &Run, name: &str, args: &[String]) -> Result<()> {
    state::valid_name(name)?;
    let words: Vec<_> = args.iter().map(String::as_str).collect();
    let output = match words.as_slice() {
        ["csr-engine", "transcript", sid, view]
            if !sid.starts_with('-')
                && !sid.contains('/')
                && [
                    "stats", "receipt", "yourasks", "tools", "errors", "files", "prompts",
                ]
                .contains(view) =>
        {
            gates::output(Command::new(std::env::current_exe()?).args(&args[1..]))?
        }
        ["git", "status"] => {
            state::git(&r.worktree, &["--no-optional-locks", "status", "--short"])?
        }
        _ => bail!("evidence supports csr-engine transcript SESSION VIEW and git status"),
    };
    state::write(
        r,
        &format!("evidence/{name}"),
        &crate::redact::redact_private(&output),
    )
}
fn with_lead_input(
    keep: &Path,
    id: &str,
    read: impl FnOnce() -> Result<String>,
    write: impl FnOnce(&mut Run, &str) -> Result<()>,
) -> Result<()> {
    let expected = state::read(keep, id)?.lead;
    let text = read()?;
    with_write_authority(keep, id, &expected, |r| write(r, &text))
}

pub(super) fn with_write_authority(
    keep: &Path,
    id: &str,
    expected: &super::item::Origin,
    write: impl FnOnce(&mut Run) -> Result<()>,
) -> Result<()> {
    state::update(keep, id, |r| {
        let _guard = super::lead::room_lock(keep, &r.room, false)?;
        super::lead::require_current(keep, &r.room)?;
        let recorded = super::lead::record(keep, &r.room)?;
        ensure!(
            recorded.as_ref().is_none_or(|s| &s.lead == expected) && &r.lead == expected,
            "The room lead changed while reading the message."
        );
        write(r)
    })
}

pub fn run(keep: &Path, cmd: &Commands) -> Result<()> {
    run_with_message_io(keep, cmd, state::input, write_lead_message)
}

pub(super) fn run_with_message_io(
    keep: &Path,
    cmd: &Commands,
    read: impl FnOnce(&Path) -> Result<String>,
    write: impl FnOnce(&Path, &mut Run, &str, Option<&str>) -> Result<()>,
) -> Result<()> {
    if std::env::var_os("CSR_BRIDGE_RUN").is_some()
        && !matches!(
            cmd,
            Commands::Evidence { .. } | Commands::Ps { .. } | Commands::Gate { .. }
        )
    {
        bail!("this bridge command requires the lead")
    }
    match cmd {
        Commands::Grant { run, .. }
        | Commands::Steer { run, .. }
        | Commands::Answer { run, .. }
        | Commands::Resume { run, .. } => {
            super::lead::require_current(keep, &state::read(keep, run)?.room)?;
        }
        Commands::Run(_) => super::lead::require_cwd(keep, &std::env::current_dir()?)?,
        _ => {}
    }
    match cmd {
        Commands::Lead {
            command: LeadCommand::Take { force },
        } => {
            let (room, origin) = state::identity(&std::env::current_dir()?, keep, None)?;
            let db = super::store::BridgeStore::open(&super::store::default_path(keep))?;
            let caller = super::scope::BoundCaller { room, origin };
            let chain = super::scope::ancestor_chain(super::scope::current_ppid());
            let projects = dirs::home_dir()
                .context("home directory unavailable")?
                .join(".claude/projects");
            println!(
                "{}",
                super::lead::take(keep, &projects, &db, &caller, &chain, *force)?
            );
            Ok(())
        }
        Commands::Brief { json, session } => brief_cmd(keep, session.as_deref(), *json),
        Commands::Run(s) => {
            let (w, new_tree) = if let Some(w) = &s.worktree {
                (w.canonicalize()?, None)
            } else {
                let root = main_tree()?;
                let branch = s.new_worktree.as_deref().context("missing branch")?;
                state::git(&root, &["check-ref-format", "--branch", branch])?;
                let rev = s.from.as_deref().context("missing start commit")?;
                ensure!(
                    rev.len() >= 7 && rev.len() <= 40 && rev.bytes().all(|b| b.is_ascii_hexdigit()),
                    "--from requires a commit SHA"
                );
                let w = root.join(".testbed").join(branch);
                (w, Some((root, branch, rev)))
            };
            let r = launch::create(
                keep,
                &w,
                s,
                new_tree
                    .as_ref()
                    .map(|(root, branch, rev)| (root.as_path(), *branch, *rev)),
            )?;
            launch::detached(keep, &r, None)
        }
        Commands::Resume { run, message } => {
            let text = message.as_deref().map(state::input).transpose()?;
            state::update(keep, run, |r| super::lead::adopt_resume(keep, r))?;
            launch::detached(keep, &state::read(keep, run)?, text)
        }
        Commands::Supervise { run } => {
            (|| launch::supervise(keep, run, serde_json::from_reader(std::io::stdin())?))()
                .map_err(super::sanitize::scrub_diagnostic)
        }
        Commands::Ps { json: as_json } => {
            let mut rows = ps_rows(keep)?;
            // Subagents print after the runs. They are built here and never enter `ps_rows()`,
            // so nothing that counts live runs can see one.
            let children =
                crate::companion::bridge_view::children::ps_rows(keep, super::store::now_secs());
            for row in &rows {
                if !as_json {
                    println!(
                        "{} {} pid={} {} ({}s) lead={} {} sandbox_bypasses={} {}",
                        row["lane"].as_str().unwrap_or(""),
                        row["run"].as_str().unwrap_or(""),
                        row["pid"],
                        row["state"],
                        row["age_secs"],
                        row["lead_label"].as_str().unwrap_or(""),
                        row["lead"]["session"].as_str().unwrap_or(""),
                        row["sandbox_bypasses"],
                        row
                    );
                }
            }
            if *as_json {
                rows.extend(children);
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                for row in &children {
                    println!("{}", crate::companion::bridge_view::children::ps_line(row));
                }
            }
            Ok(())
        }
        Commands::Watch { run, until } => watch(keep, run, until),
        Commands::Stop { run } => {
            println!("{}", state::stop_by_caller(keep, run)?);
            Ok(())
        }
        Commands::Gate { names } => {
            let c = config::load(keep, &main_tree()?)?.config;
            let readings = gates::readings(&c, keep, names, "manual", "now")?;
            for g in &readings {
                println!("{} {} {}", g.at, g.name, g.message);
            }
            gates::passed(&readings)
        }
        Commands::Grant { run, grant } => {
            ensure!(
                super::sanitize::scrub_bridge_text(grant)?.1 == 0,
                "grant contains private text"
            );
            let (kind, v) = launch::parse_grant(grant)?;
            state::update(keep, run, |r| {
                ensure!(!state::alive(r), "worker is still live");
                let c = config::load(keep, &config::repo_root(&r.worktree)?)?.config;
                ensure!(
                    config::valid_grant(&c.safety, kind, v),
                    "forbidden grant {grant}"
                );
                if !r.grants.contains(grant) {
                    r.grants.push(grant.clone())
                }
                Ok(())
            })?;
            launch::detached(keep, &state::read(keep, run)?, None)
        }
        Commands::Steer { run, file } => with_lead_input(
            keep,
            run,
            || read(file),
            |r, text| write(keep, r, text, None),
        ),
        Commands::Answer { run, number, file } => {
            ensure!(
                (1..=3).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit()),
                "expected a question number of one to three digits"
            );
            with_lead_input(
                keep,
                run,
                || read(file),
                |r, text| write(keep, r, text, Some(number)),
            )
        }
        Commands::Evidence { run, name, command } => {
            if let Ok(worker) = std::env::var("CSR_BRIDGE_RUN") {
                ensure!(worker == *run, "wrong worker run");
                if command.get(1).is_some_and(|s| s == "transcript") {
                    let r = state::read(keep, run)?;
                    ensure!(
                        command
                            .get(2)
                            .is_some_and(|sid| sid == &format!("bridge:{}", r.id)
                                || Some(sid) == r.conversation.as_ref()),
                        "ask the lead to export other sessions"
                    );
                }
            }
            evidence(&state::read(keep, run)?, name, command)
        }
    }
}

/// Prompt text of the owner, one line, secrets scrubbed; `Details withheld` on a hit.
fn brief_clean(raw: &str, max: usize) -> String {
    super::sanitize::sanitize_body(raw, false)
        .ok()
        .map(|(s, _)| {
            let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
            super::item::truncate_utf8(&line, max).to_owned()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Details withheld".into())
}

/// The owner's newest 3 distinct prompts in `room`, from interactive sessions only. Never a
/// headless lead's prompt and never the `# AGENTS.md instructions` wrapper (design section 3).
fn brief_asks(db: &super::store::BridgeStore, room: &str) -> Result<Vec<String>> {
    let rows: Vec<String> = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT t.prompt FROM bridge_turns t
             JOIN bridge_presence p ON p.session = t.session
             WHERE t.room = ?1 AND p.mode = 'interactive' AND t.prompt IS NOT NULL
               AND t.prompt NOT LIKE '# AGENTS.md instructions%'
             ORDER BY t.updated_at DESC LIMIT 24",
        )?;
        let rows = stmt
            .query_map([room], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let mut asks: Vec<String> = Vec::new();
    for prompt in rows {
        let text = brief_clean(&prompt, 160);
        if !asks.contains(&text) {
            asks.push(text);
        }
        if asks.len() == 3 {
            break;
        }
    }
    Ok(asks)
}

/// Open tasks of `room`, newest update first: the latest status per task name that is not a
/// finished one (the list `routing_tasks::completed` uses).
fn brief_tasks(
    db: &super::store::BridgeStore,
    room: &str,
    now: f64,
) -> Result<Vec<(String, String)>> {
    let rows: Vec<String> = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT data FROM bridge_items
             WHERE room = ?1 AND kind = 'task' AND expires_at > ?2 ORDER BY seq",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![room, now], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })?;
    let mut latest: Vec<(String, String)> = Vec::new();
    for raw in rows {
        let data: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        let Some(label) = data["task"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(status) = data["status"].as_str().or_else(|| data["verb"].as_str()) else {
            continue;
        };
        let status = status.trim().to_ascii_lowercase();
        if matches!(status.as_str(), "" | "raise" | "flag") {
            continue;
        }
        latest.retain(|(l, _)| l != label);
        latest.push((label.to_owned(), status));
    }
    latest.retain(|(_, status)| {
        !matches!(
            status.as_str(),
            "accept"
                | "accepted"
                | "complete"
                | "completed"
                | "done"
                | "installed"
                | "merged"
                | "verified"
        )
    });
    latest.reverse();
    Ok(latest)
}

/// `bridge brief`: print what a session's first prompt carries. Writes nothing: it does not
/// enroll, stamp `human_at` or mark the session briefed.
fn brief_cmd(keep: &Path, session: Option<&str>, json: bool) -> Result<()> {
    use super::standing::{self, Standing, Verdict};
    use super::store::{self as st, Mode};
    ensure!(super::scope::is_enabled(keep), "The bridge is disabled.");
    let (room, origin) = state::identity(&std::env::current_dir()?, keep, session)?;
    let db_path = st::default_path(keep);
    let db = st::BridgeStore::open(&db_path)?;
    let now = st::now_secs();
    let presence = st::read_presence(&db_path, &room)?
        .into_iter()
        .find(|p| p.session == origin.session);
    let mode = presence.as_ref().map_or(Mode::Interactive, |p| p.mode);
    let block = super::brief::build(keep, &db, &room, &origin, mode, now)?;
    if !json {
        match block {
            Some(text) => println!("{}", text.trim_end()),
            None => println!(
                "No room brief: this room has nothing to brief (solo, bridge off or no consent)."
            ),
        }
        return Ok(());
    }
    let lead = standing::standing(keep, &db, &room, now)?;
    let next = match standing::verdict(lead.as_ref(), &origin, mode) {
        Verdict::Follow => "follow",
        Verdict::Take => "take",
        Verdict::Resume => "resume",
        Verdict::HeadlessNoTake => "headless_no_take",
    };
    let lead_json = lead.as_ref().map(|l| {
        json!({
            "label": l.label,
            "provider": l.origin.provider.as_str(),
            "session": l.origin.session,
            "standing": match l.standing {
                Standing::Live => "live",
                Standing::BetweenTurns => "between_turns",
                Standing::Gone => "gone",
            },
            "last_active": l.last_active,
            "mode": l.mode.as_str(),
            "driver": l.driver.as_ref().map(|d| json!({"provider": d.provider.as_str(), "session": d.session})),
        })
    });
    let owner = db
        .human_window(&room)?
        .map(|(session, at)| json!({"session": session, "at": at}));
    let runs: Vec<_> = state::list(keep)?
        .into_iter()
        .filter(|r| r.room == room && state::alive(r))
        .map(|r| json!({"lane": r.lane, "run": r.id, "label": r.label, "state": observed(&r)}))
        .collect();
    let tasks: Vec<_> = brief_tasks(&db, &room, now)?
        .into_iter()
        .map(|(task, status)| json!({"task": brief_clean(&task, 80), "status": status}))
        .collect();
    println!(
        "{}",
        json!({
            "room": room,
            "session": format!("{}:{}", origin.provider.as_str(), origin.session),
            "mode": mode.as_str(),
            "briefed_at": presence.as_ref().and_then(|p| p.briefed_at),
            "lead": lead_json,
            "owner": owner,
            "runs": runs,
            "tasks": tasks,
            "asks": brief_asks(&db, &room)?,
            "next": next,
            "block": block,
        })
    );
    Ok(())
}

fn write_lead_message(keep: &Path, r: &mut Run, text: &str, question: Option<&str>) -> Result<()> {
    let (text, _) = super::sanitize::scrub_bridge_text(text)?;
    if let Some(number) = question {
        state::write(r, &format!("inbox/{number:0>3}-answer.md"), &text)?;
        r.last_item = state::emit_locked(
            keep,
            r,
            ItemKind::Answer,
            &text,
            false,
            Some(number.parse()?),
        )?;
        if r.state == "waiting on lead" {
            r.state = "running".into();
        }
    } else {
        let c = config::load(keep, &config::repo_root(&r.worktree)?)?.config;
        let stamp = gates::time(&c.defaults.timezone)?;
        crate::companion::private::append(
            &r.directory.join("brief.md"),
            &format!("\n## LEAD STEER {stamp}\n\n{text}\n"),
            &r.directory,
        )?;
        r.last_item = state::emit_locked(keep, r, ItemKind::Decision, &text, false, None)?;
    }
    Ok(())
}

pub(crate) fn ps_rows(keep: &Path) -> Result<Vec<serde_json::Value>> {
    let mut rows = Vec::new();
    for r in state::list(keep)? {
        let reason = r
            .detail
            .strip_prefix("observed Codex command: ")
            .map(|old| format!("observed: {old}"));
        let reason = r
            .guard_incident
            .as_ref()
            .filter(|_| r.state != "stopped")
            .map(|i| i.reason.as_str())
            .or(reason.as_deref())
            .unwrap_or(&r.detail);
        let lead_info = super::lead::current(keep, &r.room)
            .filter(|i| i.origin.session == r.lead.session)
            .or_else(|| super::lead::recover_origin_info(keep, &r.lead));
        let lead_model = lead_info.as_ref().and_then(|i| i.model.as_deref());
        let lead_label = super::lead::format_node_label(r.lead.provider, lead_model, Some("lead"));
        let worker_role = if r.lane == "orch" { "orch" } else { "worker" };
        let worker_model = (!r.model.is_empty()).then_some(r.model.as_str());
        let worker_label =
            super::lead::format_node_label(r.provider, worker_model, Some(worker_role));
        rows.push(json!({
            "lane": r.lane,
            "run": r.id,
            "lead": r.lead,
            "lead_label": lead_label,
            "worker": r.provider,
            "worker_label": worker_label,
            "pid": r.pid,
            "live": state::alive(&r),
            "state": observed(&r),
            "unguarded": r.unguarded,
            "reason": reason,
            "stopped_by": r.stopped_by,
            "sandbox_bypasses": r.sandbox_bypasses.len(),
            "age_secs": (super::store::now_secs() - r.created) as u64,
            "last_item": r.last_item,
            "before": r.before,
            "after": r.after,
            "budget_points": r.budget.as_ref().map(|budget| budget.points),
        }));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::item::{Origin, Provider};

    #[test]
    fn ps_rows_labels_claude_lead_and_workers_without_model_unknown() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join(".claude-self-reflect/csr-companion");
        let worktree = tmp.path().join("repo");
        fs::create_dir_all(&worktree).unwrap();
        super::super::scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        let lead_no_model = Origin {
            provider: Provider::Claude,
            session: uuid::Uuid::new_v4().to_string(),
            worktree: worktree.to_string_lossy().into_owned(),
        };
        let lead_opus = Origin {
            provider: Provider::Claude,
            session: uuid::Uuid::new_v4().to_string(),
            worktree: worktree.to_string_lossy().into_owned(),
        };
        fs::create_dir_all(keep.join("usage")).unwrap();
        fs::write(
            keep.join("usage")
                .join(format!("{}.json", lead_opus.session)),
            json!({"at": 100.0, "model": {"id": "claude-opus-5-5"}}).to_string(),
        )
        .unwrap();

        let save_run = |id: &str, lane: &str, provider: Provider, model: &str, lead: &Origin| {
            let dir = keep.join("bridge-control").join(id);
            fs::create_dir_all(&dir).unwrap();
            let run = Run {
                supervisor: None,
                id: id.into(),
                lane: lane.into(),
                worktree: worktree.clone(),
                directory: dir,
                label: lane.into(),
                room: "r_test".into(),
                lead: lead.clone(),
                task_key: id.into(),
                conversation: None,
                provider,
                model: model.into(),
                created: 100.0,
                pid: 0,
                start: 0,
                argv: String::new(),
                state: "done".into(),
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
                attempt: 1,
            };
            state::save(&keep, &run).unwrap();
        };

        let id1 = uuid::Uuid::new_v4().to_string();
        let id2 = uuid::Uuid::new_v4().to_string();
        save_run(
            &id1,
            "astra",
            Provider::Codex,
            "gpt-5.3-astra",
            &lead_no_model,
        );
        save_run(
            &id2,
            "orch",
            Provider::Agy,
            "gemini-4-neon-high",
            &lead_opus,
        );

        let rows = ps_rows(&keep).unwrap();
        let r1 = rows.iter().find(|r| r["run"] == id1).unwrap();
        assert_eq!(r1["lead_label"], "Claude Code · lead");
        assert_eq!(r1["worker_label"], "Codex (Astra) · worker");
        let r2 = rows.iter().find(|r| r["run"] == id2).unwrap();
        assert_eq!(r2["lead_label"], "Claude Code (Opus) · lead");
        assert_eq!(r2["worker_label"], "AGY (Neon) · orch");
    }
}
