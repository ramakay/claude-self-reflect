//! Terminal-capture replay: text that is a screen recorder's frames, not
//! anything anyone said.
//!
//! A script that polls a terminal pane (a tmux `capture-pane` loop, a TUI
//! test harness) prints one line per frame: a frame index and timestamp, the
//! prompt line as it was typed so far, and whatever the status line showed.
//! The same words come back on every frame, each a longer prefix of the last
//! (`❯ why did we d`, `❯ why did we dr`, ...), and the spinner rows
//! (`✶ Twisting… (running UserPromptSubmit hooks… 5/6 · 0s)`) repeat between
//! them. Such text matches a typed question better than the answer does and
//! carries no answer. The rule reads the text alone.
//!
//! It fires only when the text is frames and nothing else: at least
//! [`MIN_FRAMES`] frame segments, and no other segment but a first or last one
//! cut mid-line by the chunk boundary. A test result, an error, an answer or
//! any other substantive line disqualifies it, as does a chunk that holds one
//! prompt line or one status line among real content. Search uses it to
//! re-order only; import never drops on it.

use std::sync::LazyLock;

use regex::Regex;

/// Fewest frame segments a replay holds. A handful of prompt lines in a pasted
/// shell session stays under it.
const MIN_FRAMES: usize = 6;

/// Frame index and timestamp a recorder prepends: `24 20.706 9 ` or `154 10 `.
static FRAME_INDEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+(?: \d+(?:\.\d+)?){1,2}(?: |$)").expect("frame index regex"));

/// A TUI spinner row: a spinner glyph, a gerund and an ellipsis, optionally
/// with the elapsed time and effort or hook progress in parentheses.
static SPINNER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[\u{00b7}\u{2722}\u{2733}\u{2736}\u{273b}\u{273d}\u{2726}*]\s+\p{L}+\u{2026}(?:\s*\(.*\))?$")
        .expect("spinner regex")
});

/// A run of the Claude Code logo glyphs. A progress bar (`████████`) is a run
/// of the same block glyph; the logo mixes in the half and corner blocks.
static LOGO_RUN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\u{2590}\u{259b}\u{259c}\u{259d}\u{2598}\u{2588}\u{2580}\u{258c}]{3,}")
        .expect("logo regex")
});

/// The banner's model and plan line (`Opus 5.5 with medium effort · Claude Max`).
/// A banner is a recognisable structure only when this line is in the text.
static MODEL_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bwith \w+ effort \u{00b7} Claude\b").expect("model line regex"));

/// Version and working-directory lines of the banner.
static BANNER_TEXT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:Claude Code v\d|\bwith \w+ effort \u{00b7} Claude\b|~/\S*\s+\u{00b7}\s+/\w+$)")
        .expect("banner text regex")
});

/// Whether `line` is a line of the start banner: its logo glyphs (a run that
/// is not a single repeated block), its version, model or directory line.
fn is_banner_line(line: &str) -> bool {
    BANNER_TEXT.is_match(line)
        || LOGO_RUN
            .find_iter(line)
            .any(|run| run.as_str().chars().any(|c| c != '\u{2588}'))
}

/// Other TUI chrome that repeats on every frame.
static CHROME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:Showing detailed transcript\b|\? for shortcuts|\u{23f5}\u{23f5}\s)")
        .expect("chrome regex")
});

#[derive(Clone, Copy, PartialEq, Eq)]
enum Segment {
    Frame,
    Banner,
    Other,
}

/// Longest a first or last segment can be and still be the remnant of a frame
/// the chunk boundary cut.
const MAX_CUT_REMNANT_CHARS: usize = 20;

/// Whether `text` is terminal-capture frames (keystroke replay, spinner and
/// status rows, the start banner) and nothing else, so it carries no answer.
pub fn is_terminal_replay(text: &str) -> bool {
    let has_model_line = MODEL_LINE.is_match(text);
    let segments = segments(text, has_model_line);
    if segments.len() < 2 {
        return false;
    }
    let frames = segments
        .iter()
        .filter(|(kind, _)| *kind == Segment::Frame)
        .count();
    let banners = segments
        .iter()
        .filter(|(kind, _)| *kind == Segment::Banner)
        .count();
    let prompts: Vec<&str> = segments
        .iter()
        .filter_map(|(kind, rest)| {
            (*kind == Segment::Frame)
                .then(|| rest.strip_prefix('\u{276f}').map(str::trim))
                .flatten()
        })
        .collect();
    let last = segments.len() - 1;
    let only_cut_remnants = segments
        .iter()
        .enumerate()
        .filter(|(_, (kind, _))| *kind == Segment::Other)
        .all(|(at, (_, rest))| (at == 0 || at == last) && is_cut_remnant(rest, &prompts));
    only_cut_remnants && (frames + banners >= MIN_FRAMES || banners >= 2)
}

/// A first or last segment the chunk boundary cut: part of a prompt line the
/// frames repeat, or a few characters of a frame index.
fn is_cut_remnant(rest: &str, prompts: &[&str]) -> bool {
    rest.chars().count() <= MAX_CUT_REMNANT_CHARS
        && rest
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ' ')
        || prompts.iter().any(|prompt| prompt.contains(rest))
}

/// Classify every `" | "`-joined segment of every line.
fn segments(text: &str, has_model_line: bool) -> Vec<(Segment, String)> {
    let mut parsed: Vec<(bool, String)> = Vec::new();
    for line in text.lines() {
        for piece in line.split(" | ") {
            // A line cut at a separator leaves a dangling `|`.
            let piece = piece.trim().trim_end_matches('|').trim();
            if piece.is_empty() {
                continue;
            }
            match FRAME_INDEX.find(piece) {
                Some(index) => parsed.push((true, piece[index.end()..].trim().to_string())),
                None => parsed.push((false, piece.to_string())),
            }
        }
    }
    let prompt_text: Vec<Option<&str>> = parsed
        .iter()
        .map(|(_, rest)| rest.strip_prefix('\u{276f}').map(str::trim))
        .collect();
    parsed
        .iter()
        .enumerate()
        .map(|(at, (indexed, rest))| {
            let kind = if rest.is_empty()
                || rest == "\u{276f}"
                || SPINNER.is_match(rest)
                || CHROME.is_match(rest)
            {
                Segment::Frame
            } else if has_model_line && is_banner_line(rest) {
                Segment::Banner
            } else if prompt_text[at].is_some() && (*indexed || grows(&prompt_text, at)) {
                Segment::Frame
            } else {
                Segment::Other
            };
            (kind, rest.clone())
        })
        .collect()
}

/// Whether the prompt segment at `at` is a prefix of the nearest prompt segment
/// before or after it (or equal to it): the same line typed out over frames.
fn grows(prompts: &[Option<&str>], at: usize) -> bool {
    let Some(this) = prompts[at] else {
        return false;
    };
    let related = |other: Option<&str>| {
        other.is_some_and(|other| {
            !this.is_empty() && (other.starts_with(this) || this.starts_with(other))
        })
    };
    let before = prompts[..at].iter().rev().find_map(|prompt| *prompt);
    let after = prompts[at + 1..].iter().find_map(|prompt| *prompt);
    related(before) || related(after)
}
