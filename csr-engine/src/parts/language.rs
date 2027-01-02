//! Which embedding model a store gets, from what its people type.
//!
//! bge-small reads English only and is the better one there; multilingual-e5
//! reads a hundred languages. The choice is made once, when the index is first
//! built, from the newest prompts, and is kept with the index: the vectors of
//! two models cannot be compared. A later change of language is shown in the
//! status and rebuilds nothing by itself.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use super::store::PartStore;
use super::{Kind, Role, Turn};

/// The name of the choice in [`super::PartSettings::embedder`].
pub const AUTO: &str = "auto";
pub(super) const ENGLISH: &str = "bge-small-en-v1.5";
pub(super) const MANY: &str = "multilingual-e5-small";

/// Prompts looked at, the newest first.
const PROMPTS: usize = 500;
/// With fewer than this the share says nothing.
const ENOUGH: usize = 20;
/// From this share of other languages on, in percent.
const SHARE: usize = 20;
/// Shorter prompts are commands, not language.
const WORDS: usize = 4;
const CHARACTERS: usize = 6;

/// What was found, kept with the index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub embedder: String,
    pub prompts: usize,
    pub not_english: usize,
}

impl Choice {
    /// The share of the prompts looked at that are not English.
    pub fn share_percent(&self) -> usize {
        (self.not_english * 100)
            .checked_div(self.prompts)
            .unwrap_or(0)
    }
}

/// `text` outside code fences and code spans.
fn prose(text: &str) -> String {
    text.split("```")
        .step_by(2)
        .flat_map(|outside| outside.split('`').step_by(2))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a script writes without spaces between words.
fn is_unspaced(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

/// Whether a prompt is in another language than English. `None` for one too
/// short to tell. A detector that is not sure counts as English: a line of
/// names and commands must not make a store multilingual.
fn is_foreign(prompt: &str) -> Option<bool> {
    let prose = prose(prompt);
    let unspaced = prose.chars().filter(|c| is_unspaced(*c)).count();
    let words = prose
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count();
    if unspaced < CHARACTERS && words < WORDS {
        return None;
    }
    let sure = whatlang::detect(&prose).filter(whatlang::Info::is_reliable);
    Some(sure.is_some_and(|info| info.lang() != whatlang::Lang::Eng))
}

/// The choice for prompts given from the newest to the oldest.
fn decide(prompts: impl Iterator<Item = String>) -> Choice {
    let told: Vec<bool> = prompts
        .filter_map(|prompt| is_foreign(&prompt))
        .take(PROMPTS)
        .collect();
    let not_english = told.iter().filter(|foreign| **foreign).count();
    let many = told.len() >= ENOUGH && not_english * 100 >= SHARE * told.len();
    Choice {
        embedder: if many { MANY } else { ENGLISH }.to_owned(),
        prompts: told.len(),
        not_english,
    }
}

/// Read the index in `dir`, whose words are in and whose vectors are not, and
/// choose. A subagent's prompts are an agent's words and do not count.
pub fn choose(dir: &Path, store: &PartStore) -> Result<Choice> {
    let db = Connection::open_with_flags(dir.join("parts.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_secs(30))?;
    let mut stmt = db.prepare(
        "SELECT DISTINCT b.conv, b.seq, b.at FROM bodies b JOIN convs c ON c.id = b.conv
         WHERE b.turn = ?1 AND b.role = ?2 AND b.kind = ?3 AND c.conversation_id NOT LIKE 'agent-%'
         ORDER BY b.at DESC, b.conv, b.seq",
    )?;
    let kinds = [Turn::Prompt as u8, Role::User as u8, Kind::Text as u8];
    let places = stmt.query_map(kinds, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?;
    let mut failed = None;
    let prompts = places.map_while(|place| {
        let read = place
            .map_err(anyhow::Error::from)
            .and_then(|(conv, seq)| store.spoken(conv, seq));
        match read {
            Ok(parts) => Some(
                parts
                    .iter()
                    .map(|part| part.text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Err(error) => {
                failed = Some(error);
                None
            }
        }
    });
    let choice = decide(prompts);
    failed.map_or(Ok(choice), Err)
}
