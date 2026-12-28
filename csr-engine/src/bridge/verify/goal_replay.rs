use super::{builder, gates, Config, Recipe};
use crate::bridge::{
    goals::{
        derive::charter::{selected_scope, RETRIEVAL_CHECK, SIZE_CHECK},
        measurement::{Observation, Replay, MARKER, PRODUCER},
    },
    scope,
    store::{default_path, BridgeStore},
};
use anyhow::{ensure, Context, Result};
#[cfg(test)]
#[path = "goal_replay_tests.rs"]
mod tests;
use rusqlite::{params, TransactionBehavior};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) struct Targets {
    db_path: PathBuf,
    room: String,
    goals: Vec<(i64, i64, String)>,
}

impl Targets {
    pub(super) fn selected(keep: &Path, work: &Path) -> Result<Option<Self>> {
        let path = default_path(keep);
        if !scope::is_enabled(keep) || !path.is_file() {
            return Ok(None);
        }
        let Some((room, _)) =
            scope::resolve_room_in(keep, work, Instant::now() + Duration::from_secs(2))
        else {
            return Ok(None);
        };
        let scope = selected_scope(keep, &room);
        if scope != "release-10.1.6" {
            return Ok(None);
        }
        let db = BridgeStore::open_read_only(&path)?;
        let goals = db
            .goals(&room, &scope, false)?
            .into_iter()
            .filter(|g| matches!(g.criterion.as_str(), RETRIEVAL_CHECK | SIZE_CHECK))
            .map(|g| (g.id, g.check_rev, g.criterion))
            .collect::<Vec<_>>();
        Ok((!goals.is_empty()).then_some(Self {
            db_path: path,
            room,
            goals,
        }))
    }

    /// Only the verifier invokes the ignored test in its own pinned checkout.
    pub(super) fn observe(
        &self,
        cx: &ContextOfRun<'_>,
        artifact: &builder::Report,
    ) -> Result<Observation> {
        let b = &cx.config.builders[&cx.recipe.from_builder];
        let path = gates::remote_path(&artifact.path);
        let script=format!("set -e\ntest \"$(git rev-parse HEAD)\" = {}\ngit diff --quiet HEAD\ncd csr-engine\ncargo test --release --locked --lib w1_dev_replay -- --ignored --nocapture\nshasum -a 256 {path}\nwc -c < {path}", gates::quote(&artifact.tip));
        let output = builder::slot(b, cx.host, cx.tree, &script, |s| {
            s.replace("{name}", cx.name)
                .replace("{tip12}", &artifact.tip[..12])
        })?
        .output()?;
        observation_from_output(&output, artifact, cx.run_id)
    }

    pub(super) fn record(
        &self,
        tip: &str,
        receipt: Option<&Observation>,
        error: Option<&str>,
    ) -> Result<()> {
        ensure!(
            receipt.is_some() != error.is_some(),
            "missing replay outcome"
        );
        if let Some(o) = receipt {
            o.validate()?;
            ensure!(o.tip == tip, "wrong replay commit");
        }
        let db = BridgeStore::open(&self.db_path)?;
        db.with_conn(|conn|{
            let tx=conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            for (id,rev,criterion) in &self.goals {
                if let Some(observation)=receipt {
                    tx.execute("INSERT INTO goal_receipts(goal_id,check_rev,tip,run_id,observation)
                  SELECT id,check_rev,?1,?2,?3 FROM goals WHERE id=?4 AND room=?5 AND check_rev=?6 AND criterion=?7 AND feedback!='rejected'",
                  params![tip,observation.run_id,serde_json::to_string(observation)?,id,self.room,rev,criterion])?;
                    tx.execute("DELETE FROM goal_replay_errors WHERE goal_id=? AND check_rev=? AND tip=?",params![id,rev,tip])?;
                } else if let Some(reason)=error {
                    tx.execute("INSERT OR REPLACE INTO goal_replay_errors(goal_id,check_rev,tip,reason)
                        SELECT id,check_rev,?1,?2 FROM goals WHERE id=?3 AND room=?4 AND check_rev=?5 AND criterion=?6 AND feedback!='rejected'",
                        params![tip,reason,id,self.room,rev,criterion])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
    }
}

fn observation_from_output(
    output: &std::process::Output,
    artifact: &builder::Report,
    run_id: uuid::Uuid,
) -> Result<Observation> {
    let (replay, bytes) = read_aggregate(output, &artifact.sha)?;
    let observation = Observation {
        producer: PRODUCER.into(),
        run_id: run_id.to_string(),
        completed: gates::time("America/Los_Angeles")?,
        tip: artifact.tip.clone(),
        artifact_sha256: artifact.sha.clone(),
        source: format!("bridge.db/goal_receipts/{run_id}"),
        bytes,
        replay,
    };
    observation.validate()?;
    Ok(observation)
}

pub(super) fn read_aggregate(output: &std::process::Output, sha: &str) -> Result<(Replay, u64)> {
    let log = std::str::from_utf8(&output.stdout)?;
    ensure!(
        !log.lines().any(|l| l == "CSR_NO_DEV_BANK"),
        "dev bank not staged"
    );
    ensure!(
        output.status.success(),
        "Studio dev replay failed ({})",
        output.status
    );
    ensure!(
        log.lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;")),
        "incomplete dev suite"
    );
    let mut aggregates = log.lines().filter_map(|l| l.strip_prefix(MARKER));
    let replay: Replay = serde_json::from_str(aggregates.next().context("missing dev aggregate")?)?;
    ensure!(aggregates.next().is_none(), "ambiguous dev aggregate");
    let mut end = log.lines().rev();
    let bytes = end
        .next()
        .context("missing artifact size")?
        .trim()
        .parse()?;
    ensure!(
        end.next().and_then(|s| s.split_whitespace().next()) == Some(sha),
        "artifact changed after qualification"
    );
    Ok((replay, bytes))
}

pub(super) struct ContextOfRun<'a> {
    pub config: &'a Config,
    pub recipe: &'a Recipe,
    pub tree: &'a str,
    pub host: &'a str,
    pub name: &'a str,
    pub run_id: uuid::Uuid,
}
