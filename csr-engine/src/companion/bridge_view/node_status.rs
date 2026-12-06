use std::path::Path;

use chrono::{Local, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bridge::{
    fleet::{latest_stored_reading, parse_reading_at},
    gates::{checked_reading, local_reading},
    lead::report::{command_reset, percent_left},
    run_state::Run,
    schema::{Config, Gate},
};

use super::{BridgeLane, BridgeNode};

pub(super) const READY_SECS: f64 = 300.;
pub(super) const CEILING_SECS: f64 = 1800.;
const COMMAND_MAX_AGE: f64 = 3600.;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeAvailability {
    pub(super) seen: Option<f64>,
    pub(super) ready_until: Option<f64>,
    pub(super) last_event: Option<f64>,
    pub(super) muted_until: Option<f64>,
    pub(super) ceiling_until: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) manual_stop_until: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) loop_stop_until: Option<f64>,
    pub(super) running: Option<LiveRun>,
    pub(super) quota: Vec<Option<Quota>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct LiveRun {
    pub label: String,
    pub since: f64,
    pub milestone: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Quota {
    valid_until: f64,
    blocked: bool,
    left: Option<f64>,
    reset: Option<String>,
}

pub(super) fn lane_quotas(
    cfg: &Config,
    names: &[String],
    keep: &Path,
    data: &Value,
    room_runs: &[&Run],
    now: f64,
) -> Vec<Option<Quota>> {
    names
        .iter()
        .filter_map(|name| match cfg.gates.get(name)? {
            Gate::BuilderFree { .. } => None,
            gate => Some(quota(gate, name, keep, data, room_runs, now)),
        })
        .collect()
}

fn quota(
    gate: &Gate,
    name: &str,
    keep: &Path,
    data: &Value,
    room_runs: &[&Run],
    now: f64,
) -> Option<Quota> {
    match gate {
        Gate::Reading {
            group,
            window,
            min_left_pct,
            max_age_secs,
        } => {
            let reading = local_reading(keep, group, window, *max_age_secs, now).or_else(|| {
                if group != "Codex" || window != "weekly" {
                    return None;
                }
                let week = &data["codex"]["week"];
                checked_reading(
                    now,
                    *max_age_secs,
                    week["at"].as_f64()?,
                    100. - week["percent"].as_f64()?,
                    week["resets_at"].as_f64(),
                )
            })?;
            let valid_until = (now - reading.age + *max_age_secs as f64)
                .min(reading.resets.unwrap_or(f64::INFINITY));
            Some(Quota {
                valid_until,
                blocked: reading.left < *min_left_pct,
                left: Some(reading.left),
                reset: reading.resets.and_then(clock),
            })
        }
        Gate::Command { min_left_pct, .. } => {
            let reading = latest_stored_reading(room_runs, name)?;
            let at = parse_reading_at(&reading.at)? as f64;
            if !(0. ..COMMAND_MAX_AGE).contains(&(now - at))
                || reading.message.to_ascii_lowercase().contains("unknown")
            {
                return None;
            }
            let left = percent_left(&reading.message);
            Some(Quota {
                valid_until: at + COMMAND_MAX_AGE,
                blocked: reading.blocked
                    || left
                        .zip(*min_left_pct)
                        .is_some_and(|(left, floor)| left < floor),
                left,
                reset: command_reset(&reading.message),
            })
        }
        Gate::BuilderFree { .. } => None,
        // Dollars, not a percent: the node says only whether the lane may run.
        Gate::Credit { min_left_usd } => {
            let left = crate::bridge::api_lane::credit_floor(now)?;
            Some(Quota {
                valid_until: now + 60.,
                blocked: left < *min_left_usd,
                left: None,
                reset: None,
            })
        }
    }
}

fn clock(at: f64) -> Option<String> {
    Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map(|t| t.format("%H:%M").to_string())
}

fn age(now: f64, at: f64) -> String {
    let seconds = (now - at).max(0.) as u64;
    if seconds >= 3600 {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}m", seconds / 60)
    }
}

pub(crate) fn lines(node: &BridgeNode, now: f64) -> (String, Option<String>) {
    let a = &node.availability;
    if node.lane == BridgeLane::Neon {
        return (node.state.clone(), None);
    }
    if a.manual_stop_until.is_some_and(|until| until > now) {
        return (node.state.clone(), None);
    }
    if let Some(at) = node.run.as_ref().and_then(|run| run.lost_since) {
        return (
            "lost".into(),
            Some(format!("last seen {} ago", age(now, at))),
        );
    }
    if let Some(seconds) = node.compacting_seconds {
        return (format!("compacting · {seconds}s"), None);
    }
    if let Some(at) = node.working_since {
        return (format!("working · {}", age(now, at)), None);
    }
    if let Some(run) = &a.running {
        return (
            format!("running {} · {}", run.label, age(now, run.since)),
            run.milestone.clone(),
        );
    }
    let fresh = |q: &Quota| q.valid_until > now;
    if let Some(quota) = a
        .quota
        .iter()
        .flatten()
        .filter(|q| fresh(q) && q.blocked && q.left.is_some())
        .min_by(|a, b| {
            a.left
                .unwrap_or_default()
                .total_cmp(&b.left.unwrap_or_default())
        })
    {
        let left = quota.left.unwrap_or_default();
        return (
            format!("paused · quota {left:.0}%"),
            quota.reset.as_ref().map(|reset| format!("resets {reset}")),
        );
    }
    if let Some(until) = a.muted_until.filter(|until| *until > now) {
        return (
            "muted".into(),
            clock(until).map(|time| format!("until {time}")),
        );
    }
    if a.loop_stop_until.is_some_and(|until| until > now) {
        return ("looping, stopped".into(), None);
    }
    if a.ceiling_until.is_some_and(|until| until > now) {
        return ("stopped · ceiling".into(), None);
    }
    if let Some((run, at)) = node
        .run
        .as_ref()
        .and_then(|run| Some((run, run.ended_since?)))
    {
        return (
            run.state.clone(),
            Some(format!("ended {} ago", age(now, at))),
        );
    }
    if a.ready_until.is_some_and(|until| until > now)
        && a.quota
            .iter()
            .all(|q| q.as_ref().is_some_and(|q| fresh(q) && !q.blocked))
    {
        return (
            "ready".into(),
            a.last_event
                .or(a.seen)
                .map(|at| format!("last turn {} ago", age(now, at))),
        );
    }
    (
        "away".into(),
        a.seen.map(|at| format!("seen {} ago", age(now, at))),
    )
}

pub(crate) fn deadlines(node: &BridgeNode, now: f64, due: &mut Vec<f64>) {
    let a = &node.availability;
    due.extend(
        [
            a.ready_until,
            a.muted_until,
            a.ceiling_until,
            a.manual_stop_until,
            a.loop_stop_until,
        ]
        .into_iter()
        .flatten(),
    );
    due.extend(a.quota.iter().flatten().map(|q| q.valid_until));
    for at in [
        node.working_since,
        a.seen,
        a.last_event,
        a.running.as_ref().map(|r| r.since),
        node.run.as_ref().and_then(|r| r.lost_since),
        node.run.as_ref().and_then(|r| r.ended_since),
    ]
    .into_iter()
    .flatten()
    {
        let elapsed = (now - at).max(0.);
        let unit = if elapsed < 3600. { 60. } else { 3600. };
        due.push(at + unit * ((elapsed / unit).floor() + 1.));
    }
}
