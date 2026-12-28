//! The usage picture. Thick bars show model picks, thin bars plan quota, hatch where no quota is
//! available and rings where quota resets. Home and Usage use the same drawing instructions.
//! The words and the numbers are `usage_lanes`'; nothing here reads or estimates.
#![allow(clippy::too_many_arguments)] // Point geometry is kept explicit at the drawing calls.
use super::super::title_line;
use super::*;
use csr_engine::companion::render::instrument::page_facts::usage_lanes::{
    ticks, Lane, Lanes, Plan, State as Now,
};
use rune::{canvas, LineCap, Shape};

const PAD: f32 = 14.;
const WEEK: f64 = 604_800.;
const HOURS: f64 = 18_000.;
/// The height of the separate API credit bar.
const SMALL: f32 = 7.;
/// What a lane opened on the page is kept under in `State::chosen`.
const OPENED: usize = 9_000;

/// A plan's colour. The four and the warning are told apart in pairs by people who see red and
/// green alike, on both grounds (`validate_palette.js --pairs all`).
fn ink(plan: Plan, p: Palette) -> u32 {
    match (plan, p.look.light()) {
        (Plan::Claude, true) => 0xc25a22,
        (Plan::Claude, false) => 0xe0803a,
        (Plan::Codex, true) => 0x2c8766,
        (Plan::Codex, false) => 0x45b394,
        (Plan::Gemini, true) => 0x284e99,
        (Plan::Gemini, false) => 0x3d78c4,
        (Plan::Antigravity, true) => 0x9a5bb0,
        (Plan::Antigravity, false) => 0xb983d0,
    }
}
/// The warning, as a mark: on a plan that runs out before its reset, or is almost gone.
fn alarm(p: Palette) -> u32 {
    if p.look.light() {
        0x99002b
    } else {
        0xe23a58
    }
}
/// The warning, as words.
fn alarm_text(p: Palette) -> u32 {
    if p.look.light() {
        alarm(p)
    } else {
        title_line::red(p)
    }
}
fn wide(text: &str, role: typeface::Style) -> f32 {
    letters::width(text, set_in(role)).ceil()
}
fn percent(l: &Lane) -> String {
    l.used
        .map_or_else(String::new, |n| format!("{:.0}%", n.min(100.)))
}
// ------------------------------------------------------------------ the marks

/// Lines over the time a plan is empty. They end at its edges.
fn hatch(mut shape: Shape, [x, y, w, h]: [f32; 4], p: Palette) -> Shape {
    shape = shape.rect([x, y, w, h], c(alarm(p), 0.13));
    let mut at = x - h + 1.;
    while at < x + w {
        let (from, to) = (at.max(x), (at + h).min(x + w));
        if to - from > 0.4 {
            shape = shape.segment(
                [from, y + h - (from - at)],
                [to, y + h - (to - at)],
                1.1,
                LineCap::Butt,
                c(alarm(p), 0.85),
            );
        }
        at += 4.5;
    }
    shape
}
/// The quota is full again: a clockwise arrow with the ground around it.
fn reset_mark(mut shape: Shape, x: f32, mid: f32, radius: f32, p: Palette) -> Shape {
    let ground = radius + 2.;
    shape = shape.rounded_rect(
        [x - ground, mid - ground, 2. * ground, 2. * ground],
        ground,
        c(p.bg, 1.),
    );
    let point = |angle: f32| [x + radius * angle.cos(), mid + radius * angle.sin()];
    let start = 0.2_f32;
    let end = std::f32::consts::TAU - 0.7;
    for step in 0..16 {
        let at = |i: usize| point(start + (end - start) * i as f32 / 16.);
        shape = shape.segment(at(step), at(step + 1), 1.65, LineCap::Round, c(p.fg, 1.));
    }
    let [a, b] = point(end);
    let tangent = [-end.sin(), end.cos()];
    let radial = [end.cos(), end.sin()];
    let tip = |along: f32, across: f32| {
        [
            a + tangent[0] * along + radial[0] * across,
            b + tangent[1] * along + radial[1] * across,
        ]
    };
    shape.fill(
        vec![tip(2.4, 0.), tip(-1.8, 1.5), tip(-1.8, -1.5)],
        c(p.fg, 1.),
    )
}

// The plot is laid out once for a reading, width, and look. It contains only drawing
// instructions and hit rectangles; the live buttons are attached to the current frame.
use csr_engine::companion::render::instrument::page_facts::usage_balancer::{
    BalancerState, Route, DISPLAYED_CHANGE_HORIZON,
};
use std::{
    cell::{Cell, RefCell},
    hash::{Hash, Hasher},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Model,
    Quota,
    NoQuota,
    Reset,
}

impl Mark {
    const ALL: [Self; 4] = [Self::Model, Self::Quota, Self::NoQuota, Self::Reset];
    fn name(self) -> &'static str {
        match self {
            Self::Model => "Model",
            Self::Quota => "Plan quota",
            Self::NoQuota => "No quota",
            Self::Reset => "Reset",
        }
    }
}

#[derive(Clone)]
struct PlotWord {
    value: String,
    style: typeface::Style,
    ink: u32,
    x: f32,
    y: f32,
    width: f32,
    key: String,
}

#[derive(Clone, Default)]
struct Plot {
    generation: u64,
    shape: Shape,
    call_shape: Shape,
    call_words: std::ops::Range<usize>,
    call_key: String,
    words: Vec<PlotWord>,
    marks: Vec<Mark>,
    rows: Vec<(String, f32, f32)>,
    height: f32,
    top: f32,
    x0: f32,
}

fn style(size: f32, weight: f32) -> typeface::Style {
    typeface::Style {
        size,
        weight,
        line: size + 1.,
    }
}

impl Plot {
    fn word(
        &mut self,
        value: impl Into<String>,
        role: typeface::Style,
        ink: u32,
        x: f32,
        baseline: f32,
        room: f32,
        key: impl Into<String>,
    ) {
        let value = value.into();
        if value.is_empty() || room <= 0. {
            return;
        }
        let width = wide(&value, role).min(room);
        self.words.push(PlotWord {
            value,
            style: role,
            ink,
            x,
            y: baseline - role.size,
            width,
            key: key.into(),
        });
    }
    fn right(
        &mut self,
        value: impl Into<String>,
        role: typeface::Style,
        ink: u32,
        right: f32,
        baseline: f32,
        room: f32,
        key: impl Into<String>,
    ) {
        let value = value.into();
        let width = wide(&value, role).min(room);
        self.word(value, role, ink, right - width, baseline, width, key);
    }
    fn record(&mut self, mark: Mark) {
        if !self.marks.contains(&mark) {
            self.marks.push(mark);
        }
    }
    fn rect(&mut self, rect: [f32; 4], r: f32, ink: u32, alpha: f32) {
        self.shape = std::mem::take(&mut self.shape).rounded_rect(rect, r, c(ink, alpha));
    }
    fn draw_mark(
        &mut self,
        mark: Mark,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: u32,
        p: Palette,
        record: bool,
    ) {
        if w <= 0. || h <= 0. {
            return;
        }
        if record {
            self.record(mark);
        }
        match mark {
            Mark::Model | Mark::Quota => {
                self.rect([x, y, w, h], 2.5_f32.min(w / 2.).min(h / 2.), color, 1.)
            }
            Mark::NoQuota => self.shape = hatch(std::mem::take(&mut self.shape), [x, y, w, h], p),
            Mark::Reset => self.shape = reset_mark(std::mem::take(&mut self.shape), x, y, h, p),
        }
    }
    fn element(&self, key: &'static str, w: f32, reduced: bool, home: bool) -> El {
        // All interactive regions live outside this subtree. Rune can keep its text and
        // shapes (and their node identities) while unrelated cards update.
        rune::memo(key, (self.generation, reduced), || {
            let layer = self.build_element(w, reduced).absolute(0., 0.);
            if home {
                layer.a11y_hidden()
            } else {
                layer
            }
        })
    }

    fn build_element(&self, w: f32, reduced: bool) -> El {
        let mut layer = el().size(w, self.height).child(
            canvas(self.shape.clone())
                .absolute(0., 0.)
                .size(w, self.height)
                .a11y_hidden(),
        );
        let mut calls = el()
            .size(w, self.height)
            .absolute(0., 0.)
            .key(format!("usage-calls-{}", self.call_key))
            .child(
                canvas(self.call_shape.clone())
                    .absolute(0., 0.)
                    .size(w, self.height)
                    .a11y_hidden(),
            );
        for (index, label) in self.words.iter().enumerate() {
            let mut item = text(&label.value)
                .font(set_in(label.style))
                .color(c(label.ink, 1.))
                .absolute(label.x, label.y)
                .size(label.width, label.style.line)
                .truncate();
            if !label.key.is_empty() {
                item = item.key(label.key.clone());
            }
            if self.call_words.contains(&index) {
                calls = calls.child(item);
            } else {
                layer = layer.child(item);
            }
        }
        if !self.call_key.is_empty() {
            layer = layer.child(if reduced {
                calls.instant_changes()
            } else {
                calls
                    .transition(rune::Transition::opacity())
                    .transition_motion(rune::Spring::new(0.18, 0.), rune::Spring::new(0.18, 0.))
            });
        }
        layer
    }
}

fn day_name(at: f64) -> String {
    chrono::DateTime::from_timestamp(at as i64, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%a").to_string())
        .unwrap_or_default()
}
fn clock(at: f64, now: f64) -> String {
    csr_engine::companion::forecast::clock(at, now)
}
fn plan_name(l: &Lane) -> String {
    if l.key.starts_with("model:") {
        l.name.clone()
    } else if l.len < WEEK {
        format!("{} 5 h", l.plan.name())
    } else {
        l.plan.name().into()
    }
}
fn voice_plan(l: &Lane) -> String {
    if l.plan == Plan::Antigravity {
        if l.len < WEEK {
            "Claude models in Antigravity, 5-hour limit".into()
        } else {
            "Claude models in Antigravity".into()
        }
    } else {
        l.subject.clone()
    }
}
fn status(l: &Lane) -> String {
    match l.state {
        Now::Never => "No reading".into(),
        Now::Old if !l.age.is_empty() => format!("Read {}", l.age),
        Now::Old => "Old reading".into(),
        Now::SignedOut => "Signed out".into(),
        Now::Anew => "Started anew".into(),
        _ => String::new(),
    }
}
fn urgent(all: &Lanes) -> Vec<&Lane> {
    all.hours
        .iter()
        .filter(|l| {
            l.state == Now::Empty
                || l.state == Now::RunsOut
                    && l.out.zip(l.resets).is_some_and(|(out, reset)| out < reset)
        })
        .collect()
}
fn weeks(all: &Lanes) -> Vec<&Lane> {
    let mut lanes: Vec<_> = all.week.iter().collect();
    lanes.sort_by_key(|l| match l.plan {
        Plan::Claude => 0,
        Plan::Codex => 1,
        Plan::Gemini => 2,
        Plan::Antigravity => 3,
    });
    lanes
}
fn state_words(all: &Lanes, home: bool) -> String {
    match &all.balancer.state {
        BalancerState::Off(reason) if reason == "Bridge off" => "Balancer off. Advice only.".into(),
        _ if all.balancer.routes.iter().all(|r| r.models.is_empty()) => "Balancer on".into(),
        BalancerState::Off(_) => "Balancer on. Not told yet.".into(),
        BalancerState::OtherLead => format!(
            "Balancer on. {} leads.",
            all.balancer.lead.as_deref().unwrap_or("Another session")
        ),
        BalancerState::On {
            told: Some(who),
            told_at,
            ..
        } => {
            if home {
                "Balancer on".into()
            } else if let Some(at) = told_at {
                format!("Balancer on. Told {who} {}.", clock(*at, all.now))
            } else {
                format!("Balancer on. Told {who}.")
            }
        }
        BalancerState::On { .. } if all.balancer.routes.iter().all(|r| r.now.is_none()) => {
            "Balancer on".into()
        }
        BalancerState::On { .. } => "Balancer on. Not told yet.".into(),
    }
}
fn run_out(all: &Lanes) -> Option<&Lane> {
    all.week
        .iter()
        .chain(&all.hours)
        .filter(|l| l.fresh() && l.out.is_some())
        .min_by(|a, b| a.out.unwrap().total_cmp(&b.out.unwrap()))
}
fn headline(plot: &mut Plot, all: &Lanes, w: f32, home: bool, p: Palette) {
    let baseline = if home { 20.5 } else { 27. };
    let end = w - PAD - if home { 12. } else { 0. };
    let mut role = style(if home { 15. } else { 16. }, 650.);
    // Use the same width allowance on both pages when choosing sentence detail.
    let text = if all.headline.shorter.is_empty() {
        &all.headline.text
    } else {
        std::iter::once(&all.headline.text)
            .chain(&all.headline.shorter)
            .find(|s| wide(s, style(11., 650.)) <= w - 2. * PAD - 12.)
            .unwrap_or_else(|| all.headline.shorter.last().unwrap())
    };
    let warning = (!all.headline.warns).then(|| run_out(all)).flatten();
    let alternatives = warning.map(|l| {
        let at = l.out.unwrap();
        [
            format!("{} runs out {}", plan_name(l), clock(at, all.now)),
            format!("{} runs out {}", plan_name(l), day_name(at)),
        ]
    });
    if let Some(words) = &alternatives {
        while role.size > 13.
            && wide(text, role) + 9. + wide(&words[1], style(12.5, 550.)) > end - PAD
        {
            role = style(role.size - 0.25, 650.);
        }
    }
    while role.size > 1. && wide(text, role) > end - PAD {
        role = style(role.size - 0.25, 650.);
    }
    plot.word(
        text,
        role,
        if all.headline.warns {
            alarm_text(p)
        } else {
            p.fg
        },
        PAD,
        baseline,
        end - PAD,
        "usage-answer",
    );
    let x = PAD + wide(text, role) + 9.;
    if let Some(words) = alternatives {
        let red = style(12.5, 550.);
        if let Some(text) = words.into_iter().find(|s| wide(s, red) <= end - x) {
            plot.word(
                text,
                red,
                alarm_text(p),
                x,
                baseline,
                end - x,
                "usage-run-out",
            );
        }
    }
    if home {
        plot.right("›", style(17., 500.), p.dim, w - PAD, baseline, 12., "");
    }
}
fn column(all: &Lanes, w: f32, home: bool) -> f32 {
    let model = style(if home { 13. } else { 14.5 }, 650.);
    let ask = style(11., 550.);
    let mut start = if home { 136. } else { 146. };
    for route in &all.balancer.routes {
        for (name, asks) in route
            .models
            .iter()
            .map(|m| (m.model.as_str(), m.needs_yes))
            .chain(route.now.iter().map(|m| (m.model.as_str(), m.needs_yes)))
        {
            start = f32::max(
                start,
                wide(name, model)
                    + if asks {
                        6. + wide("asks first", ask)
                    } else {
                        0.
                    }
                    + 15.,
            );
        }
    }
    start = f32::max(start, wide("Neon Orchestrator", model) + 15.);
    (PAD + start).min(w - PAD - 115.)
}
fn position(x0: f32, x1: f32, at: f64, now: f64, span: f64) -> f32 {
    x0 + (x1 - x0) * ((at - now) / span).clamp(0., 1.) as f32
}
fn call_row(
    plot: &mut Plot,
    route: &Route,
    kind: &str,
    top: f32,
    x0: f32,
    x1: f32,
    all: &Lanes,
    home: bool,
    p: Palette,
) {
    let small = style(if home { 11. } else { 12.5 }, 500.);
    let model = style(if home { 13. } else { 14.5 }, 650.);
    let base = top + if home { 9.4 } else { 12.5 };
    let bottom = top + if home { 23.4 } else { 30. };
    let height = if home { 11. } else { 13. };
    let y = bottom - if home { 4.7 } else { 5.2 } - height / 2.;
    plot.word(
        kind,
        small,
        p.dim,
        PAD,
        base,
        x0 - PAD - 10.,
        format!("call-kind-{kind}"),
    );
    let name = route.now.as_ref().map_or(
        if route.models.is_empty() {
            "no model set up"
        } else {
            route.nobody()
        },
        |m| m.model.as_str(),
    );
    if let Some(pick) = &route.now {
        plot.right(
            pick.plan.name(),
            small,
            p.dim,
            x0 - 9.,
            base,
            x0 - PAD - wide(kind, small) - 12.,
            "",
        );
    }
    plot.word(
        name,
        model,
        p.fg,
        PAD,
        bottom,
        x0 - PAD - 5.,
        format!("call-model-{kind}"),
    );
    if route.now.as_ref().is_some_and(|m| m.needs_yes) {
        let role = style(11., 550.);
        let x = PAD + wide(name, model) + 6.;
        let words = if wide("asks you first", role) <= x0 - x - 5. {
            "asks you first"
        } else {
            "asks first"
        };
        plot.word(words, role, p.fg, x, bottom, x0 - x - 5., "");
    }
    let legs: Vec<_> = route
        .legs
        .iter()
        .filter(|l| l.from < all.now + DISPLAYED_CHANGE_HORIZON)
        .collect();
    let at = |t| position(x0, x1, t, all.now, WEEK);
    let mut caption_end = x0;
    let mut first_change = true;
    for (i, leg) in legs.iter().enumerate() {
        let a = at(leg.from) + if i == 0 { 0.75 } else { 1.5 };
        let b = if i + 1 == legs.len() && route.complete {
            x1
        } else {
            at(leg.to)
        };
        if let Some(plan) = leg.plan {
            plot.draw_mark(Mark::Model, a, y, b - a, height, ink(plan, p), p, true);
        } else if !route.models.is_empty()
            && (route.now.is_some()
                || route.legs.iter().any(|l| l.model.is_some())
                || route.models.iter().any(|m| m.status == "at its limit"))
        {
            plot.draw_mark(Mark::NoQuota, a, y, b - a, height, alarm(p), p, true);
        } else {
            continue;
        }
        let text_role = style(if home { 11. } else { 12. }, 500.);
        let label_x = if i == 0 {
            a.max(x0 + 4.)
        } else {
            a.max(caption_end + 6.)
        };
        let available = if i > 0 && first_change {
            x1 - label_x
        } else {
            b - label_x - 4.
        };
        let forms = if let Some(name) = &leg.model {
            if i == 0 && legs.len() == 1 {
                vec!["all week".into()]
            } else if i == 0 {
                vec![]
            } else {
                let day = day_name(leg.from);
                let time = clock(leg.from, all.now);
                let plan = leg.plan.map_or("", Plan::name);
                if leg.needs_yes {
                    vec![
                        format!("{time} {name} {plan} asks first"),
                        format!("{day} {name} {plan} asks first"),
                        format!("{day} {name} asks first"),
                    ]
                } else {
                    vec![
                        format!("{time} {name} {plan}"),
                        format!("{day} {name} {plan}"),
                        format!("{time} {name}"),
                        format!("{day} {name}"),
                        name.clone(),
                    ]
                }
            }
        } else {
            vec![
                format!("{} until {}", route.nobody(), clock(leg.to, all.now)),
                route.nobody().into(),
            ]
        };
        let parts = |said: String| {
            if let Some(name) = leg.model.as_deref() {
                if let Some((before, after)) = said.split_once(name) {
                    return [
                        (before.trim(), text_role, p.fg),
                        (name, style(text_role.size, 650.), p.fg),
                        (after.trim(), text_role, p.dim),
                    ]
                    .into_iter()
                    .filter(|(text, _, _)| !text.is_empty())
                    .map(|(text, role, color)| (text.to_owned(), role, color))
                    .collect::<Vec<_>>();
                }
            }
            vec![(
                said,
                text_role,
                if leg.plan.is_none() {
                    alarm_text(p)
                } else {
                    p.dim
                },
            )]
        };
        let length = |pieces: &[(String, typeface::Style, u32)]| {
            pieces.iter().map(|(s, r, _)| wide(s, *r)).sum::<f32>()
                + 3. * pieces.len().saturating_sub(1) as f32
        };
        if let Some(parts) = forms
            .into_iter()
            .map(parts)
            .find(|pieces| length(pieces) <= available)
        {
            let width = length(&parts);
            let well = if p.look.light() { 0xedf1ee } else { 0x1a201d };
            plot.rect(
                [
                    label_x - 1.,
                    base - text_role.size,
                    width + 2.,
                    text_role.size + 1.,
                ],
                0.,
                well,
                1.,
            );
            let mut x = label_x;
            for (word, role, color) in parts {
                let width = wide(&word, role);
                plot.word(word, role, color, x, base, width, "");
                x += width + 3.;
            }
            caption_end = label_x + width;
        }
        if i > 0 {
            first_change = false;
        }
    }
}
fn plan_row_height(l: &Lane, home: bool) -> f32 {
    if home {
        13.
    } else if l.fresh() && l.out.is_some() {
        47.
    } else {
        // A terminal row is 29 points tall at the supported pane sizes. Give every
        // pressable lane a full cell even when it contains only one line of words.
        33.
    }
}

fn plan_row(
    plot: &mut Plot,
    l: &Lane,
    top: f32,
    x0: f32,
    x1: f32,
    all: &Lanes,
    span: f64,
    home: bool,
    p: Palette,
) -> f32 {
    let role = style(
        if home { 11.5 } else { 13. },
        if home { 500. } else { 600. },
    );
    let dim = style(if home { 11. } else { 12.5 }, 500.);
    let base = top
        + if home {
            9.7
        } else if l.fresh() {
            12.
        } else {
            20.
        };
    let bar_h = if home { 6. } else { 9. };
    let center = base - if home { 4.1 } else { 4.6 };
    let y = center - bar_h / 2.;
    let name = if !home && l.len < WEEK {
        l.plan.name().into()
    } else {
        plan_name(l)
    };
    let used = percent(l);
    let used_w = if used.is_empty() {
        0.
    } else {
        wide("used", dim) + 3. + wide(&used, role)
    };
    let prefix = if home { "home" } else { "usage" };
    plot.word(
        &name,
        role,
        p.fg,
        PAD,
        base,
        (x0 - PAD - 9. - used_w - 3.).max(0.),
        format!("{prefix}-name-{}", l.key),
    );
    if !used.is_empty() {
        plot.right("used", dim, p.dim, x0 - 9., base, wide("used", dim), "");
        plot.right(
            &used,
            role,
            if l.warns() { alarm_text(p) } else { p.fg },
            x0 - 12. - wide("used", dim),
            base,
            wide(&used, role),
            format!("{prefix}-percent-{}", l.key),
        );
    }
    let h = plan_row_height(l, home);
    if home && l.len < WEEK {
        let mut role = style(11.5, 500.);
        let out = l
            .out
            .filter(|_| l.state != Now::Empty)
            .map(|at| format!("runs out {},", clock(at, all.now)));
        let reset = l
            .resets
            .map(|at| format!("resets {}", clock(at, all.now)))
            .unwrap_or_else(|| "No reset time yet".into());
        let mut x = x0 + 6.;
        while role.size > 9.
            && out.as_ref().map_or(0., |s| wide(s, role) + 3.) + wide(&reset, role) > x1 - x
        {
            role = style(role.size - 0.25, 500.);
        }
        if let Some(out) = out {
            let width = wide(&out, role);
            plot.word(
                out,
                role,
                alarm_text(p),
                x,
                base,
                width,
                format!("home-out-{}", l.key),
            );
            x += width + 3.;
        }
        plot.word(
            reset,
            role,
            p.dim,
            x,
            base,
            x1 - x,
            format!("home-reset-{}", l.key),
        );
    } else if !l.fresh() {
        plot.word(
            status(l),
            style(if home { 11.5 } else { 12. }, 500.),
            p.dim,
            x0 + 6.,
            base,
            x1 - x0 - 6.,
            format!("{prefix}-note-{}", l.key),
        );
    } else {
        let at = |t| position(x0, x1, t, all.now, span);
        let reset = l.resets.map_or(x1, at);
        let out = if l.state == Now::Empty {
            x0
        } else {
            l.out.map_or(reset, at)
        };
        let own = ink(l.plan, p);
        if out > x0 + 0.75 {
            plot.draw_mark(
                Mark::Quota,
                x0 + 0.75,
                y,
                out - x0 - 0.75,
                bar_h,
                own,
                p,
                true,
            );
        }
        if reset > out {
            plot.draw_mark(Mark::NoQuota, out, y, reset - out, bar_h, alarm(p), p, true);
        }
        if x1 > reset {
            plot.draw_mark(Mark::Quota, reset, y, x1 - reset, bar_h, own, p, true);
        }
        if let Some(r) = l.resets.filter(|r| *r >= all.now && *r <= all.now + span) {
            plot.draw_mark(
                Mark::Reset,
                at(r),
                center,
                1.,
                if home { 3.4 } else { 4.4 },
                p.fg,
                p,
                true,
            );
        }
        if !home {
            let times = style(12., 500.);
            let mut line = base + 15.;
            if let Some(out) = l.out {
                plot.draw_mark(Mark::NoQuota, PAD, line - 10., 12., 9., alarm(p), p, true);
                plot.word(
                    clock(out, all.now),
                    times,
                    alarm_text(p),
                    PAD + 17.,
                    line,
                    x0 - PAD - 20.,
                    "",
                );
                line += 14.;
            }
            if let Some(r) = l.resets {
                plot.draw_mark(Mark::Reset, PAD + 5., line - 4.5, 1., 4.4, p.fg, p, true);
                plot.word(
                    clock(r, all.now),
                    times,
                    p.fg,
                    PAD + 17.,
                    line,
                    x0 - PAD - 20.,
                    format!("usage-reset-{}", l.key),
                );
            }
        }
    }
    if !home {
        let arrow = if l.fresh() { top + h - 6. } else { base };
        plot.right("›", style(15., 500.), p.dim, x1, arrow, 12., "");
    }
    plot.rows.push((l.key.clone(), top, h));
    h
}
fn axis(
    plot: &mut Plot,
    all: &Lanes,
    x0: f32,
    x1: f32,
    top: f32,
    foot: f32,
    span: f64,
    home: bool,
    p: Palette,
) {
    let base = foot + if home { 11. } else { 13. };
    let role = style(11.5, 500.);
    let mut points = ticks(all.now, span);
    if span == WEEK {
        // A day is as wide as the plan names leave it. Its name gives up letters before it
        // touches the next one.
        let day = (x1 - x0) / 7.;
        for letters in [2, 1] {
            let near = |two: &[(f64, String)]| wide(&two[0].1, role) + wide(&two[1].1, role);
            if points.windows(2).all(|two| near(two) / 2. <= day) {
                break;
            }
            for (_, name) in &mut points {
                *name = name.chars().take(letters).collect();
            }
        }
    }
    plot.right("Now", style(11.5, 600.), p.fg, x0 - 9., base, 70., "");
    for (i, (time, name)) in points.iter().enumerate() {
        let x = position(x0, x1, all.now + *time, all.now, span);
        plot.rect([x - 0.5, top, 1., foot - top], 0., p.dim, 0.22);
        let center = if span == WEEK {
            let Some((next, _)) = points.get(i + 1) else {
                continue;
            };
            position(x0, x1, all.now + (*time + *next) / 2., all.now, span)
        } else {
            x
        };
        let width = wide(name, role);
        if center - width / 2. >= x0 && center + width / 2. <= x1 {
            plot.word(
                name,
                role,
                p.dim,
                center - width / 2.,
                base,
                width,
                format!("usage-day-{i}"),
            );
        }
    }
    plot.rect([x0 - 0.75, top, 1.5, foot - top + 2.], 0., p.fg, 1.);
}
fn legend(plot: &mut Plot, w: f32, base: f32, p: Palette) -> f32 {
    let role = style(11., 500.);
    let mut x = PAD;
    let mut base = base;
    for mark in Mark::ALL
        .into_iter()
        .filter(|m| plot.marks.contains(m))
        .collect::<Vec<_>>()
    {
        let width = 14. + 5. + wide(mark.name(), role);
        if x + width > w - PAD {
            x = PAD;
            base += 15.;
        }
        match mark {
            Mark::Reset => plot.draw_mark(mark, x + 7., base - 4., 1., 3.4, p.dim, p, false),
            _ => {
                let h = if mark == Mark::Model { 11. } else { 6. };
                plot.draw_mark(mark, x, base - 4. - h / 2., 14., h, p.dim, p, false);
            }
        }
        plot.word(
            mark.name(),
            role,
            p.dim,
            x + 19.,
            base,
            width - 19.,
            format!("usage-legend-{}", mark.name()),
        );
        x += width + 13.;
    }
    base
}
fn make_plot(all: &Lanes, w: f32, home: bool, hours: bool, p: Palette) -> Plot {
    let mut plot = Plot::default();
    let x0 = column(all, w, home);
    let x1 = w - PAD;
    plot.x0 = x0;
    let (mut top, axis_top) = if hours {
        (37., 37.)
    } else if home {
        (104., 43.)
    } else {
        (143., 58.)
    };
    let span = if hours { HOURS } else { WEEK };
    let lanes: Vec<_> = if hours {
        all.hours.iter().collect()
    } else {
        weeks(all)
    };
    let foot = top + lanes.iter().map(|l| plan_row_height(l, home)).sum::<f32>();
    if hours {
        plot.word(
            "Next 5 hours, at this pace",
            style(12.5, 650.),
            p.fg,
            PAD,
            24.,
            w - 2. * PAD,
            "",
        );
        axis(&mut plot, all, x0, x1, axis_top, foot, span, home, p);
    } else {
        headline(&mut plot, all, w, home, p);
        let well = if p.look.light() { 0xedf1ee } else { 0x1a201d };
        let y = if home { 27. } else { 37. };
        plot.rect(
            [7., y, w - 14., if home { 73. } else { 100. }],
            10.,
            well,
            1.,
        );
        let title = style(if home { 11.5 } else { 12.5 }, 650.);
        let base = if home { 39. } else { 53. };
        plot.word(
            "Model for calls",
            title,
            p.fg,
            PAD,
            base,
            120.,
            "model-for-calls",
        );
        let state = state_words(all, home);
        let mut state_style = style(title.size, 500.);
        let room = w - 2. * PAD - 120. - if home { 0. } else { 13. };
        while state_style.size > 9. && wide(&state, state_style) > room {
            state_style = style(state_style.size - 0.25, 500.);
        }
        plot.right(
            &state,
            state_style,
            p.fg,
            x1 - if home { 0. } else { 13. },
            base,
            room,
            "balancer-state",
        );
        if !home {
            plot.right("›", style(15., 500.), p.dim, x1, base, 12., "");
        }
        axis(&mut plot, all, x0, x1, axis_top, foot, span, home, p);
        let ground = std::mem::take(&mut plot.shape);
        let start = plot.words.len();
        plot.call_key = all
            .balancer
            .routes
            .iter()
            .map(|r| {
                r.now.as_ref().map_or_else(
                    || r.reason.clone(),
                    |pick| {
                        format!(
                            "{}:{}:{}",
                            pick.helper,
                            pick.model_id.as_deref().unwrap_or(&pick.model),
                            pick.needs_yes
                        )
                    },
                )
            })
            .collect::<Vec<_>>()
            .join("|");
        for (i, kind) in ["Architect", "Worker"].into_iter().enumerate() {
            call_row(
                &mut plot,
                &all.balancer.routes[i],
                kind,
                axis_top + i as f32 * if home { 28. } else { 38. },
                x0,
                x1,
                all,
                home,
                p,
            );
        }
        plot.call_words = start..plot.words.len();
        plot.call_shape = std::mem::replace(&mut plot.shape, ground);
    }
    for l in lanes {
        top += plan_row(&mut plot, l, top, x0, x1, all, span, home, p);
    }
    let mut legend_gap = if home { 28. } else { 35. };
    if home {
        // The days belong to the week. Short-window warnings are words below them.
        let warnings = urgent(all);
        if !warnings.is_empty() {
            top += 15.;
            legend_gap -= 15.;
            for l in warnings {
                top += plan_row(&mut plot, l, top, x0, x1, all, HOURS, true, p);
            }
        }
    }
    let base = legend(&mut plot, w, top + legend_gap, p);
    if home {
        plot.height = base + 8.;
    } else if hours {
        plot.height = base + 10.;
    } else {
        plot.word(
            "Next 7 days, at this pace.",
            style(12., 500.),
            p.dim,
            PAD,
            base + 18.,
            w - 2. * PAD,
            "",
        );
        plot.height = base + 29.;
    }
    plot.top = axis_top;
    plot
}

struct CachedPlot {
    readings: Lanes,
    width: f32,
    look: super::super::Look,
    fg: u32,
    bg: u32,
    dim: u32,
    plot: Rc<Plot>,
}
thread_local! {
    static PLOTS:RefCell<[Option<CachedPlot>;3]>=const{RefCell::new([None,None,None])};
    static PLOT_GENERATION: Cell<u64> = const { Cell::new(0) };
}

/// History, source details and estimates at reset are for the opened row; they do not
/// change the closed plot. In particular, another session writing an identical reading
/// can extend the history without moving a single mark or word.
fn same_draw_lanes(a: &[Lane], b: &[Lane]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.key == b.key
                && a.plan == b.plan
                && a.name == b.name
                && a.len == b.len
                && a.state == b.state
                && a.used == b.used
                && a.resets == b.resets
                && a.out == b.out
                && a.low == b.low
                && (a.state != Now::Old || a.age == b.age)
        })
}

fn layout(all: &Lanes, w: f32, home: bool, hours: bool, p: Palette) -> Rc<Plot> {
    PLOTS.with_borrow_mut(|cache| {
        let i = if home {
            0
        } else if hours {
            2
        } else {
            1
        };
        if let Some(entry) = cache[i].as_ref().filter(|e| {
            e.readings.now == all.now
                && same_draw_lanes(&e.readings.week, &all.week)
                && same_draw_lanes(&e.readings.hours, &all.hours)
                && e.readings.headline == all.headline
                && e.readings.balancer.state == all.balancer.state
                && e.readings.balancer.lead == all.balancer.lead
                && e.readings.balancer.routes == all.balancer.routes
                && e.width == w
                && e.look == p.look
                && e.fg == p.fg
                && e.bg == p.bg
                && e.dim == p.dim
        }) {
            return entry.plot.clone();
        }
        let mut plot = make_plot(all, w, home, hours, p);
        plot.generation = PLOT_GENERATION.get().wrapping_add(1);
        PLOT_GENERATION.set(plot.generation);
        let plot = Rc::new(plot);
        cache[i] = Some(CachedPlot {
            readings: all.clone(),
            width: w,
            look: p.look,
            fg: p.fg,
            bg: p.bg,
            dim: p.dim,
            plot: plot.clone(),
        });
        plot
    })
}

fn spoken(all: &Lanes) -> String {
    let mut words = format!("Usage. {} {}", all.headline.text, state_words(all, false));
    if let Some(out) = run_out(all) {
        words += &format!(
            " {} runs out {}.",
            voice_plan(out),
            clock(out.out.unwrap(), all.now)
        );
    }
    for (i, kind) in ["Architect", "Worker"].into_iter().enumerate() {
        let route = &all.balancer.routes[i];
        words += &format!(" {kind} calls: ");
        if let Some(pick) = &route.now {
            let plan = if pick.plan == Plan::Antigravity {
                "Claude models in Antigravity"
            } else {
                pick.plan.name()
            };
            words += &format!(
                "{} on {}{}.",
                pick.model,
                plan,
                if pick.needs_yes {
                    ", asks you first"
                } else {
                    ""
                }
            );
            if route.legs.len() == 1 {
                words += " All week.";
            }
        } else {
            words += if route.models.is_empty() {
                "no model set up"
            } else {
                route.nobody()
            };
            words += ".";
        }
        for leg in route.legs.iter().skip(1) {
            let name = leg.model.as_deref().unwrap_or(route.nobody());
            let plan = leg.plan.map_or("", |p| {
                if p == Plan::Antigravity {
                    "Claude models in Antigravity"
                } else {
                    p.name()
                }
            });
            words += &format!(
                " From {}: {name} {plan}{}.",
                clock(leg.from, all.now),
                if leg.needs_yes {
                    ", asks you first"
                } else {
                    ""
                }
            );
        }
    }
    for l in all.week.iter().chain(&all.hours) {
        words += &format!(" {} {}. {}.", voice_plan(l), percent(l), l.said);
        if let Some(at) = l.resets {
            words += &format!(" {} resets {}.", voice_plan(l), clock(at, all.now));
        }
    }
    words
}
pub(in super::super) fn home_height(s: &State, w: f32) -> f32 {
    let all = &s.pane.edition.facts.lanes;
    let n = urgent(all).len();
    let width: f32 = Mark::ALL
        .iter()
        .map(|m| 19. + wide(m.name(), style(11., 500.)) + 13.)
        .sum();
    140. + 13. * (all.week.len() + n) as f32 + if width - 13. > w - 2. * PAD { 15. } else { 0. }
}
pub(in super::super) fn home(s: &State, w: f32, h: f32, p: Palette, reduced: bool) -> El {
    let all = &s.pane.edition.facts.lanes;
    let plot = layout(all, w, true, false, p);
    let stamp = s.stamp;
    button(face(w, h.max(plot.height), p), &spoken(all), p, reduced)
        .key(if s.active() == 4 {
            "quota-total"
        } else {
            "open-4"
        })
        .child(plot.element("home-usage-marks", w, reduced, true))
        .on_press(move |s: &mut State| {
            if s.stamp == stamp {
                s.navigate(4, "v")
            }
        })
}

// ------------------------------------------------------------------ the page

/// The numbers of one window up to now, and at this pace on to its reset, under the limit.
fn history(l: &Lane, w: f32, now: f64, p: Palette) -> Option<El> {
    const H: f32 = 62.;
    const LEFT: f32 = 34.;
    let reset = l.resets?;
    let start = reset - l.len;
    let used = l.used?;
    let room = w - LEFT;
    let x = |at: f64| LEFT + room * ((at - start) / l.len).clamp(0., 1.) as f32;
    let y = |used: f64| 8. + (H - 8.) * (1. - (used.clamp(0., 100.) / 100.) as f32);
    let own = ink(l.plan, p);
    let mut line: Vec<[f32; 2]> = l.points.iter().map(|(at, n)| [x(*at), y(*n)]).collect();
    let read = l.at.unwrap_or(now).min(now);
    line.push([x(read), y(used)]);
    let mut under = line.clone();
    under.push([line[line.len() - 1][0], y(0.)]);
    under.push([line[0][0], y(0.)]);
    let mut shape = Shape::new()
        .rect([LEFT, y(100.) - 0.5, room, 1.], c(p.dim, 0.6))
        .rect([LEFT, y(50.) - 0.5, room, 1.], c(p.dim, 0.18))
        .rect([LEFT, y(0.) - 0.5, room, 1.], c(p.dim, 0.3));
    if line.len() > 1 {
        shape = shape
            .fill(under, c(own, 0.14))
            .stroke(line.clone(), 2., c(own, 1.));
    }
    let from = line[line.len() - 1];
    if let Some(end) = l.at_reset {
        let to = match l.out {
            Some(out) => [x(out), y(100.)],
            None => [x(reset), y(end)],
        };
        // The pace: short pieces, as no reading has it yet.
        let long = ((to[0] - from[0]).powi(2) + (to[1] - from[1]).powi(2)).sqrt();
        let n = (long / 6.).floor().max(1.);
        for k in 0..n as usize {
            let on = |t: f32| {
                [
                    from[0] + (to[0] - from[0]) * t,
                    from[1] + (to[1] - from[1]) * t,
                ]
            };
            let (a, b) = (k as f32 / n, (k as f32 + 0.55) / n);
            shape = shape.segment(on(a), on(b), 1.6, LineCap::Butt, c(own, 0.8));
        }
        if let Some(out) = l.out {
            let (a, b) = (x(out), x(reset));
            shape = hatch(shape, [a, y(100.) - 2.5, b - a, 5.], p);
        }
    }
    shape = shape
        .rounded_rect([from[0] - 5., from[1] - 5., 10., 10.], 5., c(p.bg, 1.))
        .rounded_rect([from[0] - 3.5, from[1] - 3.5, 7., 7.], 3.5, c(own, 1.));
    let role = typeface::CAPTION;
    let clock = |at: f64| csr_engine::companion::forecast::clock(at, now);
    let mut plot = el()
        .size(w, H + 18.)
        .child(canvas(shape).absolute(0., 0.).size(w, H + 4.))
        .child(styled_label("100%", role, p.dim).absolute(0., 1.))
        .child(styled_label("50%", role, p.dim).absolute(0., y(50.) - 7.))
        .child(styled_label(clock(start), role, p.dim).absolute(LEFT, H + 3.));
    plot = plot.child(ends_at(clock(reset), role, p.dim, w, H + 3., room / 2.));
    Some(plot.a11y_hidden())
}

/// The current frame's hit areas are kept separate from the cached drawing.
fn usage_card(s: &State, w: f32, p: Palette, reduced: bool, hours: bool) -> El {
    let all = &s.pane.edition.facts.lanes;
    let plot = layout(all, w, false, hours, p);
    let mut card = row_face(w, plot.height, p)
        .key(if hours { "usage-hours" } else { "usage-plot" })
        .child(plot.element(
            if hours {
                "usage-hour-marks"
            } else {
                "usage-week-marks"
            },
            w,
            reduced,
            false,
        ));
    let stamp = s.stamp;
    if !hours {
        card = card.child(
            area(7., 37., w - 14., 24.)
                .key("model-for-calls-open")
                .role("button")
                .label(format!("Model for calls. Open Bridge. {}", spoken(all)))
                .focusable(true)
                .hover_fill(c(p.fg, 0.045))
                .on_press(move |s: &mut State| {
                    if s.stamp == stamp {
                        s.navigate(5, "g")
                    }
                }),
        );
    }
    let mut opened = None;
    for (key, top, height) in &plot.rows {
        let Some((i, l)) = all
            .week
            .iter()
            .chain(&all.hours)
            .enumerate()
            .find(|(_, l)| &l.key == key)
        else {
            continue;
        };
        let open = s
            .chosen
            .as_ref()
            .is_some_and(|(n, k)| *n == OPENED + i && k == key);
        let key = key.clone();
        let mut say = format!("{}. {}. {}. {}", voice_plan(l), percent(l), l.said, l.age);
        if let Some(reset) = l.resets {
            say += &format!(" Reset {}.", clock(reset, all.now));
        }
        let row = area(7., *top, w - 14., *height)
            .key(format!("lane-{key}"))
            .role("button")
            .label(say)
            .focusable(true)
            .hover_fill(c(p.fg, 0.045))
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    s.chosen = (!open).then(|| (OPENED + i, key.clone()));
                    s.draw("open a plan");
                }
            });
        card = card.child(if reduced { row } else { row.press_scale(0.995) });
        if open {
            let mut detail = paper(w, p)
                .key("usage-lane-open")
                .child(words(voice_plan(l), typeface::VALUE, p.fg))
                .child(words(&l.said, typeface::CAPTION, p.dim))
                .children(history(l, w - 2. * PAD, all.now, p));
            for fact in &l.facts {
                detail = detail.child(words(fact, typeface::CAPTION, p.dim));
            }
            opened = Some(detail);
        }
    }
    col().w(w).gap(6.).child(card).children(opened)
}

fn who(w: f32, all: &Lanes, p: Palette) -> El {
    let room = w - 2. * PAD;
    let mut card = paper(w, p)
        .padding(PAD)
        .gap(5.)
        .key("usage-who")
        .child(words("Models set up", typeface::VALUE, p.fg));
    let mut asks = Vec::new();
    let name_width = room * 0.39;
    let plan_width = room * 0.24;
    for (i, kind) in ["Architect", "Worker"].into_iter().enumerate() {
        card = card.child(words(kind, typeface::CAPTION, p.dim));
        let models = &all.balancer.routes[i].models;
        if models.is_empty() {
            card = card.child(words("no model set up", typeface::CAPTION, p.dim));
        }
        for m in models {
            let role = if m.status == "now" {
                typeface::VALUE
            } else {
                typeface::BODY
            };
            card = card.child(
                row()
                    .w(room)
                    .gap(3.)
                    .child(words(&m.model, role, p.fg).w(name_width))
                    .child(
                        words(
                            m.plan.map_or("Unknown", Plan::name),
                            typeface::CAPTION,
                            p.dim,
                        )
                        .offset(0., 3.)
                        .w(plan_width),
                    )
                    .child(
                        words(&m.status, typeface::CAPTION, p.dim)
                            .offset(0., 3.)
                            .w((room - name_width - plan_width - 6.).max(0.)),
                    ),
            );
            if m.needs_yes && !asks.contains(&m.model) {
                asks.push(m.model.clone());
            }
        }
    }
    for name in asks {
        card = card.child(words(
            format!("{name} asks you first."),
            typeface::BODY,
            p.fg,
        ));
    }
    let tally = &all.balancer.today;
    let count: usize = tally.values().sum();
    let today = if count == 0 {
        if all.balancer.history_complete {
            "No model starts recorded today.".into()
        } else {
            "Model start history unavailable.".into()
        }
    } else {
        format!(
            "Today: {}.",
            tally
                .iter()
                .map(|(name, n)| format!("{n} {name}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    card.child(words(today, typeface::CAPTION, p.dim))
}

fn models(w: f32, all: &Lanes, p: Palette) -> El {
    let mut version = std::collections::hash_map::DefaultHasher::new();
    (
        w.to_bits(),
        p.look as u8,
        p.fg,
        p.dim,
        p.bg,
        p.accent,
        p.other,
        p.chip,
        p.opaque,
        p.radius.to_bits(),
    )
        .hash(&mut version);
    for route in &all.balancer.routes {
        route.models.len().hash(&mut version);
        for m in &route.models {
            (&m.model, m.plan.map(Plan::name), &m.status, m.needs_yes).hash(&mut version);
        }
    }
    all.balancer.today.hash(&mut version);
    all.balancer.history_complete.hash(&mut version);
    rune::memo("usage-who", version.finish(), || who(w, all, p))
}

/// The API credit: its own small bar, in dollars.
fn credit(w: f32, all: &Lanes, p: Palette) -> Option<El> {
    let money = all.money.as_ref()?;
    let room = w - 2. * PAD;
    let mut card = paper(w, p).padding(PAD).gap(5.).key("usage-money").child(
        row()
            .w(room)
            .gap(8.)
            .child(
                styled_label("API credit", typeface::VALUE, p.fg)
                    .grow(1.)
                    .shrink()
                    .truncate(),
            )
            .child(styled_label(&*money.left, typeface::VALUE, p.fg)),
    );
    if let Some(share) = money.share {
        let part = (room * share).max(4.);
        let shape = Shape::new()
            .rounded_rect([0., 0., room, SMALL], SMALL / 2., c(p.chip, 1.))
            .rounded_rect([0., 0., part, SMALL], SMALL / 2., c(p.other, 1.));
        card = card.child(canvas(shape).size(room, SMALL).a11y_hidden());
    }
    let said: Vec<&str> = [&money.spent, &money.lasts, &money.note]
        .into_iter()
        .map(|t| t.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    Some(card.child(words(
        format!("{}.", said.join(". ")),
        typeface::CAPTION,
        p.dim,
    )))
}

/// Rows that lead on: small, one under the other, none louder than the page.
type Go = std::rc::Rc<dyn Fn(&mut State)>;
fn links(s: &State, w: f32, p: Palette, reduced: bool, rows: Vec<(&str, &str, Go)>) -> El {
    const ROW: f32 = 40.;
    let stamp = s.stamp;
    let mut sheet = row_face(w, ROW * rows.len() as f32, p);
    for (i, (key, title, go)) in rows.into_iter().enumerate() {
        let y = ROW * i as f32;
        if i > 0 {
            sheet = sheet.child(area(PAD, y, w - 2. * PAD, 1.).fill(c(p.dim, 0.16)));
        }
        let line = area(5., y + 3., w - 10., ROW - 6.)
            .key(key.to_owned())
            .role("button")
            .label(title.to_owned())
            .focusable(true)
            .radius(14.)
            .continuous_corners()
            .focus_ring(2., 0., c(p.accent, 1.))
            .hover_fill(c(p.fg, 0.05))
            .child(styled_label(title, typeface::VALUE, p.fg).absolute(PAD - 5., 8.))
            .child(styled_label("›", typeface::HEADING, p.accent).absolute(w - 30., 6.))
            .on_press(move |s: &mut State| {
                if s.stamp == stamp {
                    go(s)
                }
            });
        sheet = sheet.child(if reduced {
            line
        } else {
            line.press_scale(0.985)
        });
    }
    sheet
}

/// The page, under what needs a person.
pub(super) fn page(root: El, s: &State, w: f32, p: Palette, reduced: bool) -> El {
    let facts = &s.pane.edition.facts;
    let all = &facts.lanes;
    let mut root = root
        .child(usage_card(s, w, p, reduced, false))
        .child(models(w, all, p))
        .child(usage_card(s, w, p, reduced, true))
        .children(credit(w, all, p))
        .children(
            facts
                .context
                .as_ref()
                .map(|v| figure_page::context_card(w, p, v)),
        );
    let usage = &facts.usage;
    if !usage.ours.is_empty() {
        let mut said = usage.ours.clone();
        said.extend(Some(usage.cost.clone()).filter(|t| !t.is_empty()));
        root = root.child(
            paper(w, p)
                .padding(PAD)
                .gap(3.)
                .key("usage-ours")
                .child(words(
                    "Self-Reflect in this session",
                    typeface::ACTION,
                    p.dim,
                ))
                .child(words(said.join("  ·  "), typeface::BODY, p.fg)),
        );
    }
    let mut rows: Vec<(&str, &str, Go)> = vec![];
    if !s.pane.native_lines(ObsCard::Handed).is_empty() {
        let go = |s: &mut State| {
            if s.pane.native_open_line(ObsCard::Handed, 0) {
                s.finish("handed")
            }
        };
        rows.push(("handed", TOLD, std::rc::Rc::new(go)));
    }
    rows.push((
        "usage-figure",
        "Quota figure and tokens in each turn",
        std::rc::Rc::new(|s: &mut State| s.key("i")),
    ));
    rows.push((
        "show-routing",
        "Bridge routing",
        std::rc::Rc::new(|s: &mut State| s.navigate(5, "g")),
    ));
    root.child(links(s, w, p, reduced, rows))
}

/// The data the open Usage page and its header read. A closed lane's history is still read
/// and retained in State, but it only enters the view when the person opens that lane.
#[derive(PartialEq)]
struct UsageView {
    session: csr_engine::companion::render::instrument::page_facts::Session,
    count: csr_engine::companion::bridge_view::map::MapCount,
    ask: Option<csr_engine::companion::render::instrument::page_facts::Turn>,
    service: Option<csr_engine::companion::render::instrument::page_facts::Need>,
    needs: Vec<csr_engine::companion::render::instrument::page_facts::Need>,
    lanes: Lanes,
    context: Option<csr_engine::companion::render::instrument::page_facts::Context>,
    ours: Vec<String>,
    cost: String,
    handed: bool,
    notice: Option<&'static str>,
}

fn usage_view(s: &State) -> Option<UsageView> {
    if !s.unseen
        || !crate::theme::bento::edition_enabled()
        || s.spot() != crate::nav::Spot::Tab(4)
        || s.pane.edition.page.is_some()
        || s.pane.native_not_ready().is_some()
        || s.pressed.is_some()
    {
        return None;
    }
    let facts = &s.pane.edition.facts;
    let mut lanes = facts.lanes.clone();
    for (i, lane) in lanes.week.iter_mut().chain(&mut lanes.hours).enumerate() {
        if !s
            .chosen
            .as_ref()
            .is_some_and(|(n, key)| *n == OPENED + i && key == &lane.key)
        {
            lane.at = None;
            lane.at_reset = None;
            lane.shared = false;
            lane.facts.clear();
            lane.points.clear();
        }
    }
    lanes.advice = Default::default();
    Some(UsageView {
        session: facts.session.clone(),
        count: facts.count,
        ask: facts.ask.clone(),
        service: facts.service.clone(),
        needs: facts.needs.clone(),
        lanes,
        context: facts.context.clone(),
        ours: facts.usage.ours.clone(),
        cost: facts.usage.cost.clone(),
        handed: !s.pane.native_lines(ObsCard::Handed).is_empty(),
        notice: s.notice,
    })
}

impl State {
    /// Keep the source refresh on its original clock. A refresh leaving the visible page and
    /// its press targets unchanged does not need to rebuild the runtime tree or rewarm the GPU.
    pub(crate) fn refresh_usage_at_rest(&mut self) -> bool {
        let before = usage_view(self);
        let stamp = self.stamp;
        self.draw("due");
        if before
            .as_ref()
            .is_some_and(|was| usage_view(self).as_ref() == Some(was))
        {
            self.stamp = stamp;
            false
        } else {
            true
        }
    }
}

#[cfg(test)]
#[path = "usage_plot_tests.rs"]
mod tests;
