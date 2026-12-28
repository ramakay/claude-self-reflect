//! One reading surface. Every collapsed icon is an input target, never a bitmap hit map.
use super::*;
use csr_engine::companion::render::observation::{self, Detail, ObsCard};
use rune::{col, row};
/// One name for each of these, wherever it is said.
pub(super) const SAME_PAGE: &str = "Same page?";
pub(super) const SKILLS: &str = "Skills";
pub(super) const TOLD: &str = "What Self-Reflect told the agent";
const LABELS: [&str; 8] = [
    "Bridge",
    "Duck",
    "Derived goals",
    "Dreams",
    "Usage",
    "Context",
    SAME_PAGE,
    SKILLS,
];

/// Return merged feed positions as `(is_bridge, source_index)`, newest first. Ties keep
/// the original timeline ahead of bridge rows while every source index stays intact.
fn merged_feed_order(timeline: &[f64], bridge: &[f64]) -> Vec<(bool, usize)> {
    let mut order: Vec<(f64, bool, usize)> = timeline
        .iter()
        .enumerate()
        .map(|(index, at)| (*at, false, index))
        .chain(
            bridge
                .iter()
                .enumerate()
                .map(|(index, at)| (*at, true, index)),
        )
        .collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    order
        .into_iter()
        .map(|(_, is_bridge, index)| (is_bridge, index))
        .collect()
}

#[cfg(test)]
mod merged_feed_tests {
    use super::merged_feed_order;

    #[test]
    fn interleaving_keeps_original_handoff_indices() {
        let order = merged_feed_order(&[10., 30., 20.], &[25., 15.]);
        assert_eq!(
            order,
            vec![(false, 1), (true, 0), (false, 2), (true, 1), (false, 0)]
        );
    }

    #[test]
    fn ties_keep_timeline_before_bridge_and_keep_indices() {
        let order = merged_feed_order(&[5., 9., 5.], &[5., 9.]);
        assert_eq!(
            order,
            vec![(false, 1), (true, 1), (false, 0), (false, 2), (true, 0)]
        );
    }

    #[test]
    fn empty_and_multi_page_inputs_are_stable() {
        assert!(merged_feed_order(&[], &[]).is_empty());
        assert_eq!(
            merged_feed_order(&[2., 1.], &[]),
            vec![(false, 0), (false, 1)]
        );
        assert_eq!(
            merged_feed_order(&[], &[2., 1.]),
            vec![(true, 0), (true, 1)]
        );
        let timeline: Vec<f64> = (0..15).map(|n| n as f64).collect();
        let bridge: Vec<f64> = (15..28).map(|n| n as f64).collect();
        let order = merged_feed_order(&timeline, &bridge);
        assert_eq!(order.len(), 28);
        assert_eq!(order[0], (true, 12));
        assert_eq!(order[12], (true, 0));
        assert_eq!(order[13], (false, 14));
        assert_eq!(order[27], (false, 0));
    }
}
static ROOM: Icon = glyph!(
    "room",
    "M2 18H22M6 5V20M18 5V20M2 14L6 8Q12 18 18 8L22 14M12 13V18"
);
static MEASURE: Icon = glyph!(
    "rsi",
    "M12 12C9 8 8 7 6 7C0 7 0 17 6 17C10 17 14 7 18 7C24 7 24 17 18 17C16 17 15 16 12 12"
);
static CTX: Icon = glyph!(
    "ctx",
    "M3 18A10 10 0 1 1 21 18M12 13L17 8M10 15A2 2 0 1 1 14 15A2 2 0 1 1 10 15"
);
fn symbol(i: usize) -> &'static Icon {
    match i {
        0 => &ROOM,
        1 => &MEASURE,
        2 => &GLYPHS[0],
        3 => &GLYPHS[1],
        4 => &GLYPHS[4],
        5 => &CTX,
        6 => &GLYPHS[2],
        7 => &GLYPHS[3],
        _ => &GLYPHS[5],
    }
}
fn selected(s: &State) -> Option<usize> {
    if let Some(d) = s.pane.edition.detail.as_ref() {
        return Some(match d.card {
            ObsCard::Bridge if s.pane.native_goals().2 => 2,
            ObsCard::Bridge => 0,
            ObsCard::ShouldBe => 7,
            ObsCard::Confusing => 6,
            _ => 8,
        });
    }
    if s.menu_open || s.summary.is_some() || s.pane.edition.page.is_some() {
        return Some(8);
    }
    if s.roster_open {
        return Some(0);
    }
    if s.evidence.is_some() {
        return Some(1);
    }
    if let Some(i) = s.expanded {
        return Some(i);
    }
    if s.discovering {
        return Some(3);
    }
    match s.active() {
        0 => None,
        5 => Some(0),
        4 => Some(4),
        3 => Some(3),
        n => Some(8 + n),
    }
}
fn paper(w: f32, p: Palette) -> El {
    if p.look.soft() {
        let sheet = col()
            .w(w)
            .padding(16.)
            .gap(8.)
            .radius(19.)
            .continuous_corners();
        // Shallow enough to fit the 11 pt between rows.
        return soft::raised(sheet, p, 0.65);
    }
    col()
        .w(w)
        .padding(16.)
        .gap(8.)
        .radius(19.)
        .continuous_corners()
        .fill(c(
            if p.look.light() { 0xfdfefe } else { 0x253039 },
            if p.opaque {
                1.
            } else if p.look.light() {
                0.80
            } else {
                0.75
            },
        ))
        .border_gradient(
            1.,
            c(0xffffff, if p.look.light() { 0.89 } else { 0.14 }),
            c(p.dim, 0.09),
        )
}
/// A row in a reading column. Sage's shade has to fit between rows.
fn row_face(w: f32, h: f32, p: Palette) -> El {
    if p.look.soft() {
        let row = el().size(w, h).radius(19.).continuous_corners();
        return soft::raised(row, p, 0.65);
    }
    face(w, h, p)
}
fn words(v: impl Into<String>, role: typeface::Style, col: u32) -> El {
    styled_label(v, role, col).w_full().wrap()
}
/// Words over a picture get a shade behind them. Sage's stand on an even dark ground, where a
/// shade only blurs their edges.
fn over_art(words: El, p: Palette, depth: f32) -> El {
    if p.look.soft() {
        return words;
    }
    words.text_shadow(0., 1., 4., c(0x010718, depth))
}
fn block(w: f32, p: Palette, name: &str, body: &str) -> El {
    let mut item = paper(w, p);
    if !name.is_empty() {
        item = item.child(words(name, typeface::VALUE, p.accent))
    }
    item.child(words(body, typeface::BODY, p.fg))
}
#[allow(clippy::too_many_arguments)]
pub(super) fn action<F: Fn(&mut State) + 'static>(
    s: &State,
    w: f32,
    p: Palette,
    reduced: bool,
    key: &str,
    title: &str,
    primary: bool,
    f: F,
) -> El {
    let frame = s.stamp;
    let ink = if primary && p.look.soft() {
        soft::INK_ON_TANGERINE
    } else if primary {
        p.bg
    } else {
        p.fg
    };
    let base = el().size(w, 44.);
    let base = if p.look.soft() {
        // The primary action is the one tangerine surface; the rest are raised.
        if primary {
            base.gradient(c(soft::TANGERINE_LIGHT, 1.), c(soft::TANGERINE, 1.))
        } else {
            soft::raised(base, p, 0.6)
        }
    } else if p.opaque {
        base.fill(c(if primary { p.accent } else { p.chip }, 1.))
    } else {
        let kind = if primary {
            crate::glass::Control::Primary
        } else {
            crate::glass::Control::Neutral
        };
        base.child(
            crate::glass::control(w, 44., 16., !p.look.light(), kind, p.accent).absolute(0., 0.),
        )
    };
    let a = base
        .key(key.to_owned())
        .role("button")
        .label(title)
        .focusable(true)
        .radius(15.)
        .continuous_corners()
        .center()
        .focus_ring(2., 0., c(p.accent, 1.))
        .hover_fill(c(ink, 0.045))
        .hover_border(c(p.accent, 0.83))
        .child(if w < 100. {
            label(title, 11., 650., ink).w(w - 6.).wrap()
        } else {
            styled_label(title, typeface::ACTION, ink)
        })
        .on_press(move |s: &mut State| {
            if s.stamp == frame {
                f(s)
            }
        });
    if reduced {
        a.instant_changes()
    } else {
        a.press_scale(0.961)
    }
}
fn heading(w: f32, p: Palette, i: usize, name: &str, meta: &str) -> El {
    let mut band = row()
        .w(w)
        .h(36.)
        .gap(9.)
        .center_y()
        .child(icon(symbol(i), 22.).color(c(p.accent, 1.)).a11y_hidden())
        .child(
            styled_label(name, typeface::SECTION, p.fg)
                .grow(1.)
                .shrink()
                .truncate(),
        );
    if !meta.is_empty() {
        band = band.child(styled_label(meta, typeface::ACTION, p.dim))
    }
    band
}
fn story(
    s: &State,
    w: f32,
    p: Palette,
    reduced: bool,
    night: bool,
    subject: &str,
    source: &str,
) -> El {
    let mut info = col().w(w).padding(16.).gap(7.);
    if !source.is_empty() {
        info = info.child(over_art(words(source, typeface::ACTION, 0xf5f6ff), p, 0.58))
    }
    info = info.child(over_art(
        words(subject, typeface::HEADING, 0xffffff),
        p,
        0.58,
    ));
    let bh = (w * 0.31).clamp(110., 182.);
    let card = col()
        .w(w)
        .radius(20.)
        .continuous_corners()
        .clip_rounded(20.)
        .key("expanded-story")
        .fill(c(if p.look.soft() { 0x1b2922 } else { 0x182035 }, 1.));
    let card = if p.look.soft() {
        card.child(el().size(w, bh).child(tiles::night_picture(w, bh, 1.)))
    } else {
        card.child(covers::cover(s, w, bh, night, p.opaque).key("expanded-art"))
            .child(el().size(w, bh))
    };
    let card = card.child(info);
    flight(card, if night { 3 } else { 2 }, reduced || p.look.soft())
}
fn capital(s: &str) -> String {
    let mut letters = s.chars();
    letters
        .next()
        .map(|a| a.to_uppercase().to_string() + letters.as_str())
        .unwrap_or_default()
}
fn controls(s: &State, d: &Detail, w: f32, p: Palette, reduced: bool) -> El {
    let mut keys = observation::cta_keys(Some(d));
    // Close and Back have the same target on Bridge.
    if keys.iter().any(|a| a.0 == "g") {
        keys.retain(|a| a.0 != "g")
    }
    let mut grid = col().w(w).gap(7.);
    // A button has the name of what it does.
    let title_of = |key: &str, label: &str| -> String {
        match (key, label) {
            ("s", "send" | "enter" | "Intervene") => plain_words::SEND.into(),
            ("c", _) if s.copied => "Copied".into(),
            ("esc", "close") => "Collapse".into(),
            _ => capital(label),
        }
    };
    let columns = if w < 438. || keys.iter().any(|v| v.1.len() > 10) {
        3
    } else {
        4
    };
    let widest = keys
        .iter()
        .map(|&(key, label)| letters::width(&title_of(key, label), set_in(typeface::ACTION)))
        .fold(0., f32::max);
    // In a slim panel three names do not fit beside each other.
    let fits = (w - 7. * (columns - 1) as f32) / columns as f32 >= widest + 12.;
    let columns = if fits { columns } else { columns - 1 };
    for group in keys.chunks(columns) {
        let width = (w - 7. * (group.len() - 1) as f32) / group.len() as f32;
        let mut buttons = row().w(w).gap(7.);
        for &(key, label) in group {
            let title = title_of(key, label);
            buttons = buttons.child(action(
                s,
                width,
                p,
                reduced,
                &format!("detail-{key}"),
                &title,
                key == "enter" || key == "tab",
                move |s| s.key(if key == "esc" { "escape" } else { key }),
            ));
        }
        grid = grid.child(buttons);
    }
    if d.card == ObsCard::Lost {
        // A thread's quick answers, two to a row as on the old text page.
        let half = (w - 7.) / 2.;
        for pair in [
            [("sub", "To a subagent"), ("side", "As a side task")],
            [("later", "Later"), ("drop", "Drop it")],
        ] {
            let mut buttons = row().w(w).gap(7.);
            for (pick, title) in pair {
                let id = format!("lost-{pick}");
                buttons = buttons.child(action(s, half, p, reduced, &id, title, false, move |s| {
                    if s.pane.native_lost_answer(pick, s.now()) {
                        s.finish("lost answer")
                    }
                }));
            }
            grid = grid.child(buttons);
        }
    }
    grid
}
#[path = "goal_page.rs"]
mod goal_page;
fn detail(s: &State, w: f32, p: Palette, reduced: bool, d: &Detail, i: usize) -> El {
    let mut stack = col().w(w).gap(11.).key("inline-detail");
    let goal = s.pane.native_goals().2;
    if s.pane.native_goals_shown() {
        return goal_page::sheet(s, w, p, reduced, i);
    }
    let title = match d.card {
        ObsCard::ShouldBe => SKILLS,
        ObsCard::Confusing => SAME_PAGE,
        ObsCard::Handed => TOLD,
        _ => &d.heading,
    };
    let counter = if goal {
        let (list, at, _) = s.pane.native_goals();
        list.filter(|l| !l.is_empty())
            .map(|l| format!("{} of {}", at + 1, l.len()))
            .unwrap_or_default()
    } else if d.place.1 > 1 && d.card != ObsCard::Bridge {
        format!("{} of {}", d.place.0, d.place.1)
    } else {
        String::new()
    };
    stack = stack.child(heading(w, p, i, title, &counter));
    if let Some((note, _)) = d.note {
        stack = stack.child(words(plain_words::said(note), typeface::VALUE, p.accent))
    }
    if let Some((view, _)) = &d.handed {
        if !view.kicker.is_empty() {
            let kicker = plain_words::said(&view.kicker);
            stack = stack.child(words(kicker, typeface::BODY, p.dim))
        }
        // A goal's words, but for one that is being written: that shows every key pressed.
        let writing = s.pane.editing_goal();
        let said = |line: &str| match (goal, writing) {
            (_, true) => line.to_owned(),
            (true, _) => plain_words::said(&tiles::unmarked(line)),
            _ => plain_words::said(line),
        };
        for section in &view.sections {
            let mut panel = paper(w, p);
            if !section.heading.is_empty() {
                panel = panel.child(words(said(&section.heading), typeface::HEADING, p.fg))
            }
            if !section.meta.is_empty() {
                panel = panel.child(words(said(&section.meta), typeface::CAPTION, p.dim))
            }
            for (idx, entry) in section.rows.iter().enumerate() {
                let mut text = entry
                    .label
                    .as_ref()
                    .map(|t| format!("{t}  "))
                    .unwrap_or_default();
                text.push_str(&said(&entry.text));
                if s.pane.editing_goal() && idx == 0 {
                    text.push('▏')
                }
                let active = text.starts_with('›');
                panel = panel.child(words(
                    text,
                    if active || idx == 0 {
                        typeface::VALUE
                    } else {
                        typeface::BODY
                    },
                    if active { p.accent } else { p.fg },
                ));
            }
            stack = stack.child(panel);
        }
        if !view.caption.is_empty() {
            let caption = plain_words::said(&view.caption);
            stack = stack.child(words(caption, typeface::CAPTION, p.dim))
        }
    } else if d.lost.is_some() {
        // Whole sentences, not lines cut for a text page: this page breaks them itself.
        stack = stack.child(block(
            w,
            p,
            "Handoff",
            &observation::rows(d, 4000)
                .into_iter()
                .skip(1)
                .map(|line| plain_words::said(&line))
                .collect::<Vec<_>>()
                .join("\n"),
        ));
    } else {
        let mut primary = paper(w, p);
        let tag = if d.same_page {
            "Dreamer’s assessment"
        } else {
            d.kind.unwrap_or("Observation")
        };
        if d.card != ObsCard::ShouldBe {
            primary = primary.child(words(capital(tag), typeface::ACTION, p.dim))
        }
        primary = primary.child(words(&d.line, typeface::HEADING, p.fg));
        stack = stack.child(primary);
        for (label, body) in [
            ("Evidence", &d.evidence),
            ("What happened", &d.explain),
            ("Next step", &d.next),
        ] {
            if !body.is_empty() {
                stack = stack.child(block(w, p, label, &plain_words::said(body)))
            }
        }
    }
    stack.child(controls(s, d, w, p, reduced))
}
#[path = "dream_card.rs"]
mod dream_card;
#[path = "figure_page.rs"]
mod figure_page;
#[path = "more.rs"]
mod more;
#[path = "pages.rs"]
pub(super) mod pages;
#[path = "plain_words.rs"]
mod plain_words;
#[path = "usage_plot.rs"]
pub(super) mod usage_plot;
pub(crate) use more::{keep_places as keep_menu_places, Places as MenuPlaces};
/// The question the old page has drawn, and the row its answers stand on.
fn drawn_dream(s: &State) -> Option<(usize, &serde_json::Value)> {
    let acts = s.pane.acts.iter();
    acts.map(|(row, act)| (*row, act))
        .find(|(_, a)| a["dream"].is_string() && !a["lost"].is_string())
}
/// Give an answer as a press on its words on the old page does.
fn press_drawn(s: &mut State, key: &str) {
    let Some((row, act)) = drawn_dream(s) else {
        return;
    };
    let spans = act["spans"].as_array().into_iter().flatten();
    let middle = |span: &serde_json::Value| Some((span[0].as_f64()? + span[1].as_f64()?) / 2.);
    let at = spans.filter(|span| span[2] == key).find_map(middle);
    if at.is_some_and(|x| s.pane.click(row, x as usize, s.now())) {
        s.finish("dream choice")
    }
}
fn dream(s: &State, w: f32, p: Palette, reduced: bool) -> El {
    if let Some(d) = s.deck.current() {
        return dream_card::page(s, w, p, reduced, d);
    }
    let data = &s.pane.edition;
    let mut list = col()
        .w(w)
        .gap(11.)
        .child(heading(w, p, 3, "Dreams", ""))
        .child(story(s, w, p, reduced, true, &data.question, data.reader));
    if let Some(setting) = what_if_setting(s, w, p, reduced) {
        list = list.child(setting);
    }
    if let Some(note) = &data.note {
        list = list.child(block(w, p, "", note))
    }
    if let Some((_, act)) = drawn_dream(s) {
        let place = dream_actions::Place {
            prefix: "",
            press: |s, _, key| press_drawn(s, key),
        };
        let dream = serde_json::json!({"id": act["dream"]});
        let ink = dream_actions::on_ground(p);
        let at = [6., 0., w - 12.];
        let row = dream_actions::row(s, &dream, at, ink, reduced, place);
        list = list.child(el().size(w, dream_actions::ROW).child(row));
    } else if data.offer && s.pane.native_what_if().is_none() {
        list = list.child(action(
            s,
            w,
            p,
            reduced,
            "offer",
            "Enable dreams",
            false,
            // Not the key `1`: with a question waiting on Bridge, that opens the question.
            |s| {
                if s.pane.native_enable_dreams() {
                    s.finish("enable dreams")
                }
            },
        ));
    }
    for (i, line) in data.queue.iter().enumerate() {
        if line != &data.question {
            list = list.child(fold(s, i, w, p, reduced, "In queue", line))
        }
    }
    list
}

pub(super) fn what_if_setting(s: &State, w: f32, p: Palette, reduced: bool) -> Option<El> {
    let (label, on, reason) = s.pane.native_what_if()?;
    let mut setting = col()
        .w(w)
        .gap(5.)
        .child(words(label, typeface::ACTION, p.fg));
    if let Some(reason) = reason {
        setting = setting.child(words(reason, typeface::ACTION, p.fg));
    }
    Some(setting.child(action(
        s,
        w,
        p,
        reduced,
        "what-if-setting",
        if on {
            "Turn what-if questions off"
        } else {
            "Turn what-if questions on"
        },
        false,
        |s| {
            if s.pane.native_toggle_what_if() {
                s.finish("what-if setting")
            }
        },
    )))
}
fn fold(s: &State, index: usize, w: f32, p: Palette, reduced: bool, label: &str, line: &str) -> El {
    let text = line.to_owned();
    let selected = s
        .chosen
        .as_ref()
        .is_some_and(|(i, t)| *i == index && t == line);
    let mut card =
        paper(w, p)
            .key(format!("story-{index}"))
            .child(words(label, typeface::ACTION, p.accent));
    let body = words(tiles::unmarked(line), typeface::BODY, p.fg);
    card = card.child(if selected { body } else { body.max_lines(2) });
    let stamp = s.stamp;
    let btn = button(card, line, p, reduced).on_press(move |s: &mut State| {
        if s.stamp == stamp {
            s.chosen = if selected {
                None
            } else {
                Some((index, text.clone()))
            };
            s.draw("toggle reading")
        }
    });
    if reduced {
        btn
    } else {
        btn.reflow_motion(Spring::new(0.36, 0.1))
    }
}
/// Agents or the quota figure is open, and nothing lies over it.
fn own_page(s: &State) -> bool {
    let open = &s.pane.instrument_open;
    (open.agents || open.figure) && !s.menu_open && s.summary.is_none()
}
fn contents(s: &State, w: f32, p: Palette, reduced: bool, i: usize) -> El {
    let data = &s.pane.edition;
    if let Some(d) = &data.detail {
        return detail(s, w, p, reduced, d, i);
    }
    if let Some(own) = data.page.as_ref().filter(|_| own_page(s)) {
        // Agents and the quota figure have pages of their own.
        return if s.pane.instrument_open.agents {
            pages::agents(s, w, p, reduced, &own.note)
        } else {
            figure_page::view(s, w, p)
        };
    }
    if s.menu_open {
        return more::menu(s, w, p, reduced);
    }
    if let Some(page) = s.summary.as_ref().or(s.pane.edition.page.as_ref()) {
        return more::page(s, w, p, reduced, page);
    }
    let mut root = col().w(w).gap(11.);
    if i == 4 {
        // First what the mark on the dock's tab stands for.
        root = root
            .children(pages::service(s, w, p))
            .children(pages::needs(w, p, &data.facts.needs));
    }
    match i {
        0 => return super::bridge_map::page(s, w, p, reduced),
        3 => return dream(s, w, p, reduced),
        4 => {
            root = usage_plot::page(root, s, w, p, reduced);
        }
        5 => {
            root = root.child(heading(w, p, i, "Context", ""));
            if let Some(parts) = &data.facts.context {
                root = root.child(figure_page::context_card(w, p, parts));
            }
            let mut count = 0;
            root = root.children(super::super::compact_card::setting(s, w, p, reduced));
            for m in team(s) {
                if let Some(n) = m["ctx_percent"].as_u64().filter(|n| *n <= 100) {
                    count += 1;
                    root = root.child(
                        row_face(w, 96., p)
                            .child(member_mark(s, m, p).absolute(16., 15.))
                            .child(
                                styled_label(alias(m), typeface::VALUE, p.fg)
                                    .absolute(78., 16.)
                                    .size(w - 105., 18.)
                                    .truncate(),
                            )
                            .child(
                                styled_label(
                                    format!("{n}% used   ·   {}% free", 100 - n),
                                    typeface::BODY,
                                    p.dim,
                                )
                                .absolute(78., 39.),
                            )
                            .child(
                                gauge(w - 32., 6., Some(n as u8), p.accent, p).absolute(16., 75.),
                            ),
                    );
                }
            }
            if count == 0 {
                root = root.child(block(w, p, "", "No context reading available."))
            }
        }
        9 | 10 => {
            let changes = i == 9;
            // Threads is a merged reading feed. Keep the original timeline indices in the
            // merge so a click still opens the exact handoff that produced that row.
            let feed = if changes {
                Vec::new()
            } else {
                let timeline_at: Vec<f64> = data.timeline.iter().map(|r| r.at).collect();
                let bridge_at: Vec<f64> = s.reader.rows.iter().map(|r| r.at).collect();
                merged_feed_order(&timeline_at, &bridge_at)
            };
            let length = if changes {
                data.shifts.len()
            } else {
                feed.len()
            };
            root = root.child(heading(
                w,
                p,
                i,
                if changes { "Changes" } else { "Threads" },
                &match length {
                    1 => "1 entry".to_owned(),
                    n => format!("{n} entries"),
                },
            ));
            if !changes && length > 0 && data.timeline.is_empty() {
                // What follows is the room's: this session has said nothing yet.
                root = root
                    .child(words(
                        "This session has no threads yet.",
                        typeface::BODY,
                        p.dim,
                    ))
                    .child(words("In this room", typeface::HEADING, p.fg).key("room-threads"));
            }
            if length == 0 {
                root = root.child(block(
                    w,
                    p,
                    "",
                    if changes {
                        "No changes recorded for this session."
                    } else {
                        "No threads recorded for this session."
                    },
                ));
                if !changes && !s.reader.status.is_empty() {
                    root = root.child(words(&s.reader.status, typeface::ACTION, p.dim));
                }
                return root;
            }
            let start = s.read_from.min((length - 1) / 12 * 12);
            let end = (start + 12).min(length);
            if changes {
                let shown = data.facts.changes.iter().enumerate();
                for (n, v) in shown.skip(start).take(12) {
                    root = root.child(pages::change(s, n, w, p, reduced, v))
                }
            }
            let shown = &feed[start.min(feed.len())..end.min(feed.len())];
            let same = |a_index: (bool, usize), b_index: (bool, usize)| {
                if !a_index.0 || !b_index.0 {
                    return false;
                }
                let (a, b) = (&s.reader.rows[a_index.1], &s.reader.rows[b_index.1]);
                !pages::note_event(s, a_index.1)
                    && !pages::note_event(s, b_index.1)
                    && !a.session.is_empty()
                    && a.session == b.session
                    && a.room_id == b.room_id
                    && a.agent_id == b.agent_id
            };
            let mut start_group = 0;
            while start_group < shown.len() {
                let mut end_group = start_group + 1;
                while end_group < shown.len() && same(shown[end_group - 1], shown[end_group]) {
                    end_group += 1;
                }
                let group = &shown[start_group..end_group];
                if group.len() == 1 {
                    root = root.child(pages::thread(s, group[0], (true, true), w, p, reduced));
                } else {
                    let mut conversation = col().w(w).gap(2.);
                    for (i, &row) in group.iter().enumerate() {
                        conversation = conversation.child(pages::thread(
                            s,
                            row,
                            (i == 0, i + 1 == group.len()),
                            w,
                            p,
                            reduced,
                        ));
                    }
                    root = root.child(conversation);
                }
                start_group = end_group;
            }
            if !changes && !s.reader.status.is_empty() {
                root = root.child(words(&s.reader.status, typeface::ACTION, p.dim));
            }
            if start > 0 || end < length {
                let mut row = row().w(w).gap(8.);
                for (allowed, step, title) in
                    [(start > 0, -12, "Previous"), (end < length, 12, "Next")]
                {
                    if allowed {
                        row = row.child(action(
                            s,
                            (w - 8.) / 2.,
                            p,
                            reduced,
                            title,
                            title,
                            false,
                            move |s| {
                                s.read_from = start.saturating_add_signed(step);
                                s.chosen = None;
                                s.draw("page")
                            },
                        ))
                    }
                }
                root = root.child(row)
            }
        }
        _ => {
            root = root
                .child(heading(w, p, i, LABELS.get(i).unwrap_or(&"Details"), ""))
                .child(block(w, p, "", "No current items."))
        }
    }
    root
}
/// Where a page starts, under the title bar, and what it leaves to the bar at the foot.
pub(super) const PAGE_TOP: f32 = 64.;
pub(super) const PAGE_FOOT: f32 = 75.;
pub(in super::super) fn present(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    if let Some(note) = s.pane.native_not_ready() {
        let sheet = paper(w - 32., p)
            .child(words("Nothing to show yet", typeface::HEADING, p.fg))
            .child(words(note, typeface::BODY, p.fg));
        let again = action(s, w - 32., p, reduced, "again", "Look again", true, |s| {
            s.key("r")
        });
        let page = col().w(w - 32.).gap(14.).child(sheet).child(again);
        return el().w_full().h_full().child(page.absolute(16., 76.));
    }
    let Some(i) = selected(s) else {
        return board(s, w, h, p, reduced);
    };
    let mut sheet = el().w_full().h_full().key("edition-reading");
    if p.look.soft() {
        // No cross-fade out: the arrival cover is Sage's page change.
        sheet = sheet.instant_changes();
    }
    let page = if s.roster_open {
        // The heights these two take off are those of a page under a taller head.
        roster(s, w, h + 143. - PAGE_TOP - PAGE_FOOT, p, reduced).absolute(0., PAGE_TOP)
    } else if s.evidence.is_some() {
        rsi::evidence(s, w, h + 137. - PAGE_TOP - PAGE_FOOT, p, reduced).absolute(0., PAGE_TOP)
    } else {
        let id = s
            .pane
            .edition
            .detail
            .as_ref()
            .map(|d| format!("{:?}-{}-{}", d.card, d.place.0, d.heading))
            .unwrap_or_default();
        let id = if i == 3 {
            format!("dream-{}", s.deck.page())
        } else if s.pane.native_goals_shown() {
            // Each goal's page starts at its top; the list keeps its place whatever is answered.
            format!("goals-{:?}", s.pane.native_goal_page())
        } else {
            id
        };
        let content = contents(s, w - 32., p, reduced, i);
        // Sage's shade falls outside each row, so its column scrolls the full
        // width and indents the rows instead. The rows stay where they were.
        let (x, span, content) = if p.look.soft() {
            let inset = row().w(w).child(el().size(16., 1.)).child(content);
            (0., w, inset)
        } else {
            (16., w - 32., content)
        };
        let key = format!("read-{i}-{id}-{}", s.read_from);
        let list = col()
            .key(key.clone())
            .absolute(x, PAGE_TOP)
            .size(span, (h - PAGE_TOP - PAGE_FOOT).max(1.))
            .scroll(rune::ScrollSpec::default())
            .on_scroll_offset_state(move |s: &mut State, at, tx| {
                // Kept for the way back to this page; nothing is drawn from it.
                s.scrolled(&key, at.offset[1]);
                tx.live_only()
            })
            .child(content)
            .child(el().size(1., 13.));
        // A page in mid-transition is composited above the arrival cover, so
        // Sage's pages change at once and the cover carries the motion.
        spring(list, reduced || p.look.soft())
    };
    sheet = sheet.child(page);
    if p.look.soft() {
        // Half a line of text over the bar read as a fault: the ground covers a line that the bar
        // cuts, and the rest fades into it.
        let (cover, fade) = s.page_end;
        let foot = h - PAGE_FOOT;
        let end = area(0., foot - cover - fade, w, fade);
        let end = end.gradient(c(p.bg, 0.), c(p.bg, 1.)).a11y_hidden();
        sheet = sheet.child(end.key("page-end"));
        if cover > 0. {
            let ground = area(0., foot - cover, w, cover).fill(c(p.bg, 1.));
            sheet = sheet.child(ground.a11y_hidden().key("page-cover"));
        }
    }
    sheet
}
