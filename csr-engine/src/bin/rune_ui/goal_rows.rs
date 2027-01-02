//! One goal as a row: on the left the owner's yes, on the right its words. Two targets side by
//! side, never one over the other. The circle answers and the words open the goal's page.
//!
//! Each target names its goal and what it asks for, not the frame it was drawn in: a redraw
//! between press and release loses nothing, and a second press on an old picture cannot take the
//! first one back.
use super::*;
use csr_engine::bridge::goals::{receipt::Status, store::Goal};
use csr_engine::companion::goal_yes::{Answer, GoalRow};
use rune::{col, icon, row, Icon};
use tiles::words;

/// The circle's column. A press is told by the terminal's cell, about 15 by 33 points here, so
/// a target holds the middle of at least one cell when it is no smaller than that.
pub(super) const TOUCH: f32 = 54.;
pub(super) const ROW: f32 = 44.;
/// The line under a title.
pub(super) const STATE: f32 = 17.;
const SMALL: f32 = 22.;
const EDGE: f32 = 4.;

static TICK: Icon = Icon {
    name: "csr-goal-tick",
    view: 24.,
    body: r#"<path fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="3" d="M5.5 12.6L10 17L18.5 7.4"/>"#,
};

/// What the last check says. It has a line of its own: the circle is the owner's.
pub(super) fn check(goal: &Goal) -> &'static str {
    match goal.status {
        Status::Met => "Passed",
        Status::NotMet => "Failed",
        Status::Unknown => "Not checked yet",
    }
}

fn face(on: bool, size: f32, p: Palette) -> El {
    let cup = area(0., 0., size, size).radius(size / 2.);
    if !on {
        return soft::sunk(cup, p).border(1.5, c(p.dim, 0.8));
    }
    let tick = size * 0.7;
    cup.fill(c(soft::TANGERINE, 1.)).child(
        icon(&TICK, tick)
            .color(c(0xffffff, 1.))
            .absolute((size - tick) / 2., (size - tick) / 2.),
    )
}

/// The circle, `size` wide, in a column of `[w, h]`: all of it is the target, but for the card's
/// own edge. One press accepts, the next takes it back.
pub(super) fn yes(goal: &GoalRow, size: f32, [w, h]: [f32; 2], at: [f32; 2], p: Palette) -> El {
    let (id, revision, on) = (goal.goal.id, goal.goal.revision, goal.accepted);
    let answer = if on { Answer::Undo } else { Answer::Accept };
    let title = tiles::unmarked(&goal.goal.title);
    let target = area(EDGE, 0., w - EDGE, h)
        .key(format!("goal-yes-{id}"))
        .role("checkbox")
        .checked(on)
        .label(format!("Accept goal: {title}"))
        .focusable(true)
        .radius(14.)
        .continuous_corners()
        .hover_fill(c(soft::TANGERINE, 0.2))
        .focus_ring(2., -2., c(p.accent, 1.))
        .child(
            face(on, size, p)
                .key(if on { "goal-on" } else { "goal-off" })
                .absolute(at[0] - EDGE, at[1])
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            if !s.pane.editing_goal() {
                s.pane.native_answer_goal(id, revision, answer);
            }
        })
        // The yes shows in the very next picture, not after a fade.
        .instant_changes();
    el().size(w, h).child(target)
}

/// A goal's words, as a target that opens its page.
pub(super) fn read(goal: &Goal, [w, h]: [f32; 2], body: El, p: Palette) -> El {
    let id = goal.id;
    el().size(w, h)
        .key(format!("goal-read-{id}"))
        .role("link")
        .label(format!("Read goal: {}", tiles::unmarked(&goal.title)))
        .focusable(true)
        .press_on_return()
        .radius(12.)
        .continuous_corners()
        .hover_fill(c(p.chip, 1.))
        .focus_ring(2., -2., c(p.accent, 1.))
        .child(body)
        .on_press(move |s: &mut State| {
            if !s.pane.editing_goal() {
                s.pane.native_read_goal(id);
                s.finish("read goal");
            }
        })
        .instant_changes()
}

/// The line under a title: the owner's yes in words, then what the check says; or why the last
/// answer was not saved.
pub(super) fn said(goal: &GoalRow, w: f32, p: Palette) -> El {
    if let Some(why) = goal.failed {
        let line = format!("Not saved. {why}");
        return words(line, 12., 650., p.accent).w(w).truncate();
    }
    let check = check(goal.goal);
    if !goal.accepted {
        return words(check, 12., 600., p.dim);
    }
    let yes = if goal.goal.shared || goal.goal.feedback != "accepted" {
        "Accepted"
    } else {
        "Accepted, not shared"
    };
    let check = format!("  ·  {check}");
    row()
        .child(words(yes, 12., 700., p.accent))
        .child(words(check, 12., 600., p.dim))
}

/// A later goal on Home: one line of title over its state.
pub(super) fn small(goal: &GoalRow, w: f32, p: Palette) -> El {
    let span = w - TOUCH - 8.;
    let title = tiles::unmarked(&goal.goal.title);
    let body = col()
        .absolute(6., 4.)
        .w(span - 12.)
        .child(
            words(title, 14., 560., p.fg)
                .size(span - 12., tiles::leading(14.))
                .truncate(),
        )
        .child(said(goal, span - 12., p));
    let at = [(TOUCH - SMALL) / 2., (ROW - SMALL) / 2.];
    row()
        .size(w, ROW)
        .child(yes(goal, SMALL, [TOUCH, ROW], at, p))
        .child(read(goal.goal, [span, ROW], body, p))
}

/// How high `full` draws a goal in a width of `w`, its size and its lines.
pub(super) fn full_height(title: &str, w: f32, sizes: &[f32], most: usize) -> (f32, usize, f32) {
    let span = w - TOUCH - 8. - 12.;
    let (size, n) = tiles::step_down(&tiles::shown(title), tiles::TITLE, sizes, span, most);
    let n = n.min(most);
    let tall = 6. + n as f32 * tiles::leading(size) + 1. + STATE + 7.;
    (size, n, tall.max(ROW))
}

/// A goal whose whole title is read in the row.
pub(super) fn full(
    goal: &GoalRow,
    w: f32,
    (size, most, tall): (f32, usize, f32),
    circle: f32,
    key: &str,
    p: Palette,
) -> El {
    let span = w - TOUCH - 8.;
    let title = words(tiles::shown(&goal.goal.title), size, tiles::TITLE, p.fg)
        .key(key.to_owned())
        .w(span - 12.)
        .wrap()
        .max_lines(most);
    let body = col()
        .absolute(6., 6.)
        .w(span - 12.)
        .gap(1.)
        .child(title)
        .child(said(goal, span - 12., p));
    // Level with the first line of the title.
    let top = (6. + (tiles::leading(size) - circle) / 2.).max(5.);
    let at = [(TOUCH - circle) / 2., top];
    row()
        .size(w, tall)
        .child(yes(goal, circle, [TOUCH, tall], at, p))
        .child(read(goal.goal, [span, tall], body, p))
}

/// How many goals still wait for the owner's yes.
pub(super) fn waiting(goals: &[GoalRow]) -> usize {
    goals.iter().filter(|g| !g.accepted).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_check_never_touches_the_circle() {
        let mut goal = Goal {
            id: 1,
            scope: "project".into(),
            title: "A goal".into(),
            actor: "Test".into(),
            origin: "Test".into(),
            shared: false,
            feedback: "candidate".into(),
            criterion: "size".into(),
            check_rev: 0,
            revision: 1,
            lifecycle: Default::default(),
            status: Status::Met,
            reason: String::new(),
            observation: None,
        };
        for (status, word) in [
            (Status::Met, "Passed"),
            (Status::NotMet, "Failed"),
            (Status::Unknown, "Not checked yet"),
        ] {
            goal.status = status;
            assert_eq!(check(&goal), word);
            let row = |accepted| GoalRow {
                goal: &goal,
                accepted,
                failed: None,
            };
            assert_eq!(waiting(&[row(false), row(true)]), 1);
        }
    }

    #[test]
    fn a_target_is_never_smaller_than_a_finger_or_a_cell() {
        // The owner's cell in points of the view: 13 by 29 at a width of 38 columns, seen as 556.
        let (across, down) = (13. * 556. / 494., 29. * 556. / 494.);
        assert!(TOUCH - EDGE >= 2. * across && TOUCH - EDGE >= 28.);
        assert!(ROW >= down && ROW >= 28.);
    }
}
