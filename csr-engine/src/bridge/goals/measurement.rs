use super::{
    derive::charter::{RETRIEVAL_CHECK, SIZE_CHECK},
    receipt::Status,
    store::Goal,
};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

#[cfg(test)]
#[path = "measurement_tests.rs"]
mod tests;

pub(crate) const BANK: &str = "6a428fd07171f67d96b50e970d893ede85493f2191ba91ef4bfd36b54dce4e4e";
pub(crate) const BASELINE: &str = "69fa69163447998bbb75b96f8c616f10df6832d6";
pub(crate) const PRODUCER: &str = "Studio w1_dev_replay";
pub(crate) const MARKER: &str = "CSR_W1_AGGREGATE ";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replay {
    pub bank: String,
    pub baseline_tip: String,
    pub default_config: String,
    pub opt_in_config: String,
    pub metric: String,
    pub total: u32,
    pub baseline: u32,
    pub default: u32,
    pub gemma256: u32,
    pub gemma768: u32,
}

impl Replay {
    pub(crate) fn historical(&self) -> bool {
        self.default_config == "minilm-384"
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let config_matches = if self.historical() {
            self.opt_in_config == "gemma-q8-256/768"
        } else {
            self.default_config == "gemma-q8-768"
                && self.opt_in_config == "gemma-q8-256"
                && self.default == self.gemma768
        };
        ensure!(
            self.bank == BANK
                && self.baseline_tip == BASELINE
                && self.total == 50
                && config_matches
                && self.metric == "paraphrase recall at 5"
                && [self.baseline, self.default, self.gemma256, self.gemma768]
                    .into_iter()
                    .all(|v| v <= self.total),
            "incomplete or inapplicable dev replay"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub producer: String,
    pub run_id: String,
    pub completed: String,
    pub tip: String,
    pub artifact_sha256: String,
    pub bytes: u64,
    pub source: String,
    pub replay: Replay,
}

impl Observation {
    pub(crate) fn validate(&self) -> Result<()> {
        let hex = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
        ensure!(
            self.producer == PRODUCER
                && uuid::Uuid::parse_str(&self.run_id).is_ok()
                && self
                    .completed
                    .rsplit_once(' ')
                    .is_some_and(|(date, zone)| matches!(zone, "PST" | "PDT")
                        && chrono::NaiveDateTime::parse_from_str(date, "%Y-%m-%d %H:%M:%S")
                            .is_ok())
                && hex(&self.tip, 40)
                && hex(&self.artifact_sha256, 64)
                && self.bytes > 0
                && self.source == format!("bridge.db/goal_receipts/{}", self.run_id),
            "incomplete verifier receipt"
        );
        self.replay.validate()
    }

    fn agrees(&self, other: &Self, criterion: &str) -> bool {
        if criterion == SIZE_CHECK {
            self.bytes == other.bytes
        } else {
            self.replay == other.replay
        }
    }

    pub fn status_for(&self, criterion: &str) -> Status {
        let met = match criterion {
            SIZE_CHECK => self.bytes < 150_000_000,
            RETRIEVAL_CHECK => self.replay.default > self.replay.baseline,
            _ => return Status::Unknown,
        };
        if met {
            Status::Met
        } else {
            Status::NotMet
        }
    }
}

pub(crate) fn evaluate(c: &Connection, goal: &mut Goal, tip: Option<&str>) -> Result<()> {
    if !matches!(goal.criterion.as_str(), RETRIEVAL_CHECK | SIZE_CHECK) {
        return Ok(());
    }
    let error: Option<String> = c
        .query_row(
            "SELECT reason FROM goal_replay_errors WHERE goal_id=? AND check_rev=? AND tip=?",
            params![goal.id, goal.check_rev, tip],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(reason) = error {
        goal.reason = format!("No replay for this build: {reason}");
        return Ok(());
    }
    let mut stmt = c.prepare(
        "SELECT observation,tip,run_id FROM goal_receipts WHERE goal_id=? AND check_rev=?
        ORDER BY (tip=?3) DESC,rowid DESC",
    )?;
    let rows = stmt.query_map(params![goal.id, goal.check_rev, tip], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut historical = None;
    for row in rows {
        let (data, row_tip, run_id) = row?;
        if (goal.observation.is_some() || historical.is_some()) && Some(row_tip.as_str()) != tip {
            break;
        }
        let parsed = serde_json::from_str::<Observation>(&data)
            .ok()
            .filter(|o| o.tip == row_tip && o.run_id == run_id && o.validate().is_ok());
        let Some(receipt) = parsed else {
            goal.status = Status::Unknown;
            goal.observation = None;
            goal.reason = "Invalid verifier receipt".into();
            return Ok(());
        };
        if Some(receipt.tip.as_str()) != tip {
            if goal.observation.is_none() {
                goal.observation = Some(receipt);
                goal.reason = "No matching run for this build".into();
            }
            break;
        }
        if receipt.replay.historical() {
            historical.get_or_insert(receipt);
            continue;
        }
        if let Some(previous) = &goal.observation {
            if !receipt.agrees(previous, &goal.criterion) {
                goal.status = Status::Unknown;
                goal.observation = None;
                goal.reason = "Conflicting verifier receipts".into();
                return Ok(());
            }
        } else {
            goal.status = receipt.status_for(&goal.criterion);
            goal.reason.clear();
            goal.observation = Some(receipt);
        }
    }
    if goal.observation.is_none() {
        if let Some(receipt) = historical {
            goal.status = Status::Unknown;
            goal.reason = "No replay for the Gemma 768 default".into();
            goal.observation = Some(receipt);
        }
    }
    Ok(())
}
