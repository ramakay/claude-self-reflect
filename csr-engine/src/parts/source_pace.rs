//! Pace reparsing large, actively growing sources in the background builder.
//! The existing meta table carries the last read across child processes.
use super::store::PartStore;
use anyhow::Result;
use chrono::{DateTime, Utc};
use std::{
    collections::HashMap,
    path::Path,
    time::{Instant, SystemTime},
};

const UNIT: u64 = 32 * 1024 * 1024;
const TIMES: &str = "large_source_reads";
pub(super) const PENDING: &str = "large_sources_pending";

pub(super) struct Reads {
    times: HashMap<String, i64>,
    now: DateTime<Utc>,
    began: Instant,
    enabled: bool,
    pending: usize,
    dirty: bool,
}

impl Reads {
    pub(super) fn new(store: &PartStore, now: DateTime<Utc>, enabled: bool) -> Result<Self> {
        let times = store
            .meta(TIMES)?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Ok(Self {
            times,
            now,
            began: Instant::now(),
            enabled,
            pending: 0,
            dirty: false,
        })
    }

    fn at(&self) -> DateTime<Utc> {
        self.now + chrono::Duration::from_std(self.began.elapsed()).unwrap_or_default()
    }

    pub(super) fn wait(&mut self, store: &PartStore, path: &Path, known: bool) -> Result<bool> {
        if !self.enabled || !known {
            return Ok(false);
        }
        let Some(last) = self.times.get(&*path.to_string_lossy()) else {
            return Ok(false);
        };
        let Ok(meta) = path.metadata() else {
            return Ok(false);
        };
        let Ok(changed) = meta.modified() else {
            return Ok(false);
        };
        let at = self.at();
        let now: SystemTime = at.into();
        if meta.len() <= UNIT
            || now
                .duration_since(changed)
                .is_ok_and(|age| age.as_secs() >= 120)
        {
            return Ok(false);
        }
        let delay = meta.len().div_ceil(UNIT).min(15) as i64 * 60;
        let elapsed = at.timestamp() - last;
        if !(0..delay).contains(&elapsed) {
            return Ok(false);
        }
        self.pending += 1;
        if self.pending == 1 && store.pending_sources()? == 0 {
            store.set_meta(PENDING, "1")?;
        }
        Ok(true)
    }

    pub(super) fn read(&mut self, path: &Path) {
        if path.metadata().is_ok_and(|m| m.len() > UNIT) {
            let at = self.at().timestamp();
            self.times.insert(path.to_string_lossy().into_owned(), at);
            self.dirty = true;
        }
    }

    pub(super) fn done(&self, store: &PartStore, successful: bool) -> Result<()> {
        if self.dirty {
            store.set_meta(TIMES, &serde_json::to_string(&self.times)?)?;
        }
        if (successful || self.pending > 0) && store.pending_sources()? != self.pending {
            store.set_meta(PENDING, &self.pending.to_string())?;
        }
        Ok(())
    }
}
