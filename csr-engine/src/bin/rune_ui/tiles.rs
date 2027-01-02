//! Sage's Home tiles. Derived goals is a soft card that says the goals in the
//! person's words and takes their yes; Dreamer is the one dark tile and shows its whole question.
use super::*;
use csr_engine::companion::goal_yes::GoalRow;
use rune::{col, icon, Icon};

const PAD: f32 = 14.;
const HEAD: f32 = 20.;
/// Space under the header, the line for more goals, the space under the last goal and the footer.
const UNDER: f32 = 8.;
const MORE: f32 = 34.;
const LAST: f32 = 8.;
const FOOT: f32 = 22.;
/// The dreamer's picture beside its question on a wide tile.
const SIDE_W: f32 = 69.;
const SIDE_H: f32 = 56.;
const ROWS: usize = 3;
const NIGHT: u32 = 0x1b2922;
const NIGHT_INK: u32 = 0xf4f7f5;
const NIGHT_DIM: u32 = 0xb7c6be;

static MOON: Icon = glyph!("sage-moon", "M20 14A8.7 8.7 0 0 1 9 3A9 9 0 1 0 20 14Z");

/// The first size at which `text` takes at most `most` lines, else the smallest.
pub(super) fn step_down(
    text: &str,
    weight: f32,
    sizes: &[f32],
    width: f32,
    most: usize,
) -> (f32, usize) {
    let lines = |size: f32| letters::lines(text, set(size, weight), width);
    for &size in sizes {
        let n = lines(size);
        if n <= most {
            return (size, n);
        }
    }
    let size = sizes[sizes.len() - 1];
    (size, lines(size))
}
pub(super) fn leading(size: f32) -> f32 {
    (size * 1.3).round()
}
fn set(size: f32, weight: f32) -> rune::TextStyle {
    letters::style(size, weight).lh(leading(size))
}
/// The weights of a goal's title and of the dreamer's question: measured and drawn alike.
pub(super) const TITLE: f32 = 650.;
const QUESTION: f32 = 620.;

pub(super) fn words(value: impl Into<String>, size: f32, weight: f32, ink: u32) -> El {
    text(value.into()).font(set(size, weight)).color(c(ink, 1.))
}

/// The goals in the store's order. An answer or a read page does not move a row: the next press
/// is already on its way there.
fn goal_list(s: &State) -> Option<Vec<GoalRow<'_>>> {
    s.pane.native_goal_rows()
}

/// In a new session with no goal the card says what was done here before.
pub(in super::super) fn tells_before(s: &State) -> bool {
    // Goals that are still being read are not "none".
    let none = match s.pane.native_goal_rows() {
        Some(goals) => goals.is_empty(),
        None => !s.pane.edition.bridge_enabled,
    };
    none && !s.pane.edition.before.is_empty()
}
/// The type of what the last session did, and how many lines of it stand on Home.
const BEFORE: f32 = 14.;
fn before_lines(s: &State, w: f32) -> usize {
    let text = s.pane.edition.before.first().map_or("", |(_, t)| t);
    letters::lines(&one_line(text), set(BEFORE, 550.), w - 2. * PAD).min(2)
}
fn one_line(text: &str) -> String {
    let plain: String = text.lines().map(|l| unmarked(l) + " ").collect();
    let words: Vec<&str> = plain.split_whitespace().collect();
    words.join(" ")
}
const EARLIER: f32 = 20.;
/// "Last time here", and a line for each job before it. The whole card opens the page with all of
/// it; the goals keep their own way in.
fn before(s: &State, [w, h]: [f32; 2], fit: Fit, p: Palette, reduced: bool) -> El {
    let stamp = s.stamp;
    let rows = &s.pane.edition.before;
    let y = PAD + HEAD + UNDER;
    let room = w - 2. * PAD;
    let (when, text) = &rows[0];
    let tall = before_lines(s, w) as f32 * leading(BEFORE);
    let mut card = button(face(w, h, p).key("open-0"), when, p, reduced)
        .on_press(move |s: &mut State| {
            if s.stamp == stamp && !s.pane.editing_goal() {
                s.go(crate::nav::Spot::Work)
            }
        })
        .child(
            icon(&home_rows::WORK, 16.)
                .color(c(p.accent, 1.))
                .absolute(PAD, PAD + 2.)
                .a11y_hidden(),
        )
        .child(words(when, 14., 650., p.dim).absolute(PAD + 24., PAD + 1.))
        .child(
            words(one_line(text), BEFORE, 550., p.fg)
                .absolute(PAD, y)
                .size(room, tall)
                .max_lines(2),
        );
    for (i, (when, said)) in rows.iter().skip(1).take(fit.rows).enumerate() {
        let line = format!("{when}: {}", one_line(said));
        let line = words(line, 12., 550., p.dim)
            .absolute(PAD, y + tall + 4. + EARLIER * i as f32)
            .size(room, EARLIER)
            .truncate();
        card = card.child(line);
    }
    let link = letters::width("Goals", set(13., 650.)) + 24.;
    card.child(
        button(
            area(w - PAD - link + 12., PAD - 7., link, 34.).radius(12.),
            "Derived goals",
            p,
            reduced,
        )
        .key("goals-all")
        .center()
        .child(words("Goals", 13., 650., p.accent))
        .on_press(all_goals),
    )
}

struct GoalPlan {
    /// The first goal's type size, the most lines of it, and its row's height.
    first: (f32, usize, f32),
    rows: usize,
    height: f32,
}
/// How tightly the Home is set. It scrolls, but when a little tightening shows it whole, that is
/// better than a last row cut by the bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Fit {
    pub gap: f32,
    /// Goals under the first one.
    rows: usize,
    /// A dreamer with nothing to ask takes a smaller picture.
    calm: bool,
}
impl Fit {
    pub const FULL: Self = Self {
        gap: 11.,
        rows: ROWS,
        calm: false,
    };
    /// From loose to tight: first what is empty, then air, then goals (their count stays).
    pub const STEPS: [Self; 5] = {
        let calm = Self {
            calm: true,
            ..Self::FULL
        };
        let near = Self { gap: 9., ..calm };
        [
            Self::FULL,
            calm,
            near,
            Self { rows: 2, ..near },
            Self { rows: 1, ..near },
        ]
    };
}
fn goal_plan(s: &State, w: f32, fit: Fit) -> GoalPlan {
    let list = goal_list(s).unwrap_or_default();
    if tells_before(s) {
        let earlier = (s.pane.edition.before.len() - 1).min(fit.rows) as f32;
        let text = before_lines(s, w) as f32 * leading(BEFORE);
        return GoalPlan {
            first: (18., 1, 0.),
            rows: 0,
            height: PAD + HEAD + UNDER + text + 4. + earlier * EARLIER + PAD - 4.,
        };
    }
    let Some(first) = list.first() else {
        return GoalPlan {
            first: (18., 1, 0.),
            rows: 0,
            // One line: the room belongs to what there is.
            height: PAD + HEAD + PAD - 2.,
        };
    };
    let title = &first.goal.title;
    let (size, _, tall) = goal_rows::full_height(title, w, &[18., 16., 15.], 3);
    let rows = (list.len() - 1).min(fit.rows);
    let more = list.len() - 1 > rows;
    let rest = rows as f32 * goal_rows::ROW + if more { MORE } else { LAST };
    GoalPlan {
        first: (size, 3, tall),
        rows,
        height: PAD + HEAD + UNDER + tall + rest,
    }
}

/// The dream on the card, its place among those that wait, and how many do. Place 0: the agent has
/// this one, so it does not wait.
fn question(s: &State) -> Option<(String, usize, usize)> {
    let dream = super::current_home_dream(s)?;
    let at = super::rsi::count::waiting(s).position(|d| d["id"] == dream["id"]);
    let line = dream["line"].as_str().filter(|t| !t.is_empty())?;
    let of = super::rsi::count::waiting(s).count();
    Some((shown(line), at.map_or(0, |at| at + 1), of))
}
fn count_words(at: usize, of: usize) -> Option<String> {
    match (at, of) {
        (0, 0) => None,
        (0, of) => Some(format!("{of} more waiting")),
        (at, of) => Some(format!("{at} of {of} waiting")),
    }
}
/// Words without the marks of markdown: people write goals with `**bold**` and `` `code` ``.
pub(super) fn unmarked(line: &str) -> String {
    line.trim_start_matches(['#', ' '])
        .replace("**", "")
        .replace('`', "")
}
/// The words as they are drawn: a non-breaking hyphen keeps "what-if" on one line.
pub(super) fn shown(line: &str) -> String {
    unmarked(line).replace('-', "\u{2011}")
}

/// The dreamer's inks on its dark ground, the same in Sage and in Moss.
pub(super) const DREAM_INK: dream_actions::Ink = dream_actions::Ink {
    rest: NIGHT_DIM,
    lit: NIGHT_INK,
    accent: 0xffa27a,
};
/// Space over the answers, and under them or the note.
const ANSWER: f32 = 6.;
const NOTE_OVER: f32 = 4.;
const NOTE_FOOT: f32 = 12.;

struct DreamPlan {
    size: f32,
    lines: usize,
    picture: f32,
    /// From the first line of the question to the answers, and where they start and end across.
    answers: (f32, f32, f32),
    height: f32,
    /// The part of the height that the note on the last press takes.
    said: f32,
}
/// A wide tile sets the picture beside the question; a narrow one stacks them.
fn side_by_picture(w: f32) -> bool {
    w > 300.
}
fn dream_duck_height(dream: f32, gap: f32, duck: f32) -> f32 {
    dream + gap + duck
}
fn dream_plan(s: &State, w: f32, fit: Fit) -> DreamPlan {
    let side = side_by_picture(w);
    let text_w = w - 2. * PAD - if side { SIDE_W } else { 0. };
    let asked = question(s);
    let open = asked.is_some();
    let beside = if fit.calm && !open { 44. } else { SIDE_H };
    let (size, n) = match asked {
        Some((line, _, _)) if side => step_down(&line, QUESTION, &[18., 16., 15.], text_w, 3),
        Some((line, _, _)) => step_down(&line, QUESTION, &[18., 16., 15., 14.], text_w, 4),
        None => (16., 1),
    };
    let text = n as f32 * leading(size);
    // The picture gives way to the question.
    let picture = if !open {
        0.
    } else if side {
        beside
    } else {
        (72. - 10. * n.saturating_sub(2) as f32).clamp(44., 72.)
    };
    let over = if side { 0. } else { picture };
    // The answers stand under the question. Where only the whole tile has room for their words,
    // they start at its edge, under the picture too.
    let inner = w - 2. * PAD;
    let under = !side || dream_actions::named(text_w) || !dream_actions::named(inner);
    let (x, room) = if under {
        (w - PAD - text_w, text_w)
    } else {
        (PAD, inner)
    };
    let down = ANSWER + if under { text } else { text.max(picture) };
    let body = if open {
        over + down + dream_actions::ROW
    } else {
        over + (text + FOOT).max(if side { picture } else { 0. })
    };
    let note = dream_actions::note_height(s, room);
    let bare = if open { ANSWER } else { PAD - 2. };
    let foot = if note > 0. {
        NOTE_OVER + note + NOTE_FOOT
    } else {
        bare
    };
    DreamPlan {
        said: foot - bare,
        size,
        lines: n,
        picture,
        answers: (down, x, room),
        height: PAD + HEAD + UNDER + body + foot,
    }
}

/// Side by side when asked for and there is room; otherwise stacked.
fn beside(inner: f32) -> bool {
    static ASKED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    inner >= 420. && *ASKED.get_or_init(|| env::var("CSR_RUNE_TILES").as_deref() == Ok("beside"))
}

/// What the note on the last press adds to the Home's length. How the Home is set does not count
/// it: a page set anew by an answer would move the answers from under the next press.
pub(super) fn said(s: &State, inner: f32) -> f32 {
    if beside(inner) {
        return 0.;
    }
    dream_plan(s, inner, Fit::FULL).said
}

/// How wide the answers and what stands under them are on the dream's card.
pub(super) fn answers_room(s: &State, w: f32) -> f32 {
    dream_plan(s, w, Fit::FULL).answers.2
}

/// The goals and shared Dreams/Duck rects from (16, y), and the Duck section's y coordinate.
pub(super) fn rects(s: &State, inner: f32, y: f32, duck: f32, fit: Fit) -> ([[f32; 4]; 2], f32) {
    let gap = fit.gap;
    if beside(inner) {
        let gw = ((inner - gap) * 0.55).round();
        let dw = inner - gap - gw;
        let d = dream_plan(s, dw, fit).height;
        let h = goal_plan(s, gw, fit)
            .height
            .max(dream_duck_height(d, gap, duck));
        let pair = [[16., y, gw, h], [16. + gw + gap, y, dw, h]];
        return (pair, y + d + gap);
    }
    let g = goal_plan(s, inner, fit).height;
    let d = dream_plan(s, inner, fit).height;
    let duck_y = y + d + gap;
    let combined = dream_duck_height(d, gap, duck);
    let goals_y = y + combined + gap;
    (
        [[16., goals_y, inner, g], [16., y, inner, combined]],
        duck_y,
    )
}

pub(super) fn goals(s: &State, [w, h]: [f32; 2], fit: Fit, p: Palette, reduced: bool) -> El {
    if tells_before(s) {
        return before(s, [w, h], fit, p, reduced);
    }
    let plan = goal_plan(s, w, fit);
    let list = goal_list(s);
    let y = PAD + HEAD + UNDER;
    // The arrow, and the line it stands in.
    let mut head = el()
        .size(w, y)
        .radius(22.)
        .continuous_corners()
        .child(
            icon(&GLYPHS[0], 16.)
                .color(c(p.accent, 1.))
                .absolute(PAD, PAD + 2.)
                .a11y_hidden(),
        )
        .child(words("Derived goals", 14., 650., p.dim).absolute(PAD + 24., PAD + 1.))
        .child(label("›", 19., 500., p.dim).absolute(w - PAD - 8., PAD - 3.));
    let waiting = list.as_deref().map_or(0, goal_rows::waiting);
    if waiting > 0 {
        head = head.child(
            soft::sunk(area(w - PAD - 46., PAD - 1., 28., 22.).radius(11.), p)
                .key("goals-waiting")
                .center()
                .child(words(waiting.to_string(), 12., 650., p.fg)),
        );
    }
    let card = face(w, h, p).key("open-0");
    let Some(first) = list.as_ref().and_then(|g| g.first()) else {
        // Nothing to answer: the whole card opens the page.
        let card = button(card.child(head), "Derived goals", p, reduced).on_press(all_goals);
        let hint = if list.is_some() {
            "None yet"
        } else if s.pane.edition.bridge_enabled {
            "Not reachable. Check Bridge"
        } else {
            "Need the Bridge, which is off"
        };
        let x = PAD + 34. + letters::width("Derived goals", set(14., 650.));
        return card.child(
            words(hint, 14., 500., p.fg)
                .absolute(x, PAD + 1.)
                .size(w - PAD - 20. - x, leading(14.))
                .truncate(),
        );
    };
    let head = button(head, "All goals", p, reduced)
        .key("goals-all")
        .on_press(all_goals);
    let now = goal_rows::full(first, w, plan.first, 28., "goal-now", p);
    let mut rows = col().absolute(0., y).w(w).child(land(now, s, 0));
    let goals = list.as_deref().unwrap_or_default();
    for (i, goal) in goals.iter().skip(1).take(plan.rows).enumerate() {
        rows = rows.child(land(goal_rows::small(goal, w, p), s, i + 1));
    }
    let hidden = goals.len().saturating_sub(1 + plan.rows);
    if hidden > 0 {
        let more = format!("+{hidden} more");
        let line = words(more.clone(), 12., 600., p.dim).absolute(goal_rows::TOUCH + 6., 6.);
        let line = el().size(w, MORE).radius(22.).child(line);
        let line = button(line, &format!("{more} goals"), p, reduced);
        rows = rows.child(line.key("goals-more").on_press(all_goals));
    }
    card.role("group")
        .label("Derived goals")
        .child(head)
        .child(rows)
}
/// The full list, or without a room the page that says so.
fn all_goals(s: &mut State) {
    if s.pane.editing_goal() {
        return;
    }
    if s.pane.native_goal_room() {
        s.key("G")
    } else {
        s.expanded = Some(2);
        s.draw("expand home")
    }
}

/// The dark tile's picture at `progress` (1 is the resting state).
pub(super) fn night_picture(w: f32, h: f32, progress: f32) -> El {
    area(0., 0., w, h)
        .shader(
            rune::ElementShader::new(include_str!("night.wgsl"))
                .uniform_vec4([progress, 0., 0., 0.]),
        )
        .a11y_hidden()
}

/// Seconds into the Home's one settle, or `None` at rest (and always under
/// reduced motion, which therefore shows the end state).
fn settling(s: &State) -> Option<f32> {
    let t = s.settle.peek_for(std::time::Instant::now(), soft::SETTLE)?;
    Some(t * soft::SETTLE.as_secs_f32())
}
/// Goal `i` drops into its well after the one above it. The words are half
/// visible from the start, so nothing waits to be read.
fn land(el: El, s: &State, i: usize) -> El {
    let Some(at) = settling(s) else {
        return el;
    };
    let q = ((at - 0.3 - 0.1 * i as f32) / 0.25).clamp(0., 1.);
    let e = 1. - (1. - q) * (1. - q);
    el.opacity(0.5 + 0.5 * e).offset(0., -9. * (1. - e))
}

pub(super) fn dreamer(s: &State, [w, h]: [f32; 2], fit: Fit, p: Palette, reduced: bool) -> El {
    // The drop parts once into a moon and a star, then rests.
    let progress = settling(s).map_or(1., |at| ((at - 0.25) / 0.85).clamp(0., 1.));
    let plan = dream_plan(s, w, fit);
    let face =
        soft::raised(el().size(w, h).radius(22.).continuous_corners(), p, 1.).fill(c(NIGHT, 1.));
    let asked = question(s);
    let name = match &asked {
        Some((line, at, of)) => format!(
            "Dreams. {line} {}",
            count_words(*at, *of).unwrap_or_default()
        ),
        None => "Dreams".to_owned(),
    };
    let mut card = face
        .hover_fill(c(0x24362d, 1.))
        .key("open-1")
        .label(name)
        .child(
            icon(&MOON, 12.)
                .color(c(NIGHT_DIM, 1.))
                .absolute(PAD, PAD + 2.)
                .a11y_hidden(),
        )
        .child(words("Dreams", 14., 650., NIGHT_DIM).absolute(PAD + 23., PAD + 1.));
    let top = PAD + HEAD + UNDER;
    let tall = plan.lines as f32 * leading(plan.size);
    let (x, y, span) = if side_by_picture(w) {
        if asked.is_some() {
            card =
                card.child(night_picture(SIDE_W, plan.picture, progress).absolute(PAD - 6., top));
        }
        let x = PAD + SIDE_W;
        // Words without answers under them sit level with the middle of the picture.
        let lift = if asked.is_some() {
            0.
        } else {
            (plan.picture - tall).max(0.) / 2.
        };
        (x, top + lift, w - x - PAD)
    } else {
        // The shared Duck section is not picture space.
        let picture = plan.picture;
        if asked.is_some() {
            card = card.child(night_picture(w, picture, progress).absolute(0., top - 6.));
        }
        (PAD, top + picture, w - 2. * PAD)
    };
    let (down, left, room) = plan.answers;
    let open = |h: f32| super::open_dreamer(s, w, h, 22., p, reduced);
    let (Some((line, at, of)), Some(dream)) = (asked, super::current_home_dream(s)) else {
        // Duck's status in the shared lower section owns the empty ready state.
        let foot = plan.height - NOTE_FOOT - dream_actions::note_height(s, room);
        if let Some(note) = dream_actions::note_line(s, [left, foot, room], DREAM_INK) {
            card = card.child(note);
        }
        card = card.child(open(plan.height));
        return card.child(
            rsi::embedded_summary(s, w, rsi::height(s.look.soft()), p, reduced, false)
                .absolute(0., plan.height + fit.gap),
        );
    };
    // The arrow says that the card opens, as on the goals above it.
    card = card.child(label("›", 19., 500., NIGHT_DIM).absolute(w - PAD - 8., PAD - 3.));
    // "1 of 1" says nothing.
    if let Some(count) = count_words(at, of).filter(|_| of > 1 || at == 0) {
        let role = typeface::ACTION;
        let right = w - PAD - 18.;
        card = card.child(ends_at(count, role, NIGHT_DIM, right, PAD + 3., w / 2.));
    }
    let answers = y + down;
    card = card
        .child(
            words(line, plan.size, QUESTION, NIGHT_INK)
                .key("dream-question")
                .absolute(x, y)
                .size(span, tall)
                .wrap(),
        )
        .child(open(answers))
        .child(dream_actions::row(
            s,
            &dream,
            [left, answers, room],
            DREAM_INK,
            reduced,
            dream_actions::HOME,
        ));
    // Under the answers: what it says moves none of them.
    let under = [left, answers + dream_actions::ROW + NOTE_OVER, room];
    if let Some(note) = dream_actions::note_line(s, under, DREAM_INK) {
        card = card.child(note);
    }
    card.child(
        rsi::embedded_summary(s, w, rsi::height(s.look.soft()), p, reduced, true)
            .absolute(0., plan.height + fit.gap),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_goal_is_drawn_without_its_markdown_marks() {
        let goal = "Pillar 3 — Release/Mirror Safety (`R1`, `D1–D4`)";
        assert_eq!(
            unmarked(goal),
            "Pillar 3 — Release/Mirror Safety (R1, D1–D4)"
        );
        assert_eq!(unmarked("## **Ship** it"), "Ship it");
        // A name keeps its own signs.
        assert_eq!(
            unmarked("Fix __init__ in C# and a*b"),
            "Fix __init__ in C# and a*b"
        );
        assert_eq!(shown("`what-if`"), "what\u{2011}if");
    }

    #[test]
    fn a_question_gets_as_many_lines_as_it_needs() {
        let long = "What if one of the three prototypes made the what\u{2011}if question the star of the pane, as you wanted on the ninth?";
        letters::in_panel_type(|| {
            for room in [130., 200., 340., 450.] {
                let (size, n) = step_down(long, QUESTION, &[20., 18., 16., 15., 14.], room, 4);
                let wide = letters::width(long, set(size, QUESTION));
                // No fewer lines than the words fill, and no more than one for each word cut off.
                let full = (wide / room).ceil() as usize;
                assert!(
                    (full..=full + 2).contains(&n),
                    "{room}: {n} lines at {size}"
                );
            }
            assert_eq!(step_down("short", TITLE, &[20.], 300., 3), (20., 1));
            // The first size that fits, not a smaller one: the old table asked for one line more.
            let line = "Fixture: a new user sees value on day one";
            let room = letters::width(line, set(18., TITLE)) + 0.5;
            assert_eq!(step_down(line, TITLE, &[18., 16.], room, 1), (18., 1));
            assert_eq!(step_down(line, TITLE, &[18., 16.], room - 1., 1).0, 16.);
        });
    }
}
