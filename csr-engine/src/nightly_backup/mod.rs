//! Owner-enabled daemon job. The local wall clock is checked again after every wake.

mod snapshot;

#[cfg(test)]
pub(crate) fn snapshot_for_strip_test(db: &std::path::Path) -> anyhow::Result<()> {
    snapshot::run(db, db.parent().unwrap(), &AtomicBool::new(false))?;
    Ok(())
}

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use crate::bridge::item::{ItemKind, Origin, Provider, Trust};
use crate::bridge::{scope, store};

const CONFIG_FILE: &str = "backup.toml";
const STATE_FILE: &str = "backup-status.json";
const POLL: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
#[cfg_attr(test, derive(Serialize))]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    enabled: bool,
    local_time: Option<String>,
    room_repo: Option<PathBuf>,
    ship_command: Option<Vec<String>>,
}

struct Config {
    time: NaiveTime,
    room_repo: PathBuf,
    ship_command: Option<Vec<String>>,
}

impl Config {
    fn read(data_dir: &Path) -> Result<Option<Self>> {
        let Some(raw) = read_optional(&data_dir.join(CONFIG_FILE))? else {
            return Ok(None);
        };
        let file: ConfigFile = toml::from_str(&raw).context("parse backup.toml")?;
        if !file.enabled {
            return Ok(None);
        }
        let time =
            NaiveTime::parse_from_str(file.local_time.as_deref().unwrap_or("03:30"), "%H:%M")
                .context("backup local_time must be HH:MM")?;
        let room_repo = file.room_repo.context("backup room_repo is required")?;
        ensure!(room_repo.is_absolute(), "backup room_repo must be absolute");
        if let Some(argv) = &file.ship_command {
            ensure!(
                argv.first()
                    .is_some_and(|path| Path::new(path).is_absolute()),
                "backup ship_command requires an absolute executable path"
            );
        }
        Ok(Some(Self {
            time,
            room_repo,
            ship_command: file.ship_command,
        }))
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
struct Run {
    scheduled_for: NaiveDate,
    started_at: DateTime<FixedOffset>,
    finished_at: DateTime<FixedOffset>,
    local: LocalOutcome,
    shipping: Shipping,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
enum LocalOutcome {
    Complete { bridge_included: bool },
    Failed { error: String },
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Shipping {
    NotConfigured,
    Skipped,
    Complete,
    Failed { error: String },
}

#[derive(Serialize, Deserialize)]
struct Blocker {
    scheduled_for: NaiveDate,
    room_repo: PathBuf,
    stage: String,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    first_enabled_on: Option<NaiveDate>,
    last_run: Option<Run>,
    blockers: Vec<Blocker>,
}

impl State {
    fn read(data_dir: &Path) -> Result<Self> {
        read_optional(&data_dir.join(STATE_FILE))?
            .map_or_else(|| Ok(Self::default()), |s| serde_json::from_str(&s))
            .context("parse backup-status.json")
    }

    fn write(&self, data_dir: &Path) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(data_dir)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(data_dir.join(STATE_FILE))?;
        Ok(())
    }
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

#[derive(Debug, Default, Serialize, Clone, PartialEq, Eq)]
pub struct Status {
    state: &'static str,
    local_time: Option<String>,
    last_run: Option<Run>,
    pending_blockers: usize,
    error: Option<String>,
}

pub(crate) fn status(db_path: &Path) -> Status {
    let dir = db_path.parent().unwrap_or(Path::new("."));
    match (Config::read(dir), State::read(dir)) {
        (Ok(config), Ok(state)) => Status {
            state: match (&config, &state.last_run) {
                (None, _) => "disabled",
                (Some(_), None) => "pending",
                (Some(_), Some(_)) => "scheduled",
            },
            local_time: config.map(|c| c.time.format("%H:%M").to_string()),
            last_run: state.last_run,
            pending_blockers: state.blockers.len(),
            error: None,
        },
        (Err(error), _) | (_, Err(error)) => Status {
            state: "error",
            error: Some(format!("{error:#}")),
            ..Status::default()
        },
    }
}

/// A fresh opt-in waits for its first scheduled local time. After a run has
/// been recorded, only the latest missed date is processed, even after midnight.
fn due(
    now: NaiveDateTime,
    time: NaiveTime,
    first: NaiveDate,
    last: Option<NaiveDate>,
) -> Option<NaiveDate> {
    let date = if now.time() >= time {
        now.date()
    } else {
        now.date().pred_opt()?
    };
    (date >= first && last.is_none_or(|last| date > last)).then_some(date)
}

pub(crate) fn spawn(db_path: PathBuf, shutdown: Arc<AtomicBool>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut last_error = None;
        while !shutdown.load(Ordering::Relaxed) {
            let (db_path, stopping) = (db_path.clone(), shutdown.clone());
            let result = tokio::task::spawn_blocking(move || {
                tick(&db_path, Local::now().fixed_offset(), &stopping)
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(|result| result);
            let error = result.err().map(|e| format!("{e:#}"));
            if error != last_error {
                if let Some(error) = &error {
                    tracing::warn!(%error, "nightly backup scheduler");
                }
                last_error = error;
            }
            tokio::time::sleep(POLL).await;
        }
    })
}

fn tick(db_path: &Path, now: DateTime<FixedOffset>, shutdown: &AtomicBool) -> Result<()> {
    let data_dir = db_path.parent().unwrap_or(Path::new("."));
    let Some(config) = Config::read(data_dir)? else {
        return Ok(());
    };
    let mut state = State::read(data_dir)?;
    let keep = data_dir.join("csr-companion");
    let first = match state.first_enabled_on {
        Some(date) => date,
        None => {
            let date = now.date_naive();
            state.first_enabled_on = Some(date);
            state.write(data_dir)?;
            date
        }
    };
    let last_date = state.last_run.as_ref().map(|r| r.scheduled_for);
    if let Some(date) = due(now.naive_local(), config.time, first, last_date) {
        let (local, shipping) = match snapshot::run(db_path, data_dir, shutdown) {
            Ok(bridge_included) => (
                LocalOutcome::Complete { bridge_included },
                match config.ship_command.as_deref() {
                    Some(argv) => match ship(argv, data_dir, bridge_included, shutdown) {
                        Ok(()) => Shipping::Complete,
                        Err(e) => Shipping::Failed {
                            error: format!("{e:#}"),
                        },
                    },
                    None => Shipping::NotConfigured,
                },
            ),
            Err(e) => (
                LocalOutcome::Failed {
                    error: format!("{e:#}"),
                },
                Shipping::Skipped,
            ),
        };
        if shutdown.load(Ordering::Relaxed) {
            return Ok(());
        }
        let failed_stage = match (&local, &shipping) {
            (LocalOutcome::Failed { .. }, _) => Some("local snapshots or export"),
            (_, Shipping::Failed { .. }) => Some("Studio ship command"),
            _ => None,
        };
        if let Some(stage) = failed_stage.filter(|_| scope::is_enabled(&keep)) {
            state.blockers.push(Blocker {
                scheduled_for: date,
                room_repo: config.room_repo,
                stage: stage.into(),
            });
        }
        state.last_run = Some(Run {
            scheduled_for: date,
            started_at: now,
            finished_at: Local::now().fixed_offset(),
            local,
            shipping,
        });
        state.write(data_dir)?;
    }
    if !state.blockers.is_empty() && scope::is_enabled(&keep) {
        let bridge_path = store::default_path(&keep);
        {
            let _guard = crate::bridge::integrity::lock_shared(&bridge_path)?;
            snapshot::check_bridge_schema(&bridge_path)
                .context("backup blocker is pending: bridge database unavailable")?;
        }
        let db = store::BridgeStore::open(&bridge_path)?;
        for blocker in &state.blockers {
            post_blocker(&db, &keep, blocker)?;
        }
        state.blockers.clear();
        state.write(data_dir)?;
    }
    Ok(())
}

fn ship(argv: &[String], dir: &Path, bridge: bool, shutdown: &AtomicBool) -> Result<()> {
    ensure!(!shutdown.load(Ordering::Relaxed), "daemon stopping");
    let dir = fs::canonicalize(dir)?;
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .current_dir(&dir)
        .stdin(Stdio::null())
        .env("CSR_BACKUP_CORPUS", dir.join(snapshot::CORPUS_COPY))
        .env("CSR_BACKUP_EXPORT", dir.join(snapshot::MEMORY_EXPORT))
        .env_remove("CSR_BACKUP_BRIDGE")
        .env_remove("CSR_BACKUP_BRIDGE_HOURLY");
    if bridge {
        command.env("CSR_BACKUP_BRIDGE", dir.join(snapshot::BRIDGE_COPY));
        let hourly = dir.join(snapshot::HOURLY_COPY);
        if hourly.is_file() {
            command.env("CSR_BACKUP_BRIDGE_HOURLY", hourly);
        }
    }
    let mut child = command.spawn().context("starting Studio ship command")?;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Studio ship command exited with {status}");
            return Ok(());
        }
        if shutdown.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("daemon stopping");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn post_blocker(db: &store::BridgeStore, keep: &Path, pending: &Blocker) -> Result<()> {
    let (room, worktree) = scope::resolve_room(
        &pending.room_repo,
        Instant::now() + Duration::from_millis(250),
    )
    .context("backup blocker is pending: cannot resolve room_repo")?;
    db.publish(
        store::PublishRequest {
            room,
            // The bridge envelope requires a vendor. A synthetic session keeps
            // daemon observations distinct from every enrolled Codex conversation.
            origin: Origin { provider: Provider::Codex, session: "csr-daemon".into(), worktree },
            kind: ItemKind::Blocker,
            summary: format!("Nightly CSR backup failed for {} during {}. See csr-engine status.", pending.scheduled_for, pending.stage),
            data: serde_json::json!({"source": "csr-daemon", "scheduled_for": pending.scheduled_for}),
            to: None,
            body: None,
            enforce_body_cap: true,
            trust: Trust::Observed,
            event_key: format!("nightly-backup:{}", pending.scheduled_for),
            caused_by: None,
            observed_at: store::now_secs(),
            ttl_secs: None,
        },
        Some(keep),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests;
