//! API lanes: a Claude lane with `billing = "api"` bills the Anthropic API key, not the plan.
//! This file holds what is particular to such a lane: its defaults, its checks and its launch
//! arguments. The key itself never enters a `Run` (that state is saved to disk); it is read when
//! the command is built and set only in the child's environment.
use super::schema::{Billing, Config, Gate, Lane, Model, Provider};
use anyhow::{ensure, Result};
use std::path::Path;
use std::process::Command;

pub const DEFAULT_MODEL: &str = "claude-sonnet-5-5";
pub const DEFAULT_ADVISOR: &str = "claude-opus-5-5";

pub fn is_api(l: &Lane) -> bool {
    l.billing == Billing::Api
}

/// The advisor an API lane passes as `--advisor`; `None` when the lane turned it off.
pub fn advisor(l: &Lane) -> Option<String> {
    match l.advisor.as_deref().map(str::trim) {
        Some("none") => None,
        Some(a) if !a.is_empty() => Some(a.to_owned()),
        _ => Some(DEFAULT_ADVISOR.to_owned()),
    }
}

/// A literal model, with the API default filled in when an API lane names none.
pub fn literal_model(l: &Lane, literal: &str) -> String {
    if literal.is_empty() && is_api(l) {
        DEFAULT_MODEL.to_owned()
    } else {
        literal.to_owned()
    }
}

/// What the room and the bridge map call a run: its label (the lane name by default), and for
/// an API worker its lane and "API", so the owner sees it is spending the API credit.
pub fn label(l: &Lane, lane: &str, label: Option<&str>) -> String {
    match (is_api(l), label) {
        (false, label) => label.unwrap_or(lane).to_owned(),
        (true, None) => format!("{lane} (API)"),
        (true, Some(label)) => format!("{label} ({lane}, API)"),
    }
}

/// Whether a run's label is one [`label`] made for an API worker (`lane (API)` or
/// `name (lane, API)`). A run record does not carry its lane's billing, so `gate_delta` reads it
/// from the label.
pub fn is_api_label(label: &str) -> bool {
    label.ends_with(" (API)") || label.ends_with(", API)")
}

fn word(v: &str) -> bool {
    !v.is_empty() && !v.starts_with('-') && !v.contains(char::is_whitespace)
}

/// What is wrong with a lane's billing keys, as (field, reason). `None` when nothing is.
pub fn problem(l: &Lane) -> Option<(&'static str, &'static str)> {
    if !is_api(l) {
        if l.cap_usd.is_some()
            || l.advisor.is_some()
            || l.api_key_env_file.is_some()
            || l.api_key_var.is_some()
        {
            return Some((
                "billing",
                "cap_usd, advisor and api_key_* apply only to billing = \"api\" lanes",
            ));
        }
        return matches!(&l.model, Model::Literal(m) if m.is_empty())
            .then_some(("model", "expected a model"));
    }
    if l.provider != Provider::Claude {
        return Some(("billing", "billing = \"api\" is for Claude lanes"));
    }
    if !l.cap_usd.is_some_and(|c| c.is_finite() && c > 0.) {
        return Some((
            "cap_usd",
            "required for billing = \"api\" lanes: a dollar cap per run above 0",
        ));
    }
    if l.job == Some(super::routing::Job::Lead) {
        return Some(("job", "an API worker is headless and never holds the lead"));
    }
    if l.budget.is_some() {
        return Some(("budget", "a plan-meter budget does not apply; use cap_usd"));
    }
    if l.advisor.as_deref().is_some_and(|a| !word(a.trim())) {
        return Some(("advisor", "expected a model name or \"none\""));
    }
    if l.api_key_env_file.is_some() != l.api_key_var.is_some() {
        return Some((
            "api_key_var",
            "api_key_env_file and api_key_var go together",
        ));
    }
    None
}

/// The credit that can still be spent: `credit.json` less the ledger (the figure `api_credit.rs`
/// reads), less the caps of the workers running now. `None` when no credit is on record.
pub fn credit_floor(now: f64) -> Option<f64> {
    credit_floor_in(&super::api_ledger::dir()?, now)
}

pub fn credit_floor_in(dir: &Path, now: f64) -> Option<f64> {
    crate::companion::api_credit::read(dir, now).map(|c| c.floor())
}

/// The reading of a `credit` gate: blocked when the floor, less `extra` (the cap of a run about
/// to start), would be under `min_left_usd`.
pub fn credit_reading(min_left_usd: f64, now: f64, extra: f64) -> (bool, String) {
    reading_in(
        super::api_ledger::dir().as_deref(),
        min_left_usd,
        now,
        extra,
    )
}

pub fn reading_in(dir: Option<&Path>, min_left_usd: f64, now: f64, extra: f64) -> (bool, String) {
    match dir.and_then(|d| credit_floor_in(d, now)) {
        Some(left) => {
            let left = left - extra;
            (
                left < min_left_usd,
                format!("${left:.2} left after running caps (floor ${min_left_usd:.2})"),
            )
        }
        None => (
            true,
            format!(
                "gate unknown: no API credit on record, run `{}`",
                super::api_source::SETUP
            ),
        ),
    }
}

/// Refuse a run whose own cap would take the credit under a `credit` gate's floor.
pub fn room_for(c: &Config, l: &Lane, names: &[String], now: f64) -> Result<()> {
    if !is_api(l) {
        return Ok(());
    }
    let cap = l.cap_usd.unwrap_or_default();
    for name in names {
        if let Some(Gate::Credit { min_left_usd }) = c.gates.get(name) {
            let (blocked, said) = credit_reading(*min_left_usd, now, cap);
            ensure!(
                !blocked,
                "{name}: a run with a cap of ${cap:.2} would take the credit under its floor: {said}"
            );
        }
    }
    Ok(())
}

/// The launch arguments an API lane adds to the Claude headless command.
pub fn add_args(cmd: &mut Command, l: &Lane) {
    cmd.arg("--bare")
        .arg("--max-budget-usd")
        .arg(l.cap_usd.unwrap_or_default().to_string());
    if let Some(a) = advisor(l) {
        cmd.args(["--advisor", &a]);
    }
}

#[cfg(test)]
#[path = "api_lane_tests.rs"]
mod tests;
