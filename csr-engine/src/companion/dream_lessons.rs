//! What the dreamer is told of the dreams that missed: what was not relevant or already done, who
//! said so, and why, so that it asks less of that kind. A few short rows, newest first.
//!
//! The person's word comes before the agent's. A dream the person called helpful is no miss,
//! whatever the agent answered; an agent's "needs evidence" is no miss either.
use super::{num, recall, string};
use serde_json::Value;

/// How long a miss is told, in seconds, and how many are.
const KEPT: f64 = 30. * 86_400.;
pub const MOST: usize = 6;
const QUESTION: usize = 110;
const REASON: usize = 140;

/// Why one dream missed: who said it, and their words. None: it did not.
pub fn miss(dream: &Value) -> Option<(&'static str, &'static str, String)> {
    let person = match string(&dream["answer"]) {
        "not_relevant" => Some("not relevant"),
        "thought_of_it" => Some("already thought of"),
        "rejected" => Some("no"),
        "helpful" => return None,
        // Not a word on the question itself: a dream asked on, passed by or folded.
        _ => None,
    };
    if let Some(said) = person {
        return Some(("the person", said, string(&dream["said"]).to_owned()));
    }
    let verdict = &dream["verdict"];
    let said = match string(&verdict["verdict"]) {
        "not_relevant" => "not relevant",
        "already_done" => "already done",
        _ => return None,
    };
    Some(("the agent", said, string(&verdict["reason"]).to_owned()))
}

/// The rows, from dreams newest first (`DreamLog::dreams`). Empty without a miss.
pub fn rows(dreams: &[Value], now: f64) -> Vec<String> {
    let misses: Vec<String> = dreams
        .iter()
        .take_while(|dream| now - num(&dream["at"]) <= KEPT)
        .filter_map(|dream| {
            let (who, said, why) = miss(dream)?;
            let question = recall::quoted(string(&dream["line"]), QUESTION);
            let why = if why.trim().is_empty() {
                String::new()
            } else {
                format!(": {}", recall::quoted(&why, REASON))
            };
            Some(format!("- {question}. {who} said {said}{why}"))
        })
        .take(MOST)
        .collect();
    if misses.is_empty() {
        return misses;
    }
    let head = "Questions that missed here, and why. Ask nothing of their kind:";
    [String::new(), head.to_owned()]
        .into_iter()
        .chain(misses)
        .collect()
}
