use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ExitStatus},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use anyhow::{ensure, Result};
use serde_json::{json, Value};

use super::{CodexUsage, Guard, LoopLimits, Provider, Trip};
use crate::bridge::{
    budget::{Monitor, Overrun},
    item::{self, BodyKind, ItemKind, Origin, Trust},
    lead,
    run_state::{self, Run},
    sanitize::StreamScrub,
    scope,
    store::{self, BridgeStore, PublishRequest},
};

const POLL: Duration = Duration::from_millis(100);
const STDERR_TAIL: usize = 4096;

#[derive(Default)]
struct StderrCapture {
    pending: Vec<u8>,
    tail: Vec<u8>,
    scrub: StreamScrub,
}

impl StderrCapture {
    fn chunk(&mut self, bytes: &[u8], log: &mut File) -> Result<()> {
        self.tail.extend_from_slice(bytes);
        self.tail
            .drain(..self.tail.len().saturating_sub(STDERR_TAIL));
        self.pending.extend_from_slice(bytes);
        let mut lines = self.pending.split_inclusive(|&byte| byte == b'\n');
        while let Some(line) = lines.next().filter(|line| line.ends_with(b"\n")) {
            let text = self
                .scrub
                .text(&String::from_utf8_lossy(&line[..line.len() - 1]))?;
            writeln!(log, "{text}")?;
        }
        if let Some(end) = self.pending.iter().rposition(|&byte| byte == b'\n') {
            self.pending.drain(..=end);
        }
        ensure!(
            self.pending.len() <= 1024 * 1024,
            "oversized worker diagnostic"
        );
        Ok(())
    }

    fn finish(&mut self, log: &mut File) -> Result<()> {
        if !self.pending.is_empty() {
            let text = self.scrub.text(&String::from_utf8_lossy(&self.pending))?;
            writeln!(log, "{text}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;

enum Incident {
    Loop(Trip),
    Budget(Overrun),
}

impl Incident {
    fn report(&self, run: &Run, action: &str) -> String {
        match self {
            Self::Loop(trip) => trip.report(&format!("run {}", run.id), run.pid, action),
            Self::Budget(Overrun { group, spent, points }) => format!(
                "{action} · run {} · PID {} · {group} weekly usage rose by {spent:.2} percentage points (budget {points}). The meter is account-wide, so other sessions also move it.",
                run.id, run.pid
            ),
        }
    }

    fn data(&self, run: &Run) -> Value {
        match self {
            Self::Loop(trip) => json!({
                "run": run.id, "pid": run.pid, "step": trip.step,
                "output_tokens": trip.tokens, "input_tokens": trip.input_tokens,
            }),
            Self::Budget(Overrun {
                group,
                spent,
                points,
            }) => json!({
                "run": run.id, "pid": run.pid, "group": group,
                "used_points": spent, "budget_points": points,
            }),
        }
    }

    fn state(&self, stopped: bool) -> &'static str {
        match (self, stopped) {
            (Self::Loop(_), true) => "looping, stopped",
            (Self::Loop(_), false) => "looping, stop refused",
            (Self::Budget(_), true) => "budget, stopped",
            (Self::Budget(_), false) => "budget, stop refused",
        }
    }
}

pub(in crate::bridge) fn supervise_stream(
    keep: &Path,
    run: &Run,
    child: &mut Child,
    stderr_log: &mut File,
    limits: LoopLimits,
    mut codex_usage: Option<CodexUsage>,
    mut capture: impl FnMut(&str, Option<&Value>) -> Result<bool>,
) -> Result<(ExitStatus, Vec<u8>)> {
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
    let mut stderr = child.stderr.take().expect("supervisor pipes stderr");
    let (send_diagnostic, diagnostics) = mpsc::sync_channel(8);
    thread::Builder::new()
        .name("bridge-stderr".into())
        .spawn(move || {
            let mut chunk = [0; 8192];
            loop {
                let read = stderr.read(&mut chunk);
                let end = matches!(read, Ok(0) | Err(_));
                if matches!(read, Ok(0))
                    || send_diagnostic
                        .send(read.map(|n| chunk[..n].to_vec()))
                        .is_err()
                    || end
                {
                    break;
                }
            }
        })?;
    let mut guard = Guard::new(limits);
    let mut budget = run
        .budget
        .clone()
        .map(|budget| Monitor::new(budget, Instant::now()));
    let mut stderr = StderrCapture::default();
    let mut eof = false;
    let mut tripped = false;
    let mut redacted = false;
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
                    redacted |= capture(&line, event.as_ref())?;
                    if !tripped {
                        if let (Some(usage), Some(event)) = (&mut codex_usage, &event) {
                            usage.bind(event);
                        }
                        trip = event
                            .as_ref()
                            .and_then(|event| guard.event(run.provider, event));
                        // Raw deltas still drive loop detection. Their preview can
                        // come from inside a span opened by an earlier delta.
                        if let Some(trip) = trip.as_mut().filter(|_| redacted) {
                            trip.repeated_line = None;
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => eof = true,
            }
        }
        let finished = if eof { child.try_wait()? } else { None };
        if !tripped && trip.is_none() {
            if let Some(usage) = &mut codex_usage {
                trip = usage.poll(&guard, now, finished.is_some());
            }
        }
        for _ in 0..if finished.is_some() { 128 } else { 8 } {
            let chunk = if finished.is_some() {
                diagnostics.recv_timeout(POLL).ok()
            } else {
                diagnostics.try_recv().ok()
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk?;
            if run.provider == Provider::Agy && !tripped && trip.is_none() {
                let mut raw = stderr.tail[stderr.tail.len().saturating_sub(128)..].to_vec();
                raw.extend_from_slice(&chunk);
                trip = guard.discard(&String::from_utf8_lossy(&raw));
            }
            stderr.chunk(&chunk, stderr_log)?;
        }
        let mut incident = trip.map(Incident::Loop);
        if !tripped && incident.is_none() && finished.is_none() {
            let tick = Instant::now();
            if let Some(monitor) = budget.as_mut().filter(|monitor| monitor.due(tick)) {
                // Avoid sampling a dead worker even if a descendant retains stdout.
                if child.try_wait()?.is_none() {
                    incident = observe_budget(keep, run, monitor, tick, store::now_secs())?;
                }
            }
        }
        if let Some(incident) = incident.filter(|_| scope::is_enabled(keep)) {
            tripped = true;
            let stopped = handle_incident(keep, run, child, &incident)?;
            if let Ok(status) = stopped {
                stderr.finish(stderr_log)?;
                return Ok((status, stderr.tail));
            }
        }
        if let Some(status) = finished {
            stderr.finish(stderr_log)?;
            return Ok((status, stderr.tail));
        }
    }
}

fn observe_budget(
    keep: &Path,
    run: &Run,
    monitor: &mut Monitor,
    tick: Instant,
    now: f64,
) -> Result<Option<Incident>> {
    if !scope::is_enabled(keep) {
        return Ok(None);
    }
    let Some(overrun) = monitor.poll(keep, tick, now) else {
        return Ok(None);
    };
    run_state::update(keep, &run.id, |run| {
        run.budget = Some(monitor.budget.clone());
        Ok(())
    })?;
    Ok(overrun.map(Incident::Budget))
}

fn handle_incident(
    keep: &Path,
    run: &Run,
    child: &mut Child,
    incident: &Incident,
) -> Result<Result<ExitStatus>> {
    let stopped = stop_owned(run, child);
    record(keep, run, incident, &stopped)?;
    Ok(stopped)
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

fn record(keep: &Path, run: &Run, incident: &Incident, stopped: &Result<ExitStatus>) -> Result<()> {
    run_state::update(keep, &run.id, |run| {
        if run.state == "stopped" {
            return Ok(());
        }
        let action = incident.state(stopped.is_ok());
        let report = incident.report(run, action);
        run.state = action.into();
        run.detail = report.lines().next().unwrap_or(action).into();
        if let Err(e) = stopped {
            run.detail.push_str(&format!(" ({e:#})"));
        }
        match publish(keep, run, &report, incident.data(run)) {
            Ok(id) => run.last_item = id,
            Err(e) => eprintln!(
                "bridge: loop blocker for {}: {}",
                run.id,
                crate::bridge::sanitize::scrub_diagnostic(e)
            ),
        }
        Ok(())
    })
}

fn publish(keep: &Path, run: &Run, report: &str, data: Value) -> Result<String> {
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
            data,
            to: Some(lead.session.clone()),
            body: Some((BodyKind::ToolOutput, report.into())),
            enforce_body_cap: false,
            trust: Trust::Observed,
            event_key: format!("loop:{}:{}", run.id, run.attempt),
            caused_by: Some(item::item_id(
                &run.room,
                &launcher.session,
                ItemKind::Task,
                &run.task_key,
            )),
            observed_at: store::now_secs(),
            ttl_secs: None,
        },
        Some(keep),
    )?;
    Ok(result.item.id)
}
