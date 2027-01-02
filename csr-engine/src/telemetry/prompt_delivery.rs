//! Delivered share of the prompt-submit hook, per project, from hook-timing.log.
//!
//! One run is one `CSR hook prompt-submit [<project>]: ... transport=<t>
//! prompt_id=<id>` line:
//!
//! - delivered: a socket block;
//! - empty: a socket abstention;
//! - undecided: a socket response with neither a decision nor delivered text;
//! - fallback: an in-process answer, excluded from answered;
//! - timed out: `transport=unavailable` (nothing reached stdout).
//!
//! Whether an answer carried text comes from the line's own `injected=<bytes>`
//! when present. Older lines lack it; for those the daemon's
//! `CSR prompt-submit inject:` line directly above the hook line marks a
//! delivered answer; its absence without a decision is undecided (socket only).
//!
//! A process the 500 ms watchdog kills writes its own `transport=unavailable`
//! row (`watchdog=1`) when the hook has not yet written its line.
//!
//! Left out: synthetic ids (`probe*`, `replay-*`, `perf-probe*`), lines whose
//! transport is unknown, and rows without ids. Each id counts once at its
//! worst outcome within the window. `share` is delivered / n; `answered_share`
//! includes abstentions. The live windows start at the running binary's install
//! time; earlier rows are reported separately as history.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;

use crate::eval::EvalResult;

/// Runs a project needs in the window before the self-check gives a verdict.
pub const MIN_RUNS: u64 = 30;
/// Answered share below which the self-check fails (with `MIN_RUNS` runs).
pub const FLOOR: f64 = 0.90;
/// Window the self-check reads, in hours.
const EVAL_WINDOW_HOURS: i64 = 72;

const HOOK_MARK: &str = " CSR hook prompt-submit [";
const INJECT_MARK: &str = "CSR prompt-submit inject:";
const SYNTHETIC_PREFIXES: [&str; 3] = ["probe", "replay-", "perf-probe"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Outcome {
    Delivered,
    Empty,
    Undecided,
    Fallback,
    TimedOut,
}

/// Worst observed outcome per prompt within a single window. Windows may
/// assign different outcomes to the same ID when a duplicate crosses a cutoff.
#[derive(Default)]
struct Window<'a> {
    seen: HashMap<&'a str, (&'a str, Outcome)>,
    projects: BTreeMap<&'a str, ProjectDelivery>,
}

impl<'a> Window<'a> {
    fn record(&mut self, id: &'a str, project: &'a str, outcome: Outcome) {
        if let Some(&(previous_project, previous)) = self.seen.get(id) {
            if previous >= outcome {
                return;
            }
            let counts = self
                .projects
                .get_mut(previous_project)
                .expect("recorded project");
            *counts.count(previous) -= 1;
            counts.n -= 1;
            if counts.n == 0 {
                self.projects.remove(previous_project);
            }
        }
        self.seen.insert(id, (project, outcome));
        let counts = self.projects.entry(project).or_default();
        *counts.count(outcome) += 1;
        counts.n += 1;
    }

    fn finish(self) -> BTreeMap<String, ProjectDelivery> {
        self.projects
            .into_iter()
            .map(|(name, counts)| (name.to_owned(), counts.finish()))
            .collect()
    }
}

/// Counts for one project in one window.
#[derive(Serialize, serde::Deserialize, Debug, Clone, Default, PartialEq)]
pub struct ProjectDelivery {
    pub n: u64,
    pub delivered: u64,
    pub answered: u64,
    pub empty: u64,
    #[serde(default)]
    pub undecided: u64,
    pub fallback: u64,
    pub timed_out: u64,
    /// delivered / n
    pub share: f64,
    pub answered_share: f64,
}

/// The `prompt_delivery` block of `csr-engine status`.
#[derive(Serialize, Debug, Clone, Default, PartialEq)]
pub struct PromptDelivery {
    pub installed_at: Option<DateTime<Utc>>,
    pub last_24h: BTreeMap<String, ProjectDelivery>,
    pub last_72h: BTreeMap<String, ProjectDelivery>,
    pub history: BTreeMap<String, ProjectDelivery>,
}

struct ObservedDelivery {
    delivery: PromptDelivery,
    observed: Option<DateTime<Utc>>,
    incomplete: bool,
    week: ProjectDelivery,
}

/// The value of `key=` among whitespace-separated tokens.
fn token<'a>(rest: &'a str, key: &str) -> Option<&'a str> {
    rest.split_whitespace()
        .find_map(|t| t.strip_prefix(key).and_then(|v| v.strip_prefix('=')))
}

/// Visit each valid row once. Any dated log record provides retention evidence.
fn visit<'a>(
    text: &'a str,
    coverage_from: usize,
    now: DateTime<Utc>,
    mut row: impl FnMut(DateTime<Utc>, &'a str, &'a str, Outcome),
) -> Option<DateTime<Utc>> {
    let mut oldest = None::<DateTime<Utc>>;
    let mut after_inject = false;
    let mut offset = 0;
    for record in text.split_inclusive('\n') {
        let in_span = offset >= coverage_from;
        offset += record.len();
        let line = record.trim_end_matches(['\r', '\n']);
        let stamp = line
            .split_whitespace()
            .next()
            .and_then(|ts| DateTime::parse_from_rfc3339(ts).ok())
            .map(|t| t.with_timezone(&Utc));
        if let Some(at) = stamp.filter(|&at| in_span && at <= now) {
            oldest = Some(oldest.map_or(at, |old| old.min(at)));
        }
        let Some(at_mark) = line.find(HOOK_MARK) else {
            // A line without a timestamp continues the one above (a query
            // preview that held a newline): it neither sets nor clears the mark.
            if stamp.is_some() {
                after_inject = line.contains(INJECT_MARK);
            }
            continue;
        };
        let inject_above = std::mem::take(&mut after_inject);
        let Some(at) = stamp else {
            continue;
        };
        if at > now {
            continue;
        }
        let after = &line[at_mark + HOOK_MARK.len()..];
        let Some((project, rest)) = after.split_once("]:") else {
            continue;
        };
        let Some(prompt_id) = token(rest, "prompt_id").filter(|id| !id.is_empty() && *id != "-")
        else {
            continue;
        };
        if SYNTHETIC_PREFIXES.iter().any(|p| prompt_id.starts_with(p)) {
            continue;
        }
        let outcome = match token(rest, "transport") {
            Some("unavailable") => Outcome::TimedOut,
            // A fallback is a miss even when it produced stdout.
            Some("fallback") => Outcome::Fallback,
            Some("socket" | "ok") => {
                let injected = match token(rest, "injected") {
                    Some(bytes) => bytes.parse::<u64>().map(|b| b > 0).unwrap_or(inject_above),
                    None => inject_above,
                };
                if token(rest, "decided") == Some("abstain") {
                    Outcome::Empty
                } else if injected || token(rest, "decided") == Some("block") {
                    Outcome::Delivered
                } else {
                    Outcome::Undecided
                }
            }
            _ => continue,
        };
        row(at, prompt_id, project, outcome);
    }
    oldest
}

impl ProjectDelivery {
    fn count(&mut self, outcome: Outcome) -> &mut u64 {
        match outcome {
            Outcome::Delivered => &mut self.delivered,
            Outcome::Empty => &mut self.empty,
            Outcome::Undecided => &mut self.undecided,
            Outcome::Fallback => &mut self.fallback,
            Outcome::TimedOut => &mut self.timed_out,
        }
    }

    fn finish(mut self) -> Self {
        self.answered = self.delivered + self.empty;
        if self.n > 0 {
            self.share = self.delivered as f64 / self.n as f64;
            self.answered_share = self.answered as f64 / self.n as f64;
        }
        self
    }
}

/// The report for log `text` as of `now`.
pub fn report_at(text: &str, now: DateTime<Utc>) -> PromptDelivery {
    report_since(text, now, None)
}

fn report_since(
    text: &str,
    now: DateTime<Utc>,
    installed_at: Option<DateTime<Utc>>,
) -> PromptDelivery {
    report_span(text, now, installed_at, 0).delivery
}

fn report_span(
    text: &str,
    now: DateTime<Utc>,
    installed_at: Option<DateTime<Utc>>,
    coverage_from: usize,
) -> ObservedDelivery {
    let (mut day, mut three_days, mut history, mut week) = (
        Window::default(),
        Window::default(),
        Window::default(),
        Window::default(),
    );
    let week_start = now - Duration::days(7);
    let day_start = now - Duration::days(1);
    let three_start = now - Duration::days(3);
    let observed = visit(text, coverage_from, now, |at, id, project, outcome| {
        if at >= week_start {
            week.record(id, "", outcome);
        }
        if installed_at.is_some_and(|install| at < install) {
            history.record(id, project, outcome);
        } else {
            if at >= day_start {
                day.record(id, project, outcome);
            }
            if at >= three_start {
                three_days.record(id, project, outcome);
            }
        }
    });
    ObservedDelivery {
        delivery: PromptDelivery {
            installed_at,
            last_24h: day.finish(),
            last_72h: three_days.finish(),
            history: history.finish(),
        },
        week: week.projects.remove("").unwrap_or_default().finish(),
        observed,
        incomplete: false,
    }
}

impl ObservedDelivery {
    fn recall_line(&self, now: DateTime<Utc>) -> String {
        let p = &self.week;
        let coverage = match self.observed {
            None if p.n == 0 => {
                return "automatic recall over 7 days: coverage unknown (no readable timestamps)"
                    .into()
            }
            None => "coverage unknown over 7 days".into(),
            Some(at) if at <= now - Duration::days(7) => "7 days".into(),
            Some(at) => format!(
                "{:.3} of 7 days observed",
                (now - at).num_seconds() as f64 / 86400.0
            ),
        };
        let partial = if self.incomplete {
            ", partial log snapshot"
        } else {
            ""
        };
        format!("automatic recall ({coverage}{partial}): {} answered, {} fallback, {} undecided, {} timed out, of {} prompts",
            p.answered, p.fallback, p.undecided, p.timed_out, p.n)
    }
}

#[path = "prompt_log_snapshot.rs"]
mod snapshot;

/// The report for the installation's own log, now.
pub fn report_now() -> PromptDelivery {
    snapshot::read()
        .report(Utc::now(), running_binary_installed_at())
        .delivery
}

/// ctime follows the install/rename even when a copy preserves the build mtime.
pub(super) fn running_binary_installed_at() -> Option<DateTime<Utc>> {
    let metadata = std::fs::metadata(std::env::current_exe().ok()?).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        DateTime::from_timestamp(metadata.ctime(), metadata.ctime_nsec() as u32)
    }
    #[cfg(not(unix))]
    {
        metadata
            .created()
            .or_else(|_| metadata.modified())
            .ok()
            .map(DateTime::from)
    }
}

/// `status` JSON for `report` with the `prompt_delivery` block added.
pub fn status_json<T: Serialize>(report: &T) -> anyhow::Result<String> {
    Ok(status_with_line(report)?.0)
}

pub(crate) fn status_with_line<T: Serialize>(report: &T) -> anyhow::Result<(String, String)> {
    let mut value = serde_json::to_value(report)?;
    // Why `healthy` is false and what fixes it, next to the verdict.
    crate::storage::integrity::add_health_reason(&mut value);
    // Hooks `hook install` registers that settings.json lacks; read-only, and
    // not part of `healthy`.
    let missing = crate::hooks::install::missing_csr_hook_events_now();
    crate::hooks::install::add_hooks_missing(&mut value, &missing);
    let now = Utc::now();
    let observed = snapshot::read().report(now, running_binary_installed_at());
    let line = observed.recall_line(now);
    let delivery = observed.delivery;
    // What `healthy` (database integrity only) does not say; see `degraded`.
    let mut signals = super::degraded::degraded_signals(&delivery, &missing, Utc::now());
    signals.extend(super::degraded::status_signals(&value));
    super::degraded::add_degraded(&mut value, &signals);
    if let Some(object) = value.as_object_mut() {
        object.insert("recall_7d".into(), serde_json::Value::String(line.clone()));
        object.insert("prompt_delivery".into(), serde_json::to_value(delivery)?);
    }
    Ok((serde_json::to_string_pretty(&value)?, line))
}

/// The `eval --full` result for `report`'s 72 h window.
fn eval_result_for(report: &PromptDelivery) -> EvalResult {
    const NAME: &str = "Prompt Delivery";
    let (mut failing, mut passing, mut short) = (Vec::new(), Vec::new(), Vec::new());
    for (project, p) in &report.last_72h {
        let text = format!(
            "{project} {:.1}% ({}/{}) delivered={} undecided={} fallback={} timed-out={}",
            p.answered_share * 100.0,
            p.answered,
            p.n,
            p.delivered,
            p.undecided,
            p.fallback,
            p.timed_out
        );
        if p.n < MIN_RUNS {
            short.push(format!("{text} n={}", p.n));
        } else if (p.answered as f64) < FLOOR * p.n as f64 {
            failing.push(text);
        } else {
            passing.push(text);
        }
    }
    let hours = EVAL_WINDOW_HOURS;
    let floor = (FLOOR * 100.0) as u32;
    let no_verdict = if short.is_empty() {
        String::new()
    } else {
        format!("; NO VERDICT (n < {MIN_RUNS}): {}", short.join(", "))
    };
    if !failing.is_empty() {
        let detail = format!(
            "FAIL: below {floor}% over {hours}h: {}{no_verdict}",
            failing.join(", ")
        );
        return EvalResult::fail(NAME, "hooks", 0.0, detail);
    }
    if passing.is_empty() {
        let detail = format!(
            "NO VERDICT: no project has n >= {MIN_RUNS} over {hours}h ({})",
            short.join(", ")
        );
        return EvalResult::no_verdict(NAME, "hooks", detail);
    }
    let detail = format!(
        "at or above {floor}% over {hours}h: {}{no_verdict}",
        passing.join(", ")
    );
    EvalResult::pass(NAME, "hooks", 0.0, detail)
}

/// The `eval --full` check on the installation's own log.
pub fn eval_result() -> EvalResult {
    eval_result_for(&report_now())
}

#[cfg(test)]
#[path = "prompt_delivery_tests.rs"]
mod decision_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-09T23:40:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn hook(ts: &str, project: &str, fields: &str) -> String {
        format!("{ts} CSR hook prompt-submit [{project}]: stdin=0ms setup=1ms hook=9ms flush=0ms total=10ms {fields} includes_startup=1")
    }

    fn inject(ts: &str) -> String {
        format!("{ts} CSR prompt-submit inject: q_len=1 q_hash=1234abcd items=2 anti=0 ancestry=0 stdout=300B top=[0.5/chunk]")
    }

    /// 12 hook rows: every outcome, a probe id, a replay- id, a repeated id,
    /// two legacy rows without a usable transport, one row outside 24 h.
    fn twelve_rows() -> String {
        let t = "2026-11-09T23:";
        [
            inject(&format!("{t}01:00Z")),
            hook(&format!("{t}01:00Z"), "alpha", "transport=socket prompt_id=a1"),
            hook(&format!("{t}02:00Z"), "alpha", "transport=socket prompt_id=a2"),
            hook(&format!("{t}03:00Z"), "alpha", "transport=fallback prompt_id=a3 injected=412"),
            hook(&format!("{t}04:00Z"), "alpha", "transport=socket prompt_id=a4 injected=0"),
            hook(&format!("{t}05:00Z"), "alpha", "transport=unavailable prompt_id=a5"),
            hook(&format!("{t}06:00Z"), "alpha", "transport=socket prompt_id=probe-1"),
            hook(&format!("{t}07:00Z"), "alpha", "transport=socket prompt_id=replay-9"),
            hook(&format!("{t}08:00Z"), "alpha", "transport=unavailable prompt_id=a1"),
            hook(&format!("{t}09:00Z"), "alpha", "transport=ok"),
            "2026-11-09T23:10:00Z CSR hook prompt-submit [alpha]: stdin=0ms setup=0ms hook=470ms flush=0ms total=471ms includes_startup=1".to_owned(),
            hook(&format!("{t}11:00Z"), "beta", "transport=socket prompt_id=b1 injected=100"),
            hook("2026-11-08T07:00:00Z", "alpha", "transport=socket prompt_id=a6 injected=77"),
        ]
        .join("\n")
    }

    #[test]
    fn weekly_line_keeps_fallback_and_undecided_separate_from_answers() {
        for (fields, expected) in [
            (
                "transport=socket injected=0",
                "0 answered, 0 fallback, 1 undecided, 0 timed out, of 1",
            ),
            (
                "transport=fallback injected=100",
                "0 answered, 1 fallback, 0 undecided, 0 timed out, of 1",
            ),
        ] {
            let at = (now() - Duration::hours(12)).to_rfc3339();
            let row = hook(&at, "alpha", &format!("{fields} prompt_id=real"));
            let log = format!("{row}\n{row}");
            let line = report_span(&log, now(), None, 0).recall_line(now());
            assert!(
                line.contains(expected) && line.contains("0.500 of 7 days"),
                "partial recall coverage and outcome counts"
            );
        }
        let week_start = now() - Duration::days(7);
        let rows = [
            hook(
                &(week_start - Duration::seconds(1)).to_rfc3339(),
                "alpha",
                "transport=unavailable prompt_id=same",
            ),
            hook(
                &week_start.to_rfc3339(),
                "alpha",
                "transport=socket prompt_id=same decided=abstain",
            ),
            hook(
                &(now() - Duration::days(5)).to_rfc3339(),
                "alpha",
                "transport=socket prompt_id=late decided=block",
            ),
            hook(
                &now().to_rfc3339(),
                "alpha",
                "transport=unavailable prompt_id=late",
            ),
        ]
        .join("\n");
        let week = report_span(&rows, now(), None, 0).recall_line(now());
        assert!(week == "automatic recall (7 days): 1 answered, 0 fallback, 0 undecided, 1 timed out, of 2 prompts", "weekly recall summary");
        let empty = report_span("", now(), None, 0).recall_line(now());
        assert!(empty.contains("coverage unknown"));
        let line = report_span(&twelve_rows(), now(), None, 0).recall_line(now());
        assert!(
            line.contains("2 answered, 1 fallback, 2 undecided, 2 timed out, of 7"),
            "weekly recall outcome counts"
        );
    }
}
