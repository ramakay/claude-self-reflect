//! The goals sheet: every goal with its circle and its words, and one goal's own page.
use super::*;
use csr_engine::companion::goal_yes::{Answer, GoalRow};
use goal_rows::{check, full, full_height, waiting, yes};

pub(super) fn sheet(s: &State, w: f32, p: Palette, reduced: bool, i: usize) -> El {
    let goals = s.pane.native_goal_rows();
    let list = goals.as_deref().unwrap_or_default();
    let open = s.pane.native_goal_page();
    let at = list.iter().position(|g| Some(g.goal.id) == open);
    // "Saved goal 7": the number is the store's.
    let notice = match s.pane.native_goal_notice() {
        saved if saved.starts_with("Saved goal ") => "Saved.",
        other => other,
    };
    let mut stack = col().w(w).gap(11.).key("inline-detail");
    let meta = match (at, waiting(list)) {
        (Some(at), _) => format!("{} of {}", at + 1, list.len()),
        _ if list.is_empty() => String::new(),
        (None, 0) => "All accepted".into(),
        (None, n) => format!("{n} to accept"),
    };
    stack = stack.child(heading(w, p, i, "Derived goals", &meta));
    if !notice.is_empty() {
        stack = stack.child(words(notice, typeface::VALUE, p.accent));
    }
    match at {
        Some(at) => page(s, w, p, reduced, &list[at], stack),
        None => every(s, w, p, reduced, goals.is_some(), list, stack),
    }
}

fn act(s: &mut State, action: &str) {
    if !s.pane.editing_goal() {
        s.pane.native_goal_action(action);
        s.finish("goal action")
    }
}

/// Every goal, whole titles, in one panel.
fn every(
    s: &State,
    w: f32,
    p: Palette,
    reduced: bool,
    read: bool,
    list: &[GoalRow],
    mut stack: El,
) -> El {
    if list.is_empty() {
        let (head, hint) = if read {
            ("No goals yet", "Declare one, or make one from a note.")
        } else {
            ("Goals unavailable", "Open Bridge to check the connection.")
        };
        stack = stack.child(block(w, p, head, hint));
    } else {
        let mut panel = face_of(w, p);
        for goal in list {
            let size = full_height(&goal.goal.title, w, &[15.], 4);
            let row = full(goal, w, (size.0, 4, size.2), 24., "goal-title", p);
            panel = panel.child(row);
        }
        stack = stack.child(panel);
    }
    let half = (w - 7.) / 2.;
    let make = |key: &str, title: &'static str| {
        action(s, half, p, reduced, key, title, false, move |s| {
            act(s, title)
        })
    };
    let mut buttons = row().w(w).gap(7.);
    buttons = buttons
        .child(make("goal-declare", "Declare a goal"))
        .child(make("goal-source", "Make goal from source"));
    let close = action(s, w, p, reduced, "detail-esc", "Collapse", false, |s| {
        s.key("escape")
    });
    stack.child(buttons).child(close)
}

/// `paper` without the room at its left and right: the rows' targets reach its edges.
fn face_of(w: f32, p: Palette) -> El {
    paper(w, p).padding(0.).gap(0.).child(el().size(w, 7.))
}

/// Where a goal comes from: the one who wrote the note, while the note is still in the room.
fn origin(s: &State, said: &str) -> String {
    let id = said.strip_prefix("Bridge item ");
    let turns = &s.pane.edition.map.room.turns;
    match id.and_then(|id| turns.iter().find(|t| t.id == id)) {
        Some(turn) => format!("A note from {}", turn.who),
        None => plain_words::said(said),
    }
}

/// One goal: its whole title, what proves it, its latest check, where it came from.
fn page(s: &State, w: f32, p: Palette, reduced: bool, row_of: &GoalRow, mut stack: El) -> El {
    let goal = row_of.goal;
    let (id, revision) = (goal.id, goal.revision);
    let accepted = row_of.accepted;
    let title = tiles::shown(&goal.title);
    let span = w - goal_rows::TOUCH - 16.;
    let air = || el().size(1., 10.);
    let said = col()
        .w(span)
        .gap(4.)
        .child(air())
        .child(words(title, typeface::HEADING, p.fg).key("goal-title"))
        .child(goal_rows::said(row_of, span, p))
        .child(air());
    let head = row()
        .child(yes(row_of, 32., [goal_rows::TOUCH, 60.], [11., 11.], p))
        .child(said);
    stack = stack.child(paper(w, p).padding(0.).child(head));

    let third = (w - 14.) / 3.;
    let (answer, word) = if accepted {
        (Answer::Undo, "Undo")
    } else {
        (Answer::Accept, "Accept")
    };
    let reject = if s.pane.native_reject_asked(id) {
        "Yes, reject"
    } else {
        "Reject"
    };
    // Like the circles, these name the goal and not the frame: a redraw loses no press.
    let button = |key: &str, title: &str, primary: bool| {
        action(s, third, p, reduced, key, title, primary, |_| {})
    };
    stack = stack.child(
        row()
            .w(w)
            .gap(7.)
            .child(
                button("goal-answer", word, !accepted)
                    .on_press(move |s: &mut State| s.pane.native_answer_goal(id, revision, answer)),
            )
            .child(
                button("goal-correct", "Correct", false)
                    .on_press(|s: &mut State| act(s, "Correct")),
            )
            .child(
                button("goal-reject", reject, false)
                    .on_press(move |s: &mut State| s.pane.native_reject_goal(id, revision)),
            ),
    );

    let proof = if goal.criterion.is_empty() {
        "No proof is named yet.".to_owned()
    } else {
        tiles::unmarked(&goal.criterion)
    };
    stack = stack.child(block(w, p, "What proves it", &proof));

    let (when, lines) = csr_engine::companion::pane::Pane::native_goal_check(goal);
    let mut latest = check(goal).to_owned();
    if let Some(when) = when {
        latest = format!("{latest}  ·  {when}");
    }
    for line in lines {
        latest.push('\n');
        latest.push_str(&plain_words::said(&line));
    }
    stack = stack.child(block(w, p, "Latest check", &latest));

    let shared = if goal.shared {
        "Shared with the room"
    } else {
        "Not shared with the room"
    };
    // Its number and how often it was changed are the store's: beside "2 of 6" they read as places.
    let actor = plain_words::said(&goal.actor);
    let source = format!("{}\nBy {actor}\n{shared}", origin(s, &goal.origin));
    stack = stack.child(block(w, p, "Where it came from", &source));

    let half = (w - 7.) / 2.;
    let make = |key: &str, title: &'static str| {
        action(s, half, p, reduced, key, title, false, move |s| {
            act(s, title)
        })
    };
    stack = stack.child(
        row()
            .w(w)
            .gap(7.)
            .child(make("goal-check", "Edit check"))
            .child(make("goal-scope", "Change scope")),
    );
    if accepted && !goal.shared && goal.feedback == "accepted" {
        let title = "Share with the room";
        let share = action(s, w, p, reduced, "goal-share", title, false, move |s| {
            s.pane.native_answer_goal(id, revision, Answer::Accept)
        });
        stack = stack.child(share);
    }
    stack.child(action(
        s,
        w,
        p,
        reduced,
        "goal-back",
        "All goals",
        false,
        |s| {
            s.pane.native_leave_goal();
            s.finish("all goals")
        },
    ))
}
