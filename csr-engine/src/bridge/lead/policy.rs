//! S12: the owner's lead policy file, bridge-lead.toml (WP1). See DESIGN.md 9.4 and 16.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use super::Provider;

pub(crate) const FILE_NAME: &str = "bridge-lead.toml";

#[cfg(test)]
#[path = "policy_tests.rs"]
mod policy_tests;

#[allow(dead_code)]
pub(crate) fn path(keep: &Path) -> PathBuf {
    keep.join(FILE_NAME)
}

/// Reasoning/thinking effort level, ordered from lowest to highest.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Effort {
    Minimal,
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[allow(dead_code)]
impl Effort {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" => Some(Self::Xhigh),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
}

/// One entry in the 5-rung model capability ladder (`[ladder]` rules in bridge-lead.toml).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LadderRule {
    pub family: String,
    pub rung: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_effort: Option<Effort>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<Effort>,
}

#[allow(dead_code)]
fn rule(
    family: &str,
    rung: u8,
    min_effort: Option<Effort>,
    max_effort: Option<Effort>,
) -> LadderRule {
    LadderRule {
        family: family.to_owned(),
        rung,
        min_effort,
        max_effort,
        default_effort: None,
    }
}

/// Model ladder policy (`[ladder]` in bridge-lead.toml). Rungs 1-3 are worker class; 4-5 lead.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct LadderPolicy {
    pub lead_min_rung: u8,
    pub default_effort: Effort,
    pub rules: Vec<LadderRule>,
}

impl Default for LadderPolicy {
    fn default() -> Self {
        Self {
            lead_min_rung: 4,
            default_effort: Effort::High,
            rules: vec![
                // Rung 5: lead class (top capability)
                rule("fable", 5, None, None),
                rule("astra", 5, Some(Effort::Xhigh), None),
                rule("orchestrator", 5, None, None),
                // Rung 4: lead class
                rule("opus", 4, Some(Effort::High), None),
                rule("astra", 4, Some(Effort::High), None),
                rule("neon", 4, Some(Effort::High), None),
                // Rung 3: worker class
                rule("sonnet", 3, Some(Effort::High), None),
                rule("sol", 3, Some(Effort::High), None),
                rule("hydrogen", 3, Some(Effort::High), None),
                // Rung 2: worker class
                rule("sonnet", 2, None, Some(Effort::Medium)),
                rule("sol", 2, None, Some(Effort::Medium)),
                rule("hydrogen", 2, None, Some(Effort::Medium)),
                rule("carbon", 2, None, None),
                rule("argon", 2, None, None),
                // Rung 1: worker class
                rule("haiku", 1, None, None),
                rule("luna", 1, None, None),
                rule("mini", 1, None, None),
                rule("flash", 1, None, None),
            ],
        }
    }
}

/// Seconds a headless lead keeps the lead after its last request (`[lease]` in bridge-lead.toml).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct LeasePolicy {
    pub claude_1h: u64,
    pub claude_5m: u64,
    pub codex: u64,
    pub agy: u64,
    pub default: u64,
}

#[allow(dead_code)]
impl LeasePolicy {
    pub(crate) const DEFAULT_CLAUDE_1H: u64 = 3_600;
    pub(crate) const DEFAULT_CLAUDE_5M: u64 = 300;
    pub(crate) const DEFAULT_CODEX: u64 = 900;
    pub(crate) const DEFAULT_AGY: u64 = 900;
    pub(crate) const DEFAULT_FALLBACK: u64 = 900;
}

impl Default for LeasePolicy {
    fn default() -> Self {
        Self {
            claude_1h: Self::DEFAULT_CLAUDE_1H,
            claude_5m: Self::DEFAULT_CLAUDE_5M,
            codex: Self::DEFAULT_CODEX,
            agy: Self::DEFAULT_AGY,
            default: Self::DEFAULT_FALLBACK,
        }
    }
}

/// How `election.prefer` influences candidate selection (`[election]` `prefer_mode`).
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PreferMode {
    #[default]
    Tiebreak,
    Order,
    Off,
}

/// Election score weights (`[election.weights]` in bridge-lead.toml), DESIGN.md 16.2.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Weights {
    pub quota: f64,
    pub capability: f64,
    pub cache: f64,
    pub holds: f64,
    pub owner_window: f64,
    pub context: f64,
    pub load: f64,
    pub incumbent: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            quota: 40.0,
            capability: 30.0,
            cache: 10.0,
            holds: 8.0,
            owner_window: 6.0,
            context: 4.0,
            load: 2.0,
            incumbent: 10.0,
        }
    }
}

/// Election policy parameters (`[election]` in bridge-lead.toml).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct ElectionPolicy {
    pub prefer: Vec<Provider>,
    pub prefer_mode: PreferMode,
    pub near_tie_points: f64,
    pub min_term_secs: u64,
    pub attended_secs: u64,
    /// `pickup_secs` and `challenge` are still parsed so an existing file loads. They move no
    /// seat: a live lead keeps it.
    pub pickup_secs: u64,
    pub challenge: bool,
    pub weights: Weights,
}

impl Default for ElectionPolicy {
    fn default() -> Self {
        Self {
            prefer: vec![Provider::Codex, Provider::Agy, Provider::Claude],
            prefer_mode: PreferMode::Tiebreak,
            near_tie_points: 3.0,
            min_term_secs: 900,
            attended_secs: 1_800,
            pickup_secs: 600,
            challenge: true,
            weights: Weights::default(),
        }
    }
}

/// Headless lead seat driver limits (`[seat]` in bridge-lead.toml).
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct SeatPolicy {
    pub settle_secs: u64,
    pub min_gap_secs: u64,
    pub max_wakes_per_hour: u32,
    pub loop_input_tokens: u64,
}

impl Default for SeatPolicy {
    fn default() -> Self {
        Self {
            settle_secs: 20,
            min_gap_secs: 60,
            max_wakes_per_hour: 20,
            loop_input_tokens: 600_000,
        }
    }
}

/// Effective lead policy loaded from `<keep>/bridge-lead.toml`, or compiled defaults when absent.
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Policy {
    pub ladder: LadderPolicy,
    pub lease: LeasePolicy,
    pub election: ElectionPolicy,
    pub seat: SeatPolicy,
}

#[allow(dead_code)]
impl Policy {
    pub(crate) fn load(keep: &Path) -> Result<Self> {
        let policy_path = path(keep);
        let input = match fs::read_to_string(&policy_path) {
            Ok(text) => text,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("read lead policy {}", policy_path.display()));
            }
        };
        Self::parse_str(&policy_path, &input)
    }

    pub(crate) fn parse_str(policy_path: &Path, input: &str) -> Result<Self> {
        let policy: Self = toml::from_str(input)
            .with_context(|| format!("parse lead policy {}", policy_path.display()))?;
        policy.validate(policy_path)?;
        Ok(policy)
    }

    fn validate(&self, policy_path: &Path) -> Result<()> {
        let display = policy_path.display();
        if !(1..=5).contains(&self.ladder.lead_min_rung) {
            bail!(
                "invalid lead policy {display}: ladder.lead_min_rung must be between 1 and 5, got {}",
                self.ladder.lead_min_rung
            );
        }
        for (idx, rule) in self.ladder.rules.iter().enumerate() {
            if rule.family.trim().is_empty() {
                bail!("invalid lead policy {display}: ladder.rules[{idx}].family cannot be empty");
            }
            if !(1..=5).contains(&rule.rung) {
                bail!(
                    "invalid lead policy {display}: ladder.rules[{idx}].rung must be between 1 and 5, got {}",
                    rule.rung
                );
            }
            if let (Some(min), Some(max)) = (rule.min_effort, rule.max_effort) {
                if min > max {
                    bail!(
                        "invalid lead policy {display}: ladder.rules[{idx}] min_effort ({}) exceeds max_effort ({})",
                        min.as_str(),
                        max.as_str()
                    );
                }
            }
        }
        let floats = [
            ("election.near_tie_points", self.election.near_tie_points),
            ("election.weights.quota", self.election.weights.quota),
            (
                "election.weights.capability",
                self.election.weights.capability,
            ),
            ("election.weights.cache", self.election.weights.cache),
            ("election.weights.holds", self.election.weights.holds),
            (
                "election.weights.owner_window",
                self.election.weights.owner_window,
            ),
            ("election.weights.context", self.election.weights.context),
            ("election.weights.load", self.election.weights.load),
            (
                "election.weights.incumbent",
                self.election.weights.incumbent,
            ),
        ];
        for (field, value) in floats {
            if !value.is_finite() || value < 0.0 {
                bail!(
                    "invalid lead policy {display}: {field} must be finite and non-negative, got {value}"
                );
            }
        }
        Ok(())
    }
}
