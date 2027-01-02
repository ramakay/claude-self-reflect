//! The owner's answer to a goal, from one press in the Rune panel.
//!
//! The panel shows the answer at once. A thread of its own writes it, one answer after the other,
//! so a busy store never holds up the picture. When the write fails the answer turns back, and
//! the row says why.
use super::pane::Pane;
use crate::bridge::{
    goals::store::{Feedback, Goal},
    scope,
    store::{default_path, BridgeStore},
};
use anyhow::{ensure, Context, Result};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// How long a write waits for another session's before it gives up.
const BUSY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Accepted, and shared with the room.
    Accept,
    /// A candidate again, not shared.
    Undo,
    Reject,
}
impl Answer {
    fn feedback(self) -> Feedback<'static> {
        match self {
            Self::Accept => Feedback::Share,
            Self::Undo => Feedback::Reopen,
            Self::Reject => Feedback::Reject,
        }
    }
    /// Whether the store already says so.
    fn holds(self, goal: &Goal) -> bool {
        match self {
            Self::Accept => goal.feedback == "accepted" && goal.shared,
            Self::Undo => goal.feedback == "candidate",
            Self::Reject => goal.feedback == "rejected",
        }
    }
}

/// A goal as the panel shows it: the store's word, or the answer that is being written.
#[derive(Clone, Copy, Debug)]
pub struct GoalRow<'a> {
    pub goal: &'a Goal,
    pub accepted: bool,
    /// Why the last answer was not saved.
    pub failed: Option<&'a str>,
}

#[derive(Debug)]
struct Mark {
    answer: Answer,
    /// Which press this is: the word on an earlier one does not end it.
    turn: u64,
    /// The goal's revision at the press.
    revision: i64,
    failed: Option<String>,
}

/// Where an answer is written, and which goal it is about.
#[derive(Debug)]
pub(crate) struct Job {
    pub keep: PathBuf,
    pub root: PathBuf,
    pub room: String,
    pub scope: String,
    pub id: i64,
    pub revision: i64,
    pub answer: Answer,
}
#[derive(Debug)]
struct Said {
    id: i64,
    turn: u64,
    goal: Result<Goal, String>,
}

/// To the thread that writes, and back.
type Line = (Sender<(u64, Job)>, Receiver<Said>);

#[derive(Debug, Default)]
pub(crate) struct Answers {
    marks: BTreeMap<i64, Mark>,
    turn: u64,
    line: Option<Line>,
    /// The goal whose page is open, and whether it was opened from the full list.
    pub page: Option<(i64, bool)>,
    /// The goal whose Reject was pressed once: there is no way back from it, so it asks.
    pub sure: Option<i64>,
}

impl Answers {
    pub fn row<'a>(&'a self, goal: &'a Goal) -> GoalRow<'a> {
        let accepted = goal.feedback == "accepted";
        match self.marks.get(&goal.id) {
            Some(Mark {
                failed: Some(why),
                revision,
                ..
            }) if *revision == goal.revision => GoalRow {
                goal,
                accepted,
                failed: Some(why),
            },
            Some(mark) if mark.failed.is_none() => GoalRow {
                goal,
                accepted: mark.answer == Answer::Accept,
                failed: None,
            },
            _ => GoalRow {
                goal,
                accepted,
                failed: None,
            },
        }
    }

    /// Whether the goal is being rejected: it leaves the list at once.
    pub fn leaving(&self, id: i64) -> bool {
        self.marks
            .get(&id)
            .is_some_and(|m| m.answer == Answer::Reject && m.failed.is_none())
    }

    /// Show `answer` from now on and write it.
    pub fn give(&mut self, job: Result<Job>, id: i64, revision: i64, answer: Answer) {
        self.sure = None;
        self.turn += 1;
        let turn = self.turn;
        let failed = job.and_then(|job| self.send(turn, job)).err();
        let mark = Mark {
            answer,
            turn,
            revision,
            failed: failed.as_ref().map(words),
        };
        self.marks.insert(id, mark);
    }

    fn send(&mut self, turn: u64, job: Job) -> Result<()> {
        if self.line.is_none() {
            let (jobs, waiting) = channel::<(u64, Job)>();
            let (out, said) = channel();
            std::thread::Builder::new()
                .name("goal-answers".into())
                .spawn(move || {
                    for (turn, job) in waiting {
                        let goal = write(&job).map_err(|e| words(&e));
                        let id = job.id;
                        // Nobody may listen any more (another room is shown): the rest is
                        // written all the same.
                        let _ = out.send(Said { id, turn, goal });
                    }
                })?;
            self.line = Some((jobs, said));
        }
        let (jobs, _) = self.line.as_ref().context("no writer")?;
        jobs.send((turn, job)).ok().context("the writer stopped")
    }

    /// Take in what was written since the last look. True: something was.
    pub fn settle(&mut self, goals: &mut Vec<Goal>) -> bool {
        let mut any = false;
        let mut ended = false;
        while let Some((_, said)) = &self.line {
            let Said { id, turn, goal } = match said.try_recv() {
                Ok(said) => said,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    ended = true;
                    self.line = None;
                    break;
                }
            };
            any = true;
            let last = self.marks.get(&id).is_some_and(|m| m.turn == turn);
            match goal {
                Ok(now) => {
                    if last {
                        self.marks.remove(&id);
                    }
                    if now.feedback == "rejected" {
                        goals.retain(|g| g.id != id);
                    } else if let Some(shown) = goals.iter_mut().find(|g| g.id == id) {
                        *shown = now;
                    }
                }
                Err(why) if last => {
                    if let Some(mark) = self.marks.get_mut(&id) {
                        mark.failed = Some(why);
                    }
                }
                Err(_) => {}
            }
        }
        if ended {
            for mark in self.marks.values_mut().filter(|m| m.failed.is_none()) {
                mark.failed = Some("The write stopped.".into());
                any = true;
            }
        }
        any
    }
}

fn write(job: &Job) -> Result<Goal> {
    ensure!(scope::is_enabled(&job.keep), "The bridge is off.");
    let until = Instant::now() + Duration::from_secs(2);
    let room = scope::resolve_room_in(&job.keep, &job.root, until).map(|r| r.0);
    ensure!(
        room.as_deref() == Some(job.room.as_str()),
        "This folder has other goals now."
    );
    let store = BridgeStore::open_with_busy(&default_path(&job.keep), BUSY)?;
    ensure!(
        store.selected_goal_scope(&job.room)? == job.scope,
        "This folder has other goals now."
    );
    let answer = job.answer;
    let at = (job.id, job.revision);
    let holds = |goal: &Goal| answer.holds(goal);
    let goal = store.goal_feedback_again(&job.room, at, answer.feedback(), holds)?;
    Pane::goal_changed(&job.keep, &job.room);
    Ok(goal)
}

/// A failed write, in words for the row.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn words(why: &anyhow::Error) -> String {
    let said = format!("{why:#}");
    let has = |part: &str| said.contains(part);
    if has("locked") || has("busy") {
        "The store is busy.".into()
    } else if has("goal was rejected") {
        "This goal was rejected.".into()
    } else if has("returned no rows") {
        "This goal is gone.".into()
    } else {
        super::render::text::one_line(&said, 90)
    }
}

#[cfg(test)]
#[path = "goal_yes_tests.rs"]
mod tests;
