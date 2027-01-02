use super::*;
#[path = "codex_context.rs"]
mod codex_context;
#[path = "focus.rs"]
mod focus;
#[path = "rsi.rs"]
mod rsi;
pub(super) use dream_actions::{ink_of as answer_ink, is_answer as is_dream_answer};
pub(super) use focus::present;
pub(crate) use focus::{keep_menu_places, MenuPlaces};
pub(super) use tiles::tells_before;
#[path = "covers.rs"]
mod covers;
#[path = "dream_actions.rs"]
mod dream_actions;
#[cfg(test)]
#[path = "dream_actions_tests.rs"]
mod dream_actions_tests;
#[path = "goal_rows.rs"]
mod goal_rows;
#[path = "tiles.rs"]
mod tiles;

fn flight(node: El, i: usize, reduced: bool) -> El {
    if reduced {
        return node;
    }
    node.matched(format!("home-drop-{i}"))
        .matched_crop_centered()
        .matched_motion(Spring::new(
            if matches!(i, 2 | 3) { 0.53 } else { 0.45 },
            0.105,
        ))
}
fn face(w: f32, h: f32, p: Palette) -> El {
    if p.look.soft() {
        // No clip here: it would cut off the card's own light and shade.
        let card = el().size(w, h).radius(22.).continuous_corners();
        return soft::raised(card, p, 1.);
    }
    let light = p.look.light();
    el().size(w, h)
        .radius(20.)
        .continuous_corners()
        .clip_rounded(20.)
        .fill(c(
            if light { 0xfdfefe } else { 0x253039 },
            if p.opaque {
                1.
            } else if light {
                0.74
            } else {
                0.69
            },
        ))
        .border_gradient(
            1.,
            c(0xffffff, if light { 0.82 } else { 0.105 }),
            c(p.dim, 0.07),
        )
}
fn button(el: El, name: &str, p: Palette, reduced: bool) -> El {
    let e = el
        .role("button")
        .label(name)
        .focusable(true)
        .focus_ring(2., 0., c(p.accent, 1.))
        .hover_fill(if p.look.soft() {
            c(p.chip, 1.)
        } else {
            c(if p.look.light() { 0xffffff } else { 0x35424c }, 0.96)
        });
    if reduced {
        e.instant_changes()
    } else {
        e.press_scale(0.972)
    }
}
fn preview(text: &str, width: f32) -> String {
    let set = set_in(typeface::HEADING);
    let fits = |text: &str| letters::lines(text, set, width - 28.) <= 3;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if fits(&text) {
        return text;
    }
    // The most words, else the most letters, that still take three lines with the mark.
    let cut = |ends: Vec<usize>| {
        let n = ends.partition_point(|end| fits(&format!("{}…", &text[..*end])));
        n.checked_sub(1).map(|n| ends[n])
    };
    let end = cut(text.match_indices(' ').map(|(at, _)| at).collect())
        .or_else(|| cut(text.char_indices().map(|(at, _)| at).collect()));
    let mut line = &text[..end.unwrap_or(0)];
    while let Some((
        rest,
        "a" | "an" | "the" | "on" | "of" | "to" | "in" | "for" | "at" | "and" | "with" | "by",
    )) = line.rsplit_once(' ')
    {
        line = rest;
    }
    format!("{}…", line.trim_end_matches([',', '.', ':', ';', '…']))
}
pub(super) fn current_home_dream(s: &State) -> Option<serde_json::Value> {
    if s.active() != 0
        || s.expanded.is_some()
        || s.full_page
        || s.evidence.is_some()
        || s.pane.editing_goal()
    {
        return None;
    }
    let top = s
        .pane
        .acts
        .values()
        .find(|a| !a["lost"].is_string() && a["dream"].is_string())
        .and_then(|a| a["dream"].as_str())?;
    s.waiting.iter().find(|d| d["id"] == top).cloned()
}
/// The part of the dream's card that opens the Dreamer. It lies over the words, so its wash is a
/// faint one: an opaque fill hid the question under the pointer, and after a press on an answer.
/// Sage's dark tile lights up as a whole and needs none.
fn open_dreamer(s: &State, w: f32, h: f32, radius: f32, p: Palette, reduced: bool) -> El {
    let stamp = s.stamp;
    button(
        el().size(w, h).radius(radius).continuous_corners(),
        "Open Dreams",
        p,
        reduced,
    )
    .hover_fill(c(0xffffff, if p.look.soft() { 0. } else { 0.05 }))
    .key("dream-home-open")
    .absolute(0., 0.)
    .on_press(move |s: &mut State| {
        if stamp == s.stamp && !s.pane.editing_goal() {
            s.discovering = true;
            s.draw("expand home");
        }
    })
}
/// The answers under a dream on the picture tiles: the row and the air under it.
const STORY_ROW: f32 = dream_actions::ROW + 6.;
fn story_card(
    s: &State,
    w: f32,
    h: f32,
    p: Palette,
    reduced: bool,
    dream: bool,
    fit: tiles::Fit,
) -> El {
    let stamp = s.stamp;
    let (head, footer) = if dream {
        let q = s
            .pane
            .instrument_metrics
            .as_ref()
            .map(|m| m.question_lines.join(" "))
            .unwrap_or_default();
        (
            if q.is_empty() {
                "Review the latest dream".to_owned()
            } else {
                preview(&q, w)
            },
            "",
        )
    } else {
        let (msg, source) = s
            .visual
            .as_ref()
            .map(story::cover)
            .unwrap_or(("Review the current goals", "View goals"));
        (msg.to_owned(), source)
    };
    let name = if dream { "Dreams" } else { "Derived goals" };
    let selected = dream.then(|| current_home_dream(s)).flatten();
    let choices = selected.is_some();
    let empty_dream = dream && !choices;
    let content_h = if empty_dream {
        64.
    } else if dream {
        h - fit.gap - rsi::height(s.look.soft())
    } else {
        h
    };
    // Reserve the original tile footprint. With controls the name sits over the sky.
    let cover = if empty_dream {
        0.
    } else if choices {
        content_h - STORY_ROW - 69.
    } else {
        content_h - 124.
    };
    let title_y = if choices { 12. } else { cover + 9. };
    let text_y = cover + if choices { 4. } else { 30. };
    let i = usize::from(dream);
    // `shadow` would replace Sage's pair of shadows.
    let frame = if p.look.soft() {
        face(w, h, p)
    } else {
        face(w, h, p).shadow(
            4.,
            11.,
            c(0x04101e, if p.look.light() { 0.14 } else { 0.28 }),
        )
    };
    let mut card = if dream {
        frame
    } else {
        button(frame, name, p, reduced)
    }
    .key(format!("open-{i}"))
    .label(name)
    .children(
        (!empty_dream).then(|| covers::cover(s, w, cover, dream, p.opaque).key(format!("art-{i}"))),
    )
    .child(
        icon(&GLYPHS[i], 15.)
            .color(c(0xffffff, 1.))
            .absolute(14., title_y + 1.)
            .a11y_hidden(),
    )
    .child(
        styled_label(name, typeface::ACTION, 0xffffff)
            .text_shadow(0., 1., 4., c(0x020b20, 0.6))
            .absolute(35., title_y),
    )
    .children((!empty_dream).then(|| {
        styled_label(head, typeface::HEADING, 0xffffff)
            .text_shadow(0., 1., 4., c(0x020b20, 0.6))
            .absolute(14., text_y)
            .size(w - 28., 61.)
            .wrap()
            .max_lines(3)
    }))
    .child(
        styled_label(footer, typeface::CAPTION, 0xf5f6ff)
            .text_shadow(0., 1., 4., c(0x020b20, 0.6))
            .absolute(14., content_h - 26.)
            .size(w - 50., 17.)
            .truncate(),
    );
    if dream {
        let body_h = content_h - if choices { STORY_ROW } else { 0. };
        card = card.child(open_dreamer(s, w, body_h, 20., p, reduced));
        card = card.child(
            rsi::embedded_summary(s, w, rsi::height(s.look.soft()), p, reduced, choices)
                .absolute(0., content_h + fit.gap),
        );
    } else {
        card = card.on_press(move |s: &mut State| {
            if stamp != s.stamp || s.pane.editing_goal() {
                return;
            }
            if s.pane.native_goal_room() {
                s.key("G")
            } else {
                s.expanded = Some(2);
                s.draw("expand home")
            }
        });
    }
    if !dream {
        card = card.child(label("›", 19., 500., 0xffffff).absolute(w - 26., h - 32.));
    }
    if dream {
        let ink = dream_actions::OVER_ART;
        let room = w - 28.;
        if let Some(selected) = selected {
            // The last word may come a little nearer the edge than the question does.
            let at = [14., content_h - STORY_ROW, room + 8.];
            let row = dream_actions::row(s, &selected, at, ink, reduced, dream_actions::HOME);
            card = card.child(row);
        }
        // Over the sky, under the name.
        let y = if choices {
            34.
        } else {
            content_h - 7. - dream_actions::note_height(s, room)
        };
        if let Some(note) = dream_actions::note_line(s, [14., y, room], ink) {
            card = card.child(note);
        }
    }
    if !dream {
        if let Some(goals) = s.pane.native_goals().0 {
            card = card.child(
                area(w - 44., 12., 31., 23.)
                    .radius(12.)
                    .fill(c(0x131821, 0.73))
                    .center()
                    .child(styled_label(
                        goals.len().to_string(),
                        typeface::VALUE,
                        0xffffff,
                    )),
            );
        }
    }
    card
}
fn gauge(w: f32, h: f32, amount: Option<u8>, ink: u32, p: Palette) -> El {
    if p.look.soft() {
        return soft::gauge(w, h, amount, p);
    }
    let mut bar = area(0., 0., w, h)
        .radius(h / 2.)
        .fill(c(p.dim, 0.17))
        .a11y_hidden();
    if let Some(n) = amount.filter(|x| *x > 0) {
        let full = w * (n as f32 / 100.);
        bar = bar.child(
            area(0., 0., full, h)
                .radius((h * 0.5).min(full / 2.))
                .fill(c(ink, 1.)),
        );
    }
    bar
}
fn badge(s: &State, index: usize, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    let frame = s.stamp;
    let title = if index == 2 { "Same page?" } else { "Skills" };
    let amount = s.pane.native_review_count(index == 3);
    let center = w / 2.;
    let size = if s.context_open { 32. } else { 43. };
    let mut chip = button(face(w, h, p), title, p, reduced)
        .key(format!("open-{index}"))
        .child(
            medallion(size, p, false)
                .absolute(
                    center - size / 2.,
                    if s.context_open { h / 2. - 16. } else { 16. },
                )
                .center()
                .child(
                    icon(&GLYPHS[index], size * 0.53)
                        .color(c(p.fg, 1.))
                        .a11y_hidden(),
                ),
        )
        .on_press(move |s: &mut State| {
            if s.stamp == frame {
                if s.pane.native_open_home_review(index == 3) {
                    s.finish("review detail")
                } else {
                    s.expanded = Some(index + 4);
                    s.draw("empty review")
                }
            }
        });
    if !s.context_open {
        chip = chip.child(area(0., h - 31., w, 17.).center().child(styled_label(
            title,
            typeface::ACTION,
            p.fg,
        )));
    }
    if amount > 0 {
        let n = if amount > 99 {
            "99+".into()
        } else {
            amount.to_string()
        };
        chip = chip.child(
            area(
                (center + 8.).min(w - 26.),
                if s.context_open { h / 2. - 30. } else { 10. },
                24.,
                19.,
            )
            .radius(10.)
            .center()
            .fill(c(
                if p.look.soft() {
                    soft::TANGERINE
                } else if p.look.light() {
                    0x09685e
                } else {
                    0x91ead5
                },
                1.,
            ))
            .child(styled_label(
                n,
                typeface::CAPTION,
                if p.look.soft() {
                    soft::INK_ON_TANGERINE
                } else if p.look.light() {
                    0xffffff
                } else {
                    0x0a2926
                },
            )),
        );
    }
    chip
}
fn context(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    let user = team(s).iter().find(|m| m["you"] == true);
    let vendor = user.map(|m| field(m, "provider")).unwrap_or("");
    let live = user
        .filter(|_| vendor == "codex" && s.fixed.is_none() && s.captured_team.is_none())
        .and_then(|m| codex_context::percent(field(m, "session")));
    let percent = user
        .and_then(|v| v["ctx_percent"].as_u64())
        .filter(|v| *v <= 100)
        .map(|v| v as u8);
    // The Bridge may not know it yet; the title line's own reading then does.
    let percent = live.or(percent).or(s.pane.edition.facts.session.percent);
    let frame = s.stamp;
    let open = s.context_open;
    let ink = if percent.is_some_and(|n| n >= 80) {
        if p.look.light() {
            0xa95304
        } else {
            0xffbf69
        }
    } else {
        p.accent
    };
    let facts = &s.pane.edition.facts;
    let value = match (percent, facts.lanes.context.as_str()) {
        (Some(v), _) => format!("{v}% used"),
        (None, "") => "No reading".into(),
        (None, tokens) => tokens.to_owned(),
    };
    // The title line's two limits, on the figure itself: Sage's gauge has one colour.
    let tone = match facts.session.level {
        2 => title_line::red(p),
        1 => title_line::amber(p),
        _ => p.fg,
    };
    let mut row = button(face(w, h, p), "Session context", p, reduced)
        .key(if open { "context-wide" } else { "context" })
        .on_press(move |s: &mut State| {
            if frame == s.stamp {
                s.context_open = !open;
                s.draw("context toggle")
            }
        })
        .child(styled_label("Context", typeface::VALUE, p.fg).absolute(14., 12.))
        .child(label(if open { "‹" } else { "›" }, 20., 500., p.dim).absolute(w - 23., 7.))
        .child(
            styled_label(
                value,
                if w < 187. {
                    typeface::VALUE
                } else {
                    typeface::METRIC
                },
                tone,
            )
            .absolute(14., 35.),
        )
        .child(gauge(w - 28., 6., percent, ink, p).absolute(14., h - 22.));
    if open {
        if let Some(q) = percent {
            row = row.child(
                styled_label(format!("{}% free", 100 - q), typeface::ACTION, p.dim)
                    .absolute(w - 80., 41.),
            );
        }
        row = row.child(
            styled_label(
                if vendor == "codex" {
                    "Codex · Auto-compact"
                } else {
                    vendor
                },
                typeface::CAPTION,
                p.dim,
            )
            .absolute(78., 14.)
            .size(w - 112., 15.)
            .truncate(),
        );
    }
    if reduced {
        row
    } else {
        row.matched("context-width")
            .matched_crop()
            .matched_motion(Spring::new(0.42, 0.12))
    }
}
/// The Home's surfaces in board points: Bridge, RSI, goals, dreamer, quota,
/// context and the two review chips. The board and Sage's arrival both use it.
fn home_rects(s: &State, w: f32, h: f32) -> [[f32; 4]; 8] {
    whole_names(s, w, h, fitted_rects(s, w, h, home_fit(s, w, h)))
}
/// On a page with room to spare, the Bridge card grows until no name in it is cut.
fn whole_names(s: &State, w: f32, h: f32, mut at: [[f32; 4]; 8]) -> [[f32; 4]; 8] {
    let more = names_more(s, w - 32.);
    if more > 0. && at[5][1] + at[5][3] + more <= home_room(s, w, h) {
        at[0][3] += more;
        at[1..].iter_mut().for_each(|card| card[1] += more);
    }
    at
}
/// What the line about the background service takes over the cards; nothing while it runs.
fn service_room(s: &State, w: f32) -> f32 {
    match focus::pages::service_height(s, w - 32.) {
        0. => 0.,
        tall => tall + 9.,
    }
}
/// The part of a page `h` tall that is between the title bar and the bar at the foot.
pub(super) fn page_band(h: f32) -> (f32, f32) {
    (focus::PAGE_TOP, h - focus::PAGE_FOOT)
}
/// How far down the cards may reach before Home has to scroll.
fn home_room(s: &State, w: f32, h: f32) -> f32 {
    // As `notice` draws it: its lines, the padding around them and the gap under it.
    let note = s.pane.edition.note.as_ref().map_or(0., |note| {
        let lines = letters::lines(note, set_in(typeface::VALUE), w - 60.);
        41. + typeface::VALUE.line * lines as f32
    });
    h - SOFT_VIEW - note - service_room(s, w) + tiles::said(s, w - 32.)
}
fn hard_story_rects(
    inner: f32,
    y: f32,
    gap: f32,
    top: f32,
    dream_base: f32,
    duck: f32,
) -> ([[f32; 4]; 2], f32) {
    let combined = dream_base + gap + duck;
    if inner >= 600. {
        let pair = (inner - gap) / 2.;
        let dream_y = y;
        let dream_x = 16. + pair + gap;
        (
            [[16., y, pair, top], [dream_x, dream_y, pair, combined]],
            dream_y + dream_base + gap,
        )
    } else {
        let goals_y = y + combined + gap;
        (
            [[16., goals_y, inner, top], [16., y, inner, combined]],
            y + dream_base + gap,
        )
    }
}
/// The loosest setting that shows the Home whole above the bar. None does: the tightest, so that
/// the first screen holds as much as it can, and the rest scrolls.
fn home_fit(s: &State, w: f32, h: f32) -> tiles::Fit {
    if !s.look.soft() {
        return tiles::Fit::FULL;
    }
    let room = home_room(s, w, h);
    let ends = |fit: tiles::Fit| {
        let tools = fitted_rects(s, w, h, fit)[5];
        tools[1] + tools[3]
    };
    let steps = tiles::Fit::STEPS;
    let fits = steps.into_iter().find(|fit| ends(*fit) <= room);
    fits.unwrap_or(steps[steps.len() - 1])
}
/// What a soft Home leaves to the title above it and the bar below.
const SOFT_VIEW: f32 = 56. + 70.;
fn fitted_rects(s: &State, w: f32, h: f32, fit: tiles::Fit) -> [[f32; 4]; 8] {
    let inner = w - 32.;
    let gap = fit.gap;
    let top = (h - 721.).clamp(224., 273.);
    let bridge = bridge_height(s);
    let duck = rsi::height(s.look.soft());
    let dream_base = if current_home_dream(s).is_some() {
        top
    } else {
        64.
    };
    // Dreams and Duck share the dream's rectangle. Its actions stay above the Duck section; a
    // full room pushes the last cards below the edge.
    let usage_y = bridge + gap;
    let used = focus::usage_plot::home_height(s, inner);
    let y = usage_y + used + gap;
    let ([goals, dream], duck_y) = if s.look.soft() {
        tiles::rects(s, inner, y, duck, fit)
    } else {
        hard_story_rects(inner, y, gap, top, dream_base, duck)
    };
    let ends = |r: [f32; 4]| r[1] + r[3];
    let tools_y = ends(goals).max(duck_y + duck) + gap;
    let small = if s.context_open {
        55.
    } else {
        (inner * 0.225).max(97.)
    };
    let ctx = inner - 2. * (small + gap);
    [
        [16., 0., inner, bridge],
        [16., duck_y, inner, duck],
        goals,
        dream,
        [16., usage_y, inner, used],
        [16., tools_y, ctx, 96.],
        [16. + ctx + gap, tools_y, small, 96.],
        [16. + ctx + gap + small + gap, tools_y, small, 96.],
    ]
}

#[cfg(test)]
mod home_layout_tests {
    use super::hard_story_rects;

    #[test]
    fn dark_home_keeps_duck_inside_dream_card_at_both_widths() {
        let (wide, wide_duck_y) = hard_story_rects(600., 100., 11., 273., 273., 124.);
        assert_eq!(wide[0], [16., 100., 294.5, 273.]);
        assert_eq!(wide[1], [321.5, 100., 294.5, 408.]);
        assert_eq!(wide_duck_y, 384.);

        let (narrow, narrow_duck_y) = hard_story_rects(420., 100., 11., 273., 273., 124.);
        assert_eq!(narrow[0], [16., 519., 420., 273.]);
        assert_eq!(narrow[1], [16., 100., 420., 408.]);
        assert_eq!(narrow_duck_y, 384.);

        let (idle, idle_duck_y) = hard_story_rects(420., 100., 11., 273., 64., 124.);
        assert_eq!(idle[0], [16., 310., 420., 273.]);
        assert_eq!(idle[1], [16., 100., 420., 199.]);
        assert_eq!(idle_duck_y, 175.);
    }
}
/// What the old page says over its cards: a handoff that waits, or what a key just did. A press
/// opens Bridge, where a handoff is accepted.
fn notice(s: &State, note: &str, w: f32, p: Palette, reduced: bool) -> El {
    let stamp = s.stamp;
    let sheet = rune::col()
        .w(w - 32.)
        .padding(14.)
        .radius(19.)
        .continuous_corners();
    let sheet = if p.look.soft() {
        soft::raised(sheet, p, 0.65)
    } else {
        sheet.fill(c(p.chip, 1.))
    };
    let words = styled_label(note, typeface::VALUE, p.accent)
        .w_full()
        .wrap();
    let card = button(sheet.child(words), note, p, reduced).on_press(move |s: &mut State| {
        if s.stamp == stamp {
            s.navigate(5, "g")
        }
    });
    rune::row()
        .w(w)
        .key("home-notice")
        .child(el().size(16., 1.))
        .child(rune::col().gap(12.).child(card).child(el().size(1., 1.)))
}
pub(super) fn board(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    let fit = home_fit(s, w, h);
    let at = whole_names(s, w, h, fitted_rects(s, w, h, fit));
    let ends = at[5][1] + at[5][3];
    // Shown whole, it has nothing to scroll to.
    let tall = if p.look.soft() && ends <= h - SOFT_VIEW {
        ends
    } else {
        ends + 96.
    };
    // Sage's own arrival carries the page change; a second flight under it
    // would paint cards in two places at once.
    let land = reduced || p.look.soft();
    let [_, _, gw, gh] = at[2];
    let [_, _, dw, dh] = at[3];
    let (goals, dream) = if p.look.soft() {
        (
            tiles::goals(s, [gw, gh], fit, p, reduced),
            tiles::dreamer(s, [dw, dh], fit, p, reduced),
        )
    } else {
        (
            story_card(s, gw, gh, p, reduced, false, fit),
            story_card(s, dw, dh, p, reduced, true, fit),
        )
    };
    let cards = [
        bridge(s, at[0][2], at[0][3], p, reduced),
        // Duck is rendered inside the shared Dreams card at the same home coordinates.
        el().size(at[1][2], at[1][3]),
        goals,
        dream,
        focus::usage_plot::home(s, at[4][2], at[4][3], p, reduced),
        context(s, at[5][2], at[5][3], p, reduced),
        badge(s, 2, at[6][2], at[6][3], p, reduced),
        badge(s, 3, at[7][2], at[7][3], p, reduced),
    ];
    let mut grid = el().size(w, tall).min_h(tall).key("edition-grid");
    let mut cards: Vec<_> = cards.into_iter().zip(at).enumerate().collect();
    // Tab goes from top to bottom, as the eye does.
    cards.sort_by(|(_, (_, a)), (_, (_, b))| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0])));
    for (i, (card, [x, y, _, _])) in cards {
        grid = grid.child(flight(card, i, land).absolute(x, y));
    }
    // Sage is solid: the page ends above the dock and fades there, so nothing
    // runs beside or behind the bar.
    let view = if p.look.soft() {
        h - SOFT_VIEW
    } else {
        h - 56.
    };
    let mut home = rune::col()
        .absolute(0., 56.)
        .size(w, view)
        .key("edition-home")
        .scroll(rune::ScrollSpec::default());
    if let Some(line) = focus::pages::service(s, w - 32., p) {
        let band = el().size(w, service_room(s, w));
        home = home.child(band.child(line.absolute(16., 0.)));
    }
    if let Some(note) = &s.pane.edition.note {
        home = home.child(notice(s, note, w, p, reduced));
    }
    home = home.child(grid);
    if p.look.soft() {
        home = home.mask_fade_y(0., 10. / view.max(10.));
    }
    spring(home, land)
}
/// Where this page's surfaces stand below the 56 pt title bar, for Sage's arrival.
/// The Home rects repeat `board`; `theme_cases` compares them with its layout.
pub(super) fn drops(s: &State, w: f32, h: f32) -> Vec<[f32; 4]> {
    let inner = w - 32.;
    if s.spot() != crate::nav::Spot::Home {
        let [top, foot] = [focus::PAGE_TOP, focus::PAGE_FOOT];
        return vec![[16., top - 56., inner, (h - top - foot).max(1.)]];
    }
    let mut all = home_rects(s, w, h).to_vec();
    let over = service_room(s, w);
    all.iter_mut().for_each(|d| d[1] += over);
    all.retain(|d| d[1] < h - 56.);
    all
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn story_headlines_keep_short_text_and_clip_long_questions_at_word_boundaries() {
        letters::in_panel_type(|| {
            assert_eq!(preview("  Ready   to test? ", 255.), "Ready to test?");
            let long = "What if the new read-only skill-rows command ran once on a sealed copy of the data before the next release of the panel?";
            let cut = preview(long, 255.);
            let kept = cut.strip_suffix('…').expect("it is cut");
            assert!(long.starts_with(kept) && long[kept.len()..].starts_with(' '));
            // It fills its three lines: one more pair of words would not fit.
            let set = set_in(typeface::HEADING);
            assert_eq!(letters::lines(&cut, set, 227.), 3);
            assert!(kept.len() > 60, "{cut}");
            assert!(preview(&"海".repeat(100), 200.).ends_with('…'));
        });
    }
}
