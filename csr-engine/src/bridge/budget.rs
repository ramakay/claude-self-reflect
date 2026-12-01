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
    ) -> Result<()> {
        let now = store::now_secs();
        if let Some(baseline) = &mut self.baseline {
            if let Some(sample) = read(keep, &baseline.group, baseline.max_age_secs, now) {
                baseline.observe(sample);
            }
            anyhow::ensure!(baseline.carried + baseline.high_water - self.points <= 1e-9,
                "run budget already exceeded. The meter is account-wide, so other sessions also move it");
            return Ok(());
        }
        let group = match provider {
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
        let before = read(keep, group, max_age_secs, now)
            .with_context(|| format!("budget baseline unavailable for {group}"))?;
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
}
