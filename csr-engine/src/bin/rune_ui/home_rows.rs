//! The rows under the team on Home: what waits for this session, or else the room's newest note,
//! and where the work stands. One line each; a press opens the whole of it.
use super::*;
use csr_engine::companion::{
    pane::EditionPage,
    render::instrument::page_facts::{provider_of, Turn},
};

/// As high as the terminal's rows at the owner's zoom (32.6 points), of which a press tells one.
/// Of rows of 24 points one could lie between the middles of two, and no press reached it.
const ROW: f32 = 33.;
/// The rows begin where the members' own buttons end, closer to the names than the card's foot.
const LIFT: f32 = 8.;
/// What is lit of a row ends this far over and under its words' own air.
const PILL: f32 = 3.;

pub(super) static WORK: Icon = glyph!(
    "work",
    "M7 4H16Q18 4 18 6V17Q18 20 21 20H7Q4 20 4 17H15Q15 20 18 20M7 17V4Q4 4 4 7V9H7M10.5 8.5H14.5M10.5 12.5H14.5"
);

fn shown(s: &State) -> (Option<(&Turn, bool)>, bool) {
    let facts = &s.pane.edition.facts;
    let turn = facts.ask.as_ref().map(|t| (t, true));
    let turn = turn.or(facts.news.as_ref().map(|t| (t, false)));
    (turn, !brief(s).1.is_empty())
}
/// The work in one line; in a new session, what the last one here did.
fn brief(s: &State) -> (&'static str, &str) {
    let own = s.pane.edition.facts.work.brief.as_str();
    // Without a goal, the card under this one says it.
    let below = edition::tells_before(s);
    match s.pane.edition.before.first() {
        Some((_, last)) if own.is_empty() && !below => {
            ("Last time", last.lines().next().unwrap_or(""))
        }
        _ => ("Work", own),
    }
}
/// What the rows add to the Bridge card.
pub(super) fn height(s: &State) -> f32 {
    let (turn, work) = shown(s);
    match usize::from(turn.is_some()) + usize::from(work) {
        0 => 0.,
        n => ROW * n as f32 - LIFT,
    }
}

fn line(
    (w, y): (f32, f32),
    p: Palette,
    reduced: bool,
    mark: El,
    (who, hot): (&str, bool),
    text: &str,
    when: &str,
) -> El {
    let role = typeface::ACTION;
    let wide = |t: &str, role| letters::width(t, set_in(role));
    let left = 31.;
    let end = w - 24.;
    let when_wide = wide(when, typeface::CAPTION);
    let who_wide = wide(who, role).min(150.);
    let at = left + who_wide + if who.is_empty() { 0. } else { 7. };
    let room = (end - when_wide - 10. - at).max(20.);
    let ink = if hot { p.accent } else { p.dim };
    let pill = || {
        area(0., PILL, w - 16., ROW - 2. * PILL)
            .radius(11.)
            .continuous_corners()
    };
    let mut row = area(8., y, w - 16., ROW)
        .role("button")
        .label(format!("{who} {text}. {when}"))
        .focusable(true)
        .radius(11.)
        .continuous_corners()
        .focus_ring(2., -2., c(p.accent, 1.))
        .hover_group();
    if hot && !p.opaque {
        let tint = if p.look.light() { 0.16 } else { 0.2 };
        row = row.child(pill().fill(c(soft::TANGERINE, tint)));
    }
    let top = ((ROW - role.line) / 2.).round();
    let row = row
        .child(pill().fill(c(p.fg, 0.06)).group_opacity(0., 1.))
        .child(mark.absolute(9., (ROW - 16.) / 2.))
        .child(
            styled_label(who, role, ink)
                .absolute(left, top)
                .size(who_wide + 1., role.line)
                .truncate(),
        )
        .child(
            styled_label(text, role, p.fg)
                .absolute(at, top)
                .size(room, role.line)
                .truncate(),
        )
        .child(styled_label(when, typeface::CAPTION, p.dim).absolute(end - when_wide, top + 1.));
    if reduced {
        row.instant_changes()
    } else {
        row.press_scale(0.985)
    }
}

/// The rows from `y` down.
pub(super) fn draw(s: &State, w: f32, y: f32, p: Palette, reduced: bool) -> Vec<El> {
    let stamp = s.stamp;
    let (turn, work) = shown(s);
    let mut out = vec![];
    let mut at = y - LIFT;
    if let Some((turn, waits)) = turn {
        let id = turn.id.clone();
        let mark = vendor(provider_of(&turn.provider), 16., p);
        let more = s.pane.edition.facts.count.waiting.saturating_sub(1);
        let when = match more {
            n if waits && n > 0 => format!("+{n} · {}", turn.when),
            _ => turn.when.clone(),
        };
        let who = (turn.who.as_str(), waits);
        let row = line((w, at), p, reduced, mark, who, &turn.text, &when);
        out.push(
            row.key(if waits { "home-ask" } else { "home-note" })
                .on_press(move |s: &mut State| {
                    if s.stamp != stamp || s.pane.editing_goal() {
                        return;
                    }
                    if s.pane.native_open_turn(&id) {
                        s.finish("open turn")
                    } else {
                        s.navigate(5, "g")
                    }
                }),
        );
        at += ROW;
    }
    if work {
        let (name, said) = brief(s);
        let mark = icon(&WORK, 16.).color(c(p.dim, 1.)).a11y_hidden();
        let row = line((w, at), p, reduced, mark, (name, false), said, "›");
        out.push(row.key("home-work").on_press(move |s: &mut State| {
            if s.stamp == stamp && !s.pane.editing_goal() {
                s.go(crate::nav::Spot::Work)
            }
        }));
    }
    out
}

/// The whole story, what was kept, and each change with what proves it: the old page's card.
pub(crate) fn work_page(s: &State) -> EditionPage {
    let facts = &s.pane.edition.facts;
    let work = &facts.work;
    let mut rows = vec![];
    if !work.story.is_empty() {
        rows.push(("Now".to_owned(), work.story.clone()));
    }
    if !work.kept.is_empty() {
        rows.push(("Kept".to_owned(), work.kept.clone()));
    }
    for change in facts.changes.iter().take(3) {
        let proof = match &change.commit {
            Some(id) => format!("Commit {id}"),
            None => "Unverified".into(),
        };
        rows.push((
            change.place.clone(),
            format!("{} {proof}.", ended(&change.now)),
        ));
    }
    rows.extend(s.pane.edition.before.iter().cloned());
    EditionPage {
        title: "Where the work stands".into(),
        note: if rows.is_empty() {
            "Nothing is recorded for this session yet.".into()
        } else {
            capital(&work.age)
        },
        rows,
    }
}
fn ended(text: &str) -> String {
    match text.trim_end().ends_with(['.', '!', '?']) {
        true => text.trim_end().to_owned(),
        false => format!("{}.", text.trim_end()),
    }
}
fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters
        .next()
        .map(|a| a.to_uppercase().to_string() + letters.as_str())
        .unwrap_or_default()
}
