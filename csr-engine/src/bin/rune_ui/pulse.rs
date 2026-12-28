//! Pulse puts navigation outside the pane surface so it never steals a card tap.
use super::*;
use rune::{icon, Current, Icon, Spring};

// All paths share a 24 pt grid. Rune rasterizes them at the actual device scale.
macro_rules! symbol {
    ($name:literal, $path:literal) => {
        Icon { name: concat!("csr-pulse-", $name), view: 24.,
            body: concat!(r#"<path fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" d=""#, $path, r#""/>"#) }
    };
}

pub(super) fn rail(s: &State, h: f32, p: Palette, reduced: bool) -> El {
    let frame = s.stamp;
    let dark = !p.look.light();
    let mut rail = area(0., 0., 72., h)
        .fill(c(
            if dark { 0x06121c } else { 0xffffff },
            if p.opaque { 1. } else { 0.25 },
        ))
        .role("navigation")
        .label("Sections")
        .child(area(71., 0., 1., h).fill(c(p.fg, 0.07)));
    let step = ((h - 54.) / 6.).min(65.);
    for (i, (name, key)) in NAV.into_iter().enumerate() {
        let selected = s.active() == i;
        let ink = if selected { p.accent } else { p.dim };
        let mut tab = area(6., 50. + step * i as f32, 59., step - 6.)
            .radius(10.)
            .key(name)
            .role("button")
            .label(name)
            .on_press(move |s: &mut State| {
                if frame == s.stamp {
                    s.navigate(i, key)
                }
            });
        if selected {
            tab = tab.current(Current::Page).fill(c(p.accent, 0.11));
        }
        let y = (step - 45.) / 2.;
        tab = tab
            .child(
                area(0., y, 59., 22.).center().child(
                    icon(&SYMBOLS[i], 19.)
                        .color(c(ink, 1.))
                        .icon_stroke_scale(if i == 4 { 1.55 } else { 0.95 })
                        .a11y_hidden(),
                ),
            )
            .child(area(0., y + 25., 59., 14.).center().child(styled_label(
                name,
                typeface::CAPTION,
                ink,
            )));
        rail = rail.child(feedback(tab, dark, reduced));
    }
    rail
}

static SYMBOLS: [Icon; 6] = [
    symbol!("home", "M2 10.5L10.7 3.1Q12 2 13.3 3.1L22 10.5M4.5 8.6V19Q4.5 21 6.5 21H9.5V15Q9.5 14 10.5 14H13.5Q14.5 14 14.5 15V21H17.5Q19.5 21 19.5 19V8.6"),
    symbol!("changes", "M3 7H20M16 3L20 7L16 11M21 17H4M8 13L4 17L8 21"),
    symbol!("threads", "M7 5H16Q20 5 20 8.5Q20 12 16 12H8Q4 12 4 15.5Q4 19 8 19H17M7 5A2 2 0 1 1 3 5A2 2 0 1 1 7 5M21 19A2 2 0 1 1 17 19A2 2 0 1 1 21 19"),
    symbol!("dreams", "M20 15A9 9 0 1 1 9 3A9.5 9.5 0 0 0 20 15ZM17 2V9M13.5 5.5H20.5"),
    symbol!("usage", "M4.5 20V13M12 20V4M19.5 20V9"),
    symbol!("bridge", "M2 18H22M5 21V5M19 21V5M2 12Q4 11 5 7Q12 19 19 7Q20 11 22 12M9 12V18M15 12V18"),
];

static TARGET: Icon = symbol!(
    "target",
    "M21 12A9 9 0 1 1 12 3M17 12A5 5 0 1 1 12 7M12 12L21 3M17 3H21V7"
);
static CHEVRON: Icon = symbol!("next", "M9 5L16 12L9 19");

fn feedback(button: El, dark: bool, reduced: bool) -> El {
    let button = button
        .focusable(true)
        .focus_ring(2., 0., c(if dark { 0x91d4ff } else { 0x0059a9 }, 1.))
        .hover(if dark {
            c(0xffffff, 0.09)
        } else {
            c(0x254575, 0.07)
        });
    if reduced {
        button.instant_changes()
    } else {
        button.press_scale(0.966)
    }
}

pub(super) fn summaries(s: &State, w: f32, p: Palette, reduced: bool, opaque: bool) -> El {
    let (goals, _, shown) = s.pane.native_goals();
    let eligible = s
        .pane
        .native_weekly
        .iter()
        .flatten()
        .filter(|g| story::amount(**g, s.now()).is_some())
        .count();
    let bridge = s
        .pane
        .native_leader
        .as_ref()
        .map(|v| {
            if w < 450. {
                v.1.split_once(" (")
                    .and_then(|(_, name)| name.strip_suffix(')'))
                    .unwrap_or(&v.1)
                    .to_owned()
            } else {
                v.1.clone()
            }
        })
        .unwrap_or_else(|| {
            if s.pane.native_goal_room() {
                "In room"
            } else {
                "Check"
            }
            .into()
        });
    let dark = !p.look.light();
    let mut strip = area(0., 41., w, 53.).key("pulse-summaries");
    let tint: [u32; 3] = match p.look.study() {
        Some(Study::Tide) if pigment().is_some() => [p.accent, p.other, p.accent],
        Some(Study::Tide) => [0x5cf0ff, 0x8fc2ff, 0x7dffd8],
        Some(Study::Ember) => [0xffb347, 0xff8a3d, 0xf2d08a],
        None => {
            if dark {
                [0xff7099, 0x67baff, 0x47dfc8]
            } else {
                [0xdd1b50, 0x0069d9, 0x007d71]
            }
        }
    };
    let width = (w - 40.) / 3.;
    let stamp = s.stamp;
    for (i, (title, value, symbol)) in [
        (
            "Goals",
            goals
                .map(|l| format!("{} total", l.len()))
                .unwrap_or("Unknown".into()),
            &TARGET,
        ),
        (
            "Quota",
            if eligible == 0 {
                "Unknown".into()
            } else {
                format!("{eligible} fresh")
            },
            &SYMBOLS[4],
        ),
        ("Bridge", bridge, &SYMBOLS[5]),
    ]
    .into_iter()
    .enumerate()
    {
        let ink = tint[i];
        let mut chip = glass::lens(width, 50., 17., dark, opaque)
            .absolute(12. + i as f32 * (width + 8.), 0.)
            .key(format!("pulse-{title}"))
            .role("button")
            .label(format!("{title} · {value}"))
            .on_press(move |s: &mut State| {
                if stamp != s.stamp || s.pane.editing_goal() {
                    return;
                }
                if i == 0 {
                    if shown {
                        s.key("escape")
                    } else if s.pane.native_goal_room() {
                        s.key("G")
                    } else {
                        s.navigate(5, "g")
                    }
                } else if i == 1 {
                    s.navigate(4, "v")
                } else {
                    s.navigate(5, "g")
                }
            });
        let wide = width >= 115.;
        let (dx, size) = if wide { (45., 23.) } else { (30., 19.) };
        let mut emblem = area((dx - size) * 0.5, 25. - size * 0.5, size, size).a11y_hidden();
        if wide {
            emblem = emblem.child(
                area(-4., -4., 31., 31.)
                    .radius(15.5)
                    .fill(c(ink, if dark { 0.16 } else { 0.09 })),
            );
            chip = chip.child(
                icon(&CHEVRON, 12.)
                    .absolute(width - 20., 8.)
                    .color(c(p.dim, 0.82))
                    .a11y_hidden(),
            );
        }
        chip = chip
            .child(
                emblem.child(
                    icon(symbol, size)
                        .color(c(ink, 1.))
                        .icon_stroke_scale(if i == 1 { 1.9 } else { 1.12 }),
                ),
            )
            .child(styled_label(title, typeface::CAPTION, p.dim).absolute(dx, 6.))
            .child(
                styled_label(
                    value,
                    if wide {
                        typeface::VALUE
                    } else {
                        typeface::ACTION
                    },
                    p.fg,
                )
                .absolute(dx, 23.)
                .size(width - dx - 4., 21.)
                .truncate(),
            );
        strip = strip.child(feedback(chip, dark, reduced));
    }
    strip
}
fn floating(s: &State, w: f32, h: f32, p: Palette, reduced: bool, opaque: bool) -> El {
    let dark = !p.look.light();
    let dw = (w - 32.).min(336.);
    let active = s.bar_tab();
    // The open tab is as wide as its icon and its name, and no other is under 44 for it.
    let named = active.map_or(0., |i| {
        let name = letters::width(NAV[i].0, set_in(typeface::ACTION));
        (22. + 5. + name + 26.).min(dw - 12. - 5. * 44.)
    });
    let step = (dw - 12. - named) / if active.is_some() { 5. } else { 6. };
    let place = |i: usize| {
        let wide = active.filter(|a| *a < i).map_or(0., |_| named - step);
        let x = 6. + i as f32 * step + wide;
        (x, if active == Some(i) { named } else { step })
    };
    let soft_look = p.look.soft();
    let bar = if soft_look {
        soft::raised(el().size(dw, 44.).radius(22.), p, 0.7)
    } else {
        glass::dock_glass(dw, 44., dark, opaque, false).shadow(
            5.,
            15.,
            c(0x020c1e, if dark { 0.34 } else { 0.2 }),
        )
    };
    let mut dock = bar
        .absolute((w - dw) / 2., h - 63.)
        .key("pulse-dock")
        .role("navigation")
        .label("Sections");
    // Sage's marker is a tangerine drop that the pill pours into. A page off the bar has none.
    if let Some((x, span)) = active.map(place) {
        let pill = if soft_look {
            el().size(span - 2., 36.).child(soft::pour(
                span - 2.,
                36.,
                s.liquid.peek(std::time::Instant::now()),
            ))
        } else {
            glass::dock_glass(span - 2., 36., dark, opaque, true)
        };
        let mut marker = pill
            .absolute(1., 4.)
            .key("pulse-selection")
            .offset(x, 0.)
            .a11y_hidden();
        if opaque && !soft_look {
            marker = marker.fill(c(p.accent, 0.35))
        }
        if !reduced {
            marker = marker
                .offset_motion(Spring::new(0.42, 0.16))
                .pixel_snap_offset(false)
        }
        dock = dock.child(marker);
    }
    let stamp = s.stamp;
    for (i, (name, key)) in NAV.into_iter().enumerate() {
        let selected = Some(i) == active;
        let ink = if selected && soft_look {
            soft::INK_ON_TANGERINE
        } else if selected {
            if dark {
                0xffffff
            } else {
                0x003d52
            }
        } else {
            p.fg
        };
        let glyph = icon(&SYMBOLS[i], if selected { 22. } else { 20. })
            .color(c(ink, 1.))
            .icon_stroke_scale(if i == 4 {
                1.8
            } else if selected {
                1.20
            } else {
                1.0
            })
            .a11y_hidden();
        // The open tab carries its name; the others give it the room.
        let face = if selected {
            rune::row()
                .gap(5.)
                .center_y()
                .child(glyph)
                .child(styled_label(name, typeface::ACTION, ink).key("dock-name"))
        } else {
            glyph
        };
        let (x, span) = place(i);
        let mut tab = area(x, 0., span, 44.)
            .key(name)
            .role("button")
            .radius(22.)
            .label(name)
            .center()
            .child(face)
            .on_press(move |s: &mut State| {
                if stamp == s.stamp {
                    s.navigate(i, key)
                }
            });
        if selected {
            tab = tab.current(Current::Page)
        } else if let Some(said) = calls(s, i) {
            // Something behind this tab waits for a person.
            tab = tab.child(
                area(span / 2. + 6., 9., 8., 8.)
                    .key(format!("calls-{name}"))
                    .role("status")
                    .label(said)
                    .radius(4.)
                    .border(1.5, c(p.bg, 1.))
                    .fill(c(if soft_look { soft::TANGERINE } else { p.accent }, 1.)),
            );
        }
        dock = dock.child(feedback(tab, dark, reduced));
    }
    dock
}
/// What waits behind a tab: a question on Bridge, a fault on Usage. The old panel's key line had
/// the first as "g bridge (1)".
fn calls(s: &State, tab: usize) -> Option<String> {
    let facts = &s.pane.edition.facts;
    match tab {
        4 if facts.service.is_some() || !facts.needs.is_empty() => Some("needs you".into()),
        5 => facts.count.waits(),
        _ => None,
    }
}
pub(super) fn dock(s: &State, w: f32, h: f32, p: Palette, reduced: bool, opaque: bool) -> El {
    if bento::enabled() && bento::edition_enabled() {
        return floating(s, w, h, p, reduced, opaque);
    }
    let modern = bento::enabled();
    let dw = if modern {
        (w - 28.).min(454.)
    } else {
        (w - 22.).min(485.)
    };
    let bw = (dw - 10.) / 6.;
    let dark = !p.look.light();
    let active = match s.expanded {
        Some(i @ (9 | 10)) => i - 8,
        _ => s.active(),
    };
    let mut dock = glass::lens(dw, 55., 27.5, dark, opaque)
        .absolute((w - dw) / 2., h - if modern { 72. } else { 64. })
        .key("pulse-dock")
        .role("navigation")
        .label("Sections");
    if modern {
        dock = dock
            .shadow(6., 21., c(0x000511, if dark { 0.38 } else { 0.17 }))
            .child(
                area(0., 0., dw, 55.)
                    .radius(27.5)
                    .fill(c(
                        if dark { 0x13202a } else { 0xfafcff },
                        if opaque { 1. } else { 0.77 },
                    ))
                    .border_gradient(
                        1.,
                        c(0xffffff, if dark { 0.38 } else { 0.95 }),
                        c(p.dim, 0.16),
                    ),
            );
    }
    // Only the selection moves. Every hit region remains fixed throughout the spring.
    let mut selection = glass::lens(bw, 44., 22., dark, opaque)
        .key("pulse-selection")
        .absolute(5., 5.5)
        .offset(bw * active as f32, 0.)
        .a11y_hidden()
        .child(area(0., 0., bw, 44.).radius(22.).fill(if modern {
            c(
                if dark { 0x435465 } else { 0xd7e5ec },
                if opaque { 1. } else { 0.86 },
            )
        } else if opaque {
            c(p.chip, 1.)
        } else {
            match p.look.study() {
                Some(Study::Tide) if pigment().is_some() => c(0xffffff, 0.86),
                Some(Study::Tide) => c(0x22d3ee, 0.26),
                Some(Study::Ember) => c(0xffa63a, 0.24),
                None => {
                    if dark {
                        c(0x409cff, 0.22)
                    } else {
                        c(0x1677ed, 0.13)
                    }
                }
            }
        }));
    selection = if reduced {
        selection.instant_changes()
    } else {
        selection
            .offset_motion(Spring::new(
                if modern { 0.43 } else { 0.32 },
                if modern { 0.17 } else { 0.04 },
            ))
            .pixel_snap_offset(false)
    };
    dock = dock.child(selection);
    let frame = s.stamp;
    for (i, (name, key)) in NAV.into_iter().enumerate() {
        let selected = i == active;
        let color = if selected && modern {
            p.accent
        } else if selected {
            match p.look.study() {
                Some(Study::Tide) if pigment().is_some() => {
                    if dark {
                        0x142053
                    } else {
                        p.accent
                    }
                }
                Some(Study::Tide) => 0x8af4ff,
                Some(Study::Ember) => 0xffcf7a,
                None => {
                    if dark {
                        0x9ad6ff
                    } else {
                        0x004cae
                    }
                }
            }
        } else {
            p.fg
        };
        let mut tab = area(5. + bw * i as f32, 5., bw, 45.)
            .radius(22.)
            .key(name)
            .role("button")
            .label(name)
            .on_press(move |s: &mut State| {
                if frame == s.stamp {
                    s.navigate(i, key)
                }
            });
        if selected {
            tab = tab.current(Current::Page)
        }
        let weight = if selected { 1.22 } else { 1. };
        let glyph = icon(&SYMBOLS[i], 21.)
            .color(c(color, 1.))
            .a11y_hidden()
            .icon_stroke_scale(weight * if i == 4 { 1.8 } else { 1. });
        tab = tab
            .child(area(0., 1., bw, 25.).center().child(glyph))
            .child(area(0., 25., bw, 16.).center().child(styled_label(
                name,
                typeface::CAPTION,
                color,
            )));
        dock = dock.child(feedback(tab, dark, reduced));
    }
    dock
}
