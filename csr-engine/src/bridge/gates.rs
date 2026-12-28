use super::schema::{Builder, Config, Gate, Unknown};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    process::{Command, Output},
};

pub fn quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}
pub fn remote_path(v: &str) -> String {
    v.strip_prefix("~/")
        .map_or_else(|| quote(v), |s| format!("\"$HOME\"/{}", quote(s)))
}
pub fn output(cmd: &mut Command) -> Result<String> {
    let o = cmd
        .output()
        .with_context(|| format!("start {:?}", cmd.get_program()))?;
    ensure!(
        o.status.success(),
        "{:?} exited {}: {}",
        cmd.get_program(),
        o.status,
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8(o.stdout)?.trim_end().to_owned())
}
pub fn host(b: &Builder) -> Result<&str> {
    for h in std::iter::once(&b.host).chain(b.fallback_host.iter()) {
        ensure!(
            !h.starts_with('-')
                && !h.is_empty()
                && h.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"@._-".contains(&c)),
            "invalid builder host"
        );
        let out = ssh(h, "true").output()?;
        if out.status.success() {
            return Ok(h);
        }
    }
    bail!("builder {} is unreachable", b.host)
}
pub fn ssh(host: &str, script: &str) -> Command {
    let mut c = Command::new("ssh");
    c.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=5",
        "--",
        host,
        script,
    ]);
    c
}
pub fn time(zone: &str) -> Result<String> {
    output(
        Command::new("date")
            .env("TZ", zone)
            .arg("+%Y-%m-%d %H:%M:%S %Z"),
    )
}

pub(crate) fn short_clock_at(zone: &str, at: f64) -> String {
    let Some(timestamp) = chrono::DateTime::from_timestamp(at as i64, 0) else {
        return format!("{at:.0}");
    };
    let mut cmd = Command::new("date");
    cmd.env("TZ", zone);
    if cfg!(target_os = "macos") {
        cmd.args(["-r", &timestamp.timestamp().to_string()]);
    } else {
        cmd.args(["-d", &format!("@{}", timestamp.timestamp())]);
    }
    match output(cmd.arg("+%H:%M %Z")) {
        Ok(raw) => raw
            .strip_suffix(" PST")
            .or_else(|| raw.strip_suffix(" PDT"))
            .map(|prefix| format!("{prefix} PT"))
            .unwrap_or(raw),
        Err(_) => format!("{at:.0}"),
    }
}

pub(super) fn pacific_time_at(at: f64) -> Option<String> {
    let timestamp = chrono::DateTime::from_timestamp(at as i64, 0)?;
    let mut cmd = Command::new("date");
    cmd.env("TZ", "America/Los_Angeles");
    if cfg!(target_os = "macos") {
        cmd.args(["-r", &timestamp.timestamp().to_string()]);
    } else {
        cmd.args(["-d", &format!("@{}", timestamp.timestamp())]);
    }
    output(cmd.arg("+%Y-%m-%d %H:%M:%S %Z"))
        .ok()
        .or_else(|| Some(timestamp.to_rfc3339()))
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Reading {
    pub name: String,
    pub at: String,
    pub message: String,
    pub blocked: bool,
    /// The numbers behind `message`, for a `Gate::Reading` that found a usable meter reading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<Observed>,
}

/// What a meter reading said and when the meter was read. `observed_at` (epoch seconds) is the
/// time of the meter's own sample, not the time the gate ran, so freshness can be computed.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Observed {
    pub group: String,
    pub left_pct: f64,
    pub observed_at: f64,
    /// Age of the sample when the gate read it.
    pub age_s: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<f64>,
}

pub(crate) struct LocalReading {
    pub left: f64,
    pub age: f64,
    pub resets: Option<f64>,
}

pub(super) const AGY_GEMINI: &str = "Gemini Models";
pub(super) const AGY_CLAUDE_GPT: &str = "Claude and GPT models";

pub(super) fn provider_reading(
    keep: &Path,
    group: &str,
    window: &str,
    max_age_secs: u64,
    now: f64,
) -> Option<LocalReading> {
    local_reading(keep, group, window, max_age_secs, now).or_else(|| {
        if group != "Codex" || window != "weekly" {
            return None;
        }
        let home = crate::hooks::install_codex::codex_home(&dirs::home_dir()?);
        let mut index = crate::companion::codex_runs::CodexRolloutIndex::from_codex_home(home);
        let quotas = index.refresh(now);
        let week = &quotas["week"];
        checked_reading(
            now,
            max_age_secs,
            week["at"].as_f64()?,
            100. - week["percent"].as_f64()?,
            week["resets_at"].as_f64(),
        )
    })
}

pub(crate) fn local_reading(
    keep: &Path,
    group: &str,
    window: &str,
    max_age_secs: u64,
    now: f64,
) -> Option<LocalReading> {
    if group == "Claude" {
        use crate::companion::forecast;
        let kind = match window {
            "weekly" => "seven_day",
            "five_hour" => "five_hour",
            _ => return None,
        };
        let sample = forecast::last_of(&keep.join(forecast::FILE), kind)?;
        return checked_reading(
            now,
            max_age_secs,
            sample.at,
            100. - sample.used,
            Some(sample.resets),
        );
    }
    let r = crate::companion::paths::read_json(&keep.join("agy-usage.json"));
    agy_reading(&r, group, window, max_age_secs, now)
}

pub(super) fn agy_reading(
    r: &serde_json::Value,
    group: &str,
    window: &str,
    max_age_secs: u64,
    now: f64,
) -> Option<LocalReading> {
    let group = r["groups"]
        .as_array()?
        .iter()
        .find(|g| g["name"] == group)?;
    let bucket = group["buckets"]
        .as_array()?
        .iter()
        .find(|b| b["window"] == window)?;
    checked_reading(
        now,
        max_age_secs,
        r["at"].as_f64()?,
        100. * bucket["left"].as_f64()?,
        bucket["resets"].as_f64(),
    )
}

pub(crate) fn checked_reading(
    now: f64,
    max_age_secs: u64,
    at: f64,
    left: f64,
    resets: Option<f64>,
) -> Option<LocalReading> {
    // Allow a reading stamped slightly ahead of `now`, as offer.rs does: a JSON
    // round trip can move `at` up by one ulp, and a fresh file then read as
    // negative age and was dropped.
    let age = now - at;
    ((0.0..=100.0).contains(&left) && (-FUTURE_SKEW_SECS..=max_age_secs as f64).contains(&age))
        .then_some(LocalReading {
            left,
            age: age.max(0.0),
            resets,
        })
}

const FUTURE_SKEW_SECS: f64 = 60.0;

pub(crate) fn normalize_used_to_left(message: &str) -> String {
    if message.contains("% left") {
        return message.to_owned();
    }
    let Some((prefix, rest)) = message.split_once('%') else {
        return message.to_owned();
    };
    let Some(suffix_rest) = rest
        .strip_prefix(" of 7d window used")
        .or_else(|| rest.strip_prefix(" used"))
    else {
        return message.to_owned();
    };
    let trimmed_prefix = prefix.trim_end();
    let num_start = trimmed_prefix
        .char_indices()
        .rev()
        .find(|(_, c)| !c.is_ascii_digit() && *c != '.')
        .map_or(0, |(idx, c)| idx + c.len_utf8());
    let num_str = &trimmed_prefix[num_start..];
    let Ok(used) = num_str.parse::<f64>() else {
        return message.to_owned();
    };
    if !used.is_finite() || !(0.0..=100.0).contains(&used) {
        return message.to_owned();
    }
    let left = (100.0 - used).clamp(0.0, 100.0);
    let left_str = if (left - left.round()).abs() < 0.05 {
        format!("{:.0}", left.round())
    } else {
        format!("{left:.1}")
    };
    format!(
        "{}{left_str}% left{suffix_rest}",
        &trimmed_prefix[..num_start]
    )
}

pub fn readings(
    c: &Config,
    keep: &Path,
    names: &[String],
    label: &str,
    phase: &str,
) -> Result<Vec<Reading>> {
    let mut out = Vec::new();
    for name in names {
        let gate = c
            .gates
            .get(name)
            .with_context(|| format!("unknown gate {name}"))?;
        let mut observed = None;
        let (blocked, message) = match gate {
            Gate::Command {
                argv,
                when,
                on_unknown,
                block_exit,
                unknown_exit,
                ..
            } => {
                if phase != "now" && !when.iter().any(|p| p == phase) {
                    continue;
                }
                let args: Vec<_> = argv.iter().map(|a| a.replace("{label}", label)).collect();
                let result: Result<Output, _> = Command::new(&args[0]).args(&args[1..]).output();
                match result {
                    Ok(o) if o.status.success() => (
                        false,
                        normalize_used_to_left(String::from_utf8_lossy(&o.stdout).trim()),
                    ),
                    Ok(o) if o.status.code() == Some(*block_exit) => (
                        true,
                        format!(
                            "gate blocked: {}",
                            normalize_used_to_left(String::from_utf8_lossy(&o.stdout).trim())
                        ),
                    ),
                    Ok(o) if o.status.code() != Some(*unknown_exit) => {
                        (true, format!("gate error: {}", o.status))
                    }
                    _ => (on_unknown == &Unknown::Block, "gate unknown".into()),
                }
            }
            Gate::BuilderFree {
                builder,
                min_free_gb,
            } => {
                let b = &c.builders[builder];
                let df = output(&mut ssh(
                    host(b)?,
                    &format!("df -Pk {}", remote_path(&b.remote_root)),
                ))?;
                let free = df
                    .lines()
                    .last()
                    .and_then(|l| l.split_whitespace().nth(3))
                    .context("builder df has no available blocks")?
                    .parse::<u64>()?
                    / 1_048_576;
                (
                    free < *min_free_gb,
                    format!("{free} GB free (floor {min_free_gb} GB)"),
                )
            }
            Gate::Credit { min_left_usd } => {
                let now = super::store::now_secs();
                // The credit left, as a percent of the credit on record, so a run's cost shows
                // in `gate_delta` like a plan run's does.
                observed = super::api_ledger::dir()
                    .and_then(|dir| super::capacity::api_percent_in(Some(&c.gates), &dir, now))
                    .map(|(left, _)| Observed {
                        group: super::capacity::API_GROUP.into(),
                        left_pct: left,
                        observed_at: now,
                        age_s: 0.,
                        resets: None,
                    });
                super::api_lane::credit_reading(*min_left_usd, now, 0.)
            }
            Gate::Reading {
                group,
                window,
                max_age_secs,
                min_left_pct,
            } => {
                let now = super::store::now_secs();
                match provider_reading(keep, group, window, *max_age_secs, now) {
                    Some(LocalReading { left, age, resets }) => {
                        observed = Some(Observed {
                            group: group.clone(),
                            left_pct: left,
                            observed_at: now - age,
                            age_s: age,
                            resets,
                        });
                        (
                            left < *min_left_pct,
                            format!("{left:.1}% left, {age:.0}s old"),
                        )
                    }
                    _ => (true, "gate unknown: missing or stale reading".into()),
                }
            }
        };
        out.push(Reading {
            name: name.clone(),
            at: time(&c.defaults.timezone)?,
            message,
            blocked,
            observed,
        });
    }
    Ok(out)
}
pub fn passed(r: &[Reading]) -> Result<()> {
    for g in r {
        ensure!(!g.blocked, "{} {}: {}", g.at, g.name, g.message);
    }
    Ok(())
}
