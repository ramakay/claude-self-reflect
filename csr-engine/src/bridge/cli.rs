//! CLI entry points mounted at `csr-engine companion bridge <subcommand>`.

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Subcommand};
use serde_json::json;

use super::item::{Origin, Provider};
use super::scope;
use super::store::{self, BridgeStore};
use crate::companion::private;

#[derive(Args, Debug)]
pub struct BridgeArgs {
    #[command(subcommand)]
    pub command: BridgeCmd,
}

#[derive(Subcommand, Debug)]
pub enum BridgeCmd {
    /// Wait once in an enrolled interactive agy background command. Completion may resume the agent.
    AgyWait {
        /// Stop without rearming after this many seconds.
        #[arg(long,default_value_t=300,value_parser=clap::value_parser!(u64).range(1..=600))]
        seconds: u64,
    },
    /// Local Pi extension. Requires Pi vendor consent and a live Pi parent.
    PiReceiver {
        #[arg(long)]
        session: String,
        #[arg(long)]
        check: Option<String>,
        #[arg(long, conflicts_with = "check")]
        detach: bool,
    },
    /// Back up the bridge, stop the managed daemon and print its plist for restart.
    #[command(hide = true)]
    PrepareInstall,
    /// Verify an exact commit in a fresh Studio worktree and stamp its artifact.
    Verify {
        #[arg(long)]
        tip: Option<String>,
    },
    /// Verify and install a reported release using an owner's recipe.
    Recipe {
        name: String,
        #[arg(long)]
        tip: Option<String>,
        #[arg(long)]
        label: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(flatten)]
    Worker(super::builder::Commands),
    #[command(flatten)]
    Runs(super::run_cli::Commands),
    #[command(flatten)]
    Messages(super::message_cli::Commands),
    /// Inspect the effective bridge configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCmd,
    },
    /// Show live bridge consent, room, active peers, and item stats.
    Status {
        /// Repository path to inspect (default: current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Print JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Show or change automatic wakes for addressed asks and tasks.
    Wake {
        #[arg(value_parser = ["on", "off"])]
        state: Option<String>,
    },
    /// List every session in this folder's room: name, vendor, role, context, state and id.
    /// Read-only; run it instead of asking peers to broadcast who they are.
    Team {
        /// Folder inside the repository (default: current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// The asking session's id, marked `you`.
        #[arg(long)]
        session: Option<String>,
        /// Print JSON output.
        #[arg(long)]
        json: bool,
    },
    /// Show a newest-first room signal feed: header (team, runs, meters), events, folded edits,
    /// and ask-to-answer stats. Read-only; no enroll, no stamp.
    Feed {
        /// Folder inside the repository (default: current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Maximum number of feed rows to show.
        #[arg(long, default_value_t = 30)]
        limit: usize,
        /// Only include activity from the last N minutes.
        #[arg(long)]
        since: Option<f64>,
        /// Print rows as a JSON array with stable keys.
        #[arg(long)]
        json: bool,
    },
    /// Name a folder that is not a git repository so it gets its own room.
    Room {
        #[command(subcommand)]
        command: RoomCmd,
    },
    #[command(hide = true)]
    SetupHandoffState {
        #[arg(long)]
        enabling_bridge: bool,
    },
    #[command(hide = true)]
    SetupConsentPrompt,
    /// Turn the live bridge on (`<keep>/bridge.json`).
    On,
    /// Turn the live bridge off (`<keep>/bridge.json`).
    Off,
    /// Explicitly enroll a session in the bridge room for `--cwd`.
    Join {
        /// Provider name: claude, codex, or agy.
        #[arg(long)]
        provider: String,
        /// Session id to enroll.
        #[arg(long)]
        session: String,
        /// Working directory inside the git repository or a named folder (default: current directory).
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Optional host agent PID to bind (defaults to nearest provider ancestor).
        #[arg(long)]
        pid: Option<u32>,
        /// Absolute stream-json log to watch for loops in an unmanaged agy run.
        #[arg(long)]
        stream_json: Option<PathBuf>,
        /// Keep this session in the room without participating in lead selection.
        #[arg(long, conflicts_with = "participate")]
        independent: bool,
        /// Restore this session's eligibility for normal lead selection.
        #[arg(long)]
        participate: bool,
    },
    /// Auto-compact for Codex sessions: its state, its setting, compact now, cancel.
    CodexCompact {
        #[command(subcommand)]
        command: crate::companion::codex_compact::Cmd,
    },
    /// Leave the bridge for `--session` and clear its pending inbox rows.
    Leave {
        /// Session id to mark left.
        #[arg(long)]
        session: String,
    },
    /// Handle an agent lifecycle hook event (`codex` or `agy`).
    Hook {
        /// Agent runtime: codex or agy.
        provider: String,
        /// Lifecycle event: session-start, pre-invocation, prompt-submit, post-tool-use, or stop.
        event: String,
    },
    /// Run one incremental Codex rollout tail pass into `bridge.db`.
    Tail {
        /// Optional override for `$CODEX_HOME`.
        #[arg(long)]
        codex_home: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Validate owner and repository policy and print each value's source.
    Check {
        #[arg(long)]
        repo: Option<PathBuf>,
    },
}

/// A folder joins the bridge only when it is named here; nothing adds one on
/// its own. A git repository always uses its repository room.
#[derive(Subcommand, Debug)]
pub enum RoomCmd {
    /// Give a folder outside git its own room (written to `<keep>/bridge-folders`).
    Add {
        /// Folder to name (made absolute and canonical).
        folder: PathBuf,
    },
    /// Stop treating a folder as a room.
    Remove {
        /// Folder to un-name.
        folder: PathBuf,
    },
    /// List the named folders and their room ids.
    List {
        /// Print JSON output.
        #[arg(long)]
        json: bool,
    },
}

fn keep_dir() -> PathBuf {
    private::default_root()
}

pub fn run(args: &BridgeArgs) -> Result<()> {
    let keep = keep_dir();
    match &args.command {
        BridgeCmd::AgyWait { seconds } => super::wake_wait::agy::run(&keep, *seconds),
        BridgeCmd::PiReceiver {
            session,
            check,
            detach,
        } => super::pi_wake::receiver(&keep, session, check.as_deref(), *detach),
        BridgeCmd::PrepareInstall => {
            if let Some(daemon) = crate::setup::install::prepare_install(&keep)? {
                println!("{}", daemon.plist.display());
            }
            Ok(())
        }
        BridgeCmd::Verify { tip } => super::verify::run(&keep, tip.as_deref()),
        BridgeCmd::Recipe {
            name,
            tip,
            label,
            dry_run,
        } => super::recipe::run(&keep, name, tip.as_deref(), label.as_deref(), *dry_run),
        BridgeCmd::Worker(cmd) => super::builder::run(&keep, cmd),
        BridgeCmd::Runs(cmd) => super::run_cli::run(&keep, cmd),
        BridgeCmd::Messages(cmd) => super::message_cli::run(&keep, cmd),
        BridgeCmd::Config {
            command: ConfigCmd::Check { repo },
        } => {
            let cwd = std::env::current_dir()?;
            if let Err(error) = super::config::check(&keep, repo.as_deref().unwrap_or(&cwd)) {
                eprintln!("{error:#}");
                std::process::exit(2);
            }
            Ok(())
        }
        BridgeCmd::Status { cwd, json: as_json } => run_status(&keep, cwd.as_deref(), *as_json),
        BridgeCmd::Wake { state } => {
            if let Some(state) = state {
                super::wake_setting::write(&keep, state == "on")?;
            }
            println!("{}", super::wake_setting::line(&keep));
            Ok(())
        }
        BridgeCmd::Team {
            cwd,
            session,
            json: as_json,
        } => super::team::run_cli(&keep, cwd.as_deref(), session.as_deref(), *as_json),
        BridgeCmd::Feed {
            cwd,
            limit,
            since,
            json: as_json,
        } => super::feed::run_cli(&keep, cwd.as_deref(), *limit, *since, *as_json),
        BridgeCmd::Room { command } => run_room(&keep, command),
        BridgeCmd::SetupHandoffState { enabling_bridge } => {
            if scope::consent_state(&keep).unwrap_or(*enabling_bridge) {
                let defaults = super::handoff_config::defaults(&keep)?;
                println!("{}", if defaults.auto_handoff { "on" } else { "off" });
            }
            Ok(())
        }
        BridgeCmd::SetupConsentPrompt => {
            let vendors = dirs::home_dir()
                .as_deref()
                .map(scope::installed_vendors)
                .unwrap_or_default();
            if let Some(prompt) = crate::setup::consent::installer_bridge_prompt(&keep, &vendors) {
                println!("{prompt}");
            }
            Ok(())
        }
        BridgeCmd::On => run_toggle(&keep, true),
        BridgeCmd::Off => run_toggle(&keep, false),
        BridgeCmd::Join {
            provider,
            session,
            cwd,
            pid,
            stream_json,
            independent,
            participate,
        } => run_join(
            &keep,
            provider,
            session,
            cwd.as_deref(),
            *pid,
            stream_json.as_deref(),
            if *participate {
                Some(false)
            } else {
                independent.then_some(true)
            },
        ),
        BridgeCmd::CodexCompact { command } => crate::companion::codex_compact::run_cli(command),
        BridgeCmd::Leave { session } => run_leave(&keep, session),
        BridgeCmd::Hook { provider, event } => run_hook(&keep, provider, event),
        BridgeCmd::Tail { codex_home } => run_tail(&keep, codex_home.as_deref()),
    }
}

fn run_room(keep: &std::path::Path, command: &RoomCmd) -> Result<()> {
    use scope::folder_rooms::{self as rooms, AddOutcome};
    match command {
        RoomCmd::Add { folder } => {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
            let deadline = Instant::now() + crate::process::GIT_TIMEOUT;
            match rooms::add(keep, &home, folder, deadline)? {
                AddOutcome::Added(path) => println!(
                    "Named {} as room {}. Sessions started in it now join the bridge.",
                    path.display(),
                    rooms::folder_room_id(&path)
                ),
                AddOutcome::AlreadyListed(path) => println!(
                    "{} is already named (room {}).",
                    path.display(),
                    rooms::folder_room_id(&path)
                ),
                AddOutcome::CoveredByGit(top) => println!(
                    "{} is inside the git repository at {}; its repository room already covers it. Nothing written.",
                    folder.display(),
                    top.display()
                ),
            }
        }
        RoomCmd::Remove { folder } => match rooms::remove(keep, folder)? {
            Some(path) => println!("Removed {} from the named folders.", path.display()),
            None => println!("{} was not a named folder.", folder.display()),
        },
        RoomCmd::List { json: as_json } => {
            let folders = rooms::list(keep);
            if *as_json {
                let rows: Vec<_> = folders
                    .iter()
                    .map(|f| json!({ "folder": f, "room": rooms::folder_room_id(f) }))
                    .collect();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({ "folders": rows }))?
                );
            } else if folders.is_empty() {
                println!("No named folders. Add one with `csr-engine companion bridge room add <folder>`.");
            } else {
                for f in &folders {
                    println!("{}  {}", rooms::folder_room_id(f), f.display());
                }
            }
        }
    }
    Ok(())
}

fn run_status(keep: &std::path::Path, cwd: Option<&std::path::Path>, as_json: bool) -> Result<()> {
    for (name, message) in [
        (
            "bridge-integrity-pending",
            "Bridge integrity recovery is pending",
        ),
        (
            "bridge.blocked",
            "Bridge writes stopped after repeated SQLite errors",
        ),
    ] {
        let marker = keep.join(name);
        if marker.try_exists()? {
            if as_json {
                println!(
                    "{}",
                    json!({"state":"blocked","blocker":message,"file":marker,
                        "auto_wake":super::wake_setting::enabled(keep)})
                );
            } else {
                println!("BLOCKER: {message}. See {}", marker.display());
                println!("{}", super::wake_setting::line(keep));
            }
            return Ok(());
        }
    }
    let integrity_notice = keep
        .join("bridge-integrity-blocker.json")
        .try_exists()?
        .then_some("Bridge integrity recovery needs attention. A room notice is pending.");
    let enabled = scope::is_enabled(keep);
    let consent = scope::consent_state(keep);
    let kill_switched = scope::kill_switched();
    let vendors = dirs::home_dir()
        .map(|h| scope::installed_vendors(&h))
        .unwrap_or_default();
    let dir = cwd
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok());
    let room = dir
        .as_deref()
        .and_then(|d| scope::resolve_room(d, Instant::now() + crate::process::GIT_TIMEOUT));
    let now = store::now_secs();
    let db_path = store::default_path(keep);
    let capacity = super::capacity::read(None, keep, now);
    let agy = if crate::companion::agy::enabled() {
        crate::companion::paths::read_json(&keep.join(crate::companion::agy::FILE))
    } else {
        serde_json::Value::Null
    };

    let store = if db_path.exists() {
        Some(BridgeStore::open_read_only(&db_path)?)
    } else {
        None
    };
    let (sessions, items, pending, stop_blocks, room_peers) = if let Some(store) = &store {
        let (s, i, p) = store.summary_stats(now)?;
        let sb = store.total_stop_blocks(None)?;
        let peers = match &room {
            Some((r, _)) => store.room_snapshot(r, None, 0, now)?.peers.len(),
            None => 0,
        };
        (s, i, p, sb, peers)
    } else {
        (0, 0, 0, 0, 0)
    };
    let db_bytes = match std::fs::metadata(&db_path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };

    let (lead_view, lead_rec, seat_rec) = if let Some((r, _)) = &room {
        let rec = super::lead::record(keep, r).ok().flatten();
        let seat = super::lead::seat::read(keep, r).ok().flatten();
        let view = rec.as_ref().and_then(|rec| {
            store
                .as_ref()
                .and_then(|db| super::standing::of_record_in(keep, db, r, rec, now).ok())
        });
        (view, rec, seat)
    } else {
        (None, None, None)
    };

    // A disconnected TUI can leave the standalone daemon holding the writer
    // even after the Bridge lease ends. Keep this separate from elections.
    let mobile_warning = lead_rec.as_ref().and_then(|rec| {
        if !enabled || rec.lead.provider != Provider::Codex || !cfg!(target_os = "macos") {
            return None;
        }
        let home = crate::hooks::install_codex::codex_home(&dirs::home_dir()?);
        let limit = std::time::Duration::from_millis(400);
        mobile_writer_warning(&home, &rec.lead.session, limit)
    });
    let lead_json = lead_rec.as_ref().map(|rec| {
        let standing = lead_view.as_ref().map(|v| v.standing);
        let term = lead_view.as_ref().map_or(rec.term, |v| v.term);
        let label = lead_view
            .as_ref()
            .map(|v| v.label.clone())
            .or_else(|| rec.info.as_ref().map(|i| i.label.clone()))
            .unwrap_or_else(|| super::lead::label(rec.lead.provider, None));
        json!({
            "session": rec.lead.session,
            "provider": rec.lead.provider,
            "label": label,
            "standing": standing,
            "mobile_warning": mobile_warning,
            "mode": lead_view.as_ref().map(|v| v.mode).or(rec.mode),
            "term": term,
            "lease_until": rec.lease_until,
            "lease_source": rec.lease_source,
            "last_election": rec.election,
        })
    });
    let seat_json = seat_rec.as_ref().map(|s| {
        let wakes_1h = s
            .wakes
            .iter()
            .filter(|&&ts| ts <= now && now - ts < 3600.0)
            .count();
        json!({
            "lane": s.lane,
            "run": s.run,
            "conversation": s.conversation,
            "term": s.term,
            "last_wake": s.last_wake,
            "wakes_last_hour": wakes_1h,
            "paused": s.paused,
            "pause_reason": s.pause_reason,
        })
    });

    if as_json {
        let mut out = json!({
            "enabled": enabled,
            "consent": consent,
            "kill_switched": kill_switched,
            "auto_wake": super::wake_setting::enabled(keep),
            "vendors": vendors.iter().map(|v| v.as_str()).collect::<Vec<_>>(),
            "room": room.as_ref().map(|(r, _)| r),
            "worktree": room.as_ref().map(|(_, w)| w),
            "room_peers": room_peers,
            "sessions": sessions,
            "items": items,
            "pending": pending,
            "stop_blocks": stop_blocks,
            "db_bytes": db_bytes,
            "agy": agy,
            "claude_models": capacity,
            "lead": lead_json,
            "seat": seat_json,
        });
        if let Some(notice) = integrity_notice {
            out["integrity_notice"] = json!(notice);
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        if let Some(notice) = integrity_notice {
            println!("BLOCKER: {notice}");
        }
        println!(
            "CSR live bridge: {} (kill_switch={})",
            if enabled { "on" } else { "off" },
            if kill_switched { "on" } else { "off" }
        );
        println!("{}", super::wake_setting::line(keep));
        match super::handoff_config::defaults(keep) {
            Ok(defaults) if defaults.auto_handoff => println!(
                "Auto lead hand-off: on (below floor + {} points)",
                defaults.auto_handoff_margin_pct
            ),
            _ => println!("Auto lead hand-off: off (setup can turn it on)"),
        }
        println!("  vendors: {}", scope::vendor_disclosure(&vendors));
        if let Some(line) = capacity.line() {
            println!("  {line}");
        }
        if let Some(advice) = capacity.advice() {
            println!("  {advice}");
        }
        if let Some((r, w)) = &room {
            println!("  room: {r} ({w}) — {room_peers} active peer(s)");
        } else {
            println!("  room: none (not inside a git repository or a named folder)");
        }
        if let Some(rec) = &lead_rec {
            let label = lead_view
                .as_ref()
                .map(|v| v.label.as_str())
                .or_else(|| rec.info.as_ref().map(|i| i.label.as_str()))
                .unwrap_or("unknown");
            let standing_str = match lead_view.as_ref().map(|v| v.standing) {
                Some(super::standing::Standing::Live) => "live",
                Some(super::standing::Standing::BetweenTurns) => "between turns",
                Some(super::standing::Standing::Gone) => "gone",
                None if rec.ended => "ended",
                None => "live",
            };
            let term = lead_view.as_ref().map_or(rec.term, |v| v.term);
            let term_part = if term > 0 {
                format!(", term {term}")
            } else {
                String::new()
            };
            let lease_part = if lead_view
                .as_ref()
                .is_some_and(|v| v.standing == super::standing::Standing::BetweenTurns)
            {
                rec.lease_until
                    .and_then(super::gates::pacific_time_at)
                    .map(|t| format!(", lease until {t}"))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            println!("  lead: {label} ({standing_str}{term_part}{lease_part})");
            if let Some(warning) = mobile_warning {
                println!("  {warning}");
            }
            if let Some(elec) = &rec.election {
                println!("  last election: {}", elec.reason);
            }
        }
        if let Some(s) = &seat_rec {
            let wakes_1h = s
                .wakes
                .iter()
                .filter(|&&ts| ts <= now && now - ts < 3600.0)
                .count();
            let last_wake_str = if s.last_wake > 0.0 {
                super::gates::pacific_time_at(s.last_wake).unwrap_or_else(|| "unknown".into())
            } else {
                "never".into()
            };
            let pause_part = if s.paused {
                format!(
                    ", paused ({})",
                    s.pause_reason.as_deref().unwrap_or("manual/cap")
                )
            } else {
                String::new()
            };
            println!(
                "  lead seat: {} (run {}, term {}, last wake {}, {} wake(s) in last hour{})",
                s.lane, s.run, s.term, last_wake_str, wakes_1h, pause_part
            );
        }
        println!(
            "  store: {sessions} active session(s), {items} item(s), {pending} pending, {stop_blocks} stop block(s)"
        );
        println!("  bridge.db: {db_bytes} bytes");
        print_agy_status(&agy);
    }
    Ok(())
}

/// `limit` is how long `lsof` may take; without an answer nothing is said.
fn mobile_writer_warning(
    home: &std::path::Path,
    session: &str,
    limit: std::time::Duration,
) -> Option<&'static str> {
    use crate::process::CommandDeadline;

    let id = uuid::Uuid::parse_str(session).ok()?;
    let lock = home.join("thread-writer-locks").join(format!("{id}.lock"));
    if !lock.is_file() {
        return None;
    }
    let state = std::fs::read(home.join("app-server-daemon/app-server.pid")).ok()?;
    let daemon: serde_json::Value = serde_json::from_slice(&state).ok()?;
    let pid = u32::try_from(daemon["pid"].as_u64()?).ok()?;
    let identity = &daemon["processIdentity"];
    let started = identity["startSeconds"]
        .as_i64()?
        .checked_mul(1_000_000)?
        .checked_add(identity["startMicroseconds"].as_i64()?)?;
    if scope::proc_info(pid)?.started_at_us != started {
        return None;
    }
    // Never open, acquire or unlink the lock. A leftover file alone is normal.
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-nP", "-a", "-p", &pid.to_string(), "-t"])
        .arg(lock)
        .output_with_deadline(limit)
        .ok()?;
    (output.status.success() && std::str::from_utf8(&output.stdout).ok()?.trim() == pid.to_string())
        .then_some(
            "The shared Codex service has the lead thread open. That is normal. \
             If Codex Mobile cannot open the thread, use a separate Mobile thread in this \
             Bridge room, or finish the lead's turn and /exit its terminal. \
             Do not stop the Codex service for this: every Codex session on it would stop.",
        )
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn mobile_writer_requires_matching_live_daemon_and_open_thread() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let id = uuid::Uuid::new_v4().to_string();
    let locks = home.join("thread-writer-locks");
    let daemon = home.join("app-server-daemon");
    std::fs::create_dir(&locks).unwrap();
    std::fs::create_dir(&daemon).unwrap();
    let pid = std::process::id();
    let started = scope::proc_info(pid).unwrap().started_at_us;
    let write_pid = |start: i64| {
        let state = json!({"pid": pid, "processIdentity": {
            "startSeconds": start / 1_000_000, "startMicroseconds": start % 1_000_000
        }});
        std::fs::write(daemon.join("app-server.pid"), state.to_string()).unwrap();
    };
    let file = std::fs::File::create(locks.join(format!("{id}.lock"))).unwrap();
    write_pid(started + 1);
    // Here the time limit only guards against a hang; a busy machine needs more.
    let warning =
        |session: &str| mobile_writer_warning(home, session, std::time::Duration::from_secs(10));
    assert!(warning(&id).is_none());
    write_pid(started);
    assert!(warning("../invalid").is_none());
    // An open thread is normal on a shared service: never tell a person to stop it.
    assert!(!warning(&id).unwrap().contains("daemon stop"));
    drop(file);
    assert!(warning(&id).is_none());
}

fn print_agy_status(agy: &serde_json::Value) {
    use super::gates::{self, AGY_CLAUDE_GPT, AGY_GEMINI};

    let Some(at) = agy["at"]
        .as_f64()
        .filter(|at| *at > 0.)
        .and_then(gates::pacific_time_at)
    else {
        println!("  agy usage: unknown");
        return;
    };
    for name in [AGY_GEMINI, AGY_CLAUDE_GPT] {
        let buckets = agy["groups"]
            .as_array()
            .and_then(|groups| groups.iter().find(|g| g["name"] == name))
            .and_then(|group| group["buckets"].as_array());
        let left = |window: &str| {
            buckets
                .and_then(|buckets| buckets.iter().find(|b| b["window"] == window))
                .and_then(|b| b["left"].as_f64())
                .filter(|left| (0. ..=1.).contains(left))
                .map_or_else(
                    || "unknown".to_owned(),
                    |left| format!("{:.1}% left", left * 100.),
                )
        };
        println!(
            "  agy {name}: weekly {}, 5h {} (read {at})",
            left("weekly"),
            left("5h")
        );
    }
}

fn run_toggle(keep: &std::path::Path, on: bool) -> Result<()> {
    let home = dirs::home_dir();
    let vendors = home
        .as_deref()
        .map(scope::installed_vendors)
        .unwrap_or_default();
    toggle_and_install(keep, on, &vendors, || {
        if let (Some(h), Ok(exe)) = (home.as_deref(), std::env::current_exe()) {
            super::setup_vendors::install(h, &exe, &vendors);
        }
    })?;
    if let Some(h) = home.as_deref() {
        super::instructions::sync(keep, h, |notice| println!("{notice}"));
    }
    Ok(())
}

fn toggle_and_install(
    keep: &std::path::Path,
    on: bool,
    vendors: &[Provider],
    install: impl FnOnce(),
) -> Result<()> {
    toggle_with_vendors(keep, on, vendors)?;
    if on {
        let _ = super::kits::ensure_plain(keep);
        install();
    }
    Ok(())
}

pub(super) fn toggle_with_vendors(
    keep: &std::path::Path,
    on: bool,
    vendors: &[Provider],
) -> Result<()> {
    let mut approved = scope::consented_vendors(keep);
    if on {
        let pending = super::setup_vendors::pending(vendors, &approved);
        println!("{}", super::setup_vendors::DISCLOSURE);
        println!("Receiving vendors: {}.", scope::vendor_disclosure(vendors));
        println!("{}", super::setup_vendors::SCRUB_NOTICE);
        approved.extend(pending.iter().copied());
        scope::set_enabled(keep, true, "cli", &approved)?;
        println!("Live bridge turned on. Run `csr-engine companion bridge off` to turn it off.");
        super::setup_vendors::queue_notice(keep, &pending);
    } else {
        scope::set_enabled(keep, false, "cli", &approved)?;
        println!("Live bridge turned off.");
    }
    Ok(())
}

fn run_join(
    keep: &std::path::Path,
    provider_raw: &str,
    session: &str,
    cwd: Option<&std::path::Path>,
    pid: Option<u32>,
    stream_json: Option<&std::path::Path>,
    mode: Option<bool>,
) -> Result<()> {
    let Some(provider) = Provider::parse(provider_raw) else {
        bail!("unknown provider '{provider_raw}'");
    };
    ensure!(
        provider != Provider::Pi,
        "Join Pi from its interactive receipt extension only."
    );
    let dir = match cwd {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let Some((room, worktree)) =
        scope::resolve_room(&dir, Instant::now() + crate::process::GIT_TIMEOUT)
    else {
        bail!(
            "{} is not inside a git repository or a named folder (see `bridge room add`)",
            dir.display()
        );
    };
    let agent = match pid {
        Some(p) => scope::proc_info(p).map(|info| (info.pid, info.started_at_us)),
        None => scope::agent_process_for_join(provider),
    };
    ensure!(
        mode != Some(false) || !super::independent::requested(),
        "Unset CSR_BRIDGE_INDEPENDENT before using --participate."
    );
    let mode = mode.or_else(|| {
        (super::independent::requested() && std::env::var_os("CSR_BRIDGE_RUN").is_none())
            .then_some(true)
    });
    let watch = if let Some(path) = stream_json {
        ensure!(
            provider == Provider::Agy,
            "--stream-json requires --provider agy"
        );
        let process = agent.context("--stream-json requires a verified agy PID")?;
        Some((path, process))
    } else {
        None
    };
    let store = BridgeStore::open(&store::default_path(keep))?;
    let origin = Origin {
        provider,
        session: session.to_string(),
        worktree: worktree.clone(),
    };
    if mode.is_some() {
        super::independent::verify_cli(keep, &store, &room, &origin, agent)?;
    }
    {
        let _guard = mode
            .map(|_| super::lead::room_lock_fast(keep, &room))
            .transpose()?;
        if let Some(value) = mode {
            let chain = scope::ancestor_chain(scope::current_ppid());
            super::independent::verify_cli_identity(keep, &store, &room, &origin, agent, &chain)?;
            if value {
                super::independent::refuse_current_lead(keep, &room, &origin)?;
            }
        }
        if let Some((path, process)) = watch {
            super::loop_watch::declare(keep, session, process, Some(path), None)?;
        }
        store::explicit_join_with_mode(&store, &room, &origin, agent, store::now_secs(), mode)?;
    }
    if provider == Provider::Claude {
        super::team::capture_claude_handle(keep, session);
    }
    println!(
        "{}",
        json!({
            "joined": true,
            "provider": provider.as_str(),
            "session": session,
            "room": room,
            "worktree": worktree,
            "agent_pid": agent.map(|(p, _)| p),
            "independent": store.is_independent(session)?,
        })
    );
    Ok(())
}

fn run_leave(keep: &std::path::Path, session: &str) -> Result<()> {
    let store = BridgeStore::open(&store::default_path(keep))?;
    store.mark_session_left(session, store::now_secs())?;
    println!("{}", json!({ "left": true, "session": session }));
    Ok(())
}

fn run_hook(keep: &std::path::Path, provider: &str, event: &str) -> Result<()> {
    use crate::hooks::post_tool_use::confirmed_edits::HOOK_EVENT;

    if std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() == Ok("1") {
        if provider == "agy" {
            println!("{{}}");
        }
        return Ok(());
    }

    let (event, memory) = match (provider, event) {
        ("codex" | "agy", "session-start-memory") => ("session-start", true),
        ("codex", "prompt-submit-memory") => ("prompt-submit", true),
        ("agy", "pre-invocation-memory") => ("pre-invocation", true),
        _ => (event, false),
    };
    if event == "pre-tool-use" && matches!(provider, "agy" | "claude" | "codex") {
        super::guard::hook(keep, provider);
        return Ok(());
    }
    let compact = provider == "codex" && super::codex::COMPACT_EVENTS.contains(&event);
    let what_if = matches!(provider, "codex" | "agy") && matches!(event, "stop" | "stop-what-if");
    if !matches!(event, "session-start" | HOOK_EVENT)
        && !memory
        && !compact
        && !what_if
        && !scope::is_enabled(keep)
    {
        if provider.eq_ignore_ascii_case("agy") {
            println!("{{}}");
        }
        return Ok(());
    }
    match provider.to_ascii_lowercase().as_str() {
        "codex" => super::codex::handle_hook_stdio(keep, event, memory)?,
        "agy" => super::agy::handle_hook_stdio(keep, event, memory)?,
        other => bail!("unknown bridge hook provider: {other}"),
    }
    Ok(())
}

fn run_tail(keep: &std::path::Path, codex_home: Option<&std::path::Path>) -> Result<()> {
    if !scope::is_enabled(keep) {
        return Ok(());
    }
    let dir = match codex_home {
        Some(p) => p.to_path_buf(),
        None => {
            let Some(home) = dirs::home_dir() else {
                return Ok(());
            };
            crate::hooks::install_codex::codex_home(&home)
        }
    };
    let n = super::codex::tail_once(keep, &dir, store::now_secs())?;
    println!("{}", json!({ "published": n }));
    Ok(())
}

#[cfg(test)]
mod toggle_tests {
    use super::*;
    use crate::bridge::{setup_codex_approvals::BRIDGE_APPROVED_TOOLS, setup_vendors};
    use std::{fs, path::Path, time::Duration};

    #[test]
    fn qualified_leave_preserves_release_ids_and_blocks_both_mcp_identities() {
        let home = tempfile::tempdir().unwrap();
        let keep = home.path().join("keep");
        let repo = home.path().join("repo");
        scope::tests::init_git_repo(&repo);
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let chain = [scope::ProcInfo {
            pid: 1111,
            ppid: 1,
            started_at_us: 100,
            comm: "claude".into(),
        }];
        for (id, joined) in [
            ("first", vec!["claude:first"]),
            ("second", vec!["second"]),
            ("third", vec!["third", "claude:third"]),
        ] {
            for sid in &joined {
                run_join(&keep, "claude", sid, Some(&repo), None, None, None).unwrap();
                assert!(db.session_by_id(sid).unwrap().unwrap().left_at.is_none());
            }
            let qualified = format!("claude:{id}");
            run_leave(&keep, &qualified).unwrap();
            for sid in [id, qualified.as_str()] {
                assert!(db.opted_out_before_enrollment(sid));
                fs::write(
                    home.path().join("1111.json"),
                    json!({"pid": 1111, "sessionId": sid, "cwd": repo}).to_string(),
                )
                .unwrap();
                assert!(matches!(
                    scope::bind_mcp_with(&db, &chain, Some(home.path()), None, None, 200.0),
                    scope::BindResult::Unbound { reason } if reason.contains("left the bridge")
                ));
                let row = db.session_by_id(sid).unwrap();
                if joined.contains(&sid) {
                    assert!(row.unwrap().left_at.is_some());
                } else {
                    assert!(row.is_none());
                }
            }
        }
    }

    #[test]
    fn leave_treats_an_empty_provider_suffix_as_a_literal_id() {
        let home = tempfile::tempdir().unwrap();
        let keep = home.path().join("keep");
        let repo = home.path().join("repo");
        scope::tests::init_git_repo(&repo);
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let sid = "codex:";
        run_leave(&keep, sid).unwrap();
        assert!(db.opted_out_before_enrollment(sid));
        run_join(&keep, "codex", sid, Some(&repo), None, None, None).unwrap();
        assert!(!db.opted_out_before_enrollment(sid));
        assert!(db.session_by_id(sid).unwrap().unwrap().left_at.is_none());
        run_leave(&keep, sid).unwrap();
        assert!(db.session_by_id(sid).unwrap().unwrap().left_at.is_some());
        assert!(db.opted_out_before_enrollment(sid));
        assert!(!db.opted_out_before_enrollment(""));
    }

    #[test]
    fn leave_before_enrollment_survives_codex_and_agy_lifecycle_hooks() {
        use crate::bridge::{agy, codex};

        let _kill = scope::KillSwitchForTest::set(false);
        let home = tempfile::tempdir().unwrap();
        let keep = home.path().join("keep");
        let folder = home.path().join("project");
        fs::create_dir(&folder).unwrap();
        scope::folder_rooms::add(
            &keep,
            home.path(),
            &folder,
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
        scope::set_enabled(&keep, true, "test", &[Provider::Codex, Provider::Agy]).unwrap();
        let path = store::default_path(&keep);
        assert!(!path.exists());
        assert!(run_leave(&keep, "").is_err());
        run_leave(&keep, "codex:codex-independent").unwrap();
        run_leave(&keep, "agy:agy-independent").unwrap();

        let cwd = folder.to_str().unwrap().to_owned();
        let codex_input = codex::CodexHookInput {
            session_id: Some("codex:codex-independent".into()),
            cwd: Some(cwd.clone()),
            prompt: Some("continue working independently".into()),
            ..Default::default()
        };
        let mut agy_input = agy::AgyHookInput {
            conversation_id: Some("agy:agy-independent".into()),
            cwd: Some(cwd),
            ..Default::default()
        };
        let now = store::now_secs();
        let verify_absent = |sid| {
            let db = BridgeStore::open(&path).unwrap();
            assert!(db.session_by_id(sid).unwrap().is_none());
            assert!(!store::has_enrolled_marker(&keep, sid));
        };
        for event in ["session-start", "prompt-submit"] {
            assert!(!codex::handle_hook_with_chain(
                &keep,
                event,
                &codex_input,
                &[],
                &mut Vec::new(),
                now
            )
            .unwrap());
            verify_absent("codex-independent");
            verify_absent("codex:codex-independent");
        }
        for (event, invocation) in [
            ("session-start", 0),
            ("pre-invocation", 0),
            ("pre-invocation", 1),
        ] {
            agy_input.invocation_num = Some(invocation);
            assert!(!agy::handle_hook_with_chain(
                &keep,
                event,
                &agy_input,
                &[],
                &mut Vec::new(),
                now
            )
            .unwrap());
            verify_absent("agy-independent");
            verify_absent("agy:agy-independent");
        }

        let repo = home.path().join("repo");
        scope::tests::init_git_repo(&repo);
        for (provider, sid) in [("codex", "codex-independent"), ("agy", "agy-independent")] {
            run_join(&keep, provider, sid, Some(&repo), None, None, None).unwrap();
            let db = BridgeStore::open(&path).unwrap();
            assert_eq!(db.session_by_id(sid).unwrap().unwrap().left_at, None);
            assert!(store::has_enrolled_marker(&keep, sid));
            assert!(!db.opted_out_before_enrollment(sid));
        }
    }

    #[test]
    fn bridge_on_installs_exactly_three_codex_approvals_and_reports_backup() {
        let _kill = scope::KillSwitchForTest::set(false);
        let home = tempfile::tempdir().unwrap();
        let keep = home.path().join("keep");
        let codex_dir = home.path().join(".codex");
        fs::create_dir(&codex_dir).unwrap();
        let config = codex_dir.join("config.toml");
        let binary = Path::new("/fixture/csr-engine");
        let original = "[mcp_servers.claude-self-reflect]\ncommand = \"/fixture/csr-engine\"\n";
        fs::write(&config, original).unwrap();
        let vendors = [Provider::Codex];
        let install = || {
            assert!(scope::is_provider_enabled(&keep, Provider::Codex));
            let mut notices = Vec::new();
            setup_vendors::install_with_notice(
                home.path(),
                &codex_dir,
                binary,
                &vendors,
                |notice| {
                    notices.push(notice.to_owned());
                },
            );
            notices
        };
        let mut notices = Vec::new();
        toggle_and_install(&keep, true, &vendors, || notices = install()).unwrap();

        let updated = fs::read_to_string(&config).unwrap();
        assert!(updated.starts_with(original));
        let parsed: toml::Value = toml::from_str(&updated).unwrap();
        let approvals = parsed["mcp_servers"]["claude-self-reflect"]["tools"]
            .as_table()
            .unwrap();
        assert_eq!(approvals.len(), 3);
        for tool in BRIDGE_APPROVED_TOOLS {
            assert!(
                approvals[tool]["approval_mode"].as_str() == Some("approve"),
                "bridge approval configuration"
            );
        }
        let receipt = notices
            .iter()
            .find(|line| line.starts_with("Added Codex bridge tool approvals"))
            .unwrap();
        assert!(receipt.contains(&config.display().to_string()));
        assert!(BRIDGE_APPROVED_TOOLS
            .iter()
            .all(|tool| receipt.contains(*tool)));
        let backup = receipt
            .split_once("(backup ")
            .unwrap()
            .1
            .strip_suffix(')')
            .unwrap();
        assert!(
            fs::read_to_string(backup).unwrap() == original,
            "bridge approval configuration"
        );

        let custom = format!("{original}default_tools_approval_mode = \"prompt\"\n");
        fs::write(&config, &custom).unwrap();
        toggle_and_install(&keep, true, &vendors, || notices = install()).unwrap();
        assert!(
            fs::read_to_string(config).unwrap() == custom,
            "bridge approval configuration"
        );
        assert!(notices
            .iter()
            .any(|line| line.contains("default_tools_approval_mode")));
    }
}
