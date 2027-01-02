//! Account quota movement observed during one bridge run.

use std::{
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::{
    gates::{self, LocalReading, AGY_CLAUDE_GPT, AGY_GEMINI},
    item::Provider,
    schema::{Config, Gate, Lane},
    store,
};

const POLL_INTERVAL: Duration = Duration::from_secs(180);
const DEFAULT_MAX_AGE_SECS: u64 = 3600;
/// Oldest reading the launch baseline may fall back to: one weekly window.
const WEEK_SECS: u64 = 7 * 24 * 3600;

pub(super) fn valid_points(points: f64) -> bool {
    (0.0..=100.0).contains(&points)
}

pub(super) fn parse_points(value: &str) -> Result<f64, String> {
    value
        .parse::<f64>()
        .ok()
        .filter(|&n| valid_points(n))
        .ok_or_else(|| "expected a budget between 0 and 100 percentage points".into())
}

pub(super) fn agy_group(model: &str) -> Option<&'static str> {
    let model = model.to_ascii_lowercase();
    if model.starts_with("gemini") || model.starts_with("orchestrator") {
        Some(AGY_GEMINI)
    } else if model.starts_with("claude") || model.starts_with("gpt") {
        Some(AGY_CLAUDE_GPT)
    } else {
        None
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(in crate::bridge) struct Budget {
    pub points: f64,
    baseline: Option<Baseline>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Baseline {
    group: String,
    max_age_secs: u64,
    before: Sample,
    high_water: f64,
    carried: f64,
    last: Sample,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Sample {
    at: f64,
    left: f64,
    resets: Option<f64>,
}

fn read(keep: &Path, group: &str, max_age_secs: u64, now: f64) -> Option<Sample> {
    let LocalReading { left, age, resets } =
        gates::provider_reading(keep, group, "weekly", max_age_secs, now)?;
    resets.is_none_or(|reset| reset > now).then_some(Sample {
        at: now - age,
        left,
        resets,
    })
}

pub(super) const METER_GROUPS: [&str; 4] = ["Claude", "Codex", AGY_GEMINI, AGY_CLAUDE_GPT];

pub(super) fn is_meter_group(group: &str) -> bool {
    METER_GROUPS.contains(&group)
}

fn command_gate_passed(
    config: &Config,
    lane: &Lane,
    budget_group: &str,
    before: &[gates::Reading],
) -> bool {
    let mut saw_group_gate = false;
    for reading in before {
        if !lane.gates.iter().any(|name| name == &reading.name) {
            continue;
        }
        let Some(Gate::Command {
            group: Some(gate_group),
            ..
        }) = config.gates.get(&reading.name)
        else {
            continue;
        };
        if gate_group != budget_group {
            continue;
        }
        if reading.blocked || reading.message == "gate unknown" {
            return false;
        }
        saw_group_gate = true;
    }
    saw_group_gate
}

/// The launch baseline: a fresh reading (which may omit `resets`, as in 10.1.4), else the newest
/// reading within `WEEK_SECS` that has a known future reset time (`resets > now`) and only when a
/// command gate on the lane for this budget group confirmed the meter in this launch's `before`
/// readings.
/// Codex writes a reading only when it takes a turn, so after an hour idle no fresh reading
/// exists, which is exactly when Codex is free to use. Within one window the percent left only
/// falls, so a stale baseline can stop a run early, never late. `read` accepts `resets: None`, so
/// the stale fallback explicitly requires `resets.is_some_and(|reset| reset > now)`.
/// The bool is true when the baseline is stale.
fn baseline_reading(
    keep: &Path,
    group: &str,
    max_age_secs: u64,
    now: f64,
    meter_confirmed: bool,
) -> Result<(Sample, bool)> {
    if let Some(sample) = read(keep, group, max_age_secs, now) {
        return Ok((sample, false));
    }
    if let Some(sample) = read(keep, group, WEEK_SECS, now)
        .filter(|sample| sample.resets.is_some_and(|reset| reset > now))
    {
        anyhow::ensure!(
            meter_confirmed,
            "budget baseline unavailable for {group}: the newest reading is {:.0} min old and no usage gate confirmed the meter",
            (now - sample.at) / 60.
        );
        return Ok((sample, true));
    }
    anyhow::bail!("budget baseline unavailable for {group}")
}

impl Budget {
    pub(super) fn new(points: f64) -> Self {
        Self {
            points,
            baseline: None,
        }
    }

    pub(super) fn prepare(
        &mut self,
        keep: &Path,
        config: &Config,
        lane: &Lane,
        provider: Provider,
        model: &str,
        before: &[gates::Reading],
    ) -> Result<()> {
        self.prepare_at(
            keep,
            config,
            lane,
            (provider, model),
            before,
            store::now_secs(),
        )
    }

    fn prepare_at(
        &mut self,
        keep: &Path,
        config: &Config,
        lane: &Lane,
        (provider, model): (Provider, &str),
        before: &[gates::Reading],
        now: f64,
    ) -> Result<()> {
        if let Some(baseline) = &mut self.baseline {
            if let Some(sample) = read(keep, &baseline.group, baseline.max_age_secs, now) {
                baseline.observe(sample);
            }
            anyhow::ensure!(baseline.carried + baseline.high_water - self.points <= 1e-9,
                "run budget already exceeded. The meter is account-wide, so other sessions also move it");
            return Ok(());
        }
        let group = match provider {
            Provider::Pi => None,
            Provider::Agy => agy_group(model),
            Provider::Claude => Some("Claude"),
            Provider::Codex => Some("Codex"),
        }
        .context("budget baseline unavailable: the selected model has no known quota bucket")?;
        let max_age_secs = lane
            .gates
            .iter()
            .filter_map(|name| match &config.gates[name] {
                Gate::Reading {
                    group: gate_group,
                    window,
                    max_age_secs,
                    ..
                } if gate_group == group && window == "weekly" => Some(*max_age_secs),
                _ => None,
            })
            .min()
            .unwrap_or(DEFAULT_MAX_AGE_SECS);
        let meter_confirmed = command_gate_passed(config, lane, group, before);
        let (before, stale) = baseline_reading(keep, group, max_age_secs, now, meter_confirmed)?;
        if stale {
            tracing::info!(
                "budget baseline for {group} is {:.0} min old (no fresh reading)",
                (now - before.at) / 60.
            );
        }
        self.baseline = Some(Baseline {
            group: group.into(),
            max_age_secs,
            before,
            high_water: 0.,
            carried: 0.,
            last: before,
        });
        Ok(())
    }
}

impl Baseline {
    fn observe(&mut self, sample: Sample) -> f64 {
        if sample.at <= self.last.at {
            return self.carried + self.high_water;
        }
        let new_window = match (self.last.resets, sample.resets) {
            (Some(a), Some(b)) => (a - b).abs() > 2. || sample.at >= a,
            (None, None) => false,
            _ => true,
        };
        if new_window {
            // Only observed movement carries over. A reset can hide movement
            // between the last reading and the end of the old window.
            self.carried += self.high_water;
            self.high_water = 0.;
            self.before = sample;
        } else {
            self.high_water = self.high_water.max(self.before.left - sample.left);
        }
        self.last = sample;
        self.carried + self.high_water
    }
}

pub(super) struct Monitor {
    pub budget: Budget,
    next: Instant,
}

pub(super) struct Overrun {
    pub group: String,
    pub spent: f64,
    pub points: f64,
}

impl Monitor {
    pub(super) fn new(budget: Budget, start: Instant) -> Self {
        Self {
            budget,
            next: start + POLL_INTERVAL,
        }
    }

    pub(super) fn due(&self, tick: Instant) -> bool {
        tick >= self.next
    }

    /// None means no new observation. A successful observation is persisted
    /// even when it falls below the threshold, so resume cannot discard it.
    pub(super) fn poll(&mut self, keep: &Path, tick: Instant, now: f64) -> Option<Option<Overrun>> {
        if !self.due(tick) {
            return None;
        }
        self.next = tick + POLL_INTERVAL;
        let baseline = self.budget.baseline.as_mut()?;
        let sample = read(keep, &baseline.group, baseline.max_age_secs, now)?;
        if sample.at <= baseline.last.at {
            return None;
        }
        let spent = baseline.observe(sample);
        Some((spent - self.budget.points > 1e-9).then(|| Overrun {
            group: baseline.group.clone(),
            spent,
            points: self.budget.points,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget1_reset_keeps_only_observed_spend_and_ignores_old_samples() {
        let sample = |at, left, reset| Sample {
            at,
            left,
            resets: Some(reset),
        };
        let before = sample(10., 90., 20.);
        let mut baseline = Baseline {
            group: AGY_GEMINI.into(),
            max_age_secs: 3600,
            before,
            high_water: 0.,
            carried: 0.,
            last: before,
        };
        assert_eq!(baseline.observe(sample(15., 89., 20.)), 1.);
        assert_eq!(baseline.observe(sample(14., 13., 20.)), 1.);
        assert_eq!(baseline.observe(sample(25., 20., 40.)), 1.);
        assert_eq!(baseline.observe(sample(35., 18.5, 40.)), 2.5);
    }

    // The baseline tests use an agy group, which reads only `<keep>/agy-usage.json`.
    // The Codex group would also read the real `~/.codex` rollouts; the fallback is the
    // same code for every group.
    const NOW: f64 = 2_000_000_000.;

    fn keep_with_optional_reset(at: f64, left: f64, resets: Option<f64>) -> tempfile::TempDir {
        let keep = tempfile::tempdir().unwrap();
        let mut bucket = serde_json::json!({
            "window": "weekly",
            "left": left,
        });
        if let Some(reset) = resets {
            bucket["resets"] = serde_json::json!(reset);
        }
        let doc = serde_json::json!({
            "at": at,
            "groups": [{"name": AGY_GEMINI, "buckets": [bucket]}]
        });
        std::fs::write(keep.path().join("agy-usage.json"), doc.to_string()).unwrap();
        keep
    }

    fn keep_with_reading(at: f64, left: f64, resets: f64) -> tempfile::TempDir {
        keep_with_optional_reset(at, left, Some(resets))
    }

    fn test_config(gates_toml: &str, lane_provider: &str, lane_gates: &[&str]) -> Config {
        let gates_list = lane_gates
            .iter()
            .map(|g| format!("\"{g}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let raw = format!(
            r#"schema = 1
[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 1
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = false
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 4
{gates_toml}
[lanes.test]
provider = "{lane_provider}"
binary = "/usr/bin/true"
gates = [{gates_list}]
kit = "test"
max_live = 1
"#
        );
        toml::from_str(&raw).unwrap()
    }

    fn cmd_reading(name: &str, blocked: bool, message: &str) -> gates::Reading {
        gates::Reading {
            name: name.into(),
            at: "2026-12-06 10:00:00 PST".into(),
            message: message.into(),
            blocked,
            observed: None,
        }
    }

    #[test]
    fn budget2_a_two_hour_old_reading_in_the_same_window_is_a_stale_baseline() {
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);
        let (sample, stale) =
            baseline_reading(keep.path(), AGY_GEMINI, DEFAULT_MAX_AGE_SECS, NOW, true).unwrap();
        assert!(stale);
        assert_eq!(sample.at, NOW - 7200.);
        assert_eq!(sample.left, 60.);
    }

    #[test]
    fn budget2_a_reading_from_the_previous_window_gives_no_baseline() {
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW - 60.);
        let err =
            baseline_reading(keep.path(), AGY_GEMINI, DEFAULT_MAX_AGE_SECS, NOW, true).unwrap_err();
        assert!(
            err.to_string() == format!("budget baseline unavailable for {AGY_GEMINI}"),
            "quota gate result"
        );
    }

    #[test]
    fn budget2_a_fresh_reading_is_used_as_is() {
        let keep = keep_with_reading(NOW - 600., 0.6, NOW + 86_400.);
        let (sample, stale) =
            baseline_reading(keep.path(), AGY_GEMINI, DEFAULT_MAX_AGE_SECS, NOW, false).unwrap();
        assert!(!stale);
        assert_eq!(sample.at, NOW - 600.);
    }

    #[test]
    fn budget2_no_reading_gives_no_baseline() {
        let keep = tempfile::tempdir().unwrap();
        let err =
            baseline_reading(keep.path(), AGY_GEMINI, DEFAULT_MAX_AGE_SECS, NOW, true).unwrap_err();
        assert!(
            err.to_string() == format!("budget baseline unavailable for {AGY_GEMINI}"),
            "quota gate result"
        );
    }

    #[test]
    fn budget3_old_reading_without_reset_gives_no_baseline() {
        let old_keep = keep_with_optional_reset(NOW - 7200., 0.6, None);
        let err = baseline_reading(old_keep.path(), AGY_GEMINI, DEFAULT_MAX_AGE_SECS, NOW, true)
            .unwrap_err();
        assert!(
            err.to_string() == format!("budget baseline unavailable for {AGY_GEMINI}"),
            "quota gate result"
        );

        let fresh_keep = keep_with_optional_reset(NOW - 600., 0.6, None);
        let (sample, stale) = baseline_reading(
            fresh_keep.path(),
            AGY_GEMINI,
            DEFAULT_MAX_AGE_SECS,
            NOW,
            false,
        )
        .unwrap();
        assert!(!stale);
        assert_eq!(sample.resets, None);
        assert_eq!(sample.at, NOW - 600.);
    }

    #[test]
    fn budget3_old_reading_with_future_reset_and_passing_command_gate_takes_stale_baseline() {
        let config = test_config(
            r#"[gates.codex-quota]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Gemini Models""#,
            "agy",
            &["codex-quota"],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);
        let before = vec![cmd_reading("codex-quota", false, "40% used")];
        assert!(command_gate_passed(&config, lane, AGY_GEMINI, &before));

        let (sample, stale) =
            baseline_reading(keep.path(), AGY_GEMINI, DEFAULT_MAX_AGE_SECS, NOW, true).unwrap();
        assert!(stale);
        assert_eq!(sample.at, NOW - 7200.);
        assert_eq!(sample.left, 60.);

        let mut budget = Budget::new(10.);
        budget
            .prepare_at(
                keep.path(),
                &config,
                lane,
                (Provider::Agy, "gemini-4-neon-high"),
                &before,
                NOW,
            )
            .unwrap();
        let baseline = budget.baseline.unwrap();
        assert_eq!(baseline.before.at, NOW - 7200.);
        assert_eq!(baseline.before.left, 60.);
    }

    #[test]
    fn budget3_old_reading_with_unknown_command_gate_is_refused() {
        let config = test_config(
            r#"[gates.codex-quota]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Gemini Models""#,
            "agy",
            &["codex-quota"],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);
        let before = vec![cmd_reading("codex-quota", false, "gate unknown")];

        let mut budget = Budget::new(10.);
        let err = budget
            .prepare_at(
                keep.path(),
                &config,
                lane,
                (Provider::Agy, "gemini-4-neon-high"),
                &before,
                NOW,
            )
            .unwrap_err();
        assert!(err.to_string() == format!(
                "budget baseline unavailable for {AGY_GEMINI}: the newest reading is 120 min old and no usage gate confirmed the meter"
            ), "quota gate result");
    }

    #[test]
    fn budget3_old_reading_with_no_command_gate_on_lane_is_refused() {
        let config = test_config(
            r#"[gates.lead-quota]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Gemini Models""#,
            "agy",
            &[],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);

        for before in [
            Vec::new(),
            vec![cmd_reading("lead-quota", false, "40% used")],
        ] {
            let mut budget = Budget::new(10.);
            let err = budget
                .prepare_at(
                    keep.path(),
                    &config,
                    lane,
                    (Provider::Agy, "gemini-4-neon-high"),
                    &before,
                    NOW,
                )
                .unwrap_err();
            assert!(err.to_string() == format!(
                    "budget baseline unavailable for {AGY_GEMINI}: the newest reading is 120 min old and no usage gate confirmed the meter"
                ), "quota gate result");
        }
    }

    #[test]
    fn budget3_fresh_reading_with_unknown_command_gate_prepares_as_in_10_1_4() {
        let config = test_config(
            r#"[gates.codex-quota]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Gemini Models""#,
            "agy",
            &["codex-quota"],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 600., 0.6, NOW + 86_400.);
        let before = vec![cmd_reading("codex-quota", false, "gate unknown")];

        let mut budget = Budget::new(10.);
        budget
            .prepare_at(
                keep.path(),
                &config,
                lane,
                (Provider::Agy, "gemini-4-neon-high"),
                &before,
                NOW,
            )
            .unwrap();
        let baseline = budget.baseline.unwrap();
        assert_eq!(baseline.before.at, NOW - 600.);
        assert_eq!(baseline.before.left, 60.);
    }

    #[test]
    fn budget3_codex_rollout_fixture_through_budget_prepare() {
        static CODEX_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        struct CodexHomeGuard(Option<std::ffi::OsString>);
        impl Drop for CodexHomeGuard {
            fn drop(&mut self) {
                match self.0.take() {
                    Some(prev) => std::env::set_var("CODEX_HOME", prev),
                    None => std::env::remove_var("CODEX_HOME"),
                }
            }
        }

        let _lock = CODEX_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _guard = CodexHomeGuard(std::env::var_os("CODEX_HOME"));

        let codex_home = tempfile::tempdir().unwrap();
        let sessions = codex_home.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let rollout = sessions.join("rollout-budget.jsonl");
        std::env::set_var("CODEX_HOME", codex_home.path());

        let now = store::now_secs();
        let at = now - 7200.;
        let reset = now + 86_400.;
        let write_rollout = |resets_at: Option<f64>| {
            let mut secondary = serde_json::json!({
                "window_minutes": 10080,
                "used_percent": 40.0,
            });
            if let Some(r) = resets_at {
                secondary["resets_at"] = serde_json::json!(r);
            }
            let event = serde_json::json!({
                "type": "event_msg",
                "timestamp": at,
                "payload": {
                    "type": "token_count",
                    "rate_limits": {
                        "limit_id": "codex",
                        "secondary": secondary,
                    }
                }
            });
            std::fs::write(&rollout, format!("{event}\n")).unwrap();
        };
        write_rollout(Some(reset));

        let config = test_config(
            r#"[gates.codex-quota]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Codex""#,
            "codex",
            &["codex-quota"],
        );
        let lane = &config.lanes["test"];
        let keep = tempfile::tempdir().unwrap();

        let mut ok_budget = Budget::new(10.);
        ok_budget
            .prepare(
                keep.path(),
                &config,
                lane,
                Provider::Codex,
                "gpt-5.4",
                &[cmd_reading("codex-quota", false, "40% used")],
            )
            .unwrap();
        let baseline = ok_budget.baseline.unwrap();
        assert_eq!(baseline.group, "Codex");
        assert!((baseline.before.left - 60.).abs() < 1e-6);
        assert!((baseline.before.at - at).abs() < 1e-6);
        assert!(baseline
            .before
            .resets
            .is_some_and(|got| (got - reset).abs() < 1e-6));

        let mut unknown_budget = Budget::new(10.);
        let err = unknown_budget
            .prepare(
                keep.path(),
                &config,
                lane,
                Provider::Codex,
                "gpt-5.4",
                &[cmd_reading("codex-quota", false, "gate unknown")],
            )
            .unwrap_err();
        assert!(err.to_string() == "budget baseline unavailable for Codex: the newest reading is 120 min old and no usage gate confirmed the meter", "quota gate result");

        write_rollout(None);
        let mut missing_reset_budget = Budget::new(10.);
        let err = missing_reset_budget
            .prepare(
                keep.path(),
                &config,
                lane,
                Provider::Codex,
                "gpt-5.4",
                &[cmd_reading("codex-quota", false, "40% used")],
            )
            .unwrap_err();
        assert!(
            err.to_string() == "budget baseline unavailable for Codex",
            "quota gate result"
        );
    }

    #[test]
    fn budget4_passing_non_usage_command_gate_with_no_usage_gate_is_refused() {
        let config = test_config(
            r#"[gates.disk-check]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]"#,
            "agy",
            &["disk-check"],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);
        let before = vec![cmd_reading("disk-check", false, "40 GB free")];

        let mut budget = Budget::new(10.);
        let err = budget
            .prepare_at(
                keep.path(),
                &config,
                lane,
                (Provider::Agy, "gemini-4-neon-high"),
                &before,
                NOW,
            )
            .unwrap_err();
        assert!(err.to_string() == format!(
                "budget baseline unavailable for {AGY_GEMINI}: the newest reading is 120 min old and no usage gate confirmed the meter"
            ), "quota gate result");
    }

    #[test]
    fn budget4_after_only_usage_gate_with_other_passing_before_command_gate_is_refused() {
        let config = test_config(
            r#"[gates.usage-gate]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["after"]
group = "Gemini Models"
[gates.disk-check]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]"#,
            "agy",
            &["usage-gate", "disk-check"],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);
        let before = vec![cmd_reading("disk-check", false, "40 GB free")];

        let mut budget = Budget::new(10.);
        let err = budget
            .prepare_at(
                keep.path(),
                &config,
                lane,
                (Provider::Agy, "gemini-4-neon-high"),
                &before,
                NOW,
            )
            .unwrap_err();
        assert!(err.to_string() == format!(
                "budget baseline unavailable for {AGY_GEMINI}: the newest reading is 120 min old and no usage gate confirmed the meter"
            ), "quota gate result");
    }

    #[test]
    fn budget4_command_gate_group_config_validation() {
        let keep = tempfile::tempdir().unwrap();
        let repo = tempfile::tempdir().unwrap();
        let write_bridge = |group_line: &str| {
            let body = format!(
                r#"schema = 1
lanes = {{}}
[defaults]
timezone = "Etc/UTC"
watch_poll_secs = 30
[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 3
[gates.codex-quota]
kind = "command"
argv = ["/usr/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
{group_line}
"#
            );
            std::fs::write(keep.path().join("bridge.toml"), body).unwrap();
        };

        for expected in METER_GROUPS {
            write_bridge(&format!("group = \"{expected}\""));
            let resolved = super::super::config::load(keep.path(), repo.path()).unwrap();
            match &resolved.config.gates["codex-quota"] {
                Gate::Command { group, .. } => {
                    assert!(group.as_deref() == Some(expected), "quota gate result")
                }
                _ => panic!("expected a command gate"),
            }
        }

        write_bridge("");
        let resolved = super::super::config::load(keep.path(), repo.path()).unwrap();
        match &resolved.config.gates["codex-quota"] {
            Gate::Command { group, .. } => assert!(group.is_none(), "quota gate result"),
            _ => panic!("expected a command gate"),
        }

        for bad in ["bogus", "codex"] {
            write_bridge(&format!("group = \"{bad}\""));
            let err = super::super::config::load(keep.path(), repo.path())
                .err()
                .unwrap_or_else(|| panic!("expected invalid group {bad} to fail"))
                .to_string();
            assert!(
                err.contains("gates.codex-quota.group") && err.contains("expected one of"),
                "invalid group should identify the gate and allowed values"
            );
        }
    }

    #[test]
    fn budget4_two_usage_gates_for_group_one_passed_one_unknown_is_refused() {
        let config = test_config(
            r#"[gates.usage-a]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Gemini Models"
[gates.usage-b]
kind = "command"
argv = ["/bin/true"]
block_exit = 75
unknown_exit = 69
on_unknown = "warn"
when = ["before"]
group = "Gemini Models""#,
            "agy",
            &["usage-a", "usage-b"],
        );
        let lane = &config.lanes["test"];
        let keep = keep_with_reading(NOW - 7200., 0.6, NOW + 86_400.);

        for before in [
            vec![
                cmd_reading("usage-a", false, "40% used"),
                cmd_reading("usage-b", false, "gate unknown"),
            ],
            vec![
                cmd_reading("usage-a", false, "gate unknown"),
                cmd_reading("usage-b", false, "40% used"),
            ],
        ] {
            let mut budget = Budget::new(10.);
            let err = budget
                .prepare_at(
                    keep.path(),
                    &config,
                    lane,
                    (Provider::Agy, "gemini-4-neon-high"),
                    &before,
                    NOW,
                )
                .unwrap_err();
            assert!(err.to_string() == format!(
                    "budget baseline unavailable for {AGY_GEMINI}: the newest reading is 120 min old and no usage gate confirmed the meter"
                ), "quota gate result");
        }
    }
}
