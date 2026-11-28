use super::schema::{Builder, Config, Gate, Unknown};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Reading {
    pub name: String,
    pub at: String,
    pub message: String,
    pub blocked: bool,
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
        let (blocked, message) = match gate {
            Gate::Command {
                argv,
                when,
                on_unknown,
                block_exit,
                unknown_exit,
            } => {
                if phase != "now" && !when.iter().any(|p| p == phase) {
                    continue;
                }
                let args: Vec<_> = argv.iter().map(|a| a.replace("{label}", label)).collect();
                let result: Result<Output, _> = Command::new(&args[0]).args(&args[1..]).output();
                match result {
                    Ok(o) if o.status.success() => {
                        (false, String::from_utf8_lossy(&o.stdout).trim().to_owned())
                    }
                    Ok(o) if o.status.code() == Some(*block_exit) => (
                        true,
                        format!(
                            "gate blocked: {}",
                            String::from_utf8_lossy(&o.stdout).trim()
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
            Gate::Reading {
                group,
                window,
                max_age_secs,
                min_left_pct,
            } => {
                let r = crate::companion::paths::read_json(&keep.join("agy-usage.json"));
                let bucket = r["groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|g| g["name"].as_str() == Some(group))
                    .and_then(|g| g["buckets"].as_array())
                    .into_iter()
                    .flatten()
                    .find(|b| b["window"].as_str() == Some(window));
                let reading = if group == "Claude" && window == "weekly" {
                    use crate::companion::forecast;
                    forecast::last_of(&keep.join(forecast::FILE), "seven_day")
                        .map(|s| (s.at, 1. - s.used / 100.))
                } else {
                    r["at"]
                        .as_f64()
                        .zip(bucket.and_then(|b| Value::as_f64(&b["left"])))
                };
                let age = super::store::now_secs() - reading.map_or(0., |(at, _)| at);
                match reading.map(|(_, left)| left) {
                    Some(v)
                        if (0.0..=1.0).contains(&v)
                            && (0.0..=*max_age_secs as f64).contains(&age) =>
                    {
                        (
                            v * 100.0 < *min_left_pct,
                            format!("{:.1}% left, {age:.0}s old", v * 100.0),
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
