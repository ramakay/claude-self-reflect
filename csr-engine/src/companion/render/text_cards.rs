//! The text pane's dashboard as cards: what a terminal that draws no pictures shows (macOS
//! Terminal.app, also under herdr, or `CSR_COMPANION_PIXELS=0`). The rows are the instrument's text
//! rows. Laid out from the top, each card's title is bold and a blank row parts it from the card
//! above while there is room; a full pane loses no row to the parting. A popup or a page keeps its
//! place right above the keys.
use super::instrument::{CONFUSED_TITLE, LOST_TITLE, SHOULD_BE_TITLE};
use std::collections::BTreeMap;

const BOLD_ON: &str = "\x1b[1m";
/// Normal intensity, not a full reset: the row keeps its ground and ink.
const BOLD_OFF: &str = "\x1b[22m";

/// Card titles that fill their rows. A narrow pane wraps one over several rows.
fn titles() -> [&'static str; 6] {
    [
        LOST_TITLE,
        CONFUSED_TITLE,
        SHOULD_BE_TITLE,
        crate::companion::same_page::TITLE,
        "Earlier here",
        "Try a question",
    ]
}
/// Rows that open a card by their first words; the words after them are the card's own.
const LEADS: [&str; 2] = ["Last time here · ", "Story · "];
/// The first row of the figure's facts, the dashboard's last card. It has no title.
const FIGURE: [&str; 3] = ["CTX ", "7D ", "CSR cost:"];

/// The rows a title that starts at `at` spans, or None when no title starts there.
fn title_rows(rows: &[String], at: usize) -> Option<usize> {
    let first = rows[at].trim();
    if first.is_empty() {
        return None;
    }
    if LEADS.iter().any(|lead| rows[at].starts_with(lead)) {
        return Some(1);
    }
    titles().into_iter().find_map(|title| {
        let mut joined = String::new();
        for (n, row) in rows[at..].iter().enumerate() {
            if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(row.trim());
            if joined == title {
                return Some(n + 1);
            }
            if !title.starts_with(&joined) {
                return None;
            }
        }
        None
    })
}

/// Lay `out` out in the `room` rows above the keys. The dashboard reads as cards from the top
/// row; anything else (a popup, a page) sits right above the keys as it always has. Returns the
/// row each old row moved to.
pub fn place(out: &mut Vec<String>, room: usize, dashboard: bool) -> Vec<usize> {
    let mut spare = room.saturating_sub(out.len());
    if !dashboard {
        let moved = (spare..spare + out.len()).collect();
        out.splice(0..0, std::iter::repeat_n(String::new(), spare));
        return moved;
    }
    let mut laid = Vec::with_capacity(room);
    let mut moved = Vec::with_capacity(out.len());
    let mut bold = 0;
    let mut figure = false;
    for (at, row) in out.iter().enumerate() {
        let title = title_rows(out, at).filter(|_| bold == 0);
        let facts = !figure && FIGURE.iter().any(|lead| row.starts_with(lead));
        figure |= facts;
        if (title.is_some() || facts) && at > 0 && spare > 0 {
            laid.push(String::new());
            spare -= 1;
        }
        bold = bold.max(title.unwrap_or(0));
        moved.push(laid.len());
        if bold > 0 {
            laid.push(format!("{BOLD_ON}{row}{BOLD_OFF}"));
            bold -= 1;
        } else {
            laid.push(row.clone());
        }
    }
    *out = laid;
    moved
}

/// Rows keyed as they were drawn before `place`, keyed where they are now. A row past the laid
/// out ones (none should be) moves as the last one did.
pub fn remap<T>(rows: BTreeMap<usize, T>, moved: &[usize]) -> BTreeMap<usize, T> {
    let past = moved.last().map_or(0, |last| last + 1 - moved.len());
    rows.into_iter()
        .map(|(row, value)| (moved.get(row).copied().unwrap_or(row + past), value))
        .collect()
}

/// The terminal cells a row occupies after ignoring its styling escapes.
pub fn width(line: &str) -> usize {
    if !line.contains('\x1b') {
        return ratatui::text::Span::raw(line).width();
    }
    let mut visible = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            visible.push(c);
        }
    }
    ratatui::text::Span::raw(visible).width()
}
