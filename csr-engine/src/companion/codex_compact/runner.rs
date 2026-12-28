//! One turn end of a Codex thread: plan an offer, or check and compact once on a person's press.
//! The Stop hook starts an Ask run; Auto uses the native setting. A lock the
//! kernel frees keeps it to one a thread, however the last one ended.

use super::{
    note, plan,
    rollout::{self, Facts},
    server::{Look, Sent, Server, Status},
    Files,
};
use crate::companion::{
    app::{
        compactor::rules::{act_why, num, Act, Setting, COUNTDOWN_MS},
        state::k,
    },
    paths, string,
};
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub struct Timing {
    /// Between two looks at the server while counting down.
    pub tick: Duration,
    /// Between two looks at the Companion's buttons.
    pub poll: Duration,
    /// Between the two idle checks.
    pub gap: Duration,
    pub countdown: Duration,
    /// How long the turn that just ended may take to settle.
    pub settle: Duration,
    /// How long a compaction may take.
    pub finish: Duration,
    /// An idle thread with no compaction after this long did not compact.
    pub absent: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(1),
            poll: Duration::from_millis(200),
            gap: Duration::from_millis(150),
            countdown: Duration::from_millis(COUNTDOWN_MS as u64),
            settle: Duration::from_secs(30),
            finish: Duration::from_secs(240),
            absent: Duration::from_secs(8),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Stop,
    Press,
}

pub type Open<'a> = &'a mut dyn FnMut(&Path) -> Result<Box<dyn Server>>;

/// Why a thread is not compacted now; none when it can be.
fn held(look: &Look, turn: Option<&str>) -> Option<&'static str> {
    match look.status {
        Status::Away => return Some("Codex closed the session"),
        Status::Asking => return Some("Codex waits for your answer"),
        Status::Working => return Some("a turn started"),
        Status::Idle => (),
    }
    if look.turn.as_deref() != turn {
        Some("a turn started")
    } else if look.children > 0 {
        Some("an agent is running")
    } else if look.background > 0 {
        Some("a command is running in the background")
    } else if look.queued > 0 {
        Some("a message is in the queue")
    } else {
        None
    }
}

/// The thread's numbers, kept for the panels.
fn context(files: &Files, facts: &Facts, limit: Option<f64>) -> Result<()> {
    files.update(|s| {
        super::settle(s, facts);
        let stopped = string(&s["fault"]["turn"]).to_owned();
        let mut later = (facts.asked.iter())
            .skip_while(|(turn, _)| *turn != stopped)
            .skip(1);
        if later.any(|(_, said)| s["fault"]["message"] == note::excerpt(said).as_str()) {
            // Sent again: nothing is unanswered any more.
            s["fault"] = Value::Null;
        }
        s["codex_limit"] = json!({
            "value": limit.map(num),
            "source": if limit.is_some() { "config" } else { "unknown" },
        });
        s["context"] = json!({"used": facts.ctx.map(num), "window": facts.window.map(num),
            "at": facts.ctx_at});
        if let Some(window) = facts.window {
            let edges = plan::edges(window, limit);
            s["target"] = num(edges.low);
            s["force"] = num(edges.force);
            if facts.ctx.is_some_and(|ctx| ctx < edges.low) {
                // As in Claude: under the band a cancel is forgotten.
                s["cancelled_at"] = Value::Null;
            }
        }
    })
}

/// Update the context for native Auto without opening or asking an app-server.
pub(super) fn refresh_native(files: &Files, rollout: &Path) -> Result<()> {
    if let Some(facts) = rollout::read(rollout) {
        context(files, &facts, None)?;
    }
    Ok(())
}

struct Run<'a> {
    files: &'a Files,
    timing: &'a Timing,
    server: Box<dyn Server>,
    rollout: PathBuf,
    /// The newest turn when this run began.
    turn: Option<String>,
    facts: Facts,
    by: &'static str,
    mode: &'static str,
    why: String,
}

/// What a run does with one thread's turn end.
pub fn run(files: &Files, by: By, turn: Option<&str>, timing: &Timing, open: Open) -> Result<()> {
    let Some(_lock) = files.hold(Duration::from_secs(3)) else {
        return Ok(());
    };
    // A press that came before this run is not about it.
    files.take_ask();
    files.unclaim()?;
    let state = files.state();
    let (Some(rollout), Some(home)) = (state["rollout"].as_str(), state["codex_home"].as_str())
    else {
        return Ok(());
    };
    let (rollout, home) = (PathBuf::from(rollout), PathBuf::from(home));
    files.update(|s| {
        s["manual_press_at"] = json!((by == By::Press).then(paths::now));
    })?;
    if let Some(facts) = rollout::read(&rollout) {
        context(files, &facts, state["codex_limit"]["value"].as_f64())?;
    }
    if by == By::Stop && files.setting().0 != Setting::Suggest {
        return files.say("idle", "");
    }
    let Ok(mut server) = open(&home) else {
        return files.manual("This Codex session has no shared server.");
    };
    let started = Instant::now();
    let look = loop {
        let Ok(look) = server.look(files.thread()) else {
            return files.manual("This Codex version does not let CSR compact.");
        };
        match look.status {
            Status::Idle => break look,
            Status::Away => {
                return files.manual("This Codex session is not on the shared server.");
            }
            _ if started.elapsed() >= timing.settle => return Ok(()),
            _ => std::thread::sleep(timing.poll),
        }
    };
    if turn.is_some() && look.turn.as_deref() != turn {
        // A newer turn ended (or runs) already: its own run decides.
        return Ok(());
    }
    let Some(facts) = rollout::read(&rollout) else {
        return Ok(());
    };
    let cwd = facts.cwd.clone().unwrap_or_default();
    let limit = server.limit(&cwd).unwrap_or(None);
    let untrusted = server.untrusted(&cwd).unwrap_or_default();
    let (setting, _) = files.setting();
    if by == By::Stop && setting != Setting::Suggest {
        return files.say("idle", "");
    }
    let planned = plan::plan(&plan::Now {
        setting,
        limit,
        cancelled_at: state["cancelled_at"].as_f64(),
        children: look.children,
        background: look.background,
        now: paths::now(),
        facts: &facts,
    });
    context(files, &facts, limit)?;
    files.update(|s| s["hooks_untrusted"] = json!(untrusted))?;
    let Some(planned) = planned else {
        return files.say("idle", "");
    };
    let mut run = Run {
        files,
        timing,
        server,
        rollout,
        turn: look.turn.clone(),
        by: if by == By::Press { "press" } else { "auto" },
        mode: planned.mode.as_str(),
        why: act_why(&planned.seam),
        facts,
    };
    if by == By::Press {
        return run.compact();
    }
    let ctx = run.facts.ctx.unwrap_or(0.);
    // What the last compaction left is this thread's floor: more has to come before another.
    let after = run.facts.last_compaction().and_then(|c| c.after);
    let again = after.is_none_or(|after| ctx >= after + planned.edges.rearm);
    let verdict = planned.verdict;
    if verdict.act == Act::None || !again {
        return files.say("idle", "");
    }
    if verdict.act == Act::Plan {
        return files.say("planned", verdict.wait.as_deref().unwrap_or(""));
    }
    if let Some(why) = held(&look, run.turn.as_deref()) {
        return files.say("planned", why);
    }
    if ctx >= planned.edges.force && !planned.seam.is_seam {
        run.why = "close to Codex's own compact".into();
    }
    // A Stop run can only offer a press, even if the setting changes concurrently.
    if files.setting().0 == Setting::Suggest {
        files.say("offer", &run.why)
    } else {
        files.say("idle", "")
    }
}

impl Run<'_> {
    fn ctx(&self) -> f64 {
        self.facts.ctx.unwrap_or(0.)
    }

    fn log(&self, event: &str, more: Value) {
        let mut record = Map::new();
        for (key, value) in [
            ("kind", json!("compact")),
            ("event", json!(event)),
            ("at", num(paths::now())),
            ("session", json!(self.files.sid())),
            ("setting", json!(self.files.setting().0.as_str())),
            ("by", json!(self.by)),
            ("mode", json!(self.mode)),
            ("why", json!(self.why)),
            ("ctx_before", num(self.ctx())),
        ] {
            record.insert(key.into(), value);
        }
        if let Value::Object(more) = more {
            record.extend(more);
        }
        self.files.log(&Value::Object(record));
    }

    fn skip(&self, why: &str) -> Result<()> {
        self.log("skip", json!({ "reason": why }));
        self.files.say("skipped", why)
    }

    fn cancelled(&self) -> Result<()> {
        let ctx = self.ctx();
        self.files.update(|s| {
            s["cancelled_at"] = num(ctx);
            s["intent"] = Value::Null;
        })?;
        self.log("cancel", json!({}));
        self.files.say("cancelled", "you cancelled")
    }

    /// The last checks, the request, and what came of it.
    fn compact(&mut self) -> Result<()> {
        let Ok(look) = self.server.look(self.files.thread()) else {
            return self.files.manual("The Codex server closed.");
        };
        if let Some(why) = held(&look, self.turn.as_deref()) {
            return self.skip(why);
        }
        let key = |facts: &Facts| facts.last_compaction().map(|c| c.key.clone());
        let was = key(&self.facts);
        let began = Instant::now();
        let why = self.why.clone();
        let text = format!("Compacting · {} · {why}", k(self.ctx()));
        self.files.update(|s| {
            s["state"] = json!("compacting");
            s["text"] = json!(text);
            s["ends_at"] = Value::Null;
            s["at"] = json!(paths::now());
            // The PreCompact hook reads it: Codex calls this one "manual" too.
            s["intent"] = json!({ "at": paths::now() });
        })?;
        std::thread::sleep(self.timing.gap);
        // The second idle check and the look for a compaction of Codex's own are part of the
        // request: nothing of ours runs between them and it.
        let (rollout, end) = (self.rollout.clone(), self.facts.end);
        // The last thing before the idle check: a cancel that came first ends it here, and one
        // that comes later hears that it is late. The write lies before that check, so the
        // moment between the check and the request is as short as it was.
        let files = self.files;
        let claimed = std::cell::Cell::new(Ok(true));
        let sent = self
            .server
            .compact_if_idle(files.thread(), self.turn.as_deref(), &|| {
                if rollout::compacted_since(&rollout, end) {
                    return true;
                }
                let mine = files.claim("start").map_err(|_| ());
                claimed.set(mine);
                mine != Ok(true)
            });
        let refused = match sent {
            Ok(Sent::Refused(_)) if claimed.get() == Ok(false) => return self.cancelled(),
            Ok(Sent::Refused(_)) if claimed.get().is_err() => Some("its own files were busy"),
            Ok(Sent::Started) => None,
            Ok(Sent::Refused(why)) => Some(why),
            // The checks failed, so nothing was asked.
            Err(_) => Some("the Codex server did not answer"),
        };
        if let Some(why) = refused {
            self.files.update(|s| s["intent"] = Value::Null)?;
            return self.skip(why);
        }
        let asked = Instant::now();
        let done = loop {
            std::thread::sleep(self.timing.poll);
            if let Some(facts) = rollout::read(&self.rollout) {
                if key(&facts) != was && facts.last_compaction().is_some_and(|c| c.after.is_some())
                {
                    break Some(facts);
                }
            }
            let idle = self
                .server
                .look(self.files.thread())
                .is_ok_and(|look| look.status == Status::Idle);
            if asked.elapsed() >= self.timing.finish
                || (idle && asked.elapsed() >= self.timing.absent)
            {
                break None;
            }
        };
        let stopped = self.stopped_turn(done.as_ref());
        let took = began.elapsed().as_millis() as f64;
        self.files.update(|s| {
            // While the marker stands, so that the record knows whose compaction it is.
            if let Some(facts) = &done {
                super::settle(s, facts);
            }
            s["intent"] = Value::Null;
        })?;
        if let Some(turn) = stopped {
            let after = done.as_ref().and_then(|f| f.last_compaction()?.after);
            self.log(
                "fault",
                json!({"outcome": "stopped a turn", "turn": turn, "ctx_after": after.map(num),
                    "took_ms": num(took)}),
            );
            return self.files.update(|s| {
                s["state"] = json!("fault");
                s["at"] = json!(paths::now());
                s["text"] = Value::Null;
                let said = done.as_ref().and_then(|facts| facts.said_in(&turn));
                s["fault"] = json!({"at": paths::now(), "turn": turn,
                    "message": said.map(note::excerpt)});
            });
        }
        let Some(facts) = done else {
            return self.skip("Codex did not compact");
        };
        let last = facts.last_compaction().cloned().unwrap_or_default();
        self.log(
            "compact",
            json!({
                "outcome": "compacted", "ctx_before": last.before.map(num),
                "ctx_after": last.after.map(num), "took_ms": num(took),
            }),
        );
        self.files.update(|s| {
            s["state"] = json!("done");
            s["at"] = json!(paths::now());
            s["text"] = Value::Null;
            s["why"] = json!(self.why);
            s["cancelled_at"] = Value::Null;
            s["fault"] = Value::Null;
            s["context"]["used"] = json!(last.after.map(num));
        })
    }

    /// A turn that began after this run's look and was stopped before the compaction ran: the one
    /// harm a compaction can do.
    fn stopped_turn(&mut self, done: Option<&Facts>) -> Option<String> {
        let turns = self.server.turns(self.files.thread(), 20).ok()?;
        let ours = done
            .and_then(|facts| facts.last_compaction())
            .and_then(|c| c.turn.clone());
        let new: Vec<_> = turns
            .into_iter()
            .take_while(|t| Some(&t.id) != self.turn.as_ref())
            .collect();
        // Newest first: what stands after the compaction's own turn came before it. With no record
        // of that turn it is taken to be the newest.
        let from = ours
            .and_then(|ours| new.iter().position(|t| t.id == ours))
            .unwrap_or(0);
        new.iter()
            .skip(from + 1)
            .find(|t| t.interrupted)
            .map(|t| t.id.clone())
    }
}
