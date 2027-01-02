//! The quota a bridge run cost, worked out from the run's own gate snapshots.
//!
//! `before` is read when the attempt starts and `after` when the child exits. A meter sample
//! carries the time it was taken (`gates::Observed`), so the delta can say how old each end is.
//! The `after` sample counts only when it was taken after the run ended. The supervisor polls
//! the meter gates (never owner command gates) until one arrives or `MAX_WAIT` passes. Without a
//! fresh sample the delta is unknown. It is never reported as 0.
//!
//! The meters are account-wide. Another bridge run of the same provider, or any session outside
//! the bridge, moves them too. A delta shared with other runs is an upper bound.
//!
//! The delta is per attempt: a resume re-reads `before` and clears `after`.

use super::{
    budget,
    gates::{self, Observed, Reading},
    item::Provider,
    run_state::{self as state, Run},
    schema::{Config, Gate},
    store,
};
use crate::companion::private;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

pub(super) const POLL_EVERY: Duration = Duration::from_secs(30);
pub(super) const MAX_WAIT: Duration = Duration::from_secs(600);
/// A `before` sample older than this carries too much drift from before the run to be trusted.
const MAX_BEFORE_AGE_SECS: f64 = 900.;
const RESET_TOLERANCE_SECS: f64 = 2.;
const PROCESS_NAMES: [&str; 1] = ["agy"];

/// When one attempt ran. `processes` counts other agent processes alive at its end.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunWindow {
    pub started_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<f64>,
    /// The supervisor has finished waiting for a fresh `after` sample.
    #[serde(default)]
    pub settled: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub processes: BTreeMap<String, usize>,
}

impl RunWindow {
    pub(super) fn start(at: f64) -> Self {
        Self {
            started_at: at,
            ..Self::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Both ends are usable and the delta is a number.
    Ok,
    /// A sample exists but is too old to trust (the `after` sample predates the run's end).
    Stale,
    /// No usable pair of samples.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GateDelta {
    pub gate: String,
    pub before_pct: Option<f64>,
    pub after_pct: Option<f64>,
    /// `after - before` in percentage points of the quota left, so spending is negative.
    pub delta_pts: Option<f64>,
    pub before_age_s: Option<u64>,
    pub after_age_s: Option<u64>,
    /// Other bridge runs on the same meter whose window overlaps this one.
    pub shared_runs: usize,
    /// Agent processes of this provider alive when the run ended, when the count was taken.
    pub processes: Option<usize>,
    pub status: Status,
    pub reason: Option<String>,
    /// False when the gate guards the lead's meter (a Claude lead's run also reads `claude`).
    /// The worker did not spend from it, so the numbers are the lead's own use.
    pub own_meter: bool,
    /// The supervisor is still waiting for a fresh `after` sample.
    pub pending: bool,
    pub line: String,
}

fn secs(age: f64) -> u64 {
    age.max(0.).round() as u64
}

/// The meter a run draws on, by gate group name.
fn group_of(run: &Run) -> Option<&'static str> {
    if super::api_lane::is_api_label(&run.label) {
        return Some(super::capacity::API_GROUP);
    }
    match run.provider {
        Provider::Pi => None,
        Provider::Agy => budget::agy_group(&run.model),
        Provider::Claude => Some("Claude"),
        Provider::Codex => Some("Codex"),
    }
}

fn provider_word(group: &str) -> &'static str {
    match group {
        "Claude" => "claude",
        "Codex" => "codex",
        super::capacity::API_GROUP => "api",
        _ => "agy",
    }
}

/// Only `agy` is counted by process name. `claude` and `codex` also match desktop helpers and
/// the lead's own sessions, so a count of them says nothing about other runs.
fn process_name(group: &str) -> Option<&'static str> {
    (provider_word(group) == "agy").then_some("agy")
}

/// The run's worker draws on the meter this sample came from.
fn own_meter(run: &Run, o: &Observed) -> bool {
    group_of(run) == Some(o.group.as_str())
}

/// The verdict on one gate: status, delta in points and the reason when there is no number.
fn judge(
    before: &Observed,
    after: Option<&Observed>,
    ended: f64,
) -> (Status, Option<f64>, Option<String>) {
    let Some(after) = after else {
        return (
            Status::Unknown,
            None,
            Some("no fresh reading: the meter returned no sample after the run".into()),
        );
    };
    if after.observed_at <= ended {
        return (
            Status::Stale,
            None,
            Some(format!(
                "no fresh reading: the newest sample predates the run end by {}s",
                secs(ended - after.observed_at)
            )),
        );
    }
    if before.age_s > MAX_BEFORE_AGE_SECS {
        return (
            Status::Stale,
            None,
            Some(format!(
                "no fresh reading: the before sample was {}s old",
                secs(before.age_s)
            )),
        );
    }
    let same_window = match (before.resets, after.resets) {
        (Some(a), Some(b)) => (a - b).abs() <= RESET_TOLERANCE_SECS,
        (None, None) => true,
        _ => false,
    };
    if !same_window {
        return (
            Status::Unknown,
            None,
            Some("the quota window reset during the run".into()),
        );
    }
    let delta = after.left_pct - before.left_pct;
    if delta > 1e-9 {
        return (
            Status::Unknown,
            None,
            Some("the meter went up during the run".into()),
        );
    }
    (Status::Ok, Some(delta.min(0.)), None)
}

struct Cx<'a> {
    me: &'a Run,
    all: &'a [Run],
    alive: &'a dyn Fn(&Run) -> bool,
    window: &'a RunWindow,
    ended: f64,
    pending: bool,
}

/// Other runs on the same meter whose window overlaps `[started, ended]`. A run with no
/// recorded end counts only while it is alive. A finished run with no window is skipped.
fn shared_runs(cx: &Cx, group: &str) -> usize {
    let (from, to) = (cx.window.started_at, cx.ended);
    cx.all
        .iter()
        .filter(|o| o.id != cx.me.id && group_of(o) == Some(group))
        .filter_map(|o| {
            let (start, end) = match &o.window {
                Some(w) => (w.started_at, w.ended_at),
                None => (o.created, None),
            };
            let end = end.or_else(|| (cx.alive)(o).then_some(f64::INFINITY))?;
            Some((start, end))
        })
        .filter(|&(start, end)| start < to && end > from)
        .count()
}

fn one(cx: &Cx, gate: &str, before: &Observed, after: Option<&Observed>) -> GateDelta {
    let (status, delta_pts, reason) = judge(before, after, cx.ended);
    let proc = process_name(&before.group);
    let mut d = GateDelta {
        own_meter: own_meter(cx.me, before),
        gate: gate.into(),
        before_pct: Some(before.left_pct),
        after_pct: after.map(|a| a.left_pct),
        delta_pts,
        before_age_s: Some(secs(before.age_s)),
        after_age_s: after.map(|a| secs(a.age_s)),
        shared_runs: shared_runs(cx, &before.group),
        processes: proc.and_then(|p| cx.window.processes.get(p).copied()),
        status,
        reason,
        pending: cx.pending && status != Status::Ok,
        line: String::new(),
    };
    d.line = line(&d, provider_word(&before.group));
    d
}

/// One human line, for `bridge ps`, `bridge watch` and the supervisor log.
fn line(d: &GateDelta, proc: &str) -> String {
    let (Status::Ok, Some(before), Some(delta), Some(after)) =
        (d.status, d.before_pct, d.delta_pts, d.after_pct)
    else {
        return unknown_line(d);
    };
    let mut shared = if !d.own_meter {
        "not this run's meter: it is the lead's, and the lead's own use moves it".to_owned()
    } else if d.shared_runs > 0 {
        let noun = if d.shared_runs == 1 { "run" } else { "runs" };
        format!(
            "shared: {} other {proc} {noun} (upper bound: the meter is account-wide)",
            d.shared_runs
        )
    } else {
        format!("shared: no other bridge {proc} runs (the meter is account-wide)")
    };
    if let Some(k) = d.processes.filter(|&k| k > 0 && d.own_meter) {
        let noun = if k == 1 { "process" } else { "processes" };
        shared.push_str(&format!(" · {k} {proc} {noun} alive at run end"));
    }
    format!(
        "{}: {before:.1}% -> {after:.1}% left ({delta:+.1} pts) · readings {}s/{}s old · {shared}",
        d.gate,
        d.before_age_s.unwrap_or(0),
        d.after_age_s.unwrap_or(0)
    )
}

fn unknown_line(d: &GateDelta) -> String {
    let mut s = format!(
        "{}: unknown ({})",
        d.gate,
        d.reason.as_deref().unwrap_or("no fresh reading")
    );
    if let Some(before) = d.before_pct {
        s.push_str(&format!(
            " · before {before:.1}% left, {}s old",
            d.before_age_s.unwrap_or(0)
        ));
    }
    if d.pending {
        s.push_str(" · still waiting for a fresh reading");
    }
    s
}

/// The quota delta per gate of one ended attempt. Only gates that gave a typed `before`
/// reading appear: command and disk gates carry no meter number. A run with no recorded
/// end gets nothing. `now` only decides whether the supervisor can still be waiting.
pub(super) fn compute(
    me: &Run,
    all: &[Run],
    now: f64,
    alive: &dyn Fn(&Run) -> bool,
) -> Vec<GateDelta> {
    let Some(window) = &me.window else {
        return Vec::new();
    };
    let Some(ended) = window.ended_at else {
        return Vec::new();
    };
    let cx = Cx {
        me,
        all,
        alive,
        window,
        ended,
        pending: !window.settled && now - ended < MAX_WAIT.as_secs_f64() + 60.,
    };
    me.before
        .iter()
        .filter_map(|b| {
            let before = b.observed.as_ref()?;
            let after = me
                .after
                .iter()
                .find(|a| a.name == b.name)
                .and_then(|a| a.observed.as_ref());
            Some(one(&cx, &b.name, before, after))
        })
        .collect()
}

/// The delta lines of `run` against every run in the registry.
pub(super) fn lines(keep: &Path, run: &Run) -> Vec<String> {
    let all = state::list(keep).unwrap_or_default();
    compute(run, &all, store::now_secs(), &state::alive)
        .into_iter()
        .map(|d| d.line)
        .collect()
}

/// How many processes with each agent name are alive now. A name whose count cannot be
/// read is left out.
pub(super) fn other_processes() -> BTreeMap<String, usize> {
    PROCESS_NAMES
        .iter()
        .filter_map(|name| Some(((*name).to_owned(), count_processes(name)?)))
        .collect()
}

fn count_processes(name: &str) -> Option<usize> {
    let out = Command::new("pgrep").args(["-x", name]).output().ok()?;
    match out.status.code() {
        Some(0) => Some(
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count(),
        ),
        Some(1) => Some(0),
        _ => None,
    }
}

/// This attempt still owns the run record: no resume has started, and the run is not live.
fn still_ours(r: &Run, attempt: u32) -> bool {
    r.attempt == attempt && !matches!(r.state.as_str(), "starting" | "running" | "waiting on lead")
}

fn all_fresh(after: &[Reading], names: &[String], ended: f64) -> bool {
    names.iter().all(|n| {
        after
            .iter()
            .any(|a| a.name == *n && a.observed.as_ref().is_some_and(|o| o.observed_at > ended))
    })
}

/// Fold newly read samples into `after`, keeping whichever sample of a gate is newer.
fn merge(after: &mut Vec<Reading>, fresh: Vec<Reading>) {
    for f in fresh {
        if !is_newer(after, &f) {
            continue;
        }
        match after.iter_mut().find(|a| a.name == f.name) {
            Some(a) => *a = f,
            None => after.push(f),
        }
    }
}

/// `f` carries a sample, and it is newer than the one stored for its gate.
fn is_newer(after: &[Reading], f: &Reading) -> bool {
    let Some(new) = f.observed.as_ref().map(|o| o.observed_at) else {
        return false;
    };
    after
        .iter()
        .find(|a| a.name == f.name)
        .and_then(|a| a.observed.as_ref())
        .is_none_or(|o| new > o.observed_at)
}

fn poll(
    keep: &Path,
    c: &Config,
    id: &str,
    attempt: u32,
    ended: f64,
    names: &[String],
) -> Result<()> {
    let deadline = Instant::now() + MAX_WAIT;
    loop {
        let run = state::read(keep, id)?;
        if !still_ours(&run, attempt)
            || all_fresh(&run.after, names, ended)
            || Instant::now() >= deadline
        {
            return Ok(());
        }
        std::thread::sleep(POLL_EVERY);
        let fresh = gates::readings(c, keep, names, &run.label, "after")?;
        // Write only when something is newer: a save here races a resume's unlocked save.
        if fresh.iter().any(|f| is_newer(&run.after, f)) {
            state::update(keep, id, |r| {
                if still_ours(r, attempt) {
                    merge(&mut r.after, fresh);
                }
                Ok(())
            })?;
        }
    }
}

/// Wait, in the supervisor and after the worktree lock is released, for a meter sample taken
/// after the run ended, then record the delta in the run's supervisor log. Best effort: the
/// run's state is already final and an error here never changes it.
pub(super) fn settle(keep: &Path, c: &Config, id: &str) -> Result<()> {
    let first = state::read(keep, id)?;
    let Some(ended) = first.window.as_ref().and_then(|w| w.ended_at) else {
        return Ok(());
    };
    let attempt = first.attempt;
    let names: Vec<String> = first
        .before
        .iter()
        .filter(|b| {
            // Only the worker's own meters: a lead's meter may never get a newer sample.
            b.observed.as_ref().is_some_and(|o| own_meter(&first, o))
                && matches!(c.gates.get(&b.name), Some(Gate::Reading { .. }))
        })
        .map(|b| b.name.clone())
        .collect();
    // The worker's ledger row is written after the exit-time reading, so the credit reading taken
    // at exit does not include its cost: read the credit gates again now that the row exists.
    let credit: Vec<String> = first
        .before
        .iter()
        .filter(|b| {
            b.observed.as_ref().is_some_and(|o| own_meter(&first, o))
                && matches!(c.gates.get(&b.name), Some(Gate::Credit { .. }))
        })
        .map(|b| b.name.clone())
        .collect();
    if !credit.is_empty() {
        if let Ok(fresh) = gates::readings(c, keep, &credit, &first.label, "after") {
            state::update(keep, id, |r| {
                if still_ours(r, attempt) {
                    merge(&mut r.after, fresh);
                }
                Ok(())
            })?;
        }
    }
    let polled = poll(keep, c, id, attempt, ended, &names);
    let ours = state::update(keep, id, |r| {
        let ours = still_ours(r, attempt);
        if ours {
            if let Some(w) = r.window.as_mut() {
                w.settled = true;
            }
        }
        Ok(ours)
    })?;
    if ours {
        record(keep, &state::read(keep, id)?);
    }
    polled
}

fn record(keep: &Path, run: &Run) {
    let lines = lines(keep, run);
    if lines.is_empty() {
        return;
    }
    let mut text: String = lines.iter().map(|l| format!("gate delta: {l}\n")).collect();
    text.push_str("gate delta: the meter is account-wide, so a shared delta is an upper bound\n");
    if let Err(e) = private::append(
        &run.directory.join("log/supervisor.log"),
        &text,
        &run.directory,
    ) {
        eprintln!("bridge: recording the gate delta of {}: {e}", run.id);
    }
}

#[cfg(test)]
#[path = "gate_delta_tests.rs"]
mod tests;
