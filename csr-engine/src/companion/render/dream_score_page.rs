//! The Dreams page's rows: the learn score first, then the dream in view and the ones queued.
//!
//! The score is `data["dream_score"]` (see `companion::dream_score::read`), kept on the dream card
//! by `Composition::build`. With no score in the data the page is what it was before.

use super::instrument::Composition;
use crate::companion::dream_score::{learn_line, reasons_line, Score};
use crate::companion::{dreams, string};
use serde_json::Value;

/// The learn score as page rows: a heading, then each reader's 7 and 30 days, each 30 days
/// followed by the reasons its rejected dreams were rejected for. No score, no rows.
pub(super) fn score_rows(score: &Value) -> Vec<String> {
    let scores: Vec<Score> = serde_json::from_value(score.clone()).unwrap_or_default();
    if scores.is_empty() {
        return vec![];
    }
    if scores.iter().all(|s| s.answered == 0) {
        let offered: usize = (scores.iter().filter(|s| s.days == 30))
            .map(|s| s.offered)
            .sum();
        let made = if offered == 0 {
            String::new()
        } else {
            format!(" {offered} dreams offered in 30 days.")
        };
        return vec![format!("Do dreams learn? No answers yet.{made}")];
    }
    let mut rows = vec!["Do dreams learn? Counts of dreams, by who made them.".to_string()];
    for score in &scores {
        rows.push(learn_line(score));
        rows.extend(reasons_line(score).filter(|_| score.days == 30));
    }
    rows
}

/// What the open Dreams page says, in order, before it is wrapped to the page's width.
pub(super) fn page_lines(c: &Composition) -> Vec<String> {
    let mut rows = score_rows(&c.dream.score);
    rows.push(string(&c.dream.top["text"]).to_string());
    rows.extend(dreams::look_token_line(&c.dream.top));
    for d in &c.dream.queue {
        rows.push(string(&d["line"]).to_string());
        rows.extend(dreams::look_token_line(d));
    }
    rows
}

#[cfg(test)]
#[path = "dream_score_page_tests.rs"]
mod tests;
