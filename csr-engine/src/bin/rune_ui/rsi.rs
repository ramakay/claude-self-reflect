//! Duck's live review feed. Read cached pane facts, and use the existing guarded actions.
use super::*;
use csr_engine::companion::duck_words::{DuckMode, DuckStep};

#[path = "duck_count.rs"]
pub(super) mod count;
#[path = "duck_gauge.rs"]
pub(super) mod gauge;
#[path = "duck_learn.rs"]
mod learn;
#[path = "duck_mood.rs"]
mod mood;

const MAX_OPEN_DREAMS: usize = 3;
const PAD: f32 = 16.;
const GAP: f32 = 10.;
/// The card on Home: low in the soft looks, where the Bridge card over it carries more lines.
pub(super) fn height(soft: bool) -> f32 {
    if soft {
        81.
    } else {
        124.
    }
}

/// The pane already restricts DreamLog to the current session and matching repository. Older
/// entries without a repository cannot establish the scope of a Duck action.
fn sourced(d: &Value) -> bool {
    ["id", "session", "repo", "line"]
        .iter()
        .all(|key| d[*key].as_str().is_some_and(|v| !v.trim().is_empty()))
}

fn open_dream(d: &Value) -> bool {
    sourced(d) && d["answer"].is_null() && d["label"].is_null()
}

fn decision(d: &Value) -> String {
    let label = field(d, "label");
    if !label.is_empty() {
        let by = field(d, "by");
        return format!(
            "{} · {}",
            label.replace('_', " "),
            if by.is_empty() {
                "Origin unavailable"
            } else {
                by
            }
        );
    }
    match field(d, "answer") {
        "sent" => "Sent · Verdict pending".into(),
        "rejected" => "Declined".into(),
        "ask_claude" => "Not confirmed".into(),
        "" => "Awaiting your review".into(),
        a => a.replace('_', " "),
    }
}

fn freshness(d: &Value, now: f64) -> String {
    let Some(at) = d["at"].as_f64().filter(|v| v.is_finite() && *v > 0.) else {
        return "Time unavailable".into();
    };
    let age = now - at;
    if !age.is_finite() || age < 0. {
        "Time unavailable".into()
    } else if age < 60. {
        "Just now".into()
    } else if age < 3600. {
        format!("{} min ago", (age / 60.) as u64)
    } else if age < 86400. {
        format!("{}h ago", (age / 3600.) as u64)
    } else {
        format!("{}d ago", (age / 86400.) as u64)
    }
}

/// The words of the card on Home. `next`: what the next dream to go does now. `waiting` is the
/// number the Dreamer's own card shows; the two may not count by different rules.
struct Says {
    mode: &'static str,
    metric: String,
    desc: String,
}
fn says(
    mode: DuckMode,
    waiting: usize,
    next: Option<Option<DuckStep>>,
    score: Option<String>,
) -> Says {
    // Once the agent has it, the card speaks of that dream, and the others are the small print.
    let out = match &next {
        Some(Some(DuckStep::Answered { verdict, .. })) => {
            let (first, rest) = verdict.split_at(1);
            let verdict = first.to_uppercase() + rest;
            Some(("Your agent answered", verdict))
        }
        Some(Some(DuckStep::Sent)) => Some(("Dream sent", "No answer yet".to_owned())),
        Some(Some(DuckStep::Gone)) => Some(("Dream sent", "It had already gone".to_owned())),
        Some(Some(DuckStep::Unsure)) => Some(("Not confirmed", "Look at the prompt".to_owned())),
        Some(Some(DuckStep::InPrompt)) => {
            Some(("In prompt", "Press Enter there to send".to_owned()))
        }
        Some(Some(DuckStep::Handed)) => Some(("Queued", count::step_line(&DuckStep::Handed))),
        _ => None,
    };
    if let Some((metric, said)) = out {
        let current_waits = matches!(
            next,
            Some(Some(
                DuckStep::InPrompt | DuckStep::Handed | DuckStep::Unsure
            ))
        );
        let more = match waiting.saturating_sub(usize::from(current_waits)) {
            0 => String::new(),
            n => format!(" · {n} more waiting"),
        };
        return Says {
            mode: mode_words(mode),
            metric: metric.to_owned(),
            desc: said + &more,
        };
    }
    // The dream's own card, right over this one, says that none waits. This one says what the duck
    // does then, and how the dreams did.
    let metric = match (waiting, mode) {
        (0, DuckMode::Auto | DuckMode::Choose) => "Ready for the next dream".to_owned(),
        (0, DuckMode::SwitchedOff | DuckMode::NoBridge) => "Sends no dreams".to_owned(),
        (0, DuckMode::Unknown) => String::new(),
        (1, _) => "1 dream waiting".to_owned(),
        (n, _) => format!("{n} dreams waiting"),
    };
    let desc = match (mode, next) {
        (DuckMode::Auto | DuckMode::Choose, None) if waiting == 0 && score.is_some() => {
            score.unwrap_or_default()
        }
        (DuckMode::Unknown, _) => String::new(),
        (DuckMode::Choose, _) if waiting == 0 => "Press Ask to send it".into(),
        (DuckMode::Choose, _) => "Press Ask to send one".into(),
        (DuckMode::SwitchedOff, _) => "A setting of this computer keeps it off".into(),
        (DuckMode::NoBridge, _) => "The Bridge is off: nothing can be sent".into(),
        (DuckMode::Auto, Some(Some(step))) => count::step_line(&step),
        (DuckMode::Auto, Some(None)) => "The newest goes to your agent".into(),
        (DuckMode::Auto, None) if waiting > 0 => "None is ready to send yet".into(),
        (DuckMode::Auto, None) => "It goes to your agent by itself".into(),
    };
    Says {
        mode: mode_words(mode),
        metric,
        desc,
    }
}
fn mode_words(mode: DuckMode) -> &'static str {
    match mode {
        DuckMode::Unknown => "",
        DuckMode::Auto => "Auto",
        DuckMode::Choose => "you press Ask",
        DuckMode::SwitchedOff | DuckMode::NoBridge => "off",
    }
}

fn suppress_duplicate_ready(words: &mut Says, active_dream: bool) {
    if active_dream && words.metric == "Ready for the next dream" {
        words.metric.clear();
    }
}

/// Duck's controls and status inside the Dream card. Its parent owns the shared card surface.
pub(super) fn embedded_summary(
    s: &State,
    w: f32,
    h: f32,
    p: Palette,
    reduced: bool,
    active_dream: bool,
) -> El {
    // Dreams has a dark surface even when the surrounding Home is light.
    let mut p = p;
    p.fg = tiles::DREAM_INK.lit;
    p.dim = tiles::DREAM_INK.rest;
    p.accent = tiles::DREAM_INK.accent;
    summary_inner(s, w, h, p, reduced, active_dream).key("embedded-rsi")
}

fn summary_inner(s: &State, w: f32, h: f32, p: Palette, reduced: bool, active_dream: bool) -> El {
    let stamp = s.stamp;
    let next = s.pane.native_duck_next();
    let step = next
        .as_ref()
        .map(|dream| s.pane.native_duck_step(dream, s.now()));
    let counts = match (&next, &step) {
        (Some(dream), Some(Some(DuckStep::Counting(left)))) => {
            Some((dream.clone(), Some(*left as f32)))
        }
        (Some(dream), Some(Some(DuckStep::Handed))) => Some((dream.clone(), None)),
        _ => None,
    };
    let feels = mood::current(s, counts.is_some());
    // While the dream's own card says how far it is, this one does not say it again: it keeps its
    // name, the switch, its mood, and how the dreams did.
    let out = matches!(&step, Some(Some(step)) if count::is_out(step));
    let there = !out && next.is_some_and(|dream| count::on_dream_card(s, &dream, w));
    let score = s.pane.native_duck_score().accepted_line();
    let explicit = matches!(&step, Some(Some(DuckStep::Handed | DuckStep::Unsure)));
    let mut words = says(
        s.pane.native_duck_mode(),
        count::waiting(s).count(),
        step,
        score.clone(),
    );
    if there && !explicit {
        words.desc = score.unwrap_or_default();
        words.metric.clear();
    }
    suppress_duplicate_ready(&mut words, active_dream);
    let counts = counts.filter(|_| !there);
    let Says { mode, metric, desc } = words;
    // Low, it gives a line back to the rows over it: the arrow stands beside the last words.
    let low = h < 110.;
    let side = (w * 0.35).clamp(112., 187.);
    let side = if low {
        side.min((h - 20.) / 0.512)
    } else {
        side
    };
    let room = (w - side - 27.).max(80.);
    let (metric_y, desc_y) = if low { (30., 54.) } else { (36., 66.) };
    let said = [&metric, &desc].into_iter().filter(|part| !part.is_empty());
    let said: String = said.map(|part| format!("{part}. ")).collect();
    let name = format!("Duck, {mode}. {said}{} Open", feels.words());
    // The card is one button, to the Duck page. The setting on it is a switch of its own.
    let beside = 27. + letters::width("Duck", set_in(typeface::HEADING));
    let switch = auto_switch(s, [beside, 2.], p, reduced);
    let base = el()
        .size(w, h)
        .role("button")
        .label(&name)
        .focusable(true)
        .focus_ring(2., 0., c(p.accent, 1.));
    let base = if reduced {
        base.instant_changes()
    } else {
        base.press_scale(0.972)
    };
    let card = base
        .key("open-rsi")
        .child(styled_label("Duck", typeface::HEADING, p.fg).absolute(17., 11.))
        .children(
            switch
                .is_none()
                .then(|| styled_label(mode, typeface::CAPTION, p.accent).absolute(beside, 15.)),
        )
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                // This one settings read is part of opening the inspector, never a draw-time read.
                s.evidence = Some(s.pane.native_latest_evidence());
                s.notice = None;
                s.draw("view evidence")
            }
        });
    if let Some((dream, left)) = counts {
        // The countdown takes the place of the words and the drawing. Cancel lies over the card:
        // it is no part of the button that opens the page.
        let at = [17., h - count::ROW - 3., w - 34.];
        let row = count::count_row(s, &dream, left, at, ground(p));
        let duck = mood::duck(feels, 26., p, reduced);
        let queued = left
            .is_none()
            .then(|| styled_label("Queued", typeface::ACTION, p.fg).absolute(w - 105., 11.));
        let card = card
            .child(area(w - 43., 6., 26., 26.).child(duck))
            .children(queued);
        return el()
            .size(w, h)
            .child(card)
            .children(switch)
            .child(row)
            .child(
                area(16., 0., (w - 32.).max(0.), 1.)
                    .key("duck-divider")
                    .fill(c(p.dim, 0.28)),
            );
    }
    let card = card
        .child(
            styled_label(metric, typeface::HEADING, p.fg)
                .absolute(17., metric_y)
                .size(room, 26.)
                .truncate(),
        )
        .child(
            styled_label(desc, typeface::ACTION, p.dim)
                .absolute(17., desc_y)
                .size(room, 18.)
                .truncate(),
        )
        .children(
            (!low).then(|| styled_label("Open  ›", typeface::ACTION, p.accent).absolute(17., 93.)),
        )
        .child(
            area(w - side - 13., (h - side * 0.512) * 0.5, side, side * 0.512)
                .key("verdict-loop")
                .center()
                .a11y_hidden()
                .child(mood::duck(feels, side * 0.5, p, reduced)),
        );
    let mut content = el().size(w, h).child(card).children(switch);
    // A quiet divider keeps the two systems legible while sharing one surface.
    content = content.child(
        area(16., 0., (w - 32.).max(0.), 1.)
            .key("duck-divider")
            .fill(c(p.dim, 0.28)),
    );
    content
}

/// The switch on the card: "Auto" and whether it is on. None where the person cannot change it
/// here, or where nothing is known yet.
fn auto_switch(s: &State, [x, y]: [f32; 2], p: Palette, reduced: bool) -> Option<El> {
    const TRACK: [f32; 2] = [32., 18.];
    const TALL: f32 = 30.;
    let on = match s.pane.native_duck_mode() {
        DuckMode::Auto => true,
        DuckMode::Choose => false,
        _ => return None,
    };
    let stamp = s.stamp;
    let words = letters::width("Auto", set_in(typeface::CAPTION));
    let knob = TRACK[1] - 4.;
    let track = area(words + 12., 10., TRACK[0], TRACK[1])
        .radius(TRACK[1] / 2.)
        .fill(c(
            if on { p.accent } else { p.dim },
            if on { 1. } else { 0.45 },
        ))
        .child(
            area(if on { TRACK[0] - knob - 2. } else { 2. }, 2., knob, knob)
                .radius(knob / 2.)
                .fill(c(0xffffff, 1.)),
        );
    let name = if on {
        "Auto is on: a new dream goes to your agent by itself. Turn off"
    } else {
        "Auto is off: you press Ask. Turn on"
    };
    let hit = area(x - 6., y, words + TRACK[0] + 22., TALL)
        .role("switch")
        .label(name)
        .focusable(true)
        .focus_ring(2., 0., c(p.accent, 1.))
        .radius(9.)
        .key("duck-switch")
        .child(
            styled_label("Auto", typeface::CAPTION, if on { p.accent } else { p.dim })
                .absolute(6., 13.),
        )
        .child(track)
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                s.deck.feedback =
                    (!s.pane.native_duck_set_auto(!on)).then_some("This could not be saved");
                s.draw("duck mode");
            }
        });
    Some(if reduced {
        hit.instant_changes()
    } else {
        hit.press_scale(0.96)
    })
}

/// The inks of the page's own ground.
fn ground(p: Palette) -> dream_actions::Ink {
    dream_actions::Ink {
        rest: p.dim,
        lit: p.fg,
        accent: p.accent,
    }
}

/// At most `most` lines of a card, from its left inset.
fn lines(
    value: impl Into<String>,
    role: typeface::Style,
    ink: u32,
    y: f32,
    w: f32,
    h: f32,
    most: usize,
) -> El {
    styled_label(value, role, ink)
        .absolute(PAD, y)
        .size(w, h)
        .wrap()
        .max_lines(most)
}

fn action(
    w: f32,
    title: &str,
    key: impl Into<String>,
    p: Palette,
    reduced: bool,
    selected: bool,
) -> El {
    let ink = if selected { p.fg } else { p.accent };
    let title = title.to_owned();
    let key: String = key.into();
    button(
        el().size(w, 44.).radius(12.).fill(c(
            if selected { p.accent } else { p.chip },
            if selected { 0.23 } else { 0.48 },
        )),
        &title,
        p,
        reduced,
    )
    .key(key)
    .center()
    .child(styled_label(title, typeface::ACTION, ink))
}

fn mode_card(s: &State, width: f32, p: Palette, reduced: bool) -> El {
    let mode = s.pane.native_duck_mode();
    let stamp = s.stamp;
    let half = (width - 2. * PAD - GAP) * 0.5;
    let mut card = face(width, 158., p).child(
        styled_label("How a dream reaches your agent", typeface::HEADING, p.fg).absolute(PAD, 13.),
    );
    for (i, (value, title, key)) in [
        (true, "By itself", "duck-auto"),
        (false, "When I press Ask", "duck-choose"),
    ]
    .into_iter()
    .enumerate()
    {
        let selected = mode
            == if value {
                DuckMode::Auto
            } else {
                DuckMode::Choose
            };
        card = card.child(
            action(half, title, key, p, reduced, selected)
                .absolute(PAD + i as f32 * (half + GAP), 42.)
                .on_press(move |s: &mut State| {
                    if s.stamp != stamp || s.evidence.is_none() {
                        return;
                    }
                    s.notice = Some(if !s.pane.native_duck_set_auto(value) {
                        "This could not be saved"
                    } else if value {
                        "On, in every window of this computer"
                    } else {
                        "Off, in every window of this computer"
                    });
                    s.draw("duck mode");
                }),
        );
    }
    let desc = match mode {
        _ if s.pane.native_duck_note() => count::NOTE,
        DuckMode::Auto => {
            "A new dream goes once: 5 seconds after it appears, or with your next message. \
             Cancel stops it. Your agent checks it and changes nothing."
        }
        DuckMode::SwitchedOff => "CSR_DUCK_AUTO_REVIEW=0 keeps this off on this computer.",
        DuckMode::NoBridge => {
            "Dreams go through the Bridge, and it is off here. Turn it on with: \
             csr-engine companion bridge on"
        }
        DuckMode::Choose | DuckMode::Unknown => {
            "Nothing goes by itself. Press Ask on a dream to send it to your agent."
        }
    };
    card.child(lines(
        desc,
        typeface::BODY,
        p.dim,
        98.,
        width - 2. * PAD,
        52.,
        3,
    ))
}

#[cfg(test)]
mod home_status_tests {
    use super::{says, suppress_duplicate_ready, DuckMode, DuckStep};

    #[test]
    fn empty_home_has_one_ready_status_and_active_dream_has_its_own_status() {
        let empty = says(DuckMode::Auto, 0, None, Some("3 accepted".into()));
        assert_eq!(empty.metric, "Ready for the next dream");

        let active = says(
            DuckMode::Auto,
            0,
            Some(Some(DuckStep::Sent)),
            Some("3 accepted".into()),
        );
        assert_eq!(active.metric, "Dream sent");
        assert_ne!(active.metric, "Ready for the next dream");

        let mut redundant = says(DuckMode::Auto, 0, None, None);
        suppress_duplicate_ready(&mut redundant, true);
        assert!(redundant.metric.is_empty());
    }
}

fn recall_card(s: &State, width: f32, p: Palette) -> El {
    let text = s
        .pane
        .native_duck_recall()
        .unwrap_or_else(|| "No recorded search results for this session yet.".into());
    face(width, 122., p)
        .child(styled_label("Session recall", typeface::HEADING, p.fg).absolute(PAD, 13.))
        .child(lines(
            text,
            typeface::BODY,
            p.fg,
            41.,
            width - 2. * PAD,
            44.,
            2,
        ))
        .child(lines(
            "Use is unknown until you confirm it.",
            typeface::CAPTION,
            p.dim,
            91.,
            width - 2. * PAD,
            24.,
            1,
        ))
}

fn dream_card(
    s: &State,
    d: &Value,
    width: f32,
    enabled: bool,
    p: Palette,
    reduced: bool,
) -> (El, f32) {
    let pending = enabled && open_dream(d);
    // Each part under the one before it, as tall as its words are.
    let room = width - 2. * PAD;
    let tall = |text: &str, role: typeface::Style, most: usize| {
        letters::lines(text, set_in(role), room).min(most) as f32 * role.line
    };
    let line = field(d, "line");
    let reason = Some(field(d, "text").trim()).filter(|r| !r.is_empty() && *r != line);
    let line_h = tall(line, typeface::VALUE, 4);
    let reason_y = 42. + line_h + 8.;
    let reason_h = reason.map_or(0., |r| tall(r, typeface::BODY, 3));
    // Its way to the agent takes the place of the line that says who has decided what.
    let way_y = reason_y + if reason.is_some() { reason_h + 8. } else { 0. };
    let way_h = count::height(s, d, room).unwrap_or(18.);
    let actions_y = way_y + way_h + 8.;
    let h = actions_y + if pending { dream_actions::ROW + 6. } else { 6. };
    let reader = field(d, "reader");
    let age = freshness(d, s.now());
    let meta = if reader.is_empty() {
        age
    } else {
        format!("{reader} · {age}")
    };
    let mut card = face(width, h, p)
        .child(styled_label("Dream", typeface::HEADING, p.fg).absolute(PAD, 13.))
        .child(ends_at(
            meta,
            typeface::CAPTION,
            p.dim,
            width - PAD,
            16.,
            (width - 92.).max(45.),
        ))
        .child(lines(line, typeface::VALUE, p.fg, 42., room, line_h, 4))
        .child(
            count::strip(s, d, [PAD, way_y, room], ground(p)).unwrap_or_else(|| {
                let said = decision(d);
                lines(said, typeface::ACTION, p.accent, way_y, room, 24., 1)
            }),
        );
    if let Some(reason) = reason {
        card = card.child(lines(
            reason,
            typeface::BODY,
            p.dim,
            reason_y,
            room,
            reason_h,
            3,
        ));
    }
    if pending {
        // The same row as under the dream on Home: the same words, signs and order.
        let prefix = format!("duck-{}-", field(d, "id"));
        let place = dream_actions::Place {
            prefix: &prefix,
            press: answer,
        };
        let at = [PAD, actions_y, room];
        card = card.child(dream_actions::row(s, d, at, ground(p), reduced, place));
    }
    (card, h)
}
/// An answer pressed on this page.
fn answer(s: &mut State, shown: &Value, choice: &'static str) {
    if !s.evidence.as_ref().is_some_and(|(on, _)| *on) {
        return;
    }
    // Recheck the setting at the click, in case the owner paused dreaming while this card was
    // open. No settings read occurs during layout.
    let current = s.pane.native_latest_evidence();
    if !current.0 {
        s.evidence = Some(current);
        s.notice = Some("Dreams are paused");
        s.draw("duck dream paused");
        return;
    }
    let now = s.now();
    // The pane repolls and verifies the exact displayed record before acting.
    let result = s.pane.native_dream_choice(shown, choice, None, now);
    s.notice = Some(result);
    s.draw("duck dream review");
}

fn review_card(s: &State, width: f32, p: Palette, reduced: bool) -> El {
    let stamp = s.stamp;
    let skills = s.pane.native_review_count(true);
    let goals = s
        .pane
        .native_goal_rows()
        .map(|rows| rows.iter().filter(|r| !r.accepted).count());
    let goal_count = goals
        .map(|n| format!("{n} to review"))
        .unwrap_or_else(|| "Unavailable".into());
    let mut card = face(width, 158., p)
        .child(styled_label("Improve this project", typeface::HEADING, p.fg).absolute(PAD, 13.));
    let row_w = width - 2. * PAD;
    for (i, (title, label, available)) in [
        ("Skills", format!("{skills} to review"), skills > 0),
        (
            "Derived goals",
            goal_count,
            goals.is_some() && s.pane.native_goal_room(),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let y = 43. + i as f32 * 52.;
        let row = el()
            .size(row_w, 44.)
            .radius(11.)
            .fill(c(p.chip, 0.43))
            .child(styled_label(title, typeface::ACTION, p.fg).absolute(10., 13.))
            .child(ends_at(
                label.clone(),
                typeface::CAPTION,
                p.dim,
                row_w - 10.,
                14.,
                (row_w * 0.45).max(54.),
            ));
        let row = if !available {
            row.label(format!("{title}: {label}"))
        } else {
            button(row, &format!("Review {title}, {label}"), p, reduced)
                .key(if i == 0 { "duck-skills" } else { "duck-goals" })
                .on_press(move |s: &mut State| {
                    if s.stamp != stamp || s.evidence.is_none() || s.pane.editing_goal() {
                        return;
                    }
                    if i == 0 {
                        if s.pane.native_open_home_review(true) {
                            s.evidence = None;
                            s.finish("review detail");
                        }
                    } else if s.pane.native_goal_context_current() && s.pane.native_goal_room() {
                        s.evidence = None;
                        s.notice = None;
                        s.key("G");
                    }
                })
        };
        card = card.child(row.absolute(PAD, y));
    }
    card
}

pub(in super::super) fn evidence(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    let stamp = s.stamp;
    let width = w - 2. * PAD;
    let enabled = s.evidence.as_ref().is_some_and(|(on, _)| *on);
    // The current pane's in-memory log may change after opening the inspector. Do not draw from
    // the old captured evidence tuple, and never open any database or transcript here.
    let dreams = s.pane.native_dreams();
    let open: Vec<_> = dreams
        .iter()
        .filter(|d| open_dream(d))
        .take(MAX_OPEN_DREAMS)
        .collect();
    let latest = dreams.iter().find(|d| sourced(d));
    let total_open = dreams.iter().filter(|d| open_dream(d)).count();
    let mut y = 59.;
    let mut body = rune::col()
        .key("rsi-detail")
        // Its sign stands before its name, as on every page.
        .child(area(PAD, 13., 24., 24.).child(mood::duck(mood::current(s, false), 24., p, reduced)))
        .child(styled_label("Duck", typeface::SECTION, p.fg).absolute(PAD + 33., 12.))
        .child(
            area(w - 91., 3., 76., 43.)
                .role("button")
                .label("Done")
                .focusable(true)
                .key("close-rsi")
                .center()
                .child(styled_label("Done", typeface::VALUE, p.accent))
                .on_press(move |s: &mut State| {
                    if s.stamp == stamp {
                        s.key("escape")
                    }
                }),
        );
    body = body.child(mode_card(s, width, p, reduced).absolute(PAD, y));
    y += 158. + GAP;
    if let Some(notice) = s.notice {
        body = body.child(
            face(width, 60., p)
                .child(lines(
                    notice,
                    typeface::ACTION,
                    p.accent,
                    10.,
                    width - 2. * PAD,
                    46.,
                    2,
                ))
                .absolute(PAD, y),
        );
        y += 60. + GAP;
    }
    if total_open == 0 {
        body = body.child(review_card(s, width, p, reduced).absolute(PAD, y));
        y += 158. + GAP;
    }
    let title = if enabled {
        "Dreams for this session"
    } else {
        "Dreams paused"
    };
    let description = if !enabled {
        "New dream activity is paused. Existing suggestions remain visible.".into()
    } else if total_open == 0 {
        "No open dream names its source.".into()
    } else {
        format!("{total_open} open · showing {}", open.len())
    };
    body = body
        .child(styled_label(title, typeface::HEADING, p.fg).absolute(PAD, y + 8.))
        .child(lines(
            description,
            typeface::CAPTION,
            p.dim,
            y + 34.,
            width,
            35.,
            2,
        ));
    y += 72.;
    if !open.is_empty() {
        for d in open {
            let (card, tall) = dream_card(s, d, width, enabled, p, reduced);
            body = body.child(card.absolute(PAD, y));
            y += tall + GAP;
        }
    } else if let Some(d) = latest {
        let (card, tall) = dream_card(s, d, width, false, p, reduced);
        body = body.child(card.absolute(PAD, y));
        y += tall + GAP;
    } else {
        body = body.child(
            face(width, 64., p)
                .child(lines(
                    "No dream of this session names its source.",
                    typeface::BODY,
                    p.dim,
                    12.,
                    width - 2. * PAD,
                    46.,
                    2,
                ))
                .absolute(PAD, y),
        );
        y += 64. + GAP;
    }
    if !dreams.is_empty() {
        body = body.child(
            action(
                width,
                "View all dreams",
                "duck-all-dreams",
                p,
                reduced,
                false,
            )
            .absolute(PAD, y)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp && s.evidence.is_some() && !s.pane.editing_goal() {
                    s.notice = None;
                    s.navigate(3, "d");
                }
            }),
        );
        y += 44. + GAP;
    }
    if total_open > 0 {
        body = body.child(review_card(s, width, p, reduced).absolute(PAD, y));
        y += 158. + GAP;
    }
    let (learned, tall) = learn::card(s, width, p, reduced);
    body = body.child(learned.absolute(PAD, y));
    y += tall + GAP;
    body = body.child(recall_card(s, width, p).absolute(PAD, y));
    y += 122. + GAP;
    let (trial, score, related) = s.pane.native_duck_trial();
    let trial_h = if related.is_some() { 246. } else { 186. };
    let mut test=face(width,trial_h,p)
        .child(styled_label("Dream retrieval",typeface::HEADING,p.fg).absolute(PAD,12.))
        .child(lines("Replay titles against their own evidence. A better match helps Duck find related work.",typeface::CAPTION,p.dim,42.,width-2.*PAD,48.,3))
        .child(lines(score,typeface::ACTION,p.fg,87.,width-2.*PAD,44.,2));
    if let Some(link) = related {
        test = test.child(lines(
            link,
            typeface::BODY,
            p.fg,
            130.,
            width - 2. * PAD,
            58.,
            3,
        ));
    }
    body = body.child(
        test.child(
            action(
                width - 2. * PAD,
                if trial {
                    "Restore baseline"
                } else {
                    "Run guarded trials"
                },
                "duck-trial",
                p,
                reduced,
                false,
            )
            .absolute(PAD, trial_h - 54.)
            .on_press(move |s: &mut State| {
                if s.stamp == stamp && s.evidence.is_some() {
                    s.notice = Some(if !s.pane.native_duck_set_trial(!trial) {
                        "Setting unavailable"
                    } else if trial {
                        "Baseline restored"
                    } else {
                        "Isolated trials enabled"
                    });
                    s.draw("duck mode");
                }
            }),
        )
        .absolute(PAD, y),
    );
    y += trial_h + GAP;
    spring(
        rune::col()
            .absolute(0., 56.)
            .size(w, (h - 137.).max(120.))
            .key("evidence-scroll")
            .scroll(rune::ScrollSpec::default())
            .child(body.size(w, y).min_h(y)),
        reduced,
    )
}

#[cfg(test)]
#[path = "duck_home_tests.rs"]
mod home_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_card_says_how_many_wait_and_what_happens_to_them() {
        let line = |mode, waiting, next, score: Option<&str>| {
            let says = says(mode, waiting, next, score.map(str::to_owned));
            format!("{} | {} | {}", says.mode, says.metric, says.desc)
        };
        let auto = DuckMode::Auto;
        let busy = DuckStep::Waiting("Waits until your agent is done");
        let answered = DuckStep::Answered {
            verdict: "already done",
            reason: "The notes do it.".into(),
            changed: false,
        };
        for (said, want) in [
            (
                line(auto, 3, None, None),
                "Auto | 3 dreams waiting | None is ready to send yet",
            ),
            (
                line(auto, 0, None, None),
                "Auto | Ready for the next dream | It goes to your agent by itself",
            ),
            (
                line(DuckMode::Choose, 0, None, None),
                "you press Ask | Ready for the next dream | Press Ask to send it",
            ),
            (
                line(DuckMode::NoBridge, 0, None, None),
                "off | Sends no dreams | The Bridge is off: nothing can be sent",
            ),
            (
                line(auto, 1, Some(None), None),
                "Auto | 1 dream waiting | The newest goes to your agent",
            ),
            (
                line(auto, 3, Some(Some(busy)), None),
                "Auto | 3 dreams waiting | Waits until your agent is done",
            ),
            (
                line(auto, 0, None, Some("Agent accepted 3 of 12 (25%)")),
                "Auto | Ready for the next dream | Agent accepted 3 of 12 (25%)",
            ),
            (
                line(auto, 2, None, Some("Agent accepted 3 of 12 (25%)")),
                "Auto | 2 dreams waiting | None is ready to send yet",
            ),
            (
                line(DuckMode::Choose, 2, None, None),
                "you press Ask | 2 dreams waiting | Press Ask to send one",
            ),
            // The agent has it: no card calls that dream waiting.
            (
                line(auto, 0, Some(Some(DuckStep::Sent)), Some("Agent accepted")),
                "Auto | Dream sent | No answer yet",
            ),
            (
                line(auto, 1, Some(Some(DuckStep::Handed)), None),
                "Auto | Queued | Goes with your next message",
            ),
            (
                line(auto, 1, Some(Some(DuckStep::Unsure)), None),
                "Auto | Not confirmed | Look at the prompt",
            ),
            (
                line(auto, 2, Some(Some(DuckStep::Sent)), None),
                "Auto | Dream sent | No answer yet · 2 more waiting",
            ),
            (
                line(auto, 0, Some(Some(DuckStep::Gone)), None),
                "Auto | Dream sent | It had already gone",
            ),
            (
                line(DuckMode::Choose, 1, Some(Some(answered)), None),
                "you press Ask | Your agent answered | Already done · 1 more waiting",
            ),
        ] {
            assert_eq!(said, want);
        }
    }
    #[test]
    fn only_scoped_open_dreams_can_be_reviewed() {
        let mut d = serde_json::json!({"id":"dream-one", "session":"session-one", "repo":"/project", "line":"A real source", "at":10});
        assert!(open_dream(&d));
        d["answer"] = Value::from("sent");
        assert!(!open_dream(&d));
        assert_eq!(decision(&d), "Sent · Verdict pending");
        d["answer"] = Value::Null;
        d["repo"] = Value::Null;
        assert!(!sourced(&d));
        assert!(!open_dream(&d));
        d["repo"] = Value::from("/project");
        d["label"] = Value::from("partial");
        assert!(!open_dream(&d));
    }
    #[test]
    fn decisions_never_infer_delivery_or_verdict() {
        for (answer, expected) in [
            ("sent", "Sent · Verdict pending"),
            ("rejected", "Declined"),
            ("ask_claude", "Not confirmed"),
            ("queued", "queued"),
            ("failed", "failed"),
        ] {
            assert_eq!(decision(&serde_json::json!({"answer":answer})), expected);
        }
        assert_eq!(decision(&Value::Null), "Awaiting your review");
        assert_eq!(
            freshness(&serde_json::json!({"at":100.}), 50.),
            "Time unavailable"
        );
        assert_eq!(freshness(&Value::Null, 100.), "Time unavailable");
    }
}
