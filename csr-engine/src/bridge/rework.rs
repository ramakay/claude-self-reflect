use super::super::{
    item::{ItemKind, Origin, Trust},
    lead,
    run_state::{self, Run},
    store::{self, BridgeStore, PublishRequest},
};
use crate::companion::private;
use anyhow::{bail, ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::json;
use std::{fs::OpenOptions, io::ErrorKind, os::unix::fs::OpenOptionsExt, path::Path};

const ROUND_LIMIT: usize = 2;
const LINK_FILE: &str = "rework-task.json";
const ROUNDS_FILE: &str = "rework-rounds.json";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Task {
    room: String,
    root_run: String,
    task_key: String,
}

impl From<&Run> for Task {
    fn from(run: &Run) -> Self {
        Self {
            room: run.room.clone(),
            root_run: run.id.clone(),
            task_key: run.task_key.clone(),
        }
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Round {
    run: String,
    attempt: u32,
}

fn load<T: DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(file)
    {
        Ok(f) => Ok(Some(
            serde_json::from_reader(f).with_context(|| format!("read {}", file.display()))?,
        )),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("open {}", file.display())),
    }
}

fn root(keep: &Path, task: &Task) -> Result<Run> {
    let initial = run_state::read(keep, &task.root_run).context("missing rework task root")?;
    ensure!(
        Task::from(&initial) == *task && !initial.seat && !initial.task_key.is_empty(),
        "rework task root no longer matches its managed task"
    );
    let dir = run_state::control(keep, &initial.id)?;
    ensure!(
        load::<Task>(&dir.join(LINK_FILE))?.is_none(),
        "rework task root is itself linked"
    );
    Ok(initial)
}

/// Every link stores the canonical root, so a rework of a rework shares its rounds.
pub(super) fn resolve(keep: &Path, room: &str, prior: &str) -> Result<Task> {
    let run = run_state::read(keep, prior).context("missing managed run for rework")?;
    ensure!(
        run.room == room && !run.seat,
        "rework requires a same-room managed worker run"
    );
    let dir = run_state::control(keep, &run.id)?;
    let task = load::<Task>(&dir.join(LINK_FILE))?.unwrap_or_else(|| Task::from(&run));
    ensure!(
        task.room == room,
        "rework task link belongs to another room"
    );
    root(keep, &task)?;
    Ok(task)
}

pub(super) fn link(keep: &Path, run: &Run, task: &Task) -> Result<()> {
    let dir = run_state::control(keep, &run.id)?;
    private::write_atomic(&dir.join(LINK_FILE), &serde_json::to_string(task)?, &dir)?;
    Ok(())
}

fn refuse(keep: &Path, root: &Run) -> Result<()> {
    let summary = format!(
        "Rework cap reached ({ROUND_LIMIT}/{ROUND_LIMIT}) for task run {}. Lead decision needed.",
        root.id
    );
    let notify = || -> Result<()> {
        let recipient = lead::record(keep, &root.room)?
            .context("rework task has no room lead")?
            .lead
            .session;
        let db = BridgeStore::open(&store::default_path(keep))?;
        db.publish(
            PublishRequest {
                room: root.room.clone(),
                origin: Origin {
                    session: root.conversation.clone().unwrap_or_else(|| root.id.clone()),
                    provider: root.provider,
                    worktree: root.worktree.to_string_lossy().into_owned(),
                },
                kind: ItemKind::Blocker,
                summary: summary.clone(),
                data: json!({"task_run": root.id, "rework_cap": ROUND_LIMIT}),
                event_key: format!("rework-cap:{}:{recipient}", root.id),
                to: Some(recipient),
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                caused_by: None,
                observed_at: store::now_secs(),
                ttl_secs: None,
            },
            Some(keep),
        )?;
        Ok(())
    };
    notify().context(format!("{summary} Could not publish the blocker"))?;
    bail!(summary)
}

pub(super) fn preflight(keep: &Path, task: &Task, retry: Option<(&Run, u32)>) -> Result<()> {
    let dir = run_state::control(keep, &task.root_run)?;
    let full = load::<Vec<Round>>(&dir.join(ROUNDS_FILE))?.is_some_and(|rounds| {
        rounds.len() >= ROUND_LIMIT
            && !retry.is_some_and(|(run, attempt)| {
                rounds
                    .iter()
                    .any(|round| round.run == run.id && round.attempt == attempt)
            })
    });
    if full {
        refuse(keep, &root(keep, task)?)?;
    }
    Ok(())
}

pub(super) fn admit(keep: &Path, run: &Run, requested: bool, attempt: u32) -> Result<()> {
    if !requested && (run.seat || run.attempt > 0) {
        return Ok(());
    }
    let dir = run_state::control(keep, &run.id)?;
    let task = match load::<Task>(&dir.join(LINK_FILE))? {
        Some(task) => task,
        None if requested => Task::from(run),
        None => return Ok(()),
    };
    ensure!(
        task.room == run.room,
        "rework task link belongs to another room"
    );
    let initial = root(keep, &task)?;
    let dir = run_state::control(keep, &initial.id)?;
    let lock = run_state::lock(&dir.join("rework.lock"))?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let path = dir.join(ROUNDS_FILE);
    let mut rounds = load::<Vec<Round>>(&path)?.unwrap_or_default();
    let round = Round {
        run: run.id.clone(),
        attempt,
    };
    // A launch retry before its attempt is saved reuses its existing admission.
    if rounds.contains(&round) {
        return Ok(());
    }
    if rounds.len() >= ROUND_LIMIT {
        return refuse(keep, &initial);
    }
    rounds.push(round);
    private::write_atomic(&path, &serde_json::to_string(&rounds)?, &dir)?;
    Ok(())
}
