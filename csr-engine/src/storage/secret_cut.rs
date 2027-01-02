//! A credential that lies over the cut between two stored chunks. Import scrubs a whole message
//! and then cuts it, so a kind that the release of that day did not know may stand half in one
//! chunk and half in the next, where a rule sees neither. Both are read here as one text, and
//! the bytes that the rule names go from each.

use std::ops::Range;

use super::{ChangedCell, ChangedRow};
use crate::redact::{self, Found, SecretCounts};

/// Import cuts a long message at `CHUNK_CHAR_BUDGET` bytes, less a character's rest and the white
/// space at the edges. A shorter chunk ends where its message does.
pub(super) const FULL_CHUNK: usize = crate::import::CHUNK_CHAR_BUDGET - 16;
/// How much of each side is asked first whether a credential could lie over the cut.
const EDGE: usize = 300;
/// A credential that is not over after this much text is not one.
const LONGEST: usize = 64 * 1024;

/// One chunk's text on its way through the pass.
pub(super) struct Cut {
    /// The row, with what changes in its other columns.
    row: ChangedRow,
    thread: Option<String>,
    text: String,
    may_hold: bool,
    /// What goes because of a cut, in order and apart.
    holes: Vec<Hole>,
    /// A credential that began in an earlier chunk and was not over at the end of this one: its
    /// text up to here.
    begun: String,
    /// `begun` is only a beginning so far, and nothing went from the chunks it came from.
    unsure: bool,
}

/// The chunks of a message whose rows are not decided yet: the last one, and those before it
/// that hold what may prove to be a credential.
#[derive(Default)]
pub(super) struct Run(Vec<Cut>);

impl Run {
    pub(super) fn last(&self) -> Option<&Cut> {
        self.0.last()
    }

    /// `goes_on`: `here` follows the last chunk in one message.
    pub(super) fn push(&mut self, mut here: Cut, goes_on: bool, changed: &mut Vec<ChangedRow>) {
        if let Some((last, earlier)) = self.0.split_last_mut().filter(|_| goes_on) {
            last.join(earlier, &mut here);
        }
        if !here.unsure {
            changed.extend(self.0.drain(..).filter_map(Cut::finish));
        }
        self.0.push(here);
    }

    pub(super) fn finish(self, changed: &mut Vec<ChangedRow>) {
        changed.extend(self.0.into_iter().filter_map(Cut::finish));
    }
}

struct Hole {
    at: Range<usize>,
    found: Found,
    /// The marker stands where the credential begins, once.
    marked: bool,
}

impl Cut {
    pub(super) fn new(row: ChangedRow, thread: Option<String>, text: String) -> Self {
        Self {
            row,
            thread,
            may_hold: redact::may_hold_secret(&text),
            text,
            holes: Vec::new(),
            begun: String::new(),
            unsure: false,
        }
    }

    /// Whether the message may go on in the next chunk, if that is of `thread`.
    pub(super) fn is_full(&self) -> bool {
        self.text.len() >= FULL_CHUNK
    }

    pub(super) fn is_of(&self, thread: Option<&str>) -> bool {
        self.thread.as_deref() == thread
    }

    /// Find what lies over the cut between this chunk and the `next`.
    fn join(&mut self, earlier: &mut [Self], next: &mut Self) {
        let left = std::mem::take(&mut self.begun) + &self.text;
        let from = left.len() - self.text.len();
        if from == 0 && !self.may_hold && !next.may_hold && !self.edges_may_hold(next) {
            return;
        }
        // The edges of a stored chunk are trimmed: a space may have stood at the cut.
        for gap in ["", " "] {
            let whole = format!("{left}{gap}{}", next.text);
            let right = left.len() + gap.len();
            let mut over = redact::find_secrets(&whole);
            over.retain(|found| found.read.start < left.len() && found.read.end > right);
            if over.is_empty() {
                continue;
            }
            // What the rules find on each side without the other goes in any case.
            let alone: Vec<Range<usize>> = redact::find_secrets(&left)
                .into_iter()
                .map(|found| found.value)
                .chain(
                    redact::find_secrets(&next.text)
                        .into_iter()
                        .map(|found| right + found.value.start..right + found.value.end),
                )
                .collect();
            over.retain(|found| {
                let at = &found.value;
                let known = |side: &Range<usize>| side.start <= at.start && side.end >= at.end;
                !alone.iter().any(known)
                    && (found.ended || key_goes_on(&next.text))
                    && !(gap.is_empty() && ends_at_the_cut(&whole, found, right, &alone))
            });
            if over.is_empty() {
                continue;
            }
            let mut first = left.len();
            let mut open = false;
            for mut found in over {
                for _ in 0..2 {
                    for side in &alone {
                        if side.start < found.value.end && found.value.start < side.end {
                            found.value.start = found.value.start.min(side.start);
                            found.value.end = found.value.end.max(side.end);
                        }
                    }
                }
                first = first.min(found.read.start);
                open |= found.value.end == whole.len();
                let at = found.value.clone();
                if self.unsure {
                    // The chunks that `begun` came from follow each other with no gap.
                    let mut rest = from.saturating_sub(at.start);
                    for cut in earlier.iter_mut().rev() {
                        let part = rest.min(cut.text.len());
                        if part > 0 {
                            let end = cut.text.len();
                            cut.hide(end - part..end, &found, part == rest);
                            rest -= part;
                        }
                    }
                }
                if at.start < left.len() {
                    let end = at.end.min(left.len()) - from;
                    self.hide(at.start.saturating_sub(from)..end, &found, at.start >= from);
                }
                if at.end > right {
                    let start = at.start.max(right) - right;
                    next.hide(start..at.end - right, &found, at.start >= right);
                }
            }
            if open && right - first <= LONGEST {
                next.begun = whole[first..right].to_owned();
            }
            return;
        }
        // The rule for a JWT needs all three of its parts, and the last may be a chunk away.
        if next.is_full() && next.text.bytes().all(in_a_jwt) {
            let run = left.bytes().rev().take_while(|b| in_a_jwt(*b)).count();
            let run = &left[left.len() - run..];
            if let Some(at) = run.find("eyJ").filter(|at| run.len() - at <= LONGEST) {
                next.begun = run[at..].to_owned();
                next.unsure = true;
            }
        }
    }

    fn edges_may_hold(&self, next: &Self) -> bool {
        let (a, b) = (&self.text, &next.text);
        let near = &a[a.ceil_char_boundary(a.len().saturating_sub(EDGE))..];
        let far = &b[..b.floor_char_boundary(EDGE)];
        ["", " "]
            .iter()
            .any(|gap| redact::may_hold_secret(&format!("{near}{gap}{far}")))
    }

    fn hide(&mut self, at: Range<usize>, found: &Found, marked: bool) {
        let mut hole = Hole {
            at,
            found: found.clone(),
            marked,
        };
        self.holes.retain(|other| {
            let apart = other.at.end <= hole.at.start || hole.at.end <= other.at.start;
            if !apart {
                hole.at = other.at.start.min(hole.at.start)..other.at.end.max(hole.at.end);
                hole.marked |= other.marked;
            }
            apart
        });
        self.holes.push(hole);
        self.holes.sort_by_key(|hole| hole.at.start);
    }

    /// The row with all that changes in it, if anything does.
    pub(super) fn finish(self) -> Option<ChangedRow> {
        let mut row = self.row;
        if self.may_hold || !self.holes.is_empty() {
            let (mut next, mut hits, mut at) = (String::new(), SecretCounts::default(), 0);
            for hole in &self.holes {
                let before = &self.text[at..hole.at.start];
                next.push_str(&redact::redact_secrets_counted(before, &mut hits));
                if hole.marked {
                    next.push_str(&hole.found.marker());
                    hits.add(&hole.found.count());
                }
                at = hole.at.end;
            }
            next.push_str(&redact::redact_secrets_counted(&self.text[at..], &mut hits));
            if let Some(hole) = self.holes.first() {
                next = next.trim().to_owned();
                // A chunk is never left empty.
                if next.is_empty() {
                    next = hole.found.marker();
                }
            }
            if next != self.text {
                row.cells.push(ChangedCell {
                    column: "content",
                    old: self.text,
                    next,
                    hits,
                });
            }
        }
        (!row.cells.is_empty()).then_some(row)
    }
}

fn in_a_jwt(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"_-.".contains(&b)
}

/// Whether what a rule found in two chunks with no gap is two things: a value that ended with
/// its chunk, and what stood after a space or a new line that was trimmed.
fn ends_at_the_cut(whole: &str, found: &Found, cut: usize, alone: &[Range<usize>]) -> bool {
    let at = &found.value;
    if at.start >= cut || at.end <= cut {
        return false;
    }
    let (before, after) = (&whole[at.start..cut], &whole[cut..at.end]);
    // `TIMEOUT=30`. In base64, nothing but `=` follows a `=`.
    let setting = after.split_once('=').is_some_and(|(name, value)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && value.starts_with(|c: char| c != '=')
    });
    // `MAX_TOKENS=16384`
    let number = before.len() <= 6 && before.bytes().all(|b| b.is_ascii_digit());
    // A password may be made of words and years: there, a word too many goes rather than one too
    // few. In a link that can be a port, `localhost:3000`, before a chunk that opens `ops@`.
    let name = whole[found.read.start..at.start].to_ascii_lowercase();
    let (password, link) = (name.contains("passw"), name.contains("://"));
    let whole_before = |side: &Range<usize>| side.start <= at.start && side.end == cut;
    let over = number || is_word(before) || alone.iter().any(whole_before);
    !link && (setting || (!password && is_word(after) && over))
}

/// `hello`, `Then,`, `2026`: not the rest of a credential.
fn is_word(piece: &str) -> bool {
    let word = piece.trim_matches(|c: char| c.is_ascii_punctuation());
    let rest = word.get(1..).unwrap_or("");
    let letters = word.bytes().all(|b| b.is_ascii_alphabetic());
    let one_case = rest.bytes().all(|b| b.is_ascii_lowercase())
        || word.bytes().all(|b| b.is_ascii_uppercase());
    (word.len() <= 20 && letters && one_case)
        || (word.len() <= 4 && word.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether a chunk opens inside the body of a private key, or in the BEGIN line before it. A text
/// that only names that line goes on in words.
fn key_goes_on(text: &str) -> bool {
    // `Version: GnuPG v2`, `Proc-Type: 4,ENCRYPTED`
    let body = text.lines().filter(|line| !line.contains(": "));
    body.flat_map(str::split_whitespace).take(6).any(|line| {
        line.len() >= 32
            && line
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=\\".contains(&b))
    })
}
