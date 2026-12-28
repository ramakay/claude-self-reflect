//! A dream's way to the agent, as a strip under the dream: the countdown with its Cancel, the note
//! that this is new, then one line on what came of it. The words are the pane's (`DuckStep`); a
//! strip draws them and takes the press.
use super::*;
use csr_engine::companion::duck_words::DuckStep;
use dream_actions::Ink;
use rune::{icon, Icon};
use tiles::{leading, words};

/// The countdown's row and the buttons in it: tall enough for a finger and for two terminal rows.
pub(super) const ROW: f32 = 44.;
/// Between the note's words, the countdown and the note's buttons: Cancel is not "Keep on".
const AIR: f32 = 8.;
/// Under this width the dream stands on a small tile. The note leaves the countdown to the Duck
/// card above it there, or its buttons would lie on the question.
const TILE: f32 = 260.;
const CANCEL: f32 = 84.;
const RING: f32 = 28.;
const TYPE: f32 = 13.;
const SMALL: f32 = 12.;
const COUNT: f32 = 5.;
/// The most lines of an agent's reason.
const LINES: usize = 3;

pub(super) const NOTE: &str =
    "New: dreams go to your agent by themselves, after 5 seconds or with your next message.";

static SENT: Icon = glyph!("duck-sent", "M5 12.6L10 17.4L19 7");

/// What the strip of a dream holds now. None: no strip.
enum Strip {
    /// The one-time note, with the row of a dream on its way when there is one.
    Note(Option<Option<f32>>),
    /// On its way, with a Cancel: the seconds left, or none when it goes with the next message.
    Going(Option<f32>),
    Line {
        text: String,
        done: bool,
    },
}

pub(super) fn step_line(step: &DuckStep) -> String {
    match step {
        DuckStep::Waiting(why) => (*why).to_owned(),
        DuckStep::Counting(left) => format!("Sending to the agent in {}", shown_second(*left)),
        DuckStep::Handed => "Goes with your next message".into(),
        DuckStep::InPrompt => "Press Enter there to send".into(),
        DuckStep::Expired => "Expired. Press Ask again".into(),
        DuckStep::Cancelled => "Not sent. The dream stays open.".into(),
        DuckStep::Gone => "It had already gone".into(),
        DuckStep::Sent => "Sent to the agent".into(),
        DuckStep::Unsure => "Look at the prompt, or press Ask again".into(),
        DuckStep::Answered {
            verdict,
            reason,
            changed,
        } => {
            let receipt = if *changed { ", with a change" } else { "" };
            format!("Your agent: {verdict}{receipt}. {reason}")
        }
    }
}
/// The dreams on Home that wait: nobody has sent them, and nobody has answered them. The Duck card
/// and the Dreamer's count by this one rule.
pub(in super::super) fn waiting(s: &State) -> impl Iterator<Item = &serde_json::Value> {
    s.waiting.iter().filter(|dream| {
        let step = s.pane.native_duck_step(dream, s.now());
        !step.is_some_and(|step| is_out(&step))
    })
}
/// The agent has it, with a confirmed delivery or verdict.
pub(super) fn is_out(step: &DuckStep) -> bool {
    use DuckStep::*;
    matches!(step, Sent | Gone | Answered { .. })
}
/// 5 in the first second and 1 in the last; 0 only once it is over.
fn shown_second(left: f64) -> u32 {
    left.ceil().clamp(0., f64::from(COUNT)) as u32
}

fn strip_of(s: &State, dream: &serde_json::Value) -> Option<Strip> {
    let step = s.pane.native_duck_step(dream, s.now())?;
    if s.pane.native_duck_note() && matches!(step, DuckStep::Counting(_) | DuckStep::Waiting(_)) {
        let left = match step {
            DuckStep::Counting(left) => Some(Some(left as f32)),
            DuckStep::Handed => Some(None),
            _ => None,
        };
        return Some(Strip::Note(left));
    }
    // What a press on an answer came to stands there already.
    let pressed = s.deck.feedback.is_some();
    Some(match step {
        DuckStep::Counting(left) => Strip::Going(Some(left as f32)),
        DuckStep::Handed => Strip::Going(None),
        DuckStep::Cancelled | DuckStep::Waiting(_) if pressed => return None,
        _ => Strip::Line {
            text: step_line(&step),
            done: matches!(step, DuckStep::Sent | DuckStep::Answered { .. }),
        },
    })
}

/// Whether the dream's own card on Home, `w` wide, is on the screen and says how far this dream is.
/// The Duck's card then does not say it too.
pub(super) fn on_dream_card(s: &State, dream: &serde_json::Value, w: f32) -> bool {
    let shown = current_home_dream(s).is_some_and(|d| d["id"] == dream["id"]);
    if !shown || !s.dream_seen || s.deck.rating.is_some() {
        return false;
    }
    match strip_of(s, dream) {
        // The older looks set it on a small tile.
        Some(Strip::Note(_)) => s.look.soft() && tiles::answers_room(s, w) >= TILE,
        strip => strip.is_some(),
    }
}

fn line_height(text: &str, room: f32, size: f32) -> f32 {
    let set = letters::style(size, 600.).lh(leading(size));
    letters::lines(text, set, room).min(LINES) as f32 * leading(size)
}
const MARK: f32 = 20.;

/// How high the strip of this dream stands in `room`. None: it has none.
pub(in super::super) fn height(s: &State, dream: &serde_json::Value, room: f32) -> Option<f32> {
    Some(match strip_of(s, dream)? {
        Strip::Note(left) => {
            let count = left.filter(|_| room >= TILE).map_or(0., |_| AIR + ROW);
            line_height(NOTE, room, SMALL) + count + AIR + ROW
        }
        Strip::Going(left) => {
            ROW + if left.is_none() {
                queue_reason(s).map_or(0., |reason| line_height(reason, room, SMALL))
            } else {
                0.
            }
        }
        Strip::Line { text, done } => {
            line_height(&text, room - if done { MARK } else { 0. }, SMALL).max(leading(SMALL))
        }
    })
}

impl State {
    /// Whether the page on the screen shows a dream's countdown: Home, the Duck page, or the
    /// Dreams page at the dream that would go. Only then may one run.
    pub(crate) fn duck_in_view(&self) -> bool {
        let covered = self.expanded.is_some()
            || self.full_page
            || self.menu_open
            || self.roster_open
            || self.help_open
            || self.summary.is_some()
            || self.pane.editing_goal()
            || self.pane.click_target(0, 0)["popup"] == true;
        if covered {
            return false;
        }
        if self.evidence.is_some() {
            return true;
        }
        match self.deck.current() {
            Some(shown) => {
                let next = self.pane.native_duck_next();
                next.is_some_and(|dream| dream["id"] == shown["id"])
            }
            None => self.active() == 0,
        }
    }
}

/// A press in a strip.
fn press(
    s: &State,
    [x, y, w]: [f32; 3],
    key: &'static str,
    title: &str,
    (ink, fill): (u32, u32),
    accent: u32,
    act: impl Fn(&mut State) + 'static,
) -> El {
    let stamp = s.stamp;
    area(x, y, w, ROW)
        .key(key)
        .role("button")
        .label(title)
        .focusable(true)
        .radius(12.)
        .continuous_corners()
        .center()
        .fill(c(fill, 0.16))
        .hover_fill(c(fill, 0.28))
        .press_fill(c(accent, 0.4))
        .focus_ring(2., -2., c(accent, 1.))
        .child(words(title, TYPE, 650., ink))
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                act(s)
            }
        })
}

fn cancel(s: &State, dream: &serde_json::Value, at: [f32; 3], ink: Ink) -> El {
    let id = dream["id"].as_str().unwrap_or_default().to_owned();
    press(
        s,
        at,
        "duck-cancel",
        "Cancel",
        (ink.lit, ink.lit),
        ink.accent,
        move |s| {
            s.deck.feedback =
                (!s.pane.native_duck_cancel(&id)).then_some("Delivery already started");
            s.draw("duck mode");
        },
    )
}

/// The second in a ring that empties, drawn as dots so that no picture is made for it.
fn ring(left: f32, ink: Ink) -> El {
    const DOTS: usize = 20;
    let lit = (left / COUNT * DOTS as f32).ceil() as usize;
    let r = RING / 2. - 1.5;
    let mut ring = el().size(RING, RING).a11y_hidden();
    for i in 0..DOTS {
        let a = std::f32::consts::TAU * i as f32 / DOTS as f32 - std::f32::consts::FRAC_PI_2;
        let on = i < lit;
        ring = ring.child(
            area(
                RING / 2. + r * a.cos() - 1.5,
                RING / 2. + r * a.sin() - 1.5,
                3.,
                3.,
            )
            .radius(1.5)
            .fill(c(
                if on { ink.accent } else { ink.rest },
                if on { 1. } else { 0.3 },
            )),
        );
    }
    let second = shown_second(f64::from(left)).to_string();
    let wide = letters::width(&second, letters::style(TYPE, 700.));
    ring.child(
        words(second, TYPE, 700., ink.lit)
            .absolute((RING - wide) / 2., (RING - leading(TYPE)) / 2.),
    )
}

/// The row of a dream on its way: the ring while it counts, the words, and Cancel to the right
/// edge.
pub(super) fn count_row(
    s: &State,
    dream: &serde_json::Value,
    left: Option<f32>,
    [x, y, room]: [f32; 3],
    ink: Ink,
) -> El {
    let says = step_line(&match left {
        Some(left) => DuckStep::Counting(f64::from(left)),
        None => DuckStep::Handed,
    });
    let at = if left.is_some() { RING + 8. } else { 0. };
    let text = room - at - CANCEL - 8.;
    let set = letters::style(TYPE, 600.).lh(leading(TYPE));
    let tall = letters::lines(&says, set, text).min(2) as f32 * leading(TYPE);
    area(x, y, room, ROW)
        .key("duck-count")
        .children(left.map(|left| ring(left, ink).absolute(0., (ROW - RING) / 2.)))
        .child(
            words(says, TYPE, 600., ink.lit)
                .absolute(at, (ROW - tall) / 2.)
                .size(text, tall)
                .wrap()
                .max_lines(2),
        )
        .child(cancel(s, dream, [room - CANCEL, 0., CANCEL], ink))
}

fn queue_reason(s: &State) -> Option<&'static str> {
    s.deck.feedback.filter(|reason| {
        matches!(
            *reason,
            "No agent window"
                | "Session changed"
                | "Agent needs an answer"
                | "Agent is working"
                | "Prompt cannot be read"
                | "You have text in the prompt"
                | "Dream text cannot be typed"
        )
    })
}

pub(in super::super) fn strip(
    s: &State,
    dream: &serde_json::Value,
    [x, y, room]: [f32; 3],
    ink: Ink,
) -> Option<El> {
    let tall = height(s, dream, room)?;
    Some(match strip_of(s, dream)? {
        Strip::Going(left) => {
            let row = count_row(s, dream, left, [0., 0., room], ink);
            let reason = left.is_none().then(|| queue_reason(s)).flatten();
            area(x, y, room, tall)
                .child(row)
                .children(reason.map(|reason| {
                    words(reason, SMALL, 600., ink.rest)
                        .absolute(0., ROW)
                        .size(room, tall - ROW)
                        .wrap()
                }))
        }
        Strip::Note(left) => {
            let left = left.filter(|_| room >= TILE);
            let text = line_height(NOTE, room, SMALL);
            let under = text + left.map_or(0., |_| AIR + ROW) + AIR;
            let half = (room - 8.) / 2.;
            let off = |s: &mut State| {
                let kept = s.pane.native_duck_set_auto(false);
                s.deck.feedback = Some(if kept {
                    "Off. Press Ask to send a dream."
                } else {
                    "Could not be saved"
                });
                s.draw("duck mode");
            };
            let on = |s: &mut State| {
                if !s.pane.native_duck_told() {
                    s.deck.feedback = Some("Could not be saved");
                }
                s.draw("duck mode");
            };
            let inks = (ink.lit, ink.lit);
            area(x, y, room, tall)
                .key("duck-note")
                .child(words(NOTE, SMALL, 600., ink.lit).size(room, text).wrap())
                .children(left.map(|left| count_row(s, dream, left, [0., text + AIR, room], ink)))
                .child(press(
                    s,
                    [0., under, half],
                    "duck-off",
                    "Turn off",
                    inks,
                    ink.accent,
                    off,
                ))
                .child(press(
                    s,
                    [half + 8., under, half],
                    "duck-keep",
                    "Keep on",
                    inks,
                    ink.accent,
                    on,
                ))
        }
        Strip::Line { text, done } => {
            let at = if done { MARK } else { 0. };
            let color = if done { ink.lit } else { ink.rest };
            let mut row = area(x, y, room, tall).key("duck-line").child(
                words(text, SMALL, 600., color)
                    .absolute(at, 0.)
                    .size(room - at, tall)
                    .wrap()
                    .max_lines(LINES),
            );
            if done {
                let mark = icon(&SENT, 14.).color(c(ink.accent, 1.));
                row = row.child(mark.absolute(-1., 1.).a11y_hidden());
            }
            row
        }
    })
}

/// The strip in the Dreams page's own flow of cards.
pub(in super::super) fn on_page(
    s: &State,
    dream: &serde_json::Value,
    w: f32,
    p: Palette,
) -> Option<El> {
    let tall = height(s, dream, w)?;
    let ink = Ink {
        rest: p.dim,
        lit: p.fg,
        accent: p.accent,
    };
    Some(el().size(w, tall).child(strip(s, dream, [0., 0., w], ink)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unconfirmed_dream_still_waits_for_review() {
        assert!(!is_out(&DuckStep::Unsure));
        assert!(is_out(&DuckStep::Sent));
    }

    #[test]
    fn the_seconds_run_from_five_to_one() {
        let shown: Vec<_> = [5., 4.99, 4., 3.2, 0.1, 0.].map(shown_second).into();
        assert_eq!(shown, [5, 5, 4, 4, 1, 0]);
        assert_eq!(
            step_line(&DuckStep::Counting(4.2)),
            "Sending to the agent in 5"
        );
    }

    #[test]
    fn an_agent_s_answer_is_named_as_the_agent_s() {
        let step = DuckStep::Answered {
            verdict: "already done",
            reason: "The notes do it since Dec 24.".into(),
            changed: false,
        };
        let line = step_line(&step);
        assert_eq!(
            line,
            "Your agent: already done. The notes do it since Dec 24."
        );
    }
}
