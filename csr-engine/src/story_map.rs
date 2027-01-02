//! Shift Map grammar parser and signature hashing for session stories.
//!
//! Pure functions only (no I/O, no DB). Splits the optional `@shifts` block
//! from Haiku's story output so prose storage, search, and recaps remain
//! unchanged while valid shift entries are parsed for grounding.

use serde::Serialize;
use sha2::{Digest, Sha256};

// Sized for four full 5-field lines (`kind|before|after|was|now`). A line is at most
// 10 (kind) + 138 (two sides at the longest measured, 69 each) + 160 (was and now at 80
// chars) + 4 pipes = 312 bytes, 313 with its newline; four of them are 1252, so the block
// cap is 1280. The line cap keeps the old 4-field line's headroom over its sides (300 held
// a 72-char claim, so sides could be 215) and swaps the claim for two sentences:
// 300 - 72 + 80 + 80 + 1 = 389, rounded to 400.
const MAX_BLOCK_BYTES: usize = 1280;
const MAX_LINE_BYTES: usize = 400;
const MAX_ENTRIES: usize = 4;
const MAX_SCOPE_CHARS: usize = 48;
const MAX_SYM_CHARS: usize = 40;
const MAX_CLAIM_CHARS: usize = 72;
/// A `was` or `now` sentence: at most this many characters and words.
const MAX_SENTENCE_CHARS: usize = 80;
const MAX_SENTENCE_WORDS: usize = 12;

pub mod derive;
pub mod ground;
pub mod likes;
pub mod store;

/// Kill switch (`CSR_NO_STORY_MAP=1`): disables `@shifts` prompt requests,
/// ledger writes, and Shift Map rendering.
pub fn story_map_disabled() -> bool {
    #[cfg(test)]
    if let Some(forced) = test_switch::forced() {
        return forced;
    }
    kill_switch_in(|name| std::env::var(name).ok())
}

/// The kill switch as `env` answers for it.
fn kill_switch_in(env: impl Fn(&str) -> Option<String>) -> bool {
    env("CSR_NO_STORY_MAP").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Kind of architecture shift entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ShiftKind {
    Shift,
    Risk,
    Decision,
    Regression,
}

impl ShiftKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shift => "shift",
            Self::Risk => "risk",
            Self::Decision => "decision",
            Self::Regression => "regression",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "shift" => Some(Self::Shift),
            "risk" => Some(Self::Risk),
            "decision" => Some(Self::Decision),
            "regression" => Some(Self::Regression),
            _ => None,
        }
    }
}

/// Connector operator between two endpoints on a side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum EdgeOp {
    #[serde(rename = "->")]
    Calls,
    #[serde(rename = "~>")]
    Flows,
    #[serde(rename = "-x->")]
    Severed,
}

impl EdgeOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Calls => "->",
            Self::Flows => "~>",
            Self::Severed => "-x->",
        }
    }
}

/// A single node endpoint: `scope[:symbol][state_mark]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Endpoint {
    pub scope: String,
    pub sym: Option<String>,
    pub mark: Option<char>,
}

impl Endpoint {
    pub fn canonical(&self) -> String {
        let mut out = self.scope.clone();
        if let Some(ref s) = self.sym {
            out.push(':');
            out.push_str(s);
        }
        if let Some(m) = self.mark {
            out.push(m);
        }
        out
    }
}

/// One side (`before` or `after`) of a shift transition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Side {
    pub from: Endpoint,
    pub edge: Option<(EdgeOp, Endpoint)>,
}

impl Side {
    /// Renders the side back to canonical grammar text with single spaces.
    pub fn canonical(&self) -> String {
        match &self.edge {
            Some((op, to)) => format!(
                "{} {} {}",
                self.from.canonical(),
                op.as_str(),
                to.canonical()
            ),
            None => self.from.canonical(),
        }
    }

    /// Returns the 1 or 2 endpoints on this side in order.
    pub fn endpoints(&self) -> Vec<&Endpoint> {
        match &self.edge {
            Some((_, to)) => vec![&self.from, to],
            None => vec![&self.from],
        }
    }
}

/// A parsed `@shifts` line: `kind|before|after|was|now`, or the older
/// `kind|before|after|claim`.
///
/// `was` is how the thing worked before the change (`None` when the line said `-`, the
/// thing is new, and for every 4-field line); `now` is how it works now (`None` only for
/// a 4-field line). `claim` is `now` for a 5-field line and the line's own claim for a
/// 4-field one, so everything that reads `claim` keeps working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShiftEntry {
    pub kind: ShiftKind,
    pub before: Option<Side>,
    pub after: Option<Side>,
    pub claim: String,
    pub was: Option<String>,
    pub now: Option<String>,
}

impl ShiftEntry {
    /// Renders an optional side to its canonical string (`"-"` when `None`).
    pub fn render_side(side: &Option<Side>) -> String {
        match side {
            Some(s) => s.canonical(),
            None => "-".to_string(),
        }
    }
}

fn is_scope_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '@' | '-')
}

fn is_sym_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.')
}

fn parse_endpoint(raw: &str) -> Option<Endpoint> {
    let s = raw.trim();
    if s.is_empty() || s == "-" {
        return None;
    }
    let (body, mark) = match s.chars().last()? {
        m @ ('+' | '~' | '-' | '!') => (&s[..s.len() - m.len_utf8()], Some(m)),
        _ => (s, None),
    };
    if body.is_empty() {
        return None;
    }
    let (scope_str, sym_opt) = match body.split_once(':') {
        Some((sc, sy)) => (sc, Some(sy)),
        None => (body, None),
    };
    let scope_len = scope_str.chars().count();
    if !(1..=MAX_SCOPE_CHARS).contains(&scope_len) || !scope_str.chars().all(is_scope_char) {
        return None;
    }
    let sym = match sym_opt {
        Some(sy) => {
            let sym_len = sy.chars().count();
            if !(1..=MAX_SYM_CHARS).contains(&sym_len) || !sy.chars().all(is_sym_char) {
                return None;
            }
            Some(sy.to_string())
        }
        None => None,
    };
    Some(Endpoint {
        scope: scope_str.to_string(),
        sym,
        mark,
    })
}

fn split_edge_op(s: &str) -> Option<(&str, EdgeOp, &str)> {
    for (pat, op) in [
        (" -x-> ", EdgeOp::Severed),
        (" -> ", EdgeOp::Calls),
        (" ~> ", EdgeOp::Flows),
    ] {
        if let Some((left, right)) = s.split_once(pat) {
            return Some((left, op, right));
        }
    }
    None
}

fn parse_side(raw: &str) -> Result<Option<Side>, ()> {
    let s = raw.trim();
    if s == "-" {
        return Ok(None);
    }
    if s.is_empty() {
        return Err(());
    }
    if let Some((left, op, right)) = split_edge_op(s) {
        let from = parse_endpoint(left).ok_or(())?;
        let to = parse_endpoint(right).ok_or(())?;
        Ok(Some(Side {
            from,
            edge: Some((op, to)),
        }))
    } else {
        let from = parse_endpoint(s).ok_or(())?;
        Ok(Some(Side { from, edge: None }))
    }
}

/// Words a cut sentence must not end on: a sentence that stops after one reads as broken.
const DANGLING_WORDS: [&str; 17] = [
    "a", "an", "the", "of", "to", "in", "on", "at", "and", "or", "with", "by", "for", "from", "as",
    "that", "is",
];

/// One `was`/`now` sentence: plain printable ASCII, whitespace collapsed, cut at a word
/// boundary to `MAX_SENTENCE_WORDS` words and `MAX_SENTENCE_CHARS` characters (never
/// mid-word, never ending on a dangling article or preposition). `None` when it is empty,
/// not printable ASCII, or the model's `-` placeholder.
fn parse_sentence(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "-" || !raw.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return None;
    }
    let mut words: Vec<&str> = Vec::new();
    let mut used = 0usize;
    for word in raw.split_whitespace() {
        let next = used + word.len() + usize::from(!words.is_empty());
        if words.len() >= MAX_SENTENCE_WORDS || next > MAX_SENTENCE_CHARS {
            while let Some(last) = words.last() {
                let bare = last.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                if DANGLING_WORDS.contains(&bare.to_ascii_lowercase().as_str()) {
                    words.pop();
                } else {
                    break;
                }
            }
            break;
        }
        words.push(word);
        used = next;
    }
    let sentence = words.join(" ");
    let sentence = sentence.trim_end_matches([',', ';', ':']).to_string();
    (!sentence.is_empty()).then_some(sentence)
}

/// Parses a single pipe-delimited shift line: `kind|before|after|was|now`, or the older
/// `kind|before|after|claim`.
///
/// `was` is `-` for a thing that is new. A sentence over 80 characters or 12 words is cut
/// at a word boundary. A pipe inside a 4-field claim makes it a 5-field line; a sixth
/// field makes the line invalid.
pub fn parse_shift_line(line: &str) -> Option<ShiftEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_LINE_BYTES {
        return None;
    }
    let mut parts = trimmed.splitn(5, '|');
    let kind = ShiftKind::parse(parts.next()?)?;
    let before = parse_side(parts.next()?).ok()?;
    let after = parse_side(parts.next()?).ok()?;
    let fourth = parts.next()?.trim();
    let fifth = parts.next().map(str::trim);

    if before.is_none() && after.is_none() {
        return None;
    }
    if let Some(now_raw) = fifth {
        if fourth.is_empty() || now_raw.contains('|') {
            return None;
        }
        let was = parse_sentence(fourth);
        if was.is_none() && fourth != "-" {
            return None;
        }
        let now = parse_sentence(now_raw)?;
        return Some(ShiftEntry {
            kind,
            before,
            after,
            claim: now.clone(),
            was,
            now: Some(now),
        });
    }
    if fourth.is_empty() || !fourth.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return None;
    }
    let claim_cut: String = fourth.chars().take(MAX_CLAIM_CHARS).collect();
    let claim = claim_cut.trim_end().to_string();
    if claim.is_empty() {
        return None;
    }
    Some(ShiftEntry {
        kind,
        before,
        after,
        claim,
        was: None,
        now: None,
    })
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if s.len() <= max_bytes {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Parses the lines following an `@shifts` sentinel.
///
/// When `cut_off` is true or the block cap (`MAX_BLOCK_BYTES`) cuts a non-whitespace tail,
/// the last non-empty line is dropped. Keeps at most 4 unique `(kind, before, after)` entries.
pub fn parse_shifts_block(block: &str, cut_off: bool) -> Vec<ShiftEntry> {
    let cap = floor_char_boundary(block, MAX_BLOCK_BYTES);
    let capped = &block[..cap];
    let block_cut_line =
        cap < block.len() && !block[cap..].trim().is_empty() && !capped.ends_with('\n');

    let mut non_empty: Vec<&str> = capped
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    if (cut_off || block_cut_line) && !non_empty.is_empty() {
        non_empty.pop();
    }

    let mut out: Vec<ShiftEntry> = Vec::with_capacity(MAX_ENTRIES);
    for line in non_empty {
        if let Some(entry) = parse_shift_line(line) {
            let dup = out.iter().any(|e| {
                e.kind == entry.kind && e.before == entry.before && e.after == entry.after
            });
            if !dup {
                out.push(entry);
                if out.len() >= MAX_ENTRIES {
                    break;
                }
            }
        }
    }
    out
}

/// Whether one line is the `@shifts` sentinel, allowing the decoration a model
/// puts around it. A line that merely mentions `@shifts` is not one.
fn is_shifts_sentinel(line: &str) -> bool {
    line.trim_end_matches(['\r', '\n'])
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '#' | '*' | '`'))
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '*' | '`'))
        .eq_ignore_ascii_case("@shifts")
}

/// Splits raw story model output into `(prose, shifts)`.
///
/// If a sentinel line is present (`@shifts`, case-insensitive, once whitespace,
/// leading `#`/`*`/`` ` `` and trailing `:`/`*`/`` ` `` are trimmed off, so
/// `@shifts:`, `**@shifts**`, `### @shifts` and `@Shifts` count), returns the prose
/// before that line (trailing whitespace trimmed) and parsed entries from the
/// remainder. If absent, returns `(raw.to_string(), vec![])` byte-for-byte.
pub fn split_story_output(raw: &str, cut_off: bool) -> (String, Vec<ShiftEntry>) {
    let mut offset = 0usize;
    for segment in raw.split_inclusive('\n') {
        if is_shifts_sentinel(segment) {
            let prose = raw[..offset].trim_end().to_string();
            let rest = &raw[offset + segment.len()..];
            return (prose, parse_shifts_block(rest, cut_off));
        }
        offset += segment.len();
    }
    (raw.to_string(), Vec::new())
}

/// Computes the 16-hex-char lowercase SHA-256 signature for deduplication:
/// `sha256(project + "|" + kind + "|" + canonical(before) + "|" + canonical(after))[0..16]`.
pub fn sig(project: &str, entry: &ShiftEntry) -> String {
    let before = ShiftEntry::render_side(&entry.before);
    let after = ShiftEntry::render_side(&entry.after);
    let input = format!("{project}|{}|{before}|{after}", entry.kind.as_str());
    let digest = Sha256::digest(input.as_bytes());
    let mut s = String::with_capacity(16);
    for b in digest.iter() {
        s.push_str(&format!("{b:02x}"));
        if s.len() >= 16 {
            break;
        }
    }
    s.truncate(16);
    s
}

/// The story prose is at most 800 characters (the compaction prompt asks for under 800), then
/// the `@shifts` line and a block of four full 5-field lines (`MAX_BLOCK_BYTES`, 1280):
/// 800 + 9 + 1280 = 2089, rounded to 2100. Was 1600, which held the 900-byte block only
/// after a prose of 700.
pub const RAW_CAP_WITH_MAP: usize = 2100;
pub const STORY_PROSE_CAP: usize = 1000;

/// Prompt continuation appended after the story prose instruction when the
/// Shift Map is enabled (`!story_map_disabled()`).
pub fn shifts_instruction() -> &'static str {
    "After the prose, if the session changed code, add a newline, the line `@shifts`, and 1 to 4 lines in this exact 5-field pipe format:\n\
kind|before|after|was|now\n\
- kind: shift | risk | decision | regression\n\
- before, after: `-` if empty, or `file[:symbol][mark]` optionally joined to a second endpoint by ` -> `, ` ~> `, or ` -x-> ` (marks: `+` added, `~` changed, `-` removed, `!` risk). Use only real file or symbol names from the session.\n\
- was: one sentence on how it worked before the change, or `-` if the thing is new.\n\
- now: one sentence on how it works now.\n\
Write was and now in Simplified Technical English: plain ASCII, no `|`, at most 80 characters and 12 words each, present tense, active voice, one fact per sentence, short common words. Name only real files or symbols from the session. Never write \"it\" or \"this\" for the thing: name it.\n\
Put `@shifts` last. Write no `@shifts` block if no code changed.\n\
Example:\n\
@shifts\n\
shift|pane.py:draw_story_map-|pane.py:shift_map_rows~|The map drew its labels at 9 to 10 px.|The map writes Before and After as text.\n\
decision|-|summarizer.rs:ground_shifts+ -> code_evolution|-|ground_shifts checks each shift against AST evolution rows."
}

/// Applies the capture cap, splits the optional `@shifts` block when `map_on`
/// is true, and caps the returned story prose at `STORY_PROSE_CAP` (1000) chars.
///
/// When `!map_on`, returns the first 1000 characters of `raw_full` unchanged
/// and an empty shift list.
pub fn finish_story_output(raw_full: &str, map_on: bool) -> (String, Vec<ShiftEntry>) {
    if !map_on {
        return (raw_full.chars().take(STORY_PROSE_CAP).collect(), Vec::new());
    }
    let mut chars = raw_full.chars();
    let raw: String = chars.by_ref().take(RAW_CAP_WITH_MAP).collect();
    let cut_off = chars.next().is_some();
    let (prose, entries) = split_story_output(&raw, cut_off);
    let prose_capped: String = prose.chars().take(STORY_PROSE_CAP).collect();
    (prose_capped, entries)
}

/// The kill switch for one test thread. Tests run side by side in one process, and the
/// environment is the process's: a test that set `CSR_NO_STORY_MAP` there turned the switch on for
/// every other test that happened to read it just then (`derive_receipt_shifts` returned nothing).
#[cfg(test)]
pub(crate) mod test_switch {
    use std::cell::Cell;

    thread_local! {
        static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
    }

    pub(super) fn forced() -> Option<bool> {
        FORCED.with(Cell::get)
    }
}
