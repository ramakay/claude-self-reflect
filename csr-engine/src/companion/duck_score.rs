//! What came of the dreams that were sent, for one project and 30 days, from the dream log alone.
//!
//! The agent and the person are counted apart and never added up. "Accepted" is what the agent
//! said; "led to a change" is a receipt that was looked up when it answered
//! (`bridge::duck_verdict`). A dream without an answer is "no answer" and is nothing else.
use super::{dreams::takes_back, num, paths::Paths, string, tail::Tail};
use serde_json::Value;
use std::collections::HashMap;

pub const DAYS: f64 = 30.;
/// Under this many a share says nothing.
pub const ENOUGH: usize = 10;
/// How many misses in a row make the duck sad.
const SAD: usize = 3;

pub const ACCEPTED: usize = 0;
pub const VERDICTS: [(&str, &str); 4] = [
    ("accepted", "accepted"),
    ("already_done", "already done"),
    ("not_relevant", "not relevant"),
    ("needs_evidence", "needs evidence"),
];
pub const PERSON: [(&str, &str); 3] = [
    ("helpful", "helpful"),
    ("thought_of_it", "considered"),
    ("not_relevant", "not relevant"),
];

/// One dream of the project, as far as the score needs it.
#[derive(Clone, Debug, Default, PartialEq)]
struct Dream {
    line: String,
    at: f64,
    /// When it was sent to the agent by itself.
    sent: Option<f64>,
    /// The agent's last verdict: which one, why, and whether its receipt was found.
    agent: Option<(usize, String, bool)>,
    person: Option<usize>,
    said_at: f64,
    /// When the person rated it, and what `said_at` was before: a rating can be taken back.
    rated_at: f64,
    before: f64,
}

/// One answered dream, for the list behind the gauge.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub line: String,
    /// "Your agent: already done" or "You: helpful".
    pub said: String,
    pub reason: String,
    pub changed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Calm,
    Thinking,
    Happy,
    Excited,
    Sad,
}
impl Mood {
    /// What a screen reader hears.
    pub fn words(self) -> &'static str {
        match self {
            Self::Calm => "The duck is calm.",
            Self::Thinking => "The duck is thinking: a dream is about to go.",
            Self::Happy => "The duck is happy: the last dream was accepted.",
            Self::Excited => "The duck is excited: the last dream led to a change.",
            Self::Sad => "The duck is a little sad: the last dreams were not relevant.",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Score {
    pub sent: usize,
    /// In the order of [`VERDICTS`]; of the dreams sent.
    pub agent: [usize; 4],
    pub silent: usize,
    pub changed: usize,
    /// In the order of [`PERSON`]; of every dream shown.
    pub person: [usize; 3],
    pub mood: Mood,
    /// The answered dreams, the last answer first.
    pub rows: Vec<Row>,
}
impl Score {
    /// "3 of 12 accepted (25%)", or without the share while there are too few.
    pub fn accepted_line(&self) -> Option<String> {
        if self.sent == 0 {
            return None;
        }
        let (n, of) = (self.agent[ACCEPTED], self.sent);
        Some(if of < ENOUGH {
            format!("Agent accepted {n} of {of}. Too few to say")
        } else {
            let share = (100. * n as f64 / of as f64).round();
            format!("Agent accepted {n} of {of} ({share}%)")
        })
    }
    pub fn agent_line(&self) -> String {
        let said = VERDICTS
            .iter()
            .zip(self.agent)
            .map(|((_, word), n)| format!("{n} {word}"));
        let rest = [
            format!("{} no answer", self.silent),
            format!("{} led to a change", self.changed),
        ];
        said.chain(rest).collect::<Vec<_>>().join(" · ")
    }
    pub fn person_line(&self) -> String {
        let said = PERSON.iter().zip(self.person);
        said.map(|((_, word), n)| format!("{n} {word}"))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

/// The log as read so far, for one project.
#[derive(Default)]
pub struct ScoreLog {
    repo: String,
    tail: Tail,
    dreams: HashMap<String, Dream>,
}
impl ScoreLog {
    pub fn new(repo: &str) -> Self {
        Self {
            repo: repo.to_owned(),
            ..Self::default()
        }
    }
    /// Read what is new in the log and say how it stands.
    pub fn score(&mut self, paths: &Paths, now: f64) -> Score {
        let mut tail = std::mem::take(&mut self.tail);
        let _ = tail.poll(
            &paths.keep.join("dreams.jsonl"),
            usize::MAX,
            || false,
            |line| match line {
                None => self.dreams.clear(),
                Some(line) => {
                    if let Ok(row) = sonic_rs::from_slice::<Value>(line) {
                        self.take(&row);
                    }
                }
            },
        );
        self.tail = tail;
        self.dreams
            .retain(|_, d| now - d.at.max(d.said_at) <= (DAYS + 1.) * 86_400.);
        count(self.dreams.values(), now)
    }
    fn take(&mut self, row: &Value) {
        let kind = string(&row["kind"]);
        if kind == "batch" {
            for dream in super::array(&row["dreams"]) {
                let at = if dream["at"].is_null() {
                    &row["at"]
                } else {
                    &dream["at"]
                };
                self.dream(dream, at, &row["repo"]);
            }
            return;
        }
        if kind == "dream" {
            self.dream(row, &row["at"], &row["repo"]);
            return;
        }
        let Some(dream) = self.dreams.get_mut(string(&row["id"])) else {
            return;
        };
        let at = num(&row["at"]);
        match kind {
            "duck" if row["state"] == "sent" => dream.sent = Some(at),
            "verdict" => {
                let said = string(&row["verdict"]);
                let Some(which) = VERDICTS.iter().position(|(key, _)| *key == said) else {
                    return;
                };
                let changed = which == ACCEPTED && row["receipt"]["changed"] == true;
                // A valid verdict is evidence that the agent received the dream.
                dream.sent.get_or_insert(at);
                dream.agent = Some((which, string(&row["reason"]).to_owned(), changed));
                dream.said_at = at;
            }
            "answer" => {
                let said = string(&row["answer"]);
                if let Some(which) = PERSON.iter().position(|(key, _)| *key == said) {
                    dream.before = dream.said_at;
                    dream.person = Some(which);
                    dream.said_at = at;
                    dream.rated_at = at;
                } else if dream
                    .person
                    .is_some_and(|which| takes_back(row, PERSON[which].0))
                {
                    // The agent may have answered since.
                    if dream.said_at == dream.rated_at {
                        dream.said_at = dream.before;
                    }
                    dream.person = None;
                }
            }
            _ => {}
        }
    }
    fn dream(&mut self, row: &Value, at: &Value, repo: &Value) {
        let id = string(&row["id"]);
        if id.is_empty() || *repo != self.repo.as_str() {
            return;
        }
        let dream = Dream {
            line: string(&row["line"]).to_owned(),
            at: num(at),
            ..Dream::default()
        };
        self.dreams.insert(id.to_owned(), dream);
    }
}

fn count<'a>(dreams: impl Iterator<Item = &'a Dream>, now: f64) -> Score {
    let mut score = Score::default();
    let mut answered: Vec<&Dream> = Vec::new();
    for dream in dreams.filter(|d| now - d.at <= DAYS * 86_400.) {
        if dream.sent.is_some() {
            score.sent += 1;
            match &dream.agent {
                Some((which, _, changed)) => {
                    score.agent[*which] += 1;
                    score.changed += usize::from(*changed);
                }
                None => score.silent += 1,
            }
        }
        if let Some(which) = dream.person {
            score.person[which] += 1;
        }
        if dream.person.is_some() || dream.agent.is_some() {
            answered.push(dream);
        }
    }
    answered.sort_by(|a, b| b.said_at.total_cmp(&a.said_at).then(b.at.total_cmp(&a.at)));
    score.mood = mood(&answered);
    for dream in answered {
        let row = |said: String, reason: &str, changed| Row {
            line: dream.line.clone(),
            said,
            reason: reason.to_owned(),
            changed,
        };
        if let Some(which) = dream.person {
            let said = format!("You: {}", PERSON[which].1);
            score.rows.push(row(said, "", false));
        }
        if let Some((which, reason, changed)) = &dream.agent {
            let said = format!("Your agent: {}", VERDICTS[*which].1);
            score.rows.push(row(said, reason, *changed));
        }
    }
    score
}

/// The mood follows the last answer of each dream, newest first. The person's word outranks the
/// agent's about the same dream.
fn mood(answered: &[&Dream]) -> Mood {
    let missed = |d: &Dream| match (d.person, &d.agent) {
        (Some(which), _) => PERSON[which].0 == "not_relevant",
        (None, Some((which, ..))) => VERDICTS[*which].0 == "not_relevant",
        (None, None) => false,
    };
    let Some(last) = answered.first() else {
        return Mood::Calm;
    };
    if answered.len() >= SAD && answered[..SAD].iter().all(|d| missed(d)) {
        return Mood::Sad;
    }
    match (last.person, &last.agent) {
        (Some(which), _) if PERSON[which].0 != "helpful" => Mood::Calm,
        (_, Some((_, _, true))) => Mood::Excited,
        (Some(_), _) | (_, Some((ACCEPTED, ..))) => Mood::Happy,
        _ => Mood::Calm,
    }
}

#[cfg(test)]
#[path = "duck_score_tests.rs"]
mod tests;
