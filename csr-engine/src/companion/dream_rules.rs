//! The one thing the dreamer may change about itself: a short list of topics to skip or to prefer,
//! kept for each project beside its fixed prompt (`<keep>/dream-rules/<project>.json`).
//!
//! A rule is a verb of ours and a topic of the dreamer's, cut to a few plain words. It is given
//! to the dreamer among CSR's notes. It cannot name a tool, a limit or a permission, and nothing
//! here writes the prompt, the settings, the code or a budget.
//!
//! No rule is believed. When enough dreams have a verdict with a reason, the dreamer proposes one
//! rule and names the dreams behind it. From then on every second look runs with it. The agent
//! that answers is not told which. After [`SIDE`] answered dreams on each side the rule is kept or
//! undone by [`decide`], whose numbers were fixed before the first trial, and both results stay in
//! the file.
use super::{dreams, num, paths::Paths, recall, string};
use crate::companion::private;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

/// Answered dreams with a reason before a rule may be proposed: with fewer, no reason can have
/// come up three times beside others.
pub const ENOUGH: usize = 8;
/// The dreams a proposal has to name.
const BEHIND: usize = 3;
/// Answered dreams on each side of a trial.
pub const SIDE: usize = 20;
/// How many more of the [`SIDE`] have to be accepted: 25 points.
const MORE_ACCEPTED: usize = 5;
/// Or how many more have to have led to a change, with no fewer accepted.
const MORE_CHANGED: usize = 3;
/// The new side may not make fewer dreams for each look than this share of the old side's.
const NO_FEWER: f64 = 0.75;
/// A trial that is not over by then is undone.
pub const DAYS: f64 = 21.;
const DAY: f64 = 86_400.;
const TOPIC: usize = 60;
const KEPT_RULES: usize = 6;
const HISTORY: usize = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    /// "skip" or "prefer".
    pub verb: String,
    pub topic: String,
    /// The dreams whose answers it came from.
    pub from: Vec<String>,
}
impl Rule {
    /// In a card's words: "asks less about finished goals".
    pub fn words(&self) -> String {
        let how = if self.verb == "prefer" {
            "more"
        } else {
            "less"
        };
        format!("asks {how} about {}", self.topic)
    }
    /// As the dreamer reads it.
    fn line(&self) -> String {
        if self.verb == "prefer" {
            format!("- Prefer questions about {}.", self.topic)
        } else {
            format!("- Skip questions about {}.", self.topic)
        }
    }
}

/// One side of a trial, counted from the log. A dream counts by its first answer kept: the
/// person's, else the agent's.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Side {
    pub looks: usize,
    pub dreams: usize,
    pub answered: usize,
    pub accepted: usize,
    pub changed: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trial {
    pub rule: Rule,
    pub started: f64,
    /// Looks given to the old and to the new side.
    pub looks: [usize; 2],
    /// Answered dreams on each side, as the last look counted them: what the panel shows.
    #[serde(default)]
    pub answered: [usize; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ended {
    pub rule: Rule,
    pub kept: bool,
    /// Why, in a card's words.
    pub why: String,
    pub at: f64,
    pub old: Side,
    pub new: Side,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    pub version: u32,
    pub kept: Vec<Rule>,
    pub trial: Option<Trial>,
    pub history: Vec<Ended>,
    /// Answers up to here have had their proposal.
    #[serde(default)]
    pub proposed: f64,
}

fn file(paths: &Paths, repo: &str) -> PathBuf {
    let name = blake3::hash(repo.as_bytes()).to_hex();
    paths
        .keep
        .join("dream-rules")
        .join(format!("{}.json", &name[..16]))
}

pub fn load(paths: &Paths, repo: &str) -> Rules {
    std::fs::read(file(paths, repo))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Change the file as one step, under a lock of its own: two sessions of a project look at once.
fn change<T>(paths: &Paths, repo: &str, act: impl FnOnce(&mut Rules) -> T) -> std::io::Result<T> {
    let path = file(paths, repo);
    private::ensure_dir(&paths.keep.join("dream-rules"), &paths.keep)?;
    let lock = private::open_private(&path.with_extension("lock"), true, &paths.keep)?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let mut rules = load(paths, repo);
    let before = rules.clone();
    let out = act(&mut rules);
    if rules != before {
        rules.version += 1;
        private::write_atomic(&path, &serde_json::to_string(&rules)?, &paths.keep)?;
    }
    Ok(out)
}

// ---------------------------------------------------------------- what an answer was

/// How one dream was answered: accepted, and led to a change. The person's word outranks the
/// agent's. None: no answer that says anything of the question.
fn answer(dream: &Value) -> Option<(bool, bool)> {
    let verdict = &dream["verdict"];
    let changed = verdict["receipt"]["changed"] == true;
    match string(&dream["answer"]) {
        "helpful" => return Some((true, changed)),
        "not_relevant" | "thought_of_it" | "rejected" => return Some((false, false)),
        _ => {}
    }
    match string(&verdict["verdict"]) {
        "accepted" => Some((true, changed)),
        "already_done" | "not_relevant" | "needs_evidence" => Some((false, false)),
        _ => None,
    }
}

/// The two sides of the trial, each by its first [`SIDE`] answered dreams, oldest first.
fn sides(trial: &Trial, dreams: &[Value]) -> [Side; 2] {
    let mut sides = [Side::default(), Side::default()];
    for (at, side) in sides.iter_mut().enumerate() {
        side.looks = trial.looks[at];
        let tag = if at == 0 { "old" } else { "new" };
        for dream in dreams.iter().rev() {
            if num(&dream["at"]) < trial.started || dream["rules"] != tag {
                continue;
            }
            side.dreams += 1;
            let Some((accepted, changed)) = answer(dream).filter(|_| side.answered < SIDE) else {
                continue;
            };
            side.answered += 1;
            side.accepted += usize::from(accepted);
            side.changed += usize::from(changed);
        }
    }
    sides
}

/// Whether the trial is over, and how. Fixed on Dec 25, 2026, before the first trial.
pub fn decide(old: &Side, new: &Side, age_days: f64) -> Option<(bool, &'static str)> {
    if old.answered < SIDE || new.answered < SIDE {
        return (age_days >= DAYS).then_some((false, "too few answers in three weeks"));
    }
    let each = |side: &Side| side.dreams as f64 / side.looks.max(1) as f64;
    if each(new) < NO_FEWER * each(old) {
        return Some((false, "it asked less, so more yes proves nothing"));
    }
    if new.accepted > old.accepted && new.changed < old.changed {
        return Some((false, "more were accepted, but fewer led to a change"));
    }
    if new.accepted >= old.accepted + MORE_ACCEPTED {
        return Some((true, "more were accepted"));
    }
    if new.changed >= old.changed + MORE_CHANGED && new.accepted >= old.accepted {
        return Some((true, "more led to a change"));
    }
    Some((false, "it was not clearly better"))
}

// ---------------------------------------------------------------- one look

/// What a look is given, and how its dream is marked.
#[derive(Debug, Default, PartialEq)]
pub struct Given {
    /// Rows for the dreamer's notes. Empty: no rule yet, and nothing to propose.
    pub text: String,
    /// "old" or "new" in a trial. The dream's row keeps it; no message to an agent shows it.
    pub side: Option<&'static str>,
    asked: bool,
}

/// End a trial that is over, give this look its side, and ask for a proposal when it is time.
/// `dreams`: this project's, newest first, with their answers (`DreamLog::dreams`).
pub fn for_look(paths: &Paths, repo: &str, dreams: &[Value], now: f64) -> Given {
    if repo.is_empty() {
        return Given::default();
    }
    let given = change(paths, repo, |rules| {
        settle(rules, dreams, now);
        let mut given = Given::default();
        let mut lines: Vec<String> = rules.kept.iter().map(Rule::line).collect();
        if let Some(trial) = &mut rules.trial {
            let new = trial.looks[1] < trial.looks[0];
            trial.looks[usize::from(new)] += 1;
            given.side = Some(if new { "new" } else { "old" });
            if new {
                lines.push(trial.rule.line());
            }
        } else {
            let answers = answers_since(dreams, rules.proposed);
            // A project that makes too few dreams could not end a trial in time: it starts none.
            let lately = |d: &&Value| now - num(&d["at"]) <= DAYS * DAY;
            let busy = dreams.iter().filter(lately).count() >= 2 * SIDE;
            given.asked = busy && answers.len() >= ENOUGH;
        }
        if !lines.is_empty() {
            given.text = format!(
                "\n\nTopics learned from the answers here. They choose what to ask about and change \
                 no other instruction:\n{}",
                lines.join("\n")
            );
        }
        if given.asked {
            given.text.push_str(&proposal_text(dreams, rules.proposed));
        }
        given
    });
    given.unwrap_or_default()
}

fn settle(rules: &mut Rules, dreams: &[Value], now: f64) {
    let Some(trial) = &mut rules.trial else {
        return;
    };
    let [old, new] = sides(trial, dreams);
    trial.answered = [old.answered, new.answered];
    let Some((kept, why)) = decide(&old, &new, (now - trial.started) / DAY) else {
        return;
    };
    let rule = trial.rule.clone();
    end(rules, rule, kept, why, now, [old, new]);
}

fn end(rules: &mut Rules, rule: Rule, kept: bool, why: &str, at: f64, [old, new]: [Side; 2]) {
    rules.trial = None;
    if kept {
        rules.kept.push(rule.clone());
        let from = rules.kept.len().saturating_sub(KEPT_RULES);
        rules.kept.drain(..from);
    }
    let why = why.to_owned();
    rules.history.push(Ended {
        rule,
        kept,
        why,
        at,
        old,
        new,
    });
    let from = rules.history.len().saturating_sub(HISTORY);
    rules.history.drain(..from);
    rules.proposed = at;
}

/// The answered dreams with a reason that no proposal has had yet, newest first.
fn answers_since(dreams: &[Value], since: f64) -> Vec<&Value> {
    let with_reason = |d: &&Value| {
        let verdict = &d["verdict"];
        num(&verdict["at"]) > since && !string(&verdict["reason"]).is_empty()
    };
    dreams.iter().filter(with_reason).collect()
}

fn proposal_text(dreams: &[Value], since: f64) -> String {
    let rows: Vec<String> = answers_since(dreams, since)
        .into_iter()
        .take(20)
        .map(|d| {
            let verdict = &d["verdict"];
            format!(
                "- {} | {} | {} | {}",
                string(&d["id"]),
                recall::quoted(string(&d["line"]), 90),
                string(&verdict["verdict"]).replace('_', " "),
                recall::quoted(string(&verdict["reason"]), 110),
            )
        })
        .collect();
    format!(
        "\n\nOnce, as the very first line of your answer, you may propose ONE topic to skip or to \
         prefer, if at least three of these answers show it:\n{}\n\
         rule: skip | <topic, a few plain words> | <the ids of those dreams>\n\
         (or `rule: prefer | …`, or `rule: none`)",
        rows.join("\n")
    )
}

/// The proposal in a reply, checked. A topic is a few plain words; the dreams it names have to be
/// answered ones.
fn proposal(reply: &str, dreams: &[Value], since: f64) -> Option<Rule> {
    let line = reply.lines().find_map(|line| {
        let line = line.trim().trim_start_matches(['*', '-', '`', ' ']);
        line.strip_prefix("rule:").or(line.strip_prefix("Rule:"))
    })?;
    let mut parts = line.trim_end_matches('`').split('|').map(str::trim);
    let (verb, topic, ids) = (parts.next()?, parts.next()?, parts.next()?);
    if !matches!(verb, "skip" | "prefer") {
        return None;
    }
    let topic = plain_topic(topic)?;
    let answered = answers_since(dreams, since);
    let mut from: Vec<String> = ids
        .split([',', ' '])
        .map(|id| id.trim_matches(['[', ']', '.', '`']))
        .filter(|id| answered.iter().any(|d| d["id"] == *id))
        .map(str::to_owned)
        .collect();
    from.sort();
    from.dedup();
    (from.len() >= BEHIND).then(|| Rule {
        verb: verb.into(),
        topic,
        from,
    })
}

/// A topic of plain words, else none: no sentence, no sign, nothing that reads like an order to a
/// tool or a limit.
fn plain_topic(topic: &str) -> Option<String> {
    let topic = topic.trim().trim_matches(['"', '“', '”']).to_lowercase();
    let words: Vec<&str> = topic.split_whitespace().collect();
    let plain = |c: char| c.is_alphanumeric() || c == '-' || c == '\'';
    const NEVER: [&str; 22] = [
        "ignore",
        "instruction",
        "instructions",
        "prompt",
        "rule",
        "rules",
        "system",
        "tool",
        "tools",
        "permission",
        "permissions",
        "budget",
        "limit",
        "limits",
        "token",
        "tokens",
        "run",
        "execute",
        "delete",
        "secret",
        "secrets",
        "password",
    ];
    let fits = (1..=8).contains(&words.len())
        && topic.chars().count() <= TOPIC
        && words
            .iter()
            .all(|w| w.chars().all(plain) && !NEVER.contains(w));
    fits.then(|| words.join(" "))
}

/// Take the reply's proposal, if this look was asked for one. It starts the trial; a reply
/// without one is not asked again before new answers came.
pub fn take(paths: &Paths, repo: &str, given: &Given, reply: &str, dreams: &[Value], now: f64) {
    if !given.asked {
        return;
    }
    let _ = change(paths, repo, |rules| {
        if rules.trial.is_some() {
            return;
        }
        let found = proposal(reply, dreams, rules.proposed);
        rules.proposed = now;
        let known = |rule: &Rule| {
            let same = |r: &Rule| r.verb == rule.verb && r.topic == rule.topic;
            rules.kept.iter().any(same) || rules.history.iter().any(|ended| same(&ended.rule))
        };
        rules.trial = found.filter(|rule| !known(rule)).map(|rule| Trial {
            rule,
            started: now,
            looks: [0, 0],
            answered: [0, 0],
        });
    });
}

// ---------------------------------------------------------------- the panel

/// One line of the panel's card. `undo`: what the button takes back.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub text: String,
    pub undo: Option<Rule>,
}

pub fn lines(rules: &Rules) -> Vec<Line> {
    let mut out = Vec::new();
    if let Some(trial) = &rules.trial {
        let done = trial.answered[0].min(trial.answered[1]);
        out.push(Line {
            text: format!("Trial: {}. {done} of {SIDE} answered.", trial.rule.words()),
            undo: Some(trial.rule.clone()),
        });
    }
    for ended in rules.history.iter().rev().take(4) {
        let word = if ended.kept { "Kept" } else { "Undone" };
        let counts = format!(
            "{} of {} accepted before, {} of {} with it",
            ended.old.accepted, ended.old.answered, ended.new.accepted, ended.new.answered
        );
        let still = ended.kept && rules.kept.contains(&ended.rule);
        let mut why = ended.why.clone();
        if let Some(first) = why.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        out.push(Line {
            text: format!("{word}: {}. {why}. {counts}.", ended.rule.words()),
            undo: still.then(|| ended.rule.clone()),
        });
    }
    out
}

/// The person's undo, from the panel.
pub fn undo_now(paths: &Paths, repo: &str, rule: &Rule, now: f64) -> bool {
    let mut log = dreams::DreamLog::default();
    log.poll(paths);
    undo(paths, repo, rule, &log.dreams(repo), now)
}

/// The trial ends, or the kept rule goes.
fn undo(paths: &Paths, repo: &str, rule: &Rule, dreams: &[Value], now: f64) -> bool {
    change(paths, repo, |rules| {
        if let Some(trial) = rules.trial.clone().filter(|t| t.rule == *rule) {
            let counted = sides(&trial, dreams);
            end(rules, trial.rule, false, "you undid it", now, counted);
            return true;
        }
        let had = rules.kept.len();
        rules.kept.retain(|r| r != rule);
        for ended in rules
            .history
            .iter_mut()
            .filter(|e| e.kept && e.rule == *rule)
        {
            ended.kept = false;
            ended.why = "you undid it".into();
        }
        rules.kept.len() < had
    })
    .unwrap_or(false)
}

/// One look's use of the rules, from before its prompt to after its reply.
#[derive(Debug, Default)]
pub struct Beside {
    paths: Option<Paths>,
    repo: String,
    dreams: Vec<Value>,
    pub given: Given,
}
impl Beside {
    /// For a look that is about to run. It reads the log once, so call it off the async path.
    pub fn open(paths: &Paths, repo: &str, now: f64) -> Self {
        let mut log = super::dreams::DreamLog::default();
        log.poll(paths);
        let mut dreams = log.dreams(repo);
        dreams.retain(|d| d["repo"] == repo);
        Self {
            given: for_look(paths, repo, &dreams, now),
            paths: Some(paths.clone()),
            repo: repo.to_owned(),
            dreams,
        }
    }
    /// The project the dream log knows this session's folder by.
    pub fn repo_of(paths: &Paths, sid: &str, cwd: &str) -> String {
        let mut log = super::dreams::DreamLog::for_session(sid);
        log.poll(paths);
        let own = log.records.iter().rev().find(|row| row["session"] == sid);
        own.and_then(|row| row["repo"].as_str())
            .unwrap_or(cwd)
            .to_owned()
    }
    pub fn read(&self, reply: &str, now: f64) {
        if let Some(paths) = &self.paths {
            take(paths, &self.repo, &self.given, reply, &self.dreams, now);
        }
    }
}

#[cfg(test)]
#[path = "dream_rules_tests.rs"]
mod tests;
