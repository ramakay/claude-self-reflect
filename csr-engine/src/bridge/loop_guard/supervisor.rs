use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    process::{Child, ExitStatus},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use anyhow::{ensure, Result};
use serde_json::{json, Value};

use super::{Guard, LoopLimits, Provider, Trip};
use crate::bridge::{
    item::{self, BodyKind, ItemKind, Origin, Trust},
    lead,
    run_state::{self, Run},
    scope,
    store::{self, BridgeStore, PublishRequest},
};

const POLL: Duration = Duration::from_millis(100);

pub(in crate::bridge) fn supervise_stream(
    keep: &Path,
    run: &Run,
    child: &mut Child,
    stderr: (&Path, u64),
    limits: LoopLimits,
    mut capture: impl FnMut(&str, Option<&Value>) -> Result<()>,
) -> Result<ExitStatus> {
    let stdout = child.stdout.take().expect("supervisor pipes stdout");
    let (send, recv) = mpsc::sync_channel(8);
    thread::Builder::new()
        .name("bridge-stdout".into())
        .spawn(move || {
            // The supervisor can drop the receiver even if a descendant retains stdout.
            for line in BufReader::new(stdout).lines() {
                if send.send(line).is_err() {
                    break;
                }
            }
        })?;
    let mut guard = Guard::new(limits);
    let mut diagnostics = if run.provider == Provider::Agy {
        let mut file = File::open(stderr.0)?;
        file.seek(SeekFrom::Start(stderr.1))?;
        Some((file, Vec::new()))
    } else {
        None
    };
    let mut next_stderr = Instant::now();
    let mut eof = false;
    let mut tripped = false;
    loop {
        let now = Instant::now();
        let mut trip = None;
        if eof {
            thread::sleep(POLL);
        } else {
            match recv.recv_timeout(POLL) {
                Ok(line) => {
                    let line = line?;
                    let event = serde_json::from_str(&line).ok();
                    capture(&line, event.as_ref())?;
                    if !tripped {
                        trip = event
                            .as_ref()
                            .and_then(|event| guard.event(run.provider, event));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => eof = true,
            }
        }
        let finished = if eof { child.try_wait()? } else { None };
        if !tripped && trip.is_none() && (now >= next_stderr || finished.is_some()) {
            next_stderr = now + POLL;
            if let Some((file, tail)) = &mut diagnostics {
                let prior = tail.len();
                file.take(64 * 1024).read_to_end(tail)?;
                if tail.len() > prior {
                    trip = guard.discard(&String::from_utf8_lossy(tail));
                }
                tail.drain(..tail.len().saturating_sub(128));
            }
        }
        if let Some(trip) = trip.filter(|_| scope::is_enabled(keep)) {
            tripped = true;
            let stopped = stop_owned(run, child);
            record(keep, run, &trip, &stopped)?;
            if let Ok(status) = stopped {
                return Ok(status);
            }
        }
        if let Some(status) = finished {
            return Ok(status);
        }
    }
}

fn stop_owned(run: &Run, child: &mut Child) -> Result<ExitStatus> {
    ensure!(run.pid == child.id(), "run is not the supervisor's child");
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    if let Err(e) = run_state::stop(run) {
        return child.try_wait()?.ok_or(e);
    }
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    ensure!(
        run_state::same_process(run.pid, run.start, &run.argv),
        "refusing forced stop: pid start time or argv changed"
    );
    child.kill()?;
    Ok(child.wait()?)
}

fn record(keep: &Path, run: &Run, trip: &Trip, stopped: &Result<ExitStatus>) -> Result<()> {
    run_state::update(keep, &run.id, |run| {
        let action = if stopped.is_ok() {
            "looping, stopped"
        } else {
            "looping, stop refused"
        };
        let report = trip.report(&format!("run {}", run.id), run.pid, action);
        run.state = action.into();
        run.detail = report.lines().next().unwrap_or(action).into();
        if let Err(e) = stopped {
            run.detail.push_str(&format!(" ({e:#})"));
        }
        match publish(keep, run, &report, trip) {
            Ok(id) => run.last_item = id,
            Err(e) => eprintln!("bridge: loop blocker for {}: {e:#}", run.id),
        }
        Ok(())
    })
}

fn publish(keep: &Path, run: &Run, report: &str, trip: &Trip) -> Result<String> {
    ensure!(scope::is_enabled(keep), "bridge disabled");
    let _lock = lead::room_lock(keep, &run.room, false)?;
    let room = lead::record(keep, &run.room)?;
    let assignment = room
        .as_ref()
        .filter(|room| room.launchers.contains_key(&run.id));
    let lead = assignment.map_or(&run.lead, |room| &room.lead);
    let launcher = assignment.map_or(&run.lead, |room| &room.launchers[&run.id]);
    let origin = Origin {
        provider: run.provider,
        session: run.conversation.clone().unwrap_or_else(|| run.id.clone()),
        worktree: run.worktree.to_string_lossy().into_owned(),
    };
    let db = BridgeStore::open(&store::default_path(keep))?;
    let result = db.publish(
        PublishRequest {
            room: run.room.clone(),
            origin,
            kind: ItemKind::Blocker,
            summary: report.lines().next().unwrap_or("looping").into(),
            data: json!({"run": run.id, "pid": run.pid, "step": trip.step, "output_tokens": trip.tokens}),
            to: Some(lead.session.clone()),
            body: Some((BodyKind::ToolOutput, report.into())),
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!("loop:{}:{}", run.id, run.attempt),
            caused_by: Some(item::item_id(&run.room, &launcher.session, ItemKind::Task, &run.task_key)),
            observed_at: store::now_secs(),
            ttl_secs: None,
        },
        Some(keep),
    )?;
    Ok(result.item.id)
}
