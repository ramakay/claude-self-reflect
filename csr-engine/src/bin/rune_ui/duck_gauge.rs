//! How the dreams of this project did, on the Dreams page: a bar of what the agent answered, the
//! numbers under it, the person's own answers apart, and the reasons behind a tap.
use super::*;
use csr_engine::companion::duck_score::{Score, DAYS, ENOUGH};
use tiles::{leading, words};

/// The list's place among the page's folds.
const LIST: usize = 900;
const SHOWN: usize = 12;
const PADDING: f32 = 14.;
const BAR: f32 = 10.;
const SMALL: f32 = 12.;

/// The bar's parts: accepted, already done, not relevant, needs evidence, no answer.
fn parts(score: &Score) -> [usize; 5] {
    let [accepted, done, missed, unproved] = score.agent;
    [accepted, done, missed, unproved, score.silent]
}
fn paint(p: Palette) -> [(u32, f32); 5] {
    [
        (p.accent, 1.),
        (p.accent, 0.55),
        (p.dim, 0.75),
        (p.dim, 0.45),
        (p.dim, 0.18),
    ]
}

pub(in super::super) fn gauge(s: &State, w: f32, p: Palette, reduced: bool) -> Option<El> {
    let score = s.pane.native_duck_score();
    let rated: usize = score.person.iter().sum();
    if score.sent == 0 && rated == 0 {
        return None;
    }
    let inner = w - 2. * PADDING;
    let set = letters::style(SMALL, 550.).lh(leading(SMALL));
    let mut lines = vec![(
        score
            .accepted_line()
            .unwrap_or_else(|| "None was sent by itself yet".into()),
        p.fg,
    )];
    if score.sent > 0 {
        lines.push((
            format!("Your agent, {} sent: {}", score.sent, score.agent_line()),
            p.dim,
        ));
    }
    lines.push((format!("You: {}", score.person_line()), p.dim));
    let open = s.chosen.as_ref().is_some_and(|(at, _)| *at == LIST);
    if open {
        for row in score.rows.iter().take(SHOWN) {
            let change = if row.changed {
                " A change was found."
            } else {
                ""
            };
            let why = if row.reason.is_empty() {
                String::new()
            } else {
                format!(". {}", row.reason)
            };
            lines.push((
                format!(
                    "“{}”\n{}{why}{change}",
                    tiles::unmarked(&row.line),
                    row.said
                ),
                p.fg,
            ));
        }
    }
    let mut y = PADDING + 24.;
    let mut card = el();
    if score.sent > 0 {
        card = card.child(bar(score, inner, p).absolute(PADDING, y));
        y += BAR + 8.;
    }
    for (i, (line, ink)) in lines.into_iter().enumerate() {
        let tall: f32 = line
            .split('\n')
            .map(|part| letters::lines(part, set, inner) as f32 * leading(SMALL))
            .sum();
        // A little air over the list.
        y += if i >= 3 { 7. } else { 0. };
        card = card.child(
            words(line, SMALL, 550., ink)
                .absolute(PADDING, y)
                .size(inner, tall)
                .wrap(),
        );
        y += tall + 3.;
    }
    let h = y + PADDING - 3.;
    let stamp = s.stamp;
    let title = format!("Last {DAYS} days in this project");
    let name = format!(
        "{title}. {}. {}. You: {}. {}",
        score.accepted_line().unwrap_or_default(),
        score.agent_line(),
        score.person_line(),
        if open {
            "Hide the reasons"
        } else {
            "Show the reasons"
        }
    );
    let sheet = button(face(w, h, p), &name, p, reduced)
        .key("duck-gauge")
        .child(words(title, SMALL + 1., 650., p.fg).absolute(PADDING, PADDING - 2.))
        .children((!score.rows.is_empty()).then(|| {
            words(if open { "⌃" } else { "⌄" }, SMALL + 2., 650., p.dim)
                .absolute(w - PADDING - 12., PADDING - 3.)
                .a11y_hidden()
        }))
        .child(card)
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                s.chosen = (!open).then(|| (LIST, String::new()));
                s.draw("toggle reading");
            }
        });
    Some(sheet)
}

fn bar(score: &Score, w: f32, p: Palette) -> El {
    let mut bar = el()
        .size(w, BAR)
        .radius(BAR / 2.)
        .clip_rounded(BAR / 2.)
        .fill(c(p.dim, 0.12))
        .a11y_hidden();
    let mut x = 0.;
    for (n, (ink, depth)) in parts(score).into_iter().zip(paint(p)) {
        let wide = w * n as f32 / score.sent.max(1) as f32;
        bar = bar.child(area(x, 0., (wide - 1.).max(0.), BAR).fill(c(ink, depth)));
        x += wide;
    }
    // Too few to compare: the bar says so by being faint.
    if score.sent < ENOUGH {
        bar.opacity(0.5)
    } else {
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_bar_is_as_long_as_the_dreams_that_were_sent() {
        let score = Score {
            sent: 12,
            agent: [3, 1, 1, 1],
            silent: 6,
            ..Score::default()
        };
        assert_eq!(parts(&score).iter().sum::<usize>(), score.sent);
    }
}
