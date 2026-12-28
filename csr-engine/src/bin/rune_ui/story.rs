//! An explanation consists of a reading, a marked scale, and a route to its source.
use super::*;
use csr_engine::bridge::goals::derive::charter::{RETRIEVAL_CHECK, SIZE_CHECK};
use csr_engine::companion::bridge_view::BridgeGauge;
use theme::{styled_label, tile, typeface, Look, Palette, Study};
#[path = "glyph.rs"]
mod glyph;
#[path = "rings.rs"]
mod rings;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Chart {
    Compare {
        baseline: u32,
        current: u32,
        total: u32,
    },
    Size {
        bytes: u64,
        limit: u64,
    },
    Quota {
        left: [Option<u8>; 3],
    },
    Transfer {
        moved: bool,
    },
    Missing,
}
impl Chart {
    fn id(&self) -> &'static str {
        match self {
            Self::Compare { .. } => "recall",
            Self::Size { .. } => "size",
            Self::Quota { .. } => "weekly",
            Self::Transfer { moved: true } => "handoff",
            Self::Transfer { .. } => "leader",
            Self::Missing => "unknown",
        }
    }
    fn compact(&self) -> bool {
        matches!(self, Self::Transfer { .. } | Self::Missing)
    }
}
struct Explanation {
    chart: Chart,
    eyebrow: String,
    headline: String,
    rows: Vec<String>,
    caption: String,
}
pub(super) struct Visual {
    info: Explanation,
    pixels: Pixels,
    look: Look,
    rings: Option<Pixels>,
}
pub(super) fn cover(v: &Visual) -> (&str, &str) {
    let source = match v.info.chart {
        Chart::Compare { .. } if v.info.caption.contains("Historical") => "Historical replay",
        Chart::Compare { .. } => "DEV replay",
        Chart::Size { .. } => "Build size",
        _ => "View goal",
    };
    (&v.info.headline, source)
}
pub(super) fn is_comparison(v: &Visual) -> bool {
    v.rings.is_some()
}
// Both the plot and its labels use the same zoom bounds. A byte count cannot
// be negative, even when a very small file makes the zoom range wide.
fn size_range(bytes: u64, limit: u64) -> (f64, f64) {
    let ratio = bytes as f64 / limit.max(1) as f64;
    let radius = 0.05_f64.max((ratio - 1.).abs() * 1.12);
    ((1. - radius).max(0.), 1. + radius)
}
fn grouped(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',')
        }
        out.push(ch)
    }
    out
}
pub(super) fn amount(g: BridgeGauge, now: f64) -> Option<u8> {
    if g.stale()
        || !g.age_seconds.is_finite()
        || g.age_seconds < 0.
        || !(0.0..=100.).contains(&g.percent)
        || g.resets_at.is_some_and(|v| !v.is_finite() || v <= now)
    {
        return None;
    }
    Some((100. - g.percent).round() as u8)
}
fn delta(a: u32, b: u32) -> String {
    match b.cmp(&a) {
        std::cmp::Ordering::Equal => "The match count stayed the same.".into(),
        _ => format!(
            "{} {} {} found a match.",
            a.abs_diff(b),
            if b > a { "more" } else { "fewer" },
            if a.abs_diff(b) == 1 {
                "search"
            } else {
                "searches"
            }
        ),
    }
}
fn replay_label(unverified: bool) -> &'static str {
    if unverified {
        "Historical DEV replay"
    } else {
        "DEV replay"
    }
}
fn describe(s: &State, now: f64) -> Option<Explanation> {
    let pane = &s.pane;
    match s.active() {
        0 => {
            let (list, i, _) = pane.native_goals();
            let list = list?;
            let g = list.get(i)?;
            let eyebrow = format!(
                "Derived goals   ·   {} / {}   ·   {}",
                i + 1,
                list.len(),
                g.scope.trim_start_matches("release-")
            );
            let state = match g.status.words() {
                "Unknown" => "Build unverified",
                other => other,
            };
            let absent = || {
                Some(Explanation {
                    eyebrow: eyebrow.clone(),
                    headline: g.title.clone(),
                    chart: Chart::Missing,
                    rows: vec![
                        if g.criterion.is_empty() {
                            "This goal has no check.".into()
                        } else {
                            "No comparable result.".into()
                        },
                        state.into(),
                    ],
                    caption: "Open the goal to see its source.".into(),
                })
            };
            let Some(o) = g.observation.as_ref() else {
                return absent();
            };
            let when = o.completed.split_whitespace().next().unwrap_or("");
            let r = &o.replay;
            match g.criterion.as_str() {
                RETRIEVAL_CHECK
                    if r.total > 0
                        && r.default <= r.total
                        && r.baseline <= r.total
                        && r.metric == "paraphrase recall at 5" =>
                {
                    if s.compare_gemma && r.gemma256 <= r.total && r.gemma768 <= r.total {
                        Some(Explanation {
                            eyebrow,
                            headline: delta(r.gemma256, r.gemma768),
                            chart: Chart::Compare {
                                baseline: r.gemma256,
                                current: r.gemma768,
                                total: r.total,
                            },
                            rows: vec![
                                format!("256 D   {} / {}", r.gemma256, r.total),
                                format!("768 D   {} / {}", r.gemma768, r.total),
                            ],
                            caption: format!(
                                "{} · {when} · {state}",
                                replay_label(g.status.words() == "Unknown")
                            ),
                        })
                    } else {
                        Some(Explanation {
                            eyebrow,
                            headline: delta(r.baseline, r.default),
                            chart: Chart::Compare {
                                baseline: r.baseline,
                                current: r.default,
                                total: r.total,
                            },
                            rows: vec![
                                format!("10.1.5    {} / {}", r.baseline, r.total),
                                format!("Replay  {} / {}", r.default, r.total),
                            ],
                            caption: format!(
                                "{} · {when} · {state}",
                                replay_label(g.status.words() == "Unknown")
                            ),
                        })
                    }
                }
                SIZE_CHECK if o.bytes > 0 => {
                    let limit = 150_000_000;
                    let bytes = o.bytes;
                    let diff = bytes.abs_diff(limit);
                    let headline = if bytes == limit {
                        "At the limit. The file must be smaller.".into()
                    } else {
                        format!(
                            "{} bytes {} the limit.",
                            grouped(diff),
                            if bytes < limit { "below" } else { "above" }
                        )
                    };
                    let (low, high) = size_range(bytes, limit);
                    Some(Explanation {
                        eyebrow,
                        headline,
                        chart: Chart::Size { bytes, limit },
                        rows: vec![
                            format!("Size  {:.3} MB", bytes as f64 / 1e6),
                            format!("Zoom  {:.0}–{:.0}%", 100. * low, 100. * high),
                        ],
                        caption: format!("150 MB limit   ·   {when}   ·   {state}"),
                    })
                }
                _ => absent(),
            }
        }
        4 => {
            let left = pane.native_weekly.map(|v| v.and_then(|g| amount(g, now)));
            let rows = ["Claude", "Codex", "Gemini"]
                .into_iter()
                .enumerate()
                .map(|(i, name)| match left[i] {
                    Some(n) => format!("{name}   {n}%"),
                    None if pane.native_weekly[i].is_some_and(|g| g.stale()) => {
                        format!("{name}   stale")
                    }
                    None => format!("{name}   —"),
                })
                .collect();
            Some(Explanation {
                chart: Chart::Quota { left },
                eyebrow: "Usage   ·   Weekly quota".into(),
                headline: "How much is left?".into(),
                rows,
                caption: if left.contains(&None) {
                    "Hatching means no current reading.".into()
                } else {
                    "Bars show remaining weekly capacity.".into()
                },
            })
        }
        5 => {
            let (term, leader, prior, worker, election) = pane.native_leader.as_ref()?;
            let moved = prior.is_some();
            let age = election.map(|(at, _)| {
                if now < at {
                    "time unknown".into()
                } else if now - at < 60. {
                    "just now".into()
                } else {
                    format!("{} min ago", ((now - at) / 60.) as u64)
                }
            });
            let eyebrow = if moved {
                format!(
                    "Bridge   ·   Term {term}   ·   Election {}",
                    age.unwrap_or_else(|| "record".into())
                )
            } else {
                format!("Bridge   ·   Term {term}")
            };
            let headline = format!("{leader} leads this room.");
            let rows = vec![
                prior
                    .clone()
                    .unwrap_or_else(|| "The ring marks the lead.".into()),
                worker
                    .as_ref()
                    .map(|w| format!("{w} is a worker. Workers cannot lead."))
                    .unwrap_or_else(|| "Only eligible peers can take over.".into()),
            ];
            Some(Explanation {
                chart: Chart::Transfer { moved },
                eyebrow,
                headline,
                rows,
                caption: if moved && election.is_some_and(|(_, low)| low) {
                    "Low weekly quota triggered the handoff.".into()
                } else if moved {
                    "The arrow shows the last handoff.".into()
                } else {
                    pane.native_route
                        .clone()
                        .unwrap_or_else(|| "Open the team to inspect roles.".into())
                },
            })
        }
        _ => None,
    }
}
pub(super) fn prepare(s: &State, old: Option<Visual>, now: f64) -> Option<Visual> {
    let look = s.look;
    if look == Look::Classic || !s.pane.pixels {
        return None;
    }
    let info = describe(s, now)?;
    if let Some(mut v) = old.filter(|v| v.look == look && v.info.chart == info.chart) {
        v.info = info;
        return Some(v);
    }
    let p = look.palette();
    let (w, h) = if info.chart.compact() {
        (210, 150)
    } else {
        (840, 150)
    };
    let rgba = glyph::draw(&info.chart, w, h, p, look.light());
    if rgba.len() != w as usize * h as usize * 4 {
        return None;
    }
    // Only an opted-in review home receives the reusable transparent marks.
    if env::var("CSR_RUNE_EXPORT_VISUALS").as_deref() == Ok("1") {
        let home = Paths::from_env().home;
        if home.join(".csr-rune-review").is_file() {
            let dest = home.join(format!("{}-{}.png", look.name(), info.chart.id()));
            if let Err(err) = image::save_buffer_with_format(
                dest,
                &rgba,
                w,
                h,
                image::ColorType::Rgba8,
                image::ImageFormat::Png,
            ) {
                eprintln!("Visual export: {err}")
            }
        }
    }
    let rings = match info.chart {
        Chart::Compare {
            baseline,
            current,
            total,
        } if !(typeface::journal() && look.journal()) => Some(Pixels::from_rgba(
            312,
            312,
            rings::draw(baseline, current, total, p.accent, p.other),
        )),
        _ => None,
    };
    Some(Visual {
        info,
        look,
        pixels: Pixels::from_rgba(w, h, rgba),
        rings,
    })
}
fn journal_goal(s: &State, v: &Visual, w: f32, p: Palette, busy: bool, aria: String) -> El {
    let d = &v.info;
    let frame = s.stamp;
    let x = 26.;
    let span = w - 2. * x;
    let mut body = el()
        .absolute(0., GOAL_Y)
        .size(w, 190.)
        .key("csr-evidence")
        .role(if busy { "group" } else { "button" })
        .label(aria);
    if !busy {
        body = body
            .focusable(true)
            .focus_ring(2., 0., Color::srgb(p.accent))
            .on_pressing_change(move |s: &mut State, down, _| {
                if down {
                    s.pressed = Some(frame)
                }
            })
            .on_press(move |s: &mut State| {
                if s.pressed.take().is_some() && !s.pane.editing_goal() {
                    s.key("G")
                }
            });
    }
    body = body.child(styled_label("Derived goals", typeface::SECTION, p.fg).absolute(x, 7.));
    let dim = d.rows.first().is_some_and(|r| r.starts_with("256 D"));
    let fields = d.caption.split('·').map(str::trim).collect::<Vec<_>>();
    let (description, state) = match d.chart {
        Chart::Compare {
            baseline,
            current,
            total,
        } => {
            body = body.child(
                styled_label(
                    format!("Retrieval  ·  Top 5 in {total} searches"),
                    typeface::BODY,
                    p.dim,
                )
                .absolute(x, 40.)
                .size(span - 77., 20.)
                .truncate(),
            );
            let cell = (w - 42.) / 3.;
            let delta = i64::from(current) - i64::from(baseline);
            let amber = if p.look.light() { 0xa05208 } else { 0xffbb55 };
            for (i, (name, value, mark, ink)) in [
                (
                    if dim { "768 D" } else { "Replay" },
                    current.to_string(),
                    current,
                    p.accent,
                ),
                (
                    if dim { "256 D" } else { "v10.1.5" },
                    baseline.to_string(),
                    baseline,
                    p.other,
                ),
                (
                    "Change",
                    format!("{delta:+}"),
                    current.abs_diff(baseline),
                    amber,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let mut card = tile(p, cell, 67., false, true, i, false)
                    .absolute(13. + i as f32 * (cell + 8.), 65.)
                    .child(styled_label(name, typeface::ACTION, p.dim).absolute(13., 9.))
                    .child(
                        styled_label(value, typeface::METRIC, p.fg)
                            .absolute(13., 30.)
                            .size(cell - 17., 26.)
                            .truncate(),
                    );
                let track = cell - 74.;
                if track > 27. && total < 1000 {
                    let ratio = mark as f32 / total as f32;
                    let bars = (track / 4.).floor() as usize;
                    for k in 0..bars {
                        let a = ((ratio * bars as f32) - k as f32).clamp(0., 1.);
                        let height = if a > 0. { 7. + 12. * a } else { 7. };
                        card = card.child(
                            el().absolute(61. + k as f32 * 4., 51. - height)
                                .size(2.6, height)
                                .radius(1.3)
                                .fill(
                                    Color::srgb(if a > 0. { ink } else { p.dim })
                                        .alpha(if a > 0. { 1. } else { 0.30 }),
                                ),
                        );
                    }
                }
                body = body.child(card);
            }
            (
                format!("{}  ·  {}", fields[0], fields.get(1).unwrap_or(&"")),
                *fields.last().unwrap(),
            )
        }
        Chart::Size { .. } => {
            body = body
                .child(tile(p, w - 26., 72., false, true, 0, false).absolute(13., 64.))
                .child(
                    styled_label(format!("Size  ·  {}", d.headline), typeface::BODY, p.dim)
                        .absolute(x, 40.)
                        .size(span, 20.)
                        .truncate(),
                )
                .child(
                    el().absolute(x + 120., 69.)
                        .size(span - 120., 60.)
                        .pixels(&v.pixels)
                        .role("img")
                        .label(d.headline.clone()),
                );
            for (i, row) in d.rows.iter().enumerate() {
                body = body.child(
                    styled_label(row.as_str(), typeface::VALUE, p.fg)
                        .absolute(x, 74. + 31. * i as f32)
                        .size(118., 20.)
                        .truncate(),
                );
            }
            (
                format!("{}  ·  {}", fields[0], fields.get(1).unwrap_or(&"")),
                *fields.last().unwrap(),
            )
        }
        _ => {
            body = body
                .child(tile(p, w - 26., 103., false, true, 0, false).absolute(13., 32.))
                .child(
                    styled_label(d.headline.as_str(), typeface::BODY, p.fg)
                        .absolute(x, 40.)
                        .size(span, 58.)
                        .wrap()
                        .max_lines(3),
                )
                .child(
                    styled_label(d.rows[0].as_str(), typeface::VALUE, p.dim)
                        .absolute(x, 105.)
                        .size(span, 20.)
                        .truncate(),
                );
            (d.caption.clone(), d.rows[1].as_str())
        }
    };
    body = body
        .child(
            styled_label(description, typeface::CAPTION, p.dim)
                .absolute(x, 140.)
                .size(span - 72., 16.)
                .truncate(),
        )
        .child(rect(
            x,
            164.,
            6.,
            6.,
            3.,
            if state.ends_with("unverified") {
                if p.look.light() {
                    0xb36a13
                } else {
                    0xe6b765
                }
            } else {
                p.dim
            },
        ))
        .child(
            styled_label(state, typeface::CAPTION, p.dim)
                .absolute(x + 11., 159.)
                .size(span - 78., 16.)
                .truncate(),
        )
        .child(styled_label("Open ⇧G", typeface::ACTION, p.accent).absolute(w - x - 56., 158.));
    let mut view = el().absolute(0., 0.).size(w, 275.).child(body);
    if busy {
        return view;
    }
    let (goals, i, _) = s.pane.native_goals();
    let count = goals.map_or(0, |g| g.len());
    if count > 1 {
        view = view.child(
            el().absolute(w - x - 78., GOAL_Y + 3.)
                .size(52., 32.)
                .center()
                .child(styled_label(
                    format!("{} of {count}", i + 1),
                    typeface::CAPTION,
                    p.dim,
                )),
        );
        for (by, txt, delta, name) in [(-1, "‹", 111., "Previous goal"), (1, "›", 25., "Next goal")]
        {
            view = view.child(
                el().absolute(w - x - delta, GOAL_Y + 3.)
                    .size(32., 32.)
                    .radius(7.)
                    .role("button")
                    .focusable(true)
                    .label(name)
                    .center()
                    .hover_fill(Color::srgb(p.chip))
                    .on_pressing_change(move |s: &mut State, down, _| {
                        if down {
                            s.pressed = Some(frame)
                        }
                    })
                    .on_press(move |s: &mut State| {
                        if s.pressed.take() != Some(frame)
                            || s.stamp != frame
                            || s.pane.editing_goal()
                        {
                            return;
                        }
                        s.compare_gemma = false;
                        s.pane.native_step_goal(by);
                        s.draw("goal step")
                    })
                    .child(label(txt, 21., 500., p.fg)),
            );
        }
    }
    if !matches!(d.chart, Chart::Compare { .. }) {
        return view;
    }
    view.child(
        el().absolute(w - x - 67., GOAL_Y + 34.)
            .size(74., 28.)
            .radius(7.)
            .role("button")
            .focusable(true)
            .label("Switch between default retrieval and Gemma dimensions")
            .center()
            .hover_fill(Color::srgb(p.chip))
            .on_pressing_change(move |s: &mut State, down, _| {
                if down {
                    s.pressed = Some(frame)
                }
            })
            .on_press(move |s: &mut State| {
                if s.pressed.take() != Some(frame)
                    || s.stamp != frame
                    || s.pane.editing_goal()
                    || !s.pane.native_goal_context_current()
                {
                    return;
                }
                s.compare_gemma = !s.compare_gemma;
                s.draw("comparison")
            })
            .child(styled_label(
                if dim { "Default ⇄" } else { "Gemma ⇄" },
                typeface::ACTION,
                p.accent,
            )),
    )
}
pub(super) fn view(s: &State, v: &Visual, w: f32, p: Palette, moving: bool, feature: bool) -> El {
    let d = &v.info;
    let frame = s.stamp;
    let section = s.active();
    let goal = section == 0;
    let opened = s.pane.native_goals().2;
    let busy = s.pane.editing_goal() || (!opened && s.pane.click_target(0, 0)["popup"] == true);
    let width = w - 24.;
    let compact = d.chart.compact();
    let dense = w < 415.;
    let study = p.look.study();
    let note = if goal {
        if opened {
            "Close"
        } else {
            "Open ⇧G"
        }
    } else if section == 5 {
        "Team ⇧T"
    } else {
        "Bridge"
    };
    let aria = format!(
        "{}. {} {}. {}. {note}",
        d.eyebrow,
        d.headline,
        d.rows.join(", "),
        d.caption
    );
    if feature && typeface::journal() && goal && p.look.journal() {
        return journal_goal(s, v, w, p, busy, aria);
    }
    let mut root = el()
        .absolute(12., if feature { GOAL_Y + 72. } else { GOAL_Y })
        .size(width, if feature { 177. } else { 154. });
    let mut face = tile(
        p,
        width,
        if feature { 177. } else { 154. },
        false,
        true,
        0,
        moving,
    )
    .absolute(0., 0.)
    .key("csr-evidence")
    .role(if busy { "group" } else { "button" })
    .label(aria.clone());
    if !busy {
        face = face
            .hover_border(Color::srgb(p.accent))
            .on_pressing_change(move |s: &mut State, down, _| {
                if down {
                    s.pressed = Some(frame)
                }
            })
            .on_press(move |s: &mut State| {
                let pressed = s.pressed.take();
                let current = pressed == Some(frame) && s.stamp == frame;
                if pressed.is_none() || !(goal || current) || s.pane.editing_goal() {
                    return;
                }
                if goal {
                    s.key(if opened { "escape" } else { "G" })
                } else if section == 5 {
                    s.key("T")
                } else {
                    s.navigate(5, "g")
                }
            })
            .child(
                styled_label(note, typeface::ACTION, p.accent)
                    .absolute(width - 72., if feature { 147. } else { 126. })
                    .size(70., 18.)
                    .truncate(),
            );
    }
    if let Chart::Quota { left } = &d.chart {
        let mut ranked: Vec<_> = left
            .iter()
            .enumerate()
            .filter_map(|(i, v)| v.map(|n| (n, ["Claude", "Codex", "Gemini"][i])))
            .collect();
        ranked.sort_unstable();
        let headline = match ranked.as_slice() {
            [] => "No current readings".into(),
            [(_, name)] => format!("Only {name} has a current reading"),
            [(low, _), .., (high, _)] if low == high => "Current balances are level".into(),
            [(_, low), .., (_, high)] => format!("{high} has more headroom than {low}"),
        };
        let coverage = format!("{} of 3 providers reporting", ranked.len());
        let subtitle = if ranked.len() == 3 {
            "Bridge also checks eligibility before assigning work."
        } else {
            "Missing or stale readings are excluded."
        };
        return root.child(
            face.child(
                styled_label("Weekly availability", typeface::HEADING, p.fg).absolute(17., 14.),
            )
            .child(
                styled_label(headline, typeface::BODY, p.fg)
                    .absolute(17., 38.)
                    .size(width - 32., 52.)
                    .wrap()
                    .max_lines(2),
            )
            .child(
                styled_label(subtitle, typeface::BODY, p.dim)
                    .absolute(17., 87.)
                    .size(width - 32., 34.)
                    .wrap()
                    .max_lines(2),
            )
            .child(
                styled_label(coverage, typeface::ACTION, p.accent)
                    .absolute(17., 126.)
                    .size(width - 98., 20.)
                    .truncate(),
            ),
        );
    }
    let switch = !busy && !opened && matches!(d.chart, Chart::Compare { .. });
    let size = if dense { 11. } else { 12.5 };
    if let (
        true,
        Some(pixels),
        Chart::Compare {
            baseline,
            current,
            total,
        },
    ) = (feature, &v.rings, &d.chart)
    {
        let ring = if dense {
            80.
        } else if glass::pigment().is_some() {
            84.
        } else {
            96.
        };
        let rx = width - ring - if glass::pigment().is_some() { 23. } else { 18. };
        let label_x = if dense { 89. } else { 120. };
        let dimensions = d.rows.first().is_some_and(|r| r.starts_with("256 D"));
        let first = if dimensions { "768 D" } else { "Replay" };
        let second = if dimensions { "256 D" } else { "10.1.5" };
        face = face
            .child(
                styled_label(
                    d.caption.split('·').next().unwrap_or("").trim(),
                    typeface::HEADING,
                    p.fg,
                )
                .absolute(14., 10.)
                .size((width - 181.).max(1.), 22.)
                .truncate(),
            )
            .child(if study == Some(Study::Ember) {
                theme::dial(
                    p,
                    rx + ring * 0.5,
                    86.,
                    ring * 0.5,
                    *baseline,
                    *current,
                    *total,
                )
            } else {
                el().absolute(rx, 37.)
                    .size(ring, ring)
                    .pixels(pixels)
                    .role("img")
                    .label(aria)
            })
            .child(if study == Some(Study::Ember) {
                el()
            } else {
                el().absolute(rx, 37.)
                    .size(ring, ring)
                    .center()
                    .child(styled_label(
                        format!("{:+}", i64::from(*current) - i64::from(*baseline)),
                        typeface::VALUE,
                        p.fg,
                    ))
            })
            .child(if study == Some(Study::Tide) {
                theme::cadence(p, 18., width - 36., *baseline, *current, *total)
            } else {
                el().absolute(18., 137.)
                    .size(width - 36., 1.)
                    .fill(Color::srgb(p.dim).alpha(0.35))
            })
            .child(
                styled_label(
                    format!(
                        "{} · {} · {}",
                        d.eyebrow.split('·').nth(1).unwrap_or("").trim(),
                        if dense { "Top 5" } else { "Reworded · Top 5" },
                        d.caption.split('·').nth(1).unwrap_or("").trim()
                    ),
                    typeface::CAPTION,
                    p.dim,
                )
                .absolute(18., 147.)
                .size(width - 92., 21.)
                .truncate(),
            );
        for (y, name, val, col) in [
            (51., first, current, p.accent),
            (91., second, baseline, p.other),
        ] {
            face = face
                .child(rect(18., y + 7., 12., 12., 6., col))
                .child(styled_label(name, typeface::VALUE, p.fg).absolute(37., y + 3.))
                .child(
                    styled_label(
                        format!("{val}/{total}"),
                        if dense {
                            typeface::HEADING
                        } else {
                            typeface::METRIC
                        },
                        p.fg,
                    )
                    .absolute(label_x, y)
                    .size(rx - label_x - 1., 32.)
                    .truncate(),
                );
        }
    } else {
        face = face
            .child(
                label(&d.eyebrow[..], size, 630., p.accent)
                    .absolute(15., 10.)
                    .size(if switch { width - 181. } else { width - 28. }, 20.)
                    .truncate(),
            )
            .child(
                styled_label(&d.headline[..], typeface::HEADING, p.fg)
                    .absolute(15., 34.)
                    .size(width - 28., 26.)
                    .truncate(),
            )
            .child(
                label(
                    if matches!(d.chart, Chart::Compare { .. }) {
                        format!("{} · Top 5", d.caption)
                    } else {
                        d.caption.clone()
                    },
                    if dense { 10.5 } else { 12. },
                    550.,
                    p.dim,
                )
                .absolute(15., 126.)
                .size(width - 94., 19.)
                .truncate(),
            );
        let (x, gw) = if compact {
            (13., 77.)
        } else {
            let left = if dense { 106. } else { 126. };
            (left, width - left - 15.)
        };
        face = face.child(
            el().absolute(x, 62.)
                .size(gw, 56.)
                .pixels(&v.pixels)
                .role("img")
                .label(aria),
        );
        for (i, row) in d.rows.iter().enumerate() {
            let y = 62. + 56. * (i as f32 + 0.5) / d.rows.len() as f32;
            let (tx, tw) = if compact {
                (94., width - 102.)
            } else {
                (15., x - 16.)
            };
            let swatch = match d.chart {
                Chart::Compare { .. } => Some(if i == 0 { p.other } else { p.accent }),
                _ => None,
            };
            if let Some(color) = swatch {
                face = face.child(rect(tx, y - 3., 7., 7., 3.5, color));
            }
            let inset = if swatch.is_some() { 11. } else { 0. };
            face = face.child(
                label(row.as_str(), size, 600., p.fg)
                    .absolute(tx + inset, y - 8.)
                    .size((tw - inset).max(1.), 18.)
                    .truncate(),
            );
        }
    }
    root = root.child(face);
    if switch {
        root = root.child(
            rect(
                width - 162.,
                4.,
                79.,
                30.,
                if feature { 15. } else { 8. },
                p.chip,
            )
            .role("button")
            .label("Switch between default retrieval and Gemma dimensions")
            .center()
            .hover_border(Color::srgb(p.accent))
            .on_pressing_change(move |s: &mut State, down, _| {
                if down {
                    s.pressed = Some(frame)
                }
            })
            .on_press(move |s: &mut State| {
                if s.pressed.take() != Some(frame)
                    || s.stamp != frame
                    || s.pane.editing_goal()
                    || !s.pane.native_goal_context_current()
                {
                    return;
                }
                s.compare_gemma = !s.compare_gemma;
                s.draw("comparison")
            })
            .child(styled_label(
                if s.compare_gemma {
                    "Default ⇄"
                } else {
                    "Gemma ⇄"
                },
                typeface::ACTION,
                p.accent,
            )),
        );
    }
    if goal && !busy && !opened && s.pane.native_goals().0.is_some_and(|l| l.len() > 1) {
        for (by, txt, offset, name) in [(-1, "‹", 78., "Previous goal"), (1, "›", 41., "Next goal")]
        {
            root = root.child(
                rect(
                    width - offset,
                    4.,
                    33.,
                    30.,
                    if feature { 15. } else { 8. },
                    p.chip,
                )
                .role("button")
                .label(name)
                .center()
                .hover_border(Color::srgb(p.accent))
                .on_pressing_change(move |s: &mut State, down, _| {
                    if down {
                        s.pressed = Some(frame)
                    }
                })
                .on_press(move |s: &mut State| {
                    if s.pressed.take() != Some(frame) || s.stamp != frame {
                        return;
                    }
                    s.compare_gemma = false;
                    s.pane.native_step_goal(by);
                    s.draw("goal step")
                })
                .child(label(txt, 21., 650., p.fg)),
            );
        }
    }
    if feature {
        let amber = study == Some(Study::Ember);
        let badge_x = if amber || glass::pigment().is_some() {
            166.
        } else {
            w - 144.
        };
        el().absolute(0., 0.)
            .size(w, 339.)
            .child(styled_label("Derived goals", typeface::SECTION, p.fg).absolute(26., 84.))
            .child(
                rect(
                    badge_x,
                    84.,
                    if (amber || glass::pigment().is_some()) && dense {
                        95.
                    } else {
                        126.
                    },
                    25.,
                    12.5,
                    if d.caption.ends_with("unverified") {
                        if p.look.light() {
                            0xffe3a4
                        } else {
                            0x583910
                        }
                    } else {
                        p.chip
                    },
                )
                .center()
                .child(styled_label(
                    d.caption
                        .rsplit('·')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_string(),
                    typeface::CAPTION,
                    if d.caption.ends_with("unverified") {
                        if p.look.light() {
                            0x714300
                        } else {
                            0xffdb94
                        }
                    } else {
                        p.accent
                    },
                )),
            )
            .child(
                styled_label(
                    &d.headline[..],
                    typeface::BODY,
                    if study.is_some() { p.fg } else { p.dim },
                )
                .absolute(26., 117.)
                .size(if amber { w - 102. } else { w - 40. }, 26.)
                .truncate(),
            )
            .child(root)
    } else {
        root
    }
}
#[cfg(test)]
mod cases {
    use super::*;
    #[test]
    fn unavailable_is_never_a_zero() {
        let mut g = BridgeGauge {
            percent: 100.,
            age_seconds: 1.,
            resets_at: Some(10.),
        };
        assert_eq!(amount(g, 9.), Some(0));
        assert_eq!(amount(g, 10.), None);
        g.age_seconds = 3601.;
        assert_eq!(amount(g, 9.), None);
        g.age_seconds = 0.;
        g.percent = f64::NAN;
        assert_eq!(amount(g, 9.), None);
    }
    #[test]
    fn historical_results_are_distinct_from_current_dev_results() {
        assert_eq!(replay_label(true), "Historical DEV replay");
        assert_eq!(replay_label(false), "DEV replay");
    }
    #[test]
    fn size_zoom_contains_real_values_and_never_negative() {
        for bytes in [0, 1, 99, 100, 101, 250, u64::MAX] {
            let (low, high) = size_range(bytes, 100);
            let ratio = bytes as f64 / 100.;
            assert!((0. ..=1.).contains(&low) && high >= 1. && low <= ratio && ratio <= high);
        }
    }
    #[test]
    fn difference_is_a_count() {
        assert_eq!(grouped(489200), "489,200");
        assert_eq!(delta(19, 33), "14 more searches found a match.");
        assert!(delta(3, 1).contains("fewer"));
        assert!(delta(3, 3).contains("same"));
    }
}
