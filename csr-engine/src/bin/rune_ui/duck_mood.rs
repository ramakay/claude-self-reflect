//! The duck itself, drawn with the line of the panel's icons. Its mood is `duck_score::Mood`, from
//! stored answers only. A new mood moves it to its own pose once, on the framework's spring; then
//! nothing runs.
use super::*;
use csr_engine::companion::duck_score::Mood;
use rune::{icon, Icon};

/// Body, wing and bill are the same in each mood; the eye and what is over the head differ.
macro_rules! duck {
    ($name:literal, $mood:literal) => {
        Icon {
            name: concat!("csr-", $name),
            view: 24.,
            body: concat!(
                r#"<path fill="none" stroke="currentColor" stroke-linecap="round" "#,
                r#"stroke-linejoin="round" stroke-width="1.5" d=""#,
                "M13 8.7A4 4 0 1 0 6.4 11.7C4.8 13 4 14.4 4 15.9C4 18.6 7 20 11.6 20C17 20 20.5 17.5 20.5 12.6",
                "C18.7 14.4 15.7 14.6 13.8 13.3C12.6 12.4 12.6 10.5 13 8.7Z",
                "M5.1 7.6L2.2 8.8L5.2 10M10.4 16.4C12 17.6 14.6 17.4 16 15.8",
                $mood,
                r#""/>"#
            ),
        }
    };
}
static CALM: Icon = duck!("duck-calm", "M8.6 8.2V8.3");
static THINKING: Icon = duck!(
    "duck-thinking",
    "M8.6 7.6V7.7M15.6 5.8V5.9M18.2 4V4.1M21 5.8V5.9"
);
static HAPPY: Icon = duck!("duck-happy", "M7.7 8.6Q8.7 7.3 9.7 8.6");
static EXCITED: Icon = duck!(
    "duck-excited",
    "M7.7 8.6Q8.7 7.3 9.7 8.6M16.6 2.6V6M14.9 4.3H18.3M20.6 6.8V9M19.5 7.9H21.7"
);
static SAD: Icon = duck!("duck-sad", "M7.7 8Q8.7 9.2 9.7 8M10.3 5.8L8.6 6.3");

fn mark(mood: Mood) -> &'static Icon {
    match mood {
        Mood::Calm => &CALM,
        Mood::Thinking => &THINKING,
        Mood::Happy => &HAPPY,
        Mood::Excited => &EXCITED,
        Mood::Sad => &SAD,
    }
}
/// How far the duck stands from its middle, and how large.
fn pose(mood: Mood) -> (f32, f32) {
    match mood {
        Mood::Calm => (0., 1.),
        Mood::Thinking => (-1., 1.),
        Mood::Happy => (-2., 1.04),
        Mood::Excited => (-4., 1.1),
        Mood::Sad => (3., 0.95),
    }
}

/// The mood on show: the countdown comes before what was answered.
pub(super) fn current(s: &State, counting: bool) -> Mood {
    if counting {
        Mood::Thinking
    } else {
        s.pane.native_duck_score().mood
    }
}

pub(super) fn duck(mood: Mood, size: f32, p: Palette, reduced: bool) -> El {
    let (down, scale) = pose(mood);
    // The key has no mood in it: the same duck takes the new pose.
    let el = el()
        .key("duck-mood")
        .size(size, size)
        .offset(0., down)
        .scale(scale)
        .a11y_hidden()
        .child(
            icon(mark(mood), size).color(c(p.accent, if mood == Mood::Sad { 0.7 } else { 0.95 })),
        );
    if reduced {
        el.instant_changes()
    } else {
        el.reflow_motion(Spring::new(0.36, 0.25))
    }
}
