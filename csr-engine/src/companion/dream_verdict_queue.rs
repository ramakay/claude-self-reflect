//! The queue between the Stop hook and the dreamer, for agents' verdicts on sent dreams.
//!
//! The Stop hook never calls a model: when the turn's reply answers a dream the dreamer sent, it
//! appends one [`Job`] row to `<keep>/dream-verdict-queue.jsonl`. The dreamer's look loop claims
//! up to [`PER_TICK`] jobs a tick, asks the reader (`dream_verdict::prompt_for`), and records the
//! verdict (`dream_verdict::record`). One lock file keeps the hook's append and the dreamer's
//! claim from losing each other's rows. A job older than [`MAX_AGE_SECS`], or tried
//! [`MAX_TRIES`] times, is dropped. `CSR_NO_DREAM_VERDICT=1` switches the whole thing off.

use super::{
    app::dreamer::text::Logged,
    dream_verdict::{is_verdict_answer, VerdictBy},
    private,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, path::Path};

pub const QUEUE_FILE: &str = "dream-verdict-queue.jsonl";
pub const LOCK_FILE: &str = "dream-verdict-queue.lock";
/// Jobs one dreamer tick takes.
pub const PER_TICK: usize = 3;
/// A job older than this is dropped.
pub const MAX_AGE_SECS: f64 = 7. * 86_400.;
/// A job the reader could not turn into a verdict this many times is dropped.
pub const MAX_TRIES: u32 = 3;
/// The queue never holds more; the oldest go first.
pub const MAX_QUEUE: usize = 200;
/// The longest reply a job keeps, in characters (the verdict quotes this very text).
pub const MAX_REPLY_CHARS: usize = 6000;
/// Meta counter: Stop-hook queueing that failed and was swallowed.
pub const ERROR_COUNTER: &str = "dream_verdict_queue_errors";

/// `CSR_NO_DREAM_VERDICT=1`: no job is queued and none is judged.
pub fn disabled() -> bool {
    std::env::var("CSR_NO_DREAM_VERDICT").is_ok_and(|value| {
        let value = value.trim();
        value == "1" || value.eq_ignore_ascii_case("true")
    })
}

/// One reply waiting to be judged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub dream_id: String,
    /// `claude`, `codex` or `agy` (`VerdictBy`).
    pub by: String,
    pub reply: String,
    pub repo: Option<String>,
    /// Seconds.
    pub at: f64,
    #[serde(default)]
    pub tries: u32,
}

impl Job {
    pub fn by(&self) -> Option<VerdictBy> {
        VerdictBy::parse(&self.by)
    }
}

/// `reply` cut to [`MAX_REPLY_CHARS`] characters.
pub fn cap_reply(reply: &str) -> String {
    reply.chars().take(MAX_REPLY_CHARS).collect()
}

fn locked<T>(keep: &Path, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let lock = private::open_private(&keep.join(LOCK_FILE), true, keep)?;
    lock.lock_exclusive()?;
    let done = work();
    let _ = FileExt::unlock(&lock);
    done
}

fn read_jobs(keep: &Path) -> Vec<Job> {
    let text = std::fs::read_to_string(keep.join(QUEUE_FILE)).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str::<Job>(line).ok())
        .collect()
}

fn write_jobs(keep: &Path, jobs: &[Job]) -> io::Result<()> {
    let path = keep.join(QUEUE_FILE);
    if jobs.is_empty() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let mut text = String::new();
    for job in jobs {
        text.push_str(&serde_json::to_string(job).map_err(io::Error::other)?);
        text.push('\n');
    }
    private::write_atomic(&path, &text, keep)
}

fn prune(jobs: &mut Vec<Job>, now: f64) {
    jobs.retain(|job| now - job.at <= MAX_AGE_SECS && job.tries < MAX_TRIES);
    let extra = jobs.len().saturating_sub(MAX_QUEUE);
    jobs.drain(..extra);
}

/// Whether the queue holds anything to read (no lock, no file made).
pub fn exists(keep: &Path) -> bool {
    keep.join(QUEUE_FILE).is_file()
}

/// Append `job` unless the queue already holds one for the same dream. True when it was added.
pub fn enqueue(keep: &Path, job: &Job, now: f64) -> io::Result<bool> {
    locked(keep, || {
        let mut jobs = read_jobs(keep);
        prune(&mut jobs, now);
        if jobs.iter().any(|held| held.dream_id == job.dream_id) {
            return Ok(false);
        }
        jobs.push(job.clone());
        prune(&mut jobs, now);
        write_jobs(keep, &jobs)?;
        Ok(true)
    })
}

/// Take up to `cap` of the oldest jobs out of the queue. A job not put back with [`requeue`] is
/// done with: a crash between claim and verdict loses it, and never judges it twice.
pub fn claim(keep: &Path, now: f64, cap: usize) -> io::Result<Vec<Job>> {
    if !exists(keep) {
        return Ok(Vec::new());
    }
    locked(keep, || {
        let mut jobs = read_jobs(keep);
        prune(&mut jobs, now);
        let rest = jobs.split_off(cap.min(jobs.len()));
        write_jobs(keep, &rest)?;
        Ok(jobs)
    })
}

/// Put a claimed job back for a later tick, counting the try when `tried`.
pub fn requeue(keep: &Path, mut job: Job, tried: bool, now: f64) -> io::Result<()> {
    if tried {
        job.tries += 1;
    }
    enqueue(keep, &job, now).map(|_| ())
}

/// A dream as the dream log holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct DreamRow {
    pub id: String,
    pub line: String,
    /// Seconds, as the log keeps them.
    pub at: f64,
    pub repo: Option<String>,
}

impl Logged for DreamRow {
    fn line(&self) -> &str {
        &self.line
    }
    fn at(&self) -> f64 {
        self.at
    }
}

/// The dreams in the dream log's text, whether logged alone (`kind: dream`) or in a batch.
pub fn read_dreams(log: &str) -> Vec<DreamRow> {
    let mut rows = Vec::new();
    let mut take = |record: &Value, outer: &Value| {
        let (Some(id), Some(line)) = (
            record["id"].as_str().filter(|id| !id.is_empty()),
            record["line"].as_str().filter(|line| !line.is_empty()),
        ) else {
            return;
        };
        let pick = |key: &str| {
            if record[key].is_null() {
                &outer[key]
            } else {
                &record[key]
            }
        };
        rows.push(DreamRow {
            id: id.to_string(),
            line: line.to_string(),
            at: pick("at").as_f64().unwrap_or(0.),
            repo: pick("repo")
                .as_str()
                .filter(|repo| !repo.is_empty())
                .map(str::to_string),
        });
    };
    for text in log.lines() {
        let Ok(record) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        match record["kind"].as_str() {
            Some("dream") => take(&record, &Value::Null),
            Some("batch") => {
                for item in record["dreams"].as_array().into_iter().flatten() {
                    take(item, &record);
                }
            }
            _ => {}
        }
    }
    rows
}

/// Whether the dream log already holds an agent's verdict on `id`.
pub fn has_verdict(log: &str, id: &str) -> bool {
    log.lines().any(|text| {
        serde_json::from_str::<Value>(text).is_ok_and(|record| {
            record["kind"] == "answer"
                && record["id"] == id
                && record["answer"].as_str().is_some_and(is_verdict_answer)
        })
    })
}
