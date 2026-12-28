//! Agents' verdicts on sent dreams, the dreamer's half.
//!
//! The Stop hook queues a job when an agent's reply answers a dream the dreamer sent
//! (`hooks::stop_dream_verdict`). Each look the dreamer takes, once it holds the lease, drains up
//! to [`queue::PER_TICK`] jobs here, before the look itself: the reader is asked with
//! `dream_verdict::prompt_for`, the answer is parsed with `parse_verdict` (which keeps only a
//! verbatim quote) and `dream_verdict::record` writes the `<by>_<label>` row to the dream log and
//! any refuted premise to `refuted-premises.json`, so the same look's brief already carries it.
//!
//! The reader is the one the dreamer reads with: Neon's seat when it is selected (`Seat::ask`,
//! which touches no session's state), else a fork of the session (`model.fork`), charged to the
//! dreamer's pace like a look's. A dream that already has a verdict is never judged again.
//! `CSR_NO_DREAM_VERDICT=1` stops it. A reader that is busy or denied leaves the job for the next
//! tick; one that fails or answers badly counts a try, and the third drops the job.

use super::{look::Tenure, out};
use crate::companion::{
    app::pace::{can_afford, change_pace, pace_of, tokens_of, PaceRow},
    dream_verdict,
    dream_verdict_queue::{self as queue, Job},
    neon::routing::{self, Remote},
    relay::dispatch::Ctx,
};
use serde_json::{json, Value};

/// What came of one job.
enum Outcome {
    /// Judged, or not to be judged: gone from the queue.
    Done,
    /// The reader failed or answered badly: back with one more try counted.
    Retry,
    /// The reader could not be used now: back, no try counted.
    Later,
}

/// Judge the queued replies, at most [`queue::PER_TICK`]. Never fails the look.
pub async fn drain(cx: &Ctx, tenure: &Tenure, last_step: f64) {
    let outside = out(cx);
    if outside.verdicts_off() {
        return;
    }
    let paths = outside.paths();
    if paths.home.as_os_str().is_empty() || !queue::exists(&paths.keep) {
        return;
    }
    let configured = outside.neon();
    let now = cx.clock.now() / 1000.;
    let host_ready = can_afford(&pace_of(cx), last_step);
    let plan = if configured.is_some() && outside.automatic_reader() {
        let (paths, cwd, sid) = (paths.clone(), cx.cwd.clone(), cx.sid.clone());
        let Ok(plan) = tokio::task::spawn_blocking(move || {
            routing::plan(paths, std::path::Path::new(&cwd), &sid, now, host_ready)
        })
        .await
        else {
            return;
        };
        if plan.lane.is_none() {
            return;
        }
        Some(plan)
    } else {
        None
    };
    let remote = plan.as_ref().and_then(|p| p.remote.as_ref());
    let seat = if plan.is_some() {
        remote.map(|r| &r.seat)
    } else {
        configured.as_ref()
    };
    if seat.is_none() && !can_afford(&pace_of(cx), last_step) {
        return;
    }
    let Ok(jobs) = queue::claim(&paths.keep, now, queue::PER_TICK) else {
        return;
    };
    // Once the reader cannot be used, or the lease is lost, the rest wait for the next look.
    let mut waiting = false;
    for job in jobs {
        let outcome = if waiting
            || !tenure.owns().await
            || seat.is_none()
                && plan
                    .as_ref()
                    .is_some_and(|p| !p.can_fork_host(cx.clock.now() / 1000.))
        {
            Outcome::Later
        } else {
            judge(cx, &paths, seat, remote, &job).await
        };
        let tried = match outcome {
            Outcome::Done => continue,
            Outcome::Retry => true,
            Outcome::Later => {
                waiting = true;
                false
            }
        };
        let _ = queue::requeue(&paths.keep, job, tried, now);
    }
}

async fn judge(
    cx: &Ctx,
    paths: &crate::companion::paths::Paths,
    seat: Option<&crate::companion::neon::Seat>,
    remote: Option<&Remote>,
    job: &Job,
) -> Outcome {
    let log = std::fs::read_to_string(paths.keep.join("dreams.jsonl")).unwrap_or_default();
    if queue::has_verdict(&log, &job.dream_id) {
        return Outcome::Done;
    }
    let dreams = queue::read_dreams(&log);
    let (Some(dream), Some(by)) = (dreams.iter().find(|d| d.id == job.dream_id), job.by()) else {
        return Outcome::Done;
    };
    let prompt = dream_verdict::prompt_for(&dream.line, &job.reply);
    let answer: Result<Value, String> = match seat {
        Some(seat) => {
            let at = cx.clock.now() / 1000.;
            match remote {
                Some(remote) => {
                    seat.ask_for(&crate::companion::neon::clean(&prompt), at, Some(remote))
                        .await
                }
                None => seat.ask(&prompt, at).await,
            }
            .map_err(str::to_string)
        }
        None => cx
            .host
            .call("model.fork", vec![json!({ "prompt": prompt })])
            .await
            .map_err(|error| error.to_string()),
    };
    let reply = match answer {
        Ok(reply) => reply,
        Err(why) if why.starts_with("neon-denied:") || why.starts_with("reader-denied:") => {
            return Outcome::Later
        }
        Err(_) => return Outcome::Retry,
    };
    if seat.is_none() {
        let used = tokens_of(&reply["usage"]);
        if used > 0. {
            let _ = change_pace(
                cx,
                |current| PaceRow {
                    dreamer: current.dreamer + used,
                    ..current
                },
                None,
            )
            .await;
        }
    }
    let text = (reply["isAnswered"] == true).then(|| reply["text"].as_str().unwrap_or(""));
    let Some(verdict) = text.and_then(|text| dream_verdict::parse_verdict(text, &job.reply)) else {
        return Outcome::Retry;
    };
    let repo = job.repo.as_deref().or(dream.repo.as_deref());
    let at = cx.clock.now() / 1000.;
    match dream_verdict::record(paths, &job.dream_id, by, &verdict, &job.reply, repo, at) {
        Ok(_) => Outcome::Done,
        Err(_) => Outcome::Retry,
    }
}
