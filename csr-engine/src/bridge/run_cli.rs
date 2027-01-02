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
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Debug, Args)]
pub struct Start {
    /// Configured worker lane. When omitted, use the first eligible plan worker.
    ///
    /// Astra is reserved for owner-approved complex architecture design in an existing worktree.
    /// Verify the exact brief, rules, kickoff, room, worktree revision and lane before approval.
    /// Use Sol for builds, fixes, code reviews, rework and deployment.
    ///
    /// If approval is missing, use the approve-architecture command printed in the refusal.
    pub lane: Option<String>,
    #[arg(long)]
    pub brief: PathBuf,
    #[arg(
        long,
        required_unless_present_any = ["new_worktree", "dry"],
        conflicts_with = "new_worktree"
    )]
    pub worktree: Option<PathBuf>,
    /// Size an API lane's first prompt (free token count, the price, the cap) and start nothing.
    #[arg(long, conflicts_with_all = ["new_worktree", "from", "budget", "lead", "label", "rework_of"])]
    pub dry: bool,
    #[arg(long, requires = "from")]
    pub new_worktree: Option<String>,
    #[arg(long, requires = "new_worktree")]
    pub from: Option<String>,
    #[arg(long)]
    pub label: Option<String>,
    /// Count this as a rework round on the same task as the specified managed run.
    #[arg(long)]
    pub rework_of: Option<String>,
    /// Stop when the account's weekly meter rises by more than this many percentage points.
    #[arg(long, value_parser = super::budget::parse_points)]
    pub budget: Option<f64>,
    /// Override the enrolled provider ancestor with provider:session.
    #[arg(long)]
    pub lead: Option<String>,
}

impl Start {
    pub(super) fn lane(&self) -> &str {
        self.lane.as_deref().unwrap_or("sol")
    }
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
    /// Record the account owner's deliberate consent for one complex architecture attempt.
    ///
    /// Copy the command from the Astra refusal into your own interactive terminal in that
    /// workspace. Review the displayed task and context before confirming.
    /// The approval expires after 15 minutes. Retry the same bridge run or resume separately.
    /// An unrestricted process running as the same user can modify owner files.
    ApproveArchitecture {
        /// Request digest printed in the refusal.
        digest: String,
        /// Confirm the workspace matches the room printed in the refusal.
        #[arg(long)]
        room: String,
    },
    /// Continue the same conversation by its captured id.
    ///
    /// An Astra design resume requires a fresh owner approval for the exact run, next attempt,
    /// brief, kit, captured conversation history and message.
    Resume {
        run: String,
        /// Count a lead-requested rework round. Omit for recovery and permission retries.
        #[arg(long)]
        rework: bool,
        /// File with the message. `-` reads stdin.
        #[arg(long, conflicts_with = "text")]
        message: Option<PathBuf>,
        /// Inline message text.
        #[arg(long, conflicts_with = "message")]
        text: Option<String>,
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
    Supervise {
        run: String,
        #[arg(long)]
        rework: bool,
    },
}
#[derive(Debug, Subcommand)]
pub enum LeadCommand {
    /// Take the lead and read the room handoff.
    Take {
        #[arg(long)]
        force: bool,
    },
    /// Send an ask to the room's lead (or lead seat) and wake it.
    Say { text: String },
    /// Clear a lead seat pause/cap/failure hold and wake the seat now.
    Wake,
    /// Show which session would lead this room if the engine chose now. Changes nothing.
    /// It compares the lead with the others, as the regular check does, by the last meter readings.
    Elect {
        /// Show how the room's leads did so far instead.
        #[arg(long)]
        stats: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run one lead monitor poll pass at `now` (hidden, for testing/diagnostics).
    #[command(hide = true)]
    Poll {
        #[arg(long)]
        now: Option<f64>,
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
            // Printed as known now. A line that is still waiting for a fresh reading gets its
            // final form in `bridge ps` and the run's supervisor log. Never wait for it here.
            for line in super::gate_delta::lines(keep, &r) {
                println!("{line}");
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
    write: impl FnOnce(&mut Run, &str, u64) -> Result<()>,
) -> Result<()> {
    let expected = state::read(keep, id)?.lead;
    let text = read()?;
    with_write_authority(keep, id, &expected, |r, term| write(r, &text, term))
}

pub(super) fn apply_grant(
    keep: &Path,
    run: &str,
    grant: &str,
) -> Result<(bool, String, String, u64)> {
    ensure!(
        super::sanitize::scrub_bridge_text(grant)?.1 == 0,
        "grant contains private text"
    );
    let (kind, v) = launch::parse_grant(grant)?;
    state::update(keep, run, |r| {
        let _guard = super::lead::room_lock(keep, &r.room, false)?;
        let ctl = super::lead::require_run_control(keep, r)?;
        if r.seat {
            ensure!(
                super::lead::seat::seat_enabled(),
                "{}",
                super::lead::seat::SEAT_DISABLED_MSG
            );
        }
        ensure!(!state::alive(r), "worker is still live");
        let root = config::repo_root(&r.worktree)?;
        let c = config::load(keep, &root)?.config;
        ensure!(
            config::valid_grant(&c.safety, kind, v),
            "forbidden grant {grant}"
        );
        if !r.grants.iter().any(|g| g == grant) {
            r.grants.push(grant.to_owned())
        }
        launch::check_grant_approval(keep, r, &c, &root)?;
        Ok((r.seat, r.room.clone(), r.id.clone(), ctl.term))
    })
}

pub(super) fn with_write_authority(
    keep: &Path,
    id: &str,
    expected: &super::item::Origin,
    write: impl FnOnce(&mut Run, u64) -> Result<()>,
) -> Result<()> {
    state::update(keep, id, |r| {
        let _guard = super::lead::room_lock(keep, &r.room, false)?;
        let ctl = super::lead::require_run_control(keep, r)?;
        if !ctl.is_launcher {
            let recorded = super::lead::record(keep, &r.room)?;
            ensure!(
                recorded.as_ref().is_none_or(|s| &s.lead == expected) && &r.lead == expected,
                "The room lead changed while reading the message."
            );
        }
        write(r, ctl.term)
    })
}

fn log_lead_action(r: &Run, action: &str, term: u64) {
    let line = json!({
        "run": r.id,
        "action": action,
        "lead_term": term,
        "at": super::store::now_secs(),
    });
    let _ = crate::companion::private::append(
        &r.directory.join("log/supervisor.log"),
        &format!("{line}\n"),
        &r.directory,
    );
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
            Commands::Evidence { .. }
                | Commands::Ps { .. }
                | Commands::Gate { .. }
                | Commands::ApproveArchitecture { .. }
                | Commands::Lead {
                    command: LeadCommand::Elect { .. }
                }
        )
    {
        bail!("this bridge command requires the lead")
    }
    let initial_term = match cmd {
        Commands::Grant { run, .. }
        | Commands::Steer { run, .. }
        | Commands::Answer { run, .. }
        | Commands::Resume { run, .. } => {
            let r = state::read(keep, run)?;
            super::lead::require_run_control(keep, &r)?.term
        }
        Commands::Run(s) if s.dry => 0,
        Commands::Run(_) => super::lead::require_cwd(keep, &std::env::current_dir()?)?.term,
        _ => 0,
    };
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
            let mut write_err = None;
            let delivered = super::lead::take_and_deliver(
                keep,
                &projects,
                &db,
                &caller,
                &chain,
                *force,
                |text| {
                    let mut out = std::io::stdout().lock();
                    if let Err(e) = writeln!(out, "{text}").and_then(|()| out.flush()) {
                        write_err = Some(e);
                        return false;
                    }
                    true
                },
            )?;
            if let Some(e) = write_err {
                return Err(e.into());
            }
            ensure!(delivered, "failed to deliver lead handoff");
            Ok(())
        }
        Commands::Lead {
            command: LeadCommand::Say { text },
        } => {
            let (room, origin) = state::identity(&std::env::current_dir()?, keep, None)?;
            let db = super::store::BridgeStore::open(&super::store::default_path(keep))?;
            let target = super::lead::seat::resolve_lead_target(keep, &room)?;
            let is_owner = db
                .human_window(&room)?
                .is_some_and(|(sid, _)| sid == origin.session);
            let now = super::store::now_secs();
            let (clean, _) = super::sanitize::scrub_bridge_text(text)?;
            let summary_line = clean
                .lines()
                .find(|s| !s.trim().is_empty())
                .unwrap_or("ask");
            let summary = super::item::truncate_utf8(summary_line, super::MAX_SUMMARY_BYTES).into();
            let outcome = super::lead::publish_from_session(
                keep,
                &db,
                super::store::PublishRequest {
                    room: room.clone(),
                    origin,
                    kind: ItemKind::Ask,
                    summary,
                    data: json!({ "owner": is_owner }),
                    to: Some(target),
                    body: Some((super::item::BodyKind::Transcript, clean)),
                    enforce_body_cap: true,
                    trust: super::item::Trust::AgentReported,
                    event_key: format!("lead-say:{}", uuid::Uuid::new_v4()),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                },
                false,
            )?;
            let projects = super::claude_agents::projects_dir().unwrap_or_default();
            let _ = super::lead::drive::tick(keep, &projects, &room, super::store::now_secs());
            println!("{}", outcome.item.id);
            Ok(())
        }
        Commands::Lead {
            command: LeadCommand::Wake,
        } => {
            ensure!(
                super::lead::seat::seat_enabled(),
                "{}",
                super::lead::seat::SEAT_DISABLED_MSG
            );
            let (room, _) = super::scope::resolve_room(
                &std::env::current_dir()?,
                std::time::Instant::now() + crate::process::GIT_TIMEOUT,
            )
            .context("worktree has no bridge room")?;
            let _ = super::lead::seat::unpause(keep, &room)?
                .context("no lead seat recorded for this room")?;
            let limits = super::lead::seat::limits(keep);
            let projects = super::claude_agents::projects_dir().unwrap_or_default();
            let outcome = super::lead::drive::tick_with_limits(
                keep,
                &projects,
                &room,
                super::store::now_secs(),
                &limits,
                true,
            )?;
            println!("{outcome:?}");
            Ok(())
        }
        Commands::Lead {
            command: LeadCommand::Elect { stats, json },
        } => lead_elect_cmd(keep, *stats, *json),
        Commands::Lead {
            command: LeadCommand::Poll { now },
        } => {
            let projects = super::claude_agents::projects_dir().unwrap_or_default();
            super::lead::poll_once(keep, &projects, now.unwrap_or_else(super::store::now_secs));
            Ok(())
        }
        Commands::Brief { json, session } => brief_cmd(keep, session.as_deref(), *json),
        Commands::ApproveArchitecture { digest, room } => {
            launch::approve_architecture(keep, digest, room)
        }
        Commands::Run(s) if s.dry => super::dry_run::run(keep, s),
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
        Commands::Resume {
            run,
            rework,
            message,
            text,
        } => {
            let prompt = match (message.as_deref(), text.as_deref()) {
                (Some(file), None) => Some(read(file)?),
                (None, Some(inline)) => Some(inline.to_owned()),
                (None, None) => None,
                (Some(_), Some(_)) => bail!("pass either --message or --text"),
            };
            state::update(keep, run, |r| {
                launch::check_resume_approval(keep, r, prompt.as_deref(), *rework)?;
                if *rework {
                    launch::preflight_resume_rework(keep, r)?;
                }
                if r.seat {
                    ensure!(
                        super::lead::seat::seat_enabled(),
                        "{}",
                        super::lead::seat::SEAT_DISABLED_MSG
                    );
                    let _guard = super::lead::room_lock(keep, &r.room, false)?;
                    super::lead::require_run_control(keep, r)?;
                    Ok(())
                } else {
                    super::lead::adopt_resume(keep, r)
                }
            })?;
            let updated = state::read(keep, run)?;
            log_lead_action(&updated, "resume", initial_term);
            launch::detach(keep, &updated, prompt, *rework)
        }
        Commands::Supervise { run, rework } => (|| {
            launch::supervise(
                keep,
                run,
                serde_json::from_reader(std::io::stdin())?,
                *rework,
            )
        })()
        .map_err(super::sanitize::scrub_diagnostic),
        Commands::Ps { json: as_json } => {
            let mut rows = ps_rows(keep)?;
            // Subagents print after the runs. They are built here and never enter `ps_rows()`,
            // so nothing that counts live runs can see one.
            let child_rows =
                crate::companion::bridge_view::children::ps_rows(keep, super::store::now_secs());
            let (children, child_error) = match child_rows {
                Ok(children) => (children, None),
                Err(err) => (Vec::new(), Some(err)),
            };
            for row in &rows {
                if !as_json {
                    println!(
                        "{} {} pid={} {} ({}s) lead={} {} sandbox_bypasses={} {}",
                        row["lane"].as_str().unwrap_or(""),
                        row["run"].as_str().unwrap_or(""),
                        row["pid"],
                        row["state"],
                        row["age_secs"],
                        row["launcher_label"].as_str().unwrap_or(""),
                        row["launcher"]["session"].as_str().unwrap_or(""),
                        row["sandbox_bypasses"],
                        row
                    );
                    for delta in row["gate_delta"].as_array().into_iter().flatten() {
                        println!("  {}", delta["line"].as_str().unwrap_or_default());
                    }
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
            if let Some(err) = child_error {
                let diagnostic = super::sanitize::scrub_diagnostic(err)
                    .to_string()
                    .replace(['\r', '\n'], " ");
                eprintln!("bridge ps: could not read child agents: {diagnostic}");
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
            let (is_seat, room, run_id, term) = apply_grant(keep, run, grant)?;
            let action_term = if term > 0 { term } else { initial_term };
            if is_seat {
                super::lead::seat::clear_pause_for_run(keep, &room, &run_id)?;
            }
            let updated = state::read(keep, run)?;
            log_lead_action(&updated, "grant", action_term);
            launch::detached(keep, &updated, None)
        }
        Commands::Steer { run, file } => with_lead_input(
            keep,
            run,
            || read(file),
            |r, text, term| {
                launch::check_steer(keep, r)?;
                write(keep, r, text, None)?;
                log_lead_action(r, "steer", term);
                Ok(())
            },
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
                |r, text, term| {
                    write(keep, r, text, Some(number))?;
                    log_lead_action(r, "answer", term);
                    Ok(())
                },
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

fn lead_elect_cmd(keep: &Path, stats: bool, as_json: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let out = lead_elect_output(keep, &cwd, stats, as_json)?;
    if as_json {
        println!("{out}");
    } else {
        print!("{out}");
    }
    Ok(())
}

fn lead_elect_output(keep: &Path, cwd: &Path, stats: bool, as_json: bool) -> Result<String> {
    lead_elect_output_at(keep, cwd, stats, as_json, super::store::now_secs())
}

pub(super) fn lead_elect_output_at(
    keep: &Path,
    cwd: &Path,
    stats: bool,
    as_json: bool,
    now: f64,
) -> Result<String> {
    ensure!(super::scope::is_enabled(keep), "The bridge is disabled.");
    let (room, worktree) =
        super::scope::resolve_room(cwd, std::time::Instant::now() + crate::process::GIT_TIMEOUT)
            .context("worktree has no bridge room")?;
    let db_path = super::store::default_path(keep);
    let db = if db_path.exists() {
        Some(super::store::BridgeStore::open_read_only(&db_path)?)
    } else {
        None
    };
    let policy = super::lead::policy::Policy::load(keep)?;
    if stats {
        let s = match db.as_ref() {
            Some(db) => super::store_lead::room_stats(
                db,
                &room,
                policy.election.min_term_secs as f64,
                None,
            )?,
            None => super::store_lead::compute_stats(
                &room,
                &[],
                policy.election.min_term_secs as f64,
                None,
            ),
        };
        return Ok(if as_json {
            serde_json::to_string_pretty(&s)?
        } else {
            super::store_lead::format_stats(&s)
        });
    }
    let root = match config::repo_root(cwd) {
        Ok(root) => root,
        Err(_) if room == super::scope::folder_rooms::folder_room_id(Path::new(&worktree)) => {
            PathBuf::from(worktree)
        }
        Err(err) => return Err(err),
    };
    let cfg =
        if keep.join("bridge.toml").try_exists()? || root.join(".csr/bridge.toml").try_exists()? {
            Some(config::load(keep, &root)?.config)
        } else {
            None
        };
    let (mut cands, next_term) = match db.as_ref() {
        Some(db) => (
            super::lead::candidates::gather(
                keep,
                db,
                &room,
                cfg.as_ref(),
                &policy,
                &super::lead::candidates::GatherOpts {
                    now,
                    automatic: true,
                    include_incumbent: true,
                    exclude_sessions: &[],
                    exclude_seat_lanes: &[],
                },
            )?,
            db.next_lead_term(&room).unwrap_or(1),
        ),
        None => (Vec::new(), 1),
    };
    let codex_weekly = super::lead::report::cached_codex_weekly(cfg.as_ref(), keep, now);
    super::lead::candidates::apply_cached_codex_weekly(&mut cands, cfg.as_ref(), codex_weekly);
    let outcome = super::lead::election::elect_with_standing_lead(
        &cands,
        &policy,
        super::lead::election::seed(&room, next_term),
        cfg.as_ref()
            .map_or_else(super::schema::auto_handoff_margin, |cfg| {
                cfg.defaults.auto_handoff_margin_pct
            }),
    );
    Ok(if as_json {
        serde_json::to_string_pretty(&outcome)?
    } else {
        format!(
            "If the engine chose a lead now (nothing is changed):\n{}",
            super::lead::election::table(&outcome)
        )
    })
}

/// `bridge brief`: print what a session's first prompt carries. Writes nothing: it does not
/// enroll, stamp `human_at` or mark the session briefed.
fn brief_cmd(keep: &Path, session: Option<&str>, json: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    println!("{}", brief_output(keep, &cwd, session, json)?);
    Ok(())
}

fn brief_output(keep: &Path, cwd: &Path, session: Option<&str>, json: bool) -> Result<String> {
    use super::store::{self as st, Mode};
    ensure!(super::scope::is_enabled(keep), "The bridge is disabled.");
    let db_path = st::default_path(keep);
    if !db_path.exists() {
        super::scope::resolve_room(cwd, std::time::Instant::now() + crate::process::GIT_TIMEOUT)
            .context("worktree has no bridge room")?;
        return Ok(if json {
            "null".to_owned()
        } else {
            "No room brief: this room has nothing to brief (solo, bridge off or no consent)."
                .to_owned()
        });
    }
    let db = st::BridgeStore::open_read_only(&db_path)?;
    let (room, origin) = state::identity_read_only(cwd, &db, session)?;
    let mode = db
        .with_conn(|c| st::read_presence_conn(c, &room))?
        .into_iter()
        .find(|p| p.session == origin.session)
        .map_or(Mode::Interactive, |p| p.mode);
    let names = super::team::NameLookup::with_transcripts(keep, true);
    let view = super::brief::view_with_lookup(&names, &db, &room, &origin, mode, st::now_secs())?;
    Ok(match (view, json) {
        (Some(v), true) => serde_json::to_string(&v)?,
        (Some(v), false) => super::brief::render(&v).trim_end().to_owned(),
        (None, true) => "null".to_owned(),
        (None, false) => {
            "No room brief: this room has nothing to brief (solo, bridge off or no consent)."
                .to_owned()
        }
    })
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
    let runs = state::list(keep)?;
    let now = super::store::now_secs();
    for r in &runs {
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
        let model_of = |origin: &super::item::Origin| -> Option<String> {
            super::lead::current(keep, &r.room)
                .filter(|i| i.origin.session == origin.session)
                .or_else(|| super::lead::recover_origin_info(keep, origin))
                .and_then(|i| i.model)
        };
        let lead_model = model_of(&r.lead);
        let lead_label =
            super::lead::format_node_label(r.lead.provider, lead_model.as_deref(), Some("lead"));
        let launcher = super::lead::launcher(keep, r);
        let launcher_model = if launcher.session == r.lead.session {
            lead_model.clone()
        } else {
            model_of(&launcher)
        };
        let launcher_label =
            super::lead::format_node_label(launcher.provider, launcher_model.as_deref(), None);
        let worker_role = if r.seat {
            "lead seat"
        } else if r.lane == "orch" {
            "orch"
        } else {
            "worker"
        };
        let worker_model = (!r.model.is_empty()).then_some(r.model.as_str());
        let worker_label =
            super::lead::format_node_label(r.provider, worker_model, Some(worker_role));
        rows.push(json!({
            "lane": r.lane,
            "run": r.id,
            "assignment": super::helper_assignment::for_run(keep, r),
            "seat": r.seat,
            "lead": r.lead,
            "lead_label": lead_label,
            "launcher": launcher,
            "launcher_label": launcher_label,
            "worker": r.provider,
            "worker_label": worker_label,
            "pid": r.pid,
            "live": state::alive(r),
            "state": observed(r),
            "unguarded": r.unguarded,
            "reason": reason,
            "stopped_by": r.stopped_by,
            "sandbox_bypasses": r.sandbox_bypasses.len(),
            "age_secs": (now - r.created) as u64,
            "last_item": r.last_item,
            "before": r.before,
            "after": r.after,
            "gate_delta": super::gate_delta::compute(r, &runs, now, &state::alive),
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
                window: None,
                attempt: 1,
                seat: false,
                lead_term: 0,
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

    #[test]
    fn lead_elect_and_brief_on_missing_db_return_empty_room_without_creating_db() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join(".claude-self-reflect/csr-companion");
        let worktree = tmp.path().join("repo");
        fs::create_dir_all(&worktree).unwrap();
        let git = std::process::Command::new("git")
            .arg("init")
            .arg(&worktree)
            .output()
            .unwrap();
        assert!(git.status.success(), "git init failed");
        super::super::scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        assert!(!super::super::store::default_path(&keep).exists());

        let elect_txt = lead_elect_output(&keep, &worktree, false, false).unwrap();
        assert!(!elect_txt.is_empty());

        let stats_json = lead_elect_output(&keep, &worktree, true, true).unwrap();
        let stats: serde_json::Value = serde_json::from_str(&stats_json).unwrap();
        assert_eq!(stats["terms"], 0);

        let brief_txt = brief_output(&keep, &worktree, None, false).unwrap();
        assert!(
            brief_txt.contains("No room brief:"),
            "unexpected brief text: {brief_txt}"
        );
        let brief_json = brief_output(&keep, &worktree, None, true).unwrap();
        assert_eq!(brief_json, "null");

        assert!(
            !super::super::store::default_path(&keep).exists(),
            "missing bridge.db must not be created"
        );

        fs::write(keep.join("bridge.toml"), "malformed = [").unwrap();
        assert!(lead_elect_output(&keep, &worktree, false, true).is_err());
        assert!(!super::super::store::default_path(&keep).exists());
    }
}
