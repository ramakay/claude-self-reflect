//! The quota figure in words and bars: every window, what fills the context, and the new tokens of
//! each turn. The windows are the lanes of Home and Usage (`page_facts::usage_lanes`), so an old
//! reading has its number and its age here too, and no forecast.
use super::super::title_line::amber;
use super::*;
use csr_engine::companion::{
    forecast::clock,
    render::instrument::page_facts::{
        usage_lanes::{Lane, State as Now},
        Context,
    },
};

const PAD: f32 = 16.;

/// Where the bar will stand at the reset, at this pace: a short line across it.
fn pace(w: f32, tall: f32, at: Option<u8>, p: Palette) -> Option<El> {
    let at = f32::from(at?) / 100.;
    Some(
        area((w * at).clamp(1., w - 3.), -3., 2., tall + 6.)
            .radius(1.)
            .fill(c(p.fg, 0.7))
            .a11y_hidden(),
    )
}
/// Percent left at the reset at this pace. The lane has a pace only by a fresh reading.
fn at_reset(v: &Lane) -> Option<u8> {
    let used = v.at_reset?.max(v.used?);
    Some((100. - used).clamp(0., 100.).round() as u8)
}
/// How a window ends, when it starts again, and how old the reading is: the lane's own words, as
/// Usage says them. This page counts what is left, so it says that of the reset too.
fn ending(v: &Lane, now: f64, p: Palette) -> (String, u32) {
    let mut said = match (v.state, at_reset(v), v.resets) {
        (Now::Never, _, _) => return (String::new(), p.dim),
        (Now::Lasts, Some(n), Some(at)) if !v.low => {
            format!("About {n}% left at its reset {}", clock(at, now))
        }
        _ => v.said.clone(),
    };
    if !v.age.is_empty() {
        said = format!("{said}. Read {}", v.age);
    }
    (said, if v.warns() { amber(p) } else { p.dim })
}

/// What fills the context: one bar over the whole window, each part named with its size.
pub(super) fn context_card(w: f32, p: Palette, v: &Context) -> El {
    let room = w - 2. * PAD;
    let inks = if p.look.light() {
        [0x55625c, 0x2f62a6, 0x1d7350, 0x9a5a00]
    } else {
        [0xaab8b1, 0x8fb8f5, 0x7fd3a8, 0xf0b35c]
    };
    let ink = |name: &str| match name {
        "Messages" => inks[1],
        "Tool results" => inks[2],
        "CSR injected" => inks[3],
        _ => inks[0],
    };
    let bar = el().size(room, 9.).radius(4.5);
    let mut bar = if p.look.soft() {
        soft::sunk(bar, p)
    } else {
        bar.fill(c(p.dim, 0.17))
    }
    .clip_rounded(4.5)
    .a11y_hidden();
    let mut x = 0.;
    for (name, _, share) in &v.parts {
        // A part that exists is never thinner than a hair.
        let wide = (room * share).max(2.).min(room - x);
        bar = bar.child(area(x, 0., (wide - 1.).max(1.), 9.).fill(c(ink(name), 1.)));
        x += wide;
    }
    let used = format!("{} ({}%)", v.used, v.percent);
    let head = row()
        .w(room)
        .gap(8.)
        .child(styled_label("Context", typeface::VALUE, p.fg))
        .child(
            styled_label(used, typeface::VALUE, p.dim)
                .grow(1.)
                .shrink()
                .truncate(),
        )
        .child(styled_label(
            format!("{} left", v.left),
            typeface::ACTION,
            p.dim,
        ));
    let mut card = paper(w, p)
        .gap(7.)
        .key("context-parts")
        .child(head)
        .child(bar);
    // Names in lines, as many to a line as fit.
    let wide = |t: &str| letters::width(t, set_in(typeface::CAPTION));
    let mut line = row().gap(14.);
    let mut used = 0.;
    for (name, tokens, _) in &v.parts {
        let said = match *name {
            "CSR injected" => "Self-Reflect",
            other => other,
        };
        let text = format!("{said} {tokens}");
        let need = wide(&text) + 13. + 14.;
        if used > 0. && used + need > room {
            card = card.child(line);
            line = row().gap(14.);
            used = 0.;
        }
        used += need;
        line = line.child(
            row()
                .gap(6.)
                .center_y()
                .child(el().size(7., 7.).radius(3.5).fill(c(ink(name), 1.)))
                .child(styled_label(text, typeface::CAPTION, p.fg)),
        );
    }
    card = card.child(line);
    for said in [&v.turn, &v.cache] {
        if !said.is_empty() {
            card = card.child(words(capital(said), typeface::CAPTION, p.dim));
        }
    }
    card
}

/// New tokens of the last turns as bars; a line stands where the context was compacted.
fn fresh(s: &State, w: f32, p: Palette) -> El {
    const TALL: f32 = 64.;
    let usage = &s.pane.edition.facts.usage;
    let room = w - 2. * PAD;
    let title = words("Fresh tokens in each turn", typeface::ACTION, p.dim);
    let card = paper(w, p).gap(8.).key("fresh-tokens").child(title);
    let most = usage.fresh.iter().copied().fold(0., f64::max);
    if usage.fresh.len() < 2 || most <= 0. {
        return card.child(words("No turns measured yet.", typeface::BODY, p.fg));
    }
    let step = room / usage.fresh.len() as f32;
    let mut plot = el().size(room, TALL).a11y_hidden();
    for (i, n) in usage.fresh.iter().enumerate() {
        let tall = (TALL * (n / most) as f32).max(2.);
        let bar = area(step * i as f32 + 1., TALL - tall, (step - 3.).max(2.), tall);
        plot = plot.child(bar.radius(2.).fill(c(p.accent, 0.85)));
    }
    for &i in &usage.compacted {
        plot = plot.child(area(step * i as f32 - 1., 0., 1., TALL).fill(c(p.fg, 0.55)));
    }
    let mut said = format!(
        "Newest {}. Most {}. Input and cache writes, {} turns.",
        usage.newest,
        usage.most,
        usage.fresh.len()
    );
    if !usage.compacted.is_empty() {
        said.push_str(" A line marks a compaction.");
    }
    card.child(plot)
        .child(words(said, typeface::CAPTION, p.dim))
}

fn window(room: f32, now: f64, p: Palette, v: &Lane) -> El {
    let part = v.used.map(|n| (100. - n).clamp(0., 100.).round() as u8);
    let left = match part {
        Some(n) => format!("{n}% left"),
        None => "No reading".to_owned(),
    };
    let name = if v.key.starts_with("model:") {
        format!("{}, this week", v.name)
    } else {
        // A window is a week or five hours.
        let span = if v.len > 86_400. { "Week" } else { "5 hours" };
        format!("{}  ·  {span}", v.name)
    };
    let head = row()
        .w(room)
        .gap(8.)
        .child(
            styled_label(name, typeface::ACTION, p.fg)
                .grow(1.)
                .shrink()
                .truncate(),
        )
        .child(styled_label(left, typeface::VALUE, p.fg));
    let bar = el()
        .size(room, 6.)
        .child(gauge(room, 6., part, p.accent, p).absolute(0., 0.))
        .children(pace(room, 6., at_reset(v), p).map(|line| line.key(format!("pace-{}", v.key))));
    let one = col().w(room).gap(5.).child(head).child(bar);
    match ending(v, now, p) {
        (said, _) if said.is_empty() => one,
        (said, ink) => one.child(words(said, typeface::CAPTION, ink)),
    }
}

pub(super) fn view(s: &State, w: f32, p: Palette) -> El {
    let facts = &s.pane.edition.facts;
    let usage = &facts.usage;
    let mut card = paper(w, p).gap(12.);
    let lanes = || facts.lanes.week.iter().chain(&facts.lanes.hours);
    let read = lanes().any(|v| v.state != Now::Never);
    for v in lanes().filter(|_| read) {
        card = card.child(window(w - 2. * PAD, facts.lanes.now, p, v));
    }
    if !read {
        card = card.child(words("No limit has a reading yet.", typeface::BODY, p.fg));
    } else if lanes().any(|v| at_reset(v).is_some()) {
        card = card.child(words(
            "The line across a bar is what is left at the reset, at this pace.",
            typeface::CAPTION,
            p.dim,
        ));
    }
    let mut root = col()
        .w(w)
        .gap(11.)
        .child(heading(w, p, 4, "Quota figure", "Left"))
        .child(card);
    if let Some(v) = &facts.context {
        root = root.child(context_card(w, p, v));
        if !v.payback.is_empty() {
            root = root.child(words(&v.payback, typeface::ACTION, p.dim));
        }
    }
    root = root.child(fresh(s, w, p));
    if !usage.api.is_empty() {
        let mut api = paper(w, p).gap(5.);
        for (i, line) in usage.api.iter().enumerate() {
            let ink = if i == 0 { p.fg } else { p.dim };
            api = api.child(words(line, typeface::ACTION, ink));
        }
        root = root.child(api);
    }
    let mut ours = usage.ours.clone();
    // The last of these is the name of a list, not a fact: the menu opens it.
    ours.retain(|said| said.starts_with(|c: char| c.is_ascii_digit() || c == '~'));
    if !usage.cost.is_empty() {
        ours.push(format!("cost {}", usage.cost));
    }
    if !ours.is_empty() {
        let card = paper(w, p)
            .gap(5.)
            .child(words("What Self-Reflect did", typeface::ACTION, p.dim))
            .child(words(ours.join("  ·  "), typeface::BODY, p.fg));
        root = root.child(card);
    }
    root
}
