//! A dream's four answers, on every page that shows one, as one quiet row: a small line icon over
//! its word. The keys,
//! the words a screen reader hears and what a press does are those of the buttons they replace.
//!
//! The drawing is small and its target is not: a press is told by the terminal's cell, so a target
//! is no smaller than one row by three columns, and no gap lies between two of them.
use super::*;
use rune::{icon, Icon};
use tiles::{leading, words};

struct Act {
    key: &'static str,
    title: &'static str,
    /// The word under the icon.
    short: &'static str,
    mark: Icon,
}
static ACTS: [Act; 4] = [
    Act {
        key: "helpful",
        title: "Helpful",
        short: "Helpful",
        mark: glyph!(
            "dream-helpful",
            "M7.5 10.5V20H3.5V10.5ZM7.5 10.5L11.3 3.5Q14 3.7 14 6.4V9.5H18.4Q20.8 9.5 20.4 11.9L19.4 17.7Q19 20 16.7 20H7.5"
        ),
    },
    Act {
        key: "thought_of_it",
        title: "Considered",
        short: "Considered",
        mark: glyph!(
            "dream-considered",
            "M2.5 12Q6.5 5.5 12 5.5Q17.5 5.5 21.5 12Q17.5 18.5 12 18.5Q6.5 18.5 2.5 12ZM15 12A3 3 0 1 1 9 12A3 3 0 1 1 15 12"
        ),
    },
    Act {
        key: "not_relevant",
        title: "Not relevant",
        short: "Not relevant",
        mark: glyph!("dream-not-relevant", "M5.5 5.5L18.5 18.5M18.5 5.5L5.5 18.5"),
    },
    Act {
        key: "ask_claude",
        title: "Ask the agent",
        short: "Ask",
        mark: glyph!(
            "dream-ask",
            "M5.5 4H18.5Q21 4 21 6.5V13.5Q21 16 18.5 16H12L7.5 20.5V16H5.5Q3 16 3 13.5V6.5Q3 4 5.5 4Z"
        ),
    },
];
/// Asked, and still open for a rating: the same bubble with a tick in it.
static ASKED: Icon = glyph!(
    "dream-asked",
    "M5.5 4H18.5Q21 4 21 6.5V13.5Q21 16 18.5 16H12L7.5 20.5V16H5.5Q3 16 3 13.5V6.5Q3 4 5.5 4ZM8.4 10.2L11 12.7L15.7 7.8"
);
/// An answer that was kept.
static KEPT: Icon = glyph!("dream-kept", "M5 12.6L10 17.4L19 7");

pub(super) const ROW: f32 = 44.;
/// Three of the owner's columns: 14.6 points each.
const TOUCH: f32 = 44.;
/// Free space beside a word inside its target.
const EDGE: f32 = 6.;
const AIR: f32 = 14.;
const MARK: f32 = 16.;
const WORD: f32 = 11.;
const NOTE: f32 = 12.;
/// The note's icon and the space after it.
const NOTE_MARK: f32 = 20.;

/// The colours of the ground the row stands on.
#[derive(Clone, Copy)]
pub(super) struct Ink {
    pub rest: u32,
    /// Under the pointer or in focus.
    pub lit: u32,
    /// The question to the agent, the ring and what is done.
    pub accent: u32,
}

/// Over a picture every ink is a white one: the art under it has any colour.
pub(super) const OVER_ART: Ink = Ink {
    rest: 0xf5f6ff,
    lit: 0xffffff,
    accent: 0xffffff,
};
/// On the page's own ground.
pub(super) fn on_ground(p: Palette) -> Ink {
    Ink {
        rest: p.dim,
        lit: p.fg,
        accent: p.accent,
    }
}

/// The widths of the targets in `room`, and whether every word fits under its icon. All are as
/// wide as the widest one, else each is as wide as its own word, else there are no words.
fn widths(room: f32) -> ([f32; 4], bool) {
    let set = letters::style(WORD, 600.);
    let own = |a: &Act| (letters::width(a.short, set) + 2. * EDGE).ceil().max(TOUCH);
    let own = [&ACTS[0], &ACTS[1], &ACTS[2], &ACTS[3]].map(own);
    let widest = own.into_iter().fold(0., f32::max);
    // The first word starts at the edge of the room, and the last may end at the other.
    let span = room + 2. * EDGE;
    if widest * 4. <= span {
        // Air between the words where there is some, and no more than that: it is one row.
        ([(span / 4.).min(widest + AIR); 4], true)
    } else if own.iter().sum::<f32>() <= span {
        (own, true)
    } else {
        ([TOUCH.min(span / 4.); 4], false)
    }
}
/// Whether each icon has its word under it in a row `room` wide.
pub(super) fn named(room: f32) -> bool {
    widths(room).1
}

/// Where the row stands: what a press does there, and what its keys start with where a page has
/// more than one row.
pub(super) struct Place<'a> {
    pub prefix: &'a str,
    pub press: fn(&mut State, &serde_json::Value, &'static str),
}
pub(super) const HOME: Place = Place {
    prefix: "",
    press: |s, dream, key| s.answer_home_dream(dream, key),
};
/// Whether an element's key is one of these answers, on any page.
pub(crate) fn is_answer(key: &str) -> bool {
    let own = |a: &Act| {
        key.strip_suffix(a.key)
            .is_some_and(|before| before.is_empty() || before.starts_with("duck-"))
    };
    ACTS.iter().any(own)
}

/// Where the icon and the word under it are drawn in the target with this key.
pub(crate) fn ink_of(key: &str, [x, y, w, _]: [f32; 4]) -> [f32; 4] {
    let act = ACTS.iter().find(|a| key.ends_with(a.key));
    let word = act.map_or(0., |a| letters::width(a.short, letters::style(WORD, 600.)));
    let wide = word.max(MARK).min(w - EDGE) + 1.;
    [x + EDGE - 1., y + 6., wide, 35.]
}

/// The row, its first icon level with `x`. Without room for the words, an icon shows its word on
/// a tag while it has the focus or the pointer.
pub(super) fn row(
    s: &State,
    dream: &serde_json::Value,
    [x, y, room]: [f32; 3],
    ink: Ink,
    reduced: bool,
    place: Place,
) -> El {
    let (widths, named) = widths(room);
    let stamp = s.stamp;
    let ask_word = s
        .pane
        .native_duck_step(dream, s.now())
        .map_or("Ask", |step| step.ask_word());
    let mut row = area(x - EDGE, y, widths.iter().sum(), ROW).key("dream-actions");
    let mut left = 0.;
    for (act, wide) in ACTS.iter().zip(widths) {
        let done = ask_word != "Ask" && act.key == "ask_claude";
        // Rated a moment ago, and still open to a change of mind.
        let rated = s.rating_of(dream).is_some_and(|r| r.choice == act.key);
        let (mark, short) = match (done, rated) {
            (true, _) if matches!(ask_word, "Sent" | "Answered") => (&ASKED, ask_word),
            (true, _) => (&act.mark, ask_word),
            (_, true) => (&KEPT, act.short),
            _ => (&act.mark, act.short),
        };
        let rest = if rated {
            ink.lit
        } else if act.key == "ask_claude" {
            ink.accent
        } else {
            ink.rest
        };
        let size = if done {
            (WORD * (wide - EDGE) / letters::width(short, letters::style(WORD, 600.))).min(WORD)
        } else {
            WORD
        };
        let word = words(short, size, 600., rest)
            .group_color(c(ink.lit, 1.))
            .a11y_hidden();
        let word = if named {
            word.absolute(EDGE, 26.)
        } else {
            // Wider than its target, so it needs a ground of its own over the ring.
            let tag = letters::width(short, letters::style(WORD, 600.)) + 2. * EDGE;
            area(0., 25., tag.ceil(), 18.)
                .radius(6.)
                .fill(c(0x131821, 0.94))
                .group_opacity(0., 1.)
                .child(word.absolute(EDGE, 2.))
        };
        let (shown, press) = (dream.clone(), place.press);
        let target = area(left, 0., wide, ROW)
            .key(format!("{}{}", place.prefix, act.key))
            .role("button")
            .label(if done { ask_word } else { act.title })
            .focusable(true)
            .radius(12.)
            .continuous_corners()
            // Lights the icon and its word, by the pointer and by the focus.
            .hover_group()
            .hover_fill(c(ink.lit, 0.1))
            .press_fill(c(ink.accent, 0.3))
            .press_color(c(ink.lit, 1.))
            .focus_ring(2., -2., c(ink.accent, 1.))
            .child(
                // The drawing has a little air of its own: this sets its line level with the word.
                icon(mark, MARK)
                    .color(c(rest, 1.))
                    .group_color(c(ink.lit, 1.))
                    .absolute(EDGE - 2., 6.)
                    .a11y_hidden(),
            )
            .child(word)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    press(s, &shown, act.key)
                }
            });
        left += wide;
        row = row.child(if reduced {
            target.instant_changes()
        } else {
            target.press_scale(0.94)
        });
    }
    row
}

/// What the last press did, with a tick when it was kept. The note names the rating, and has a way
/// back from it beside it.
fn note(s: &State) -> Option<(Option<&'static Icon>, String)> {
    if let Some(rating) = &s.deck.rating {
        let act = ACTS.iter().find(|a| a.key == rating.choice)?;
        let marked = || format!("Marked {}", act.title.to_lowercase());
        // An Undo that could not be written says so, and stays there to be pressed again.
        let said = s.deck.feedback.map_or_else(marked, str::to_owned);
        return Some((Some(&KEPT), said));
    }
    let said = s.deck.feedback?;
    // Delivery words belong to the stored step's strip. After the hook clears a draft,
    // a stale press must not leave a second, contradictory delivery label behind.
    if matches!(
        said,
        "Press Enter there to send"
            | "Goes with your next message"
            | "Sent to the agent"
            | "Not confirmed"
            | "Expired. Press Ask again"
            | "No agent window"
            | "Session changed"
            | "Agent needs an answer"
            | "Agent is working"
            | "Prompt cannot be read"
            | "You have text in the prompt"
            | "Dream text cannot be typed"
    ) {
        return None;
    }
    let kept = s.deck.done.as_ref().filter(|_| crate::deck::kept(said));
    let act = kept.and_then(|(_, choice)| ACTS.iter().find(|a| a.key == choice));
    Some(match act {
        None => (None, said.to_owned()),
        Some(act) if act.key == "ask_claude" => (Some(&KEPT), said.to_owned()),
        Some(act) => (Some(&KEPT), format!("{} · {said}", act.title)),
    })
}
/// The dream whose way to the agent stands in the note's place: not one that was just rated, for
/// its Undo is in the note.
fn on_its_way(s: &State) -> Option<serde_json::Value> {
    current_home_dream(s).filter(|_| s.deck.rating.is_none())
}
/// How high the note stands in `room`; 0 without one.
pub(super) fn note_height(s: &State, room: f32) -> f32 {
    if let Some(tall) = on_its_way(s).and_then(|d| rsi::count::height(s, &d, room)) {
        return tall;
    }
    note(s).map_or(0., |(mark, said)| {
        let room = room - if mark.is_some() { NOTE_MARK } else { 0. };
        let set = letters::style(NOTE, 600.).lh(leading(NOTE));
        letters::lines(&said, set, room) as f32 * leading(NOTE)
    })
}
pub(super) fn note_line(s: &State, [x, y, room]: [f32; 3], ink: Ink) -> Option<El> {
    if let Some(way) = on_its_way(s).and_then(|d| rsi::count::strip(s, &d, [x, y, room], ink)) {
        return Some(way);
    }
    let (mark, said) = note(s)?;
    let tall = note_height(s, room);
    let at = if mark.is_some() { NOTE_MARK } else { 0. };
    let after = at + letters::width(&said, letters::style(NOTE, 600.)) + 10.;
    let mut line = area(x, y, room, tall).key("dream-note").child(
        words(said, NOTE, 600., ink.lit)
            .absolute(at, 0.)
            .size(room - at, tall)
            .wrap(),
    );
    if s.deck.rating.is_some() {
        let stamp = s.stamp;
        let wide = letters::width("Undo", letters::style(NOTE, 650.)) + 20.;
        line = line.child(
            // Taller than its word: a press is told by the terminal's row.
            area(after - 10., -7., wide.max(TOUCH), 30.)
                .key("dream-undo")
                .role("button")
                .label("Undo")
                .focusable(true)
                .radius(9.)
                .hover_fill(c(ink.lit, 0.1))
                .focus_ring(2., -2., c(ink.accent, 1.))
                .child(words("Undo", NOTE, 650., ink.accent).absolute(10., 7.))
                .on_press(move |s: &mut State| {
                    if s.stamp == stamp {
                        s.undo_rating()
                    }
                }),
        );
    }
    if let Some(mark) = mark {
        line = line.child(
            icon(mark, 14.)
                .color(c(ink.accent, 1.))
                .absolute(-1., 1.)
                .a11y_hidden(),
        );
    }
    Some(line)
}
