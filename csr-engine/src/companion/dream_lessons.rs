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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn dream(n: usize, answer: Value, verdict: Value) -> Value {
        json!({"id": n, "at": 1_000_000. - n as f64, "line": format!("What if {n}?"),
            "answer": answer, "verdict": verdict})
    }

    #[test]
    fn a_miss_is_told_with_who_said_it_and_why() {
        let agent = |v: &str| json!({"verdict": v, "reason": "The notes do it."});
        let dreams = [
            dream(0, json!(null), agent("already_done")),
            dream(1, json!("not_relevant"), agent("accepted")),
            dream(2, json!("helpful"), agent("not_relevant")),
            dream(3, json!(null), agent("needs_evidence")),
            dream(4, json!("ignored"), json!(null)),
        ];
        let rows = rows(&dreams, 1_000_000.);
        assert_eq!(rows.len(), 4, "{rows:?}");
        assert!(rows[2].contains("What if 0?") && rows[2].contains("the agent said already done"));
        assert!(rows[2].contains("The notes do it."));
        // The person's word, not the agent's "accepted"; and their "helpful" is no miss.
        assert!(rows[3].contains("What if 1?") && rows[3].contains("the person said not relevant"));
    }

    #[test]
    fn it_stays_small_and_old_misses_are_let_go() {
        let bad = |n| dream(n, json!("not_relevant"), json!(null));
        let many: Vec<_> = (0..40).map(bad).collect();
        assert_eq!(rows(&many, 1_000_000.).len(), 2 + MOST);
        assert!(rows(&many, 1_000_000. + KEPT + 1.).is_empty());
        assert!(rows(&[], 0.).is_empty());
        let mut long = bad(0);
        long["line"] = json!("word ".repeat(400));
        long["said"] = json!("why ".repeat(400));
        assert!(rows(&[long], 1_000_000.)[2].len() < 400);
    }
}
