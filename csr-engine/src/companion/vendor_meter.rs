//! Every vendor's own meter beside Claude's, for the usage page's limit warning, its lines and its
//! forecast plot (10.1.3 T3.3, T3.4).
//!
//! - Codex: the weekly limit its rollouts report (`token_count.rate_limits`, read by
//!   codex_runs.rs; codex-cli 0.170.0, `codex-rs/protocol/src/protocol.rs`: `used_percent`,
//!   `window_minutes`, `resets_at` in epoch seconds). The pane appends each new reading to
//!   `usage-history.jsonl` as `codex:weekly`.
//! - agy: each quota group's `weekly` and `5h` buckets (`agy -p /usage`, agy 1.5.20:
//!   `remaining_fraction` 0..1, `reset_time` RFC3339; the window names are observed, no doc lists
//!   them), from `agy-usage.json` while it is fresh. Appended as `agy:<group>:<window>`.
//!
//! The history makes `forecast::estimate` (live pace blended with past peaks) work for every
//! vendor the way it does for Claude. A vendor the history has seen in the last nine days but
//! whose meter has no current reading is **unknown**: it is listed and says so, never 0.
use super::forecast::{self, Row, Sample};
use serde_json::{json, Value};
use std::path::Path;

/// The history kind of Codex's weekly limit.
pub const CODEX_KIND: &str = "codex:weekly";
const WEEK: f64 = 604800.;
const FIVE_HOURS: f64 = 18000.;
/// An agy reading older than this is not drawn (agy.rs `SHOWN_FOR`).
const AGY_FRESH: f64 = 3600.;
/// The most points one vendor's line in the plot carries.
const SERIES_POINTS: usize = 48;

/// One window of one vendor other than Claude: read (`used`), or unknown (`used` none).
#[derive(Clone, Debug)]
pub(super) struct Meter {
    /// Whose: "Codex", "Gemini", "Claude/GPT" (agy's other group).
    pub(super) vendor: String,
    /// The history kind, and the limits chart's column code (contract.rs, agy.rs).
    pub(super) kind: String,
    pub(super) code: String,
    pub(super) name: String,
    pub(super) len: f64,
    pub(super) used: Option<f64>,
    /// When the meter was read.
    pub(super) at: Option<f64>,
    pub(super) resets: Option<f64>,
    /// The forecast's row, when the window is read and its reset is ahead within its length.
    pub(super) row: Option<Row>,
}

impl Meter {
    /// The meter as the outlook's `vendors` carry it.
    pub(super) fn json(&self, now: f64) -> Value {
        let (sev, line) = match (self.used, &self.row) {
            (None, _) => ("quiet".to_owned(), unknown_line(self.at, now)),
            (Some(_), Some(row)) => (row.sev().to_owned(), row.line(now)),
            (Some(used), None) => (
                super::contract::sev_for(used),
                format!("{}% used", used.round() as i64),
            ),
        };
        let e = self.row.as_ref().and_then(|r| r.estimate);
        json!({
            "vendor": self.vendor,
            "kind": self.kind,
            "code": self.code,
            "name": self.name,
            "len": self.len,
            "known": self.used.is_some(),
            "used": self.used,
            "at": self.at,
            "resets": self.resets,
            "sev": sev,
            "tick": e.map(|e| e.at_reset.clamp(0., 100.).round()),
            "at_reset": e.map(|e| e.at_reset),
            "runs_out": e.and_then(|e| e.runs_out),
            "early": self.row.as_ref().is_some_and(|r| r.early),
            "line": line,
        })
    }
}

/// "meter unknown · last read 3h 10m ago", or "meter unknown".
pub fn unknown_line(at: Option<f64>, now: f64) -> String {
    match at.filter(|at| *at > 0. && *at <= now + 60.) {
        Some(at) => format!(
            "meter unknown · last read {} ago",
            forecast::until(now - at)
        ),
        None => "meter unknown".into(),
    }
}

/// agy's group as the pane names it.
pub fn agy_group(name: &str) -> &str {
    match name {
        "Gemini Models" => "Gemini",
        "Claude and GPT models" => "Claude/GPT",
        other => other,
    }
}

fn agy_code(group: &str, window: &str) -> String {
    let code = if window == "5h" { "5H" } else { "7D" };
    format!("AGY-{}-{code}", agy_group(group).to_uppercase())
}

fn agy_name(group: &str, window: &str) -> String {
    let span = if window == "5h" { "5 Hour" } else { "weekly" };
    format!("{} {span}", agy_group(group))
}

/// Keeps Codex's weekly reading (`codex_runs`' `week`: `{at, percent, resets_at}`) in the history.
pub fn record_codex(keep: &Path, week: &Value) {
    if let (Some(at), Some(used), Some(resets)) = (
        week["at"].as_f64(),
        week["percent"].as_f64(),
        week["resets_at"].as_f64(),
    ) {
        forecast::record_one(keep, at, CODEX_KIND, used, resets);
    }
}

/// Keeps each agy bucket with a reset ahead (`agy-usage.json`'s shape) in the history.
pub fn record_agy(keep: &Path, agy: &Value) {
    let Some(at) = agy["at"].as_f64() else {
        return;
    };
    for g in super::array(&agy["groups"]) {
        for b in super::array(&g["buckets"]) {
            let (Some(left), Some(resets)) = (b["left"].as_f64(), b["resets"].as_f64()) else {
                continue;
            };
            let kind = format!(
                "agy:{}:{}",
                super::string(&g["name"]),
                super::string(&b["window"])
            );
            forecast::record_one(
                keep,
                at,
                &kind,
                ((1. - left) * 100.).clamp(0., 100.),
                resets,
            );
        }
    }
}

/// The newest sample of `kind` in the history.
fn newest(rows: &[(String, Sample)], kind: &str) -> Option<Sample> {
    rows.iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, s)| *s)
        .max_by(|a, b| a.at.total_cmp(&b.at))
}

/// Every other vendor's meters at `now`: Codex's week from the history, agy's groups from the
/// account reading `account["agy"]` while fresh. A vendor seen in the history with no current
/// reading is one unknown meter.
pub(super) fn meters(rows: &[(String, Sample)], account: &Value, now: f64) -> Vec<Meter> {
    let mut out = vec![];
    if let Some(s) = newest(rows, CODEX_KIND) {
        let read = s.resets > now;
        out.push(Meter {
            vendor: "Codex".into(),
            kind: CODEX_KIND.into(),
            code: "CX".into(),
            name: "Codex weekly".into(),
            len: WEEK,
            used: read.then_some(s.used),
            at: Some(s.at),
            resets: read.then_some(s.resets),
            row: if read {
                Row::of(
                    rows,
                    CODEX_KIND,
                    "CX",
                    "Codex weekly",
                    WEEK,
                    s.used,
                    s.resets,
                    now,
                )
            } else {
                None
            },
        });
    }
    let agy = &account["agy"];
    let fresh = agy["at"]
        .as_f64()
        .is_some_and(|at| now - at < AGY_FRESH && at <= now + 60.)
        && agy["groups"].is_array();
    if fresh {
        let at = agy["at"].as_f64();
        for g in super::array(&agy["groups"]) {
            let group = super::string(&g["name"]);
            for window in ["5h", "weekly"] {
                let Some(b) = super::array(&g["buckets"])
                    .iter()
                    .find(|b| b["window"] == window)
                else {
                    continue;
                };
                let resets = b["resets"].as_f64().filter(|r| *r > now);
                // A bucket whose reset has passed has refilled since the reading.
                let left = if b["resets"].as_f64().is_some_and(|r| r <= now) {
                    1.
                } else {
                    b["left"].as_f64().unwrap_or(1.)
                };
                let used = ((1. - left) * 100.).clamp(0., 100.);
                let len = if window == "5h" { FIVE_HOURS } else { WEEK };
                let kind = format!("agy:{group}:{window}");
                let (code, name) = (agy_code(group, window), agy_name(group, window));
                let row =
                    resets.and_then(|r| Row::of(rows, &kind, &code, &name, len, used, r, now));
                out.push(Meter {
                    vendor: agy_group(group).into(),
                    kind,
                    code,
                    name,
                    len,
                    used: Some(used),
                    at,
                    resets,
                    row,
                });
            }
        }
    } else {
        // One unknown meter per agy group the history has seen: its weekly window.
        let mut groups: Vec<(String, f64)> = vec![];
        for (kind, s) in rows {
            let Some(rest) = kind.strip_prefix("agy:") else {
                continue;
            };
            let Some((group, _)) = rest.rsplit_once(':') else {
                continue;
            };
            match groups.iter_mut().find(|(g, _)| g == group) {
                Some(seen) => seen.1 = seen.1.max(s.at),
                None => groups.push((group.to_owned(), s.at)),
            }
        }
        for (group, at) in groups {
            out.push(Meter {
                vendor: agy_group(&group).into(),
                kind: format!("agy:{group}:weekly"),
                code: agy_code(&group, "weekly"),
                name: agy_name(&group, "weekly"),
                len: WEEK,
                used: None,
                at: Some(at),
                resets: None,
                row: None,
            });
        }
    }
    out
}

/// One vendor's week for the forecast plot: its readings in this window, oldest first (at most
/// `SERIES_POINTS`, the newest kept), and where the forecast puts its reset.
fn one_series(rows: &[(String, Sample)], vendor: &str, kind: &str, row: &Row) -> Value {
    let mut points: Vec<(f64, f64)> = rows
        .iter()
        .filter(|(k, s)| k == kind && (s.resets - row.resets).abs() < forecast::SAME_WINDOW)
        .map(|(_, s)| (s.at, s.used))
        .collect();
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    if points.len() > SERIES_POINTS {
        let step = points.len().div_ceil(SERIES_POINTS);
        let last = *points.last().unwrap_or(&(0., 0.));
        points = points.into_iter().step_by(step).collect();
        if points.last() != Some(&last) {
            points.push(last);
        }
    }
    let e = row.estimate;
    json!({
        "vendor": vendor,
        "name": row.name,
        "start": row.resets - row.len,
        "resets": row.resets,
        "used": row.used,
        "seen": row.seen,
        "early": row.early,
        "at_reset": e.map(|e| e.at_reset),
        "runs_out": e.and_then(|e| e.runs_out),
        "points": points.iter().map(|(at, used)| json!([at, used])).collect::<Vec<_>>(),
    })
}

/// Each vendor's week, for the forecast plot: Claude's Weekly, then each other vendor's weekly
/// window that has a row (agy's Claude/GPT group only once it has used some).
pub(super) fn series(rows: &[(String, Sample)], claude: &[Row], vendors: &[Meter]) -> Value {
    let mut out = vec![];
    if let Some(week) = claude.iter().find(|r| r.code == "7D") {
        out.push(one_series(rows, "Claude", "seven_day", week));
    }
    for m in vendors {
        let Some(row) = m.row.as_ref().filter(|r| r.len >= WEEK) else {
            continue;
        };
        if m.vendor == "Claude/GPT" && row.used < 1. {
            continue;
        }
        out.push(one_series(rows, &m.vendor, &m.kind, row));
    }
    json!(out)
}

#[cfg(test)]
#[path = "vendor_meter_tests.rs"]
mod tests;
