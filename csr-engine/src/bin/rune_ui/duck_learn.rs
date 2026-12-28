//! What the dreamer changed about its own questions, on the Duck page: the trial that runs, what
//! was kept, what was undone, and a button that takes a change back.
use super::*;
use csr_engine::companion::brief::dream_rules::Line;
use tiles::{leading, words};

const PADDING: f32 = 16.;
const TYPE: f32 = 13.;
const UNDO: f32 = 74.;
const NONE: &str =
    "Nothing yet. After eight answers with a reason it may try one change, and keeps it only if more dreams are accepted.";

/// The card and its height.
pub(super) fn card(s: &State, w: f32, p: Palette, reduced: bool) -> (El, f32) {
    let lines = s.pane.native_duck_learned();
    let inner = w - 2. * PADDING;
    let set = letters::style(TYPE, 550.).lh(leading(TYPE));
    let tall = |text: &str, room: f32| letters::lines(text, set, room) as f32 * leading(TYPE);
    let mut y = 41.;
    let mut body = el();
    if lines.is_empty() {
        let h = tall(NONE, inner);
        body = body.child(
            words(NONE, TYPE, 550., p.dim)
                .absolute(PADDING, y)
                .size(inner, h)
                .wrap(),
        );
        y += h + 8.;
    }
    for (i, line) in lines.iter().enumerate() {
        let room = inner - if line.undo.is_some() { UNDO + 10. } else { 0. };
        let h = tall(&line.text, room).max(if line.undo.is_some() { 44. } else { 0. });
        let ink = if i == 0 { p.fg } else { p.dim };
        body = body.child(
            words(line.text.clone(), TYPE, 550., ink)
                .absolute(PADDING, y)
                .size(room, h)
                .wrap(),
        );
        if line.undo.is_some() {
            body = body.child(undo(s, line, i, p, reduced).absolute(w - PADDING - UNDO, y));
        }
        y += h + 8.;
    }
    let h = y + PADDING - 8.;
    let card = face(w, h, p)
        .key("duck-learned")
        .child(
            styled_label("What it changed about itself", typeface::HEADING, p.fg)
                .absolute(PADDING, 13.),
        )
        .child(body);
    (card, h)
}

fn undo(s: &State, line: &Line, i: usize, p: Palette, reduced: bool) -> El {
    let stamp = s.stamp;
    let rule = line.undo.clone();
    let look = el().size(UNDO, 44.).radius(12.).fill(c(p.chip, 0.48));
    button(look, &format!("Undo. {}", line.text), p, reduced)
        .key(format!("duck-undo-{i}"))
        .center()
        .child(styled_label("Undo", typeface::ACTION, p.accent))
        .on_press(move |s: &mut State| {
            if s.stamp != stamp || s.evidence.is_none() {
                return;
            }
            let done = rule
                .as_ref()
                .is_some_and(|rule| s.pane.native_duck_undo(rule));
            s.notice = Some(if done {
                "Undone"
            } else {
                "This could not be undone"
            });
            s.draw("duck mode");
        })
}
