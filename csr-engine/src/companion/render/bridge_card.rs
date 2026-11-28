//! The home Bridge card. Positions are in the instrument's layout points.
use super::instrument::{panel, single, IW, IX, P};
use super::instrument_gfx::*;
use super::observation::ObsCard;
use super::theme::Tokens;
use crate::companion::bridge_view::{BridgeLane, BridgeRow, BridgeSnapshot};
use chrono::{Local, TimeZone};

pub(crate) const TITLE: &str = "Bridge overview";
pub(crate) const NODE_Y: f32 = 66.;
pub(super) const ROW_TOP: f32 = 188.;
const ITEM_H: f32 = 25.;
const LANES: [&str; 3] = ["Claude", "Codex", "Gemini"];

pub(crate) fn compact(b: &BridgeSnapshot) -> bool {
    b.card.nodes.iter().all(|n| match n.lane {
        BridgeLane::Neon => true,
        lane => lane == b.card.viewer_lane() && n.sessions.len() <= 1,
    })
}

const SOLO_NOTE: &str = "No other agents here · g bridge";
fn vendor_view(b: &BridgeSnapshot) -> bool {
    b.card.viewer() != crate::bridge::item::Provider::Claude
}
fn solo_note(b: &BridgeSnapshot) -> String {
    if vendor_view(b) {
        format!(
            "{} · you · g bridge",
            b.card.addressed_heading().trim_start_matches("For ")
        )
    } else {
        SOLO_NOTE.into()
    }
}

pub(super) fn header(b: &BridgeSnapshot) -> String {
    let n = b.card.agent_count;
    format!(
        "{n} agent{} · {} for {}",
        if n == 1 { "" } else { "s" },
        b.card.waiting_rows.len(),
        b.card.addressed_heading().trim_start_matches("For ")
    )
}

/// Only the displayed age and the grey threshold affect cached pictures.
pub(super) fn quantize_ages(b: &mut BridgeSnapshot, now: f64) {
    for g in b
        .card
        .nodes
        .iter_mut()
        .filter_map(|n| n.gauge.as_mut())
        .chain(b.card.weekly.iter_mut().flatten())
    {
        g.resets_at = g.reset_units(now).map(|(n, unit)| (n * unit) as f64);
        g.age_seconds = match g.age_seconds {
            age if age <= 600. => 0.,
            3600. => 3600.,
            age => (age / 60.).floor() * 60. + 0.01,
        };
    }
}

pub(crate) fn reading_age(at: f64, now: f64) -> String {
    if now - at > 600. {
        format!(" · {:.0}m old", ((now - at) / 60.).floor())
    } else {
        String::new()
    }
}

pub(super) fn deadlines(b: &BridgeSnapshot, context_at: Option<f64>, now: f64, due: &mut Vec<f64>) {
    let minute = |at: f64| at + 60. * (((now - at).max(0.) / 60.).floor() + 1.);
    due.extend(
        b.card
            .nodes
            .iter()
            .filter_map(|n| n.working_since)
            .map(minute),
    );
    for at in context_at
        .into_iter()
        .chain(b.context_windows.iter().map(|w| w.observed_at))
    {
        due.push(if now - at <= 600. {
            at + 600.01
        } else {
            minute(at)
        });
    }
    due.extend(b.card.waiting_deadline);
    for g in b
        .card
        .nodes
        .iter()
        .filter_map(|n| n.gauge)
        .chain(b.card.weekly.into_iter().flatten())
    {
        if let (Some(reset), Some((n, unit))) = (g.resets_at, g.reset_units(now)) {
            // Whole-minute and whole-hour labels need at most the pane's normal probe cadence.
            due.push((reset - (n * unit) as f64 + 0.01).max(now + crate::companion::gate::PROBE));
        }
        let at = now - g.age_seconds;
        due.push(if g.age_seconds <= 600. {
            at + 600.01
        } else if g.age_seconds == 3600. {
            at + 3600.01
        } else {
            minute(at)
        });
    }
}

fn footer(b: &BridgeSnapshot) -> String {
    match b.card.folded_updates {
        0 => String::new(),
        n => format!("{n} window update{} folded", if n == 1 { "" } else { "s" }),
    }
}

fn overflow(b: &BridgeSnapshot) -> Option<String> {
    let hidden = b.card.waiting_rows.len().saturating_sub(1);
    (hidden > 0).then(|| format!("+{hidden} more · g all"))
}

pub(super) fn height(b: &BridgeSnapshot) -> f32 {
    if compact(b) {
        return 72.;
    }
    let list = if b.enabled {
        let waiting_lines = b.card.waiting_rows.len().min(2);
        [waiting_lines, b.card.recent.len()]
            .into_iter()
            .filter(|&n| n > 0)
            .map(|n| 19. + ITEM_H * n as f32)
            .sum()
    } else {
        ITEM_H
    };
    let meter = if vendor_view(b) { 42. } else { 0. };
    meter
        + if b.enabled && list == 0. {
            ROW_TOP
        } else {
            ROW_TOP + list + 32.
        }
}

fn color(lane: BridgeLane, t: &Tokens) -> Rgba {
    match lane {
        BridgeLane::Claude => t.dream,
        BridgeLane::Codex => t.asked,
        BridgeLane::Neon => t.sky,
        BridgeLane::Agy => t.mint,
    }
}

/// Keep the local session at the middle even when just one side has a peer.
fn slots(b: &BridgeSnapshot) -> (usize, usize) {
    let here = b
        .card
        .nodes
        .iter()
        .position(|n| n.lane == b.card.viewer_lane())
        .unwrap_or(0);
    let half = here.max(b.card.nodes.len().saturating_sub(here + 1));
    (2 * half + 1, half - here)
}

pub(crate) fn center(b: &BridgeSnapshot, index: usize) -> f32 {
    let (count, offset) = slots(b);
    IX + IW * (index as f32 + offset as f32 + 0.5) / count as f32
}

/// The link the arrival dot travels, in layout coordinates.
pub(crate) fn route(b: &BridgeSnapshot, row: &BridgeRow, top: f32) -> Option<(f32, f32, f32)> {
    let from = b
        .card
        .nodes
        .iter()
        .position(|n| n.sessions.contains(&row.origin_session))
        .or_else(|| {
            b.card
                .nodes
                .iter()
                .position(|n| n.name.starts_with(&row.origin_label))
        })?;
    let to = b
        .card
        .nodes
        .iter()
        .position(|n| n.lane == b.card.viewer_lane())?;
    (from != to).then(|| (center(b, from), center(b, to), top + NODE_Y))
}

fn name(b: &BridgeSnapshot, index: usize) -> String {
    let n = &b.card.nodes[index];
    if b.card.folded_nodes > 0 && index + 1 == b.card.nodes.len() {
        format!("{} +{}", n.name, b.card.folded_nodes)
    } else {
        if n.lane == b.card.viewer_lane()
            && b.card.viewer() != crate::bridge::item::Provider::Claude
        {
            format!(
                "{} · you",
                b.card.addressed_heading().trim_start_matches("For ")
            )
        } else {
            n.name.clone()
        }
    }
}

fn activity(n: &crate::companion::bridge_view::BridgeNode, now: f64) -> String {
    if let Some(elapsed) = n.compacting_seconds {
        format!("Compacting · {elapsed}s")
    } else if let Some(at) = n.working_since {
        format!("working · {:.0}m", ((now - at).max(0.) / 60.).floor())
    } else if n.lane == BridgeLane::Neon {
        String::new()
    } else {
        "idle".into()
    }
}

pub(super) fn node_lines(b: &BridgeSnapshot, now: f64) -> Vec<String> {
    let mut lines = Vec::new();
    for (index, n) in b.card.nodes.iter().enumerate() {
        let gauge = n
            .gauge
            .as_ref()
            .map(|g| g.node_label(now, |_| true))
            .unwrap_or_else(|| "no reading".into());
        let activity = activity(n, now);
        let name = name(b, index);
        lines.push(
            [name.as_str(), &n.state, &activity, &gauge]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        );
    }
    lines
}

pub(super) fn text_rows(b: &BridgeSnapshot, cols: usize, now: f64) -> Vec<String> {
    let mut lines = vec![];
    if compact(b) || vendor_view(b) {
        let width = cols.saturating_sub(2) / 3;
        let mut labels = Vec::new();
        let mut values = Vec::new();
        for (name, gauge) in LANES.into_iter().zip(b.card.weekly) {
            let value = gauge.map_or_else(
                || if width >= 10 { "no reading" } else { "no data" }.into(),
                |g| g.weekly_label(now, |label| label.chars().count() <= width),
            );
            let label = if width >= 11 {
                format!("{name} left")
            } else {
                name.to_owned()
            };
            labels.push(format!("{label:<width$}"));
            values.push(format!("{value:<width$}"));
        }
        let note = if vendor_view(b) {
            solo_note(b)
        } else if !b.enabled && cols >= 49 {
            format!("{SOLO_NOTE} · Bridge off · w on")
        } else if cols < SOLO_NOTE.chars().count() {
            "Solo · g bridge".into()
        } else {
            SOLO_NOTE.into()
        };
        lines.extend(
            [labels.join(" "), values.join(" ")]
                .iter()
                .map(|line| super::text::fit(line.trim_end(), cols)),
        );
        if compact(b) {
            lines.push(super::text::fit(&note, cols));
            return lines;
        }
    }
    lines.push(format!("Bridge · {}", header(b)));
    lines.extend(node_lines(b, now));
    if b.enabled {
        if let Some(r) = b.card.first_waiting().and_then(|i| b.rows.get(i)) {
            lines.push(format!("{} · 1 {}", b.card.addressed_heading(), r.headline));
            lines.extend(overflow(b));
        }
        if !b.card.recent.is_empty() {
            lines.push("Recent".into());
        }
        for &i in &b.card.recent {
            if let Some(r) = b.rows.get(i) {
                lines.push(r.headline.to_owned());
            }
        }
        if b.card.first_waiting().is_some() || !b.card.recent.is_empty() {
            if b.card.folded_updates > 0 {
                lines.push(footer(b));
            }
            lines.push("g all · w off".into());
        }
    } else {
        lines.push("Bridge is off · w turns it on".into());
    }
    lines
        .into_iter()
        .flat_map(|l| super::text::wrap(&l, cols.max(1), 1000))
        .collect()
}

/// Bind the text fallback to the same popup indices as the picture. A wrapped
/// headline is one target on every row it occupies.
pub(crate) fn home_text_hits(
    b: &BridgeSnapshot,
    cols: usize,
    lines: &[String],
) -> Vec<(usize, usize)> {
    if compact(b) || !b.enabled {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for &index in b.card.first_waiting().iter().chain(&b.card.recent) {
        let Some(row) = b.rows.get(index) else {
            continue;
        };
        let title = if Some(index) == b.card.first_waiting() {
            format!("{} · 1 {}", b.card.addressed_heading(), row.headline)
        } else {
            row.headline.clone()
        };
        let wrap = super::text::wrap(&title, cols.max(1), 1000);
        if let Some(start) = lines.windows(wrap.len()).rposition(|lines| lines == wrap) {
            hits.extend((start..start + wrap.len()).map(|row| (row, index)));
        }
    }
    hits
}

pub(super) fn draw_nodes(
    canvas: &mut Canvas,
    f: &Fonts,
    b: &BridgeSnapshot,
    y: f32,
    now: f64,
    t: &Tokens,
) {
    let cy = y + NODE_Y;
    let width = IW / slots(b).0 as f32;
    if b.card.nodes.len() > 1 {
        canvas.line(
            center(b, 0),
            cy,
            center(b, b.card.nodes.len() - 1),
            cy,
            2.,
            t.track,
        );
    }
    for (i, n) in b.card.nodes.iter().enumerate() {
        let x = center(b, i);
        let ink = color(n.lane, t);
        canvas.rrect(x - 16., cy - 16., 32., 32., 8., mix(t.ground, ink, 0.15));
        if n.lane == b.card.viewer_lane() || n.working_since.is_some() {
            canvas.rrect_line(x - 20., cy - 20., 40., 40., 10., ink, 1.5);
        }
        super::vendor_marks::centered(canvas, n.lane.into(), x, cy, 32., t);
        let name = name(b, i);
        let st = sans(14., t.bold);
        canvas.text(
            f,
            &f.fit(&name, st, width - 3.),
            x,
            cy + 36.,
            st,
            t.ink,
            A::M,
        );
        let st = sans(12., t.regular);
        let activity = activity(n, now);
        let mut baseline = cy + 52.;
        for line in [n.state.as_str(), &activity]
            .into_iter()
            .filter(|s| !s.is_empty())
        {
            canvas.text(
                f,
                &f.fit(line, st, width - 3.),
                x,
                baseline,
                st,
                t.quiet,
                A::M,
            );
            baseline += 15.;
        }
        let bar = (width - 16.).min(90.);
        let bar_y = baseline - 7.;
        canvas.rrect(x - bar / 2., bar_y, bar, 5., 2.5, t.track);
        let (word, text_ink) = match &n.gauge {
            Some(g) => {
                let fill = bar * (100. - g.percent).clamp(0., 100.) as f32 / 100.;
                let col = if g.stale() { t.faint } else { ink };
                if fill > 0. {
                    canvas.rrect(x - bar / 2., bar_y, fill, 5., 2.5, col);
                }
                (
                    g.node_label(now, |s| f.width(s, st) <= width - 3.),
                    if g.stale() { t.faint } else { t.ink },
                )
            }
            None => ("no reading".into(), t.quiet),
        };
        canvas.text(f, &word, x, bar_y + 19., st, text_ink, A::M);
    }
}

pub(super) fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    b: &BridgeSnapshot,
    y: f32,
    t: &Tokens,
    now: f64,
    hits: &mut Vec<(ObsCard, usize, f32)>,
) {
    let h = height(b);
    panel(canvas, y, h, t);
    if compact(b) || vendor_view(b) {
        let width = IW / 3.;
        for (i, (name, gauge)) in LANES.into_iter().zip(b.card.weekly).enumerate() {
            let x = IX + i as f32 * width;
            let bar = width - 14.;
            let ink = [t.dream, t.asked, t.sky][i];
            let st = sans(13., t.medium);
            let available = width - 24.;
            canvas.rrect(x, y + 13., bar, 4., 2., t.track);
            let mut text_ink = t.quiet;
            let value = gauge.map_or_else(
                || "no reading".into(),
                |g| {
                    text_ink = if g.stale() { t.faint } else { t.ink };
                    let left = (100. - g.percent).clamp(0., 100.);
                    if left > 0. {
                        canvas.rrect(
                            x,
                            y + 13.,
                            bar * left as f32 / 100.,
                            4.,
                            2.,
                            if g.stale() { t.faint } else { ink },
                        );
                    }
                    g.weekly_label(now, |value| {
                        f.width(&format!("{name} {value}"), st) <= available
                    })
                },
            );
            let lane = [BridgeLane::Claude, BridgeLane::Codex, BridgeLane::Neon][i];
            let left = x + 20.;
            super::vendor_marks::before(
                canvas,
                lane.into(),
                left,
                y + 35. - f.cap(st) / 2.,
                16.,
                t,
            );
            canvas.text(
                f,
                &f.fit(&format!("{name} {value}"), st, available),
                left,
                y + 35.,
                st,
                text_ink,
                A::L,
            );
        }
    }
    if compact(b) {
        canvas.text(
            f,
            &solo_note(b),
            IX,
            y + 59.,
            sans(13., t.regular),
            t.quiet,
            A::L,
        );
        if !b.enabled {
            canvas.text(
                f,
                "Bridge is off · w turns it on",
                IX + IW,
                y + 59.,
                sans(13., t.regular),
                t.quiet,
                A::R,
            );
        }
        return;
    }
    let y = if vendor_view(b) { y + 42. } else { y };
    canvas.text(f, "Bridge", IX, y + 31., serif(22.5, t.bold), t.ink, A::L);
    canvas.text(
        f,
        &header(b),
        IX + IW,
        y + 31.,
        sans(13.75, t.medium),
        t.quiet,
        A::R,
    );
    draw_nodes(canvas, f, b, y, now, t);
    let mut at = y + ROW_TOP;
    if b.enabled {
        let waiting = b.card.first_waiting();
        if waiting.is_none() && b.card.recent.is_empty() {
            return;
        }
        for (section, indices) in [
            (b.card.addressed_heading(), waiting.as_slice()),
            ("Recent", b.card.recent.as_slice()),
        ] {
            if indices.is_empty() {
                continue;
            }
            canvas.line(IX, at, IX + IW, at, 1., t.track);
            canvas.text(f, section, IX, at + 15., sans(12., t.medium), t.quiet, A::L);
            at += 19.;
            for &idx in indices {
                let Some(row) = b.rows.get(idx) else { continue };
                let hot = section == b.card.addressed_heading();
                if hot {
                    canvas.rrect(IX, at, IW, ITEM_H - 2., 6., al(t.asked, 0.13));
                }
                canvas.circle(IX + 9., at + 11., 3., if hot { t.asked } else { t.quiet });
                let body = row
                    .headline
                    .strip_prefix(&row.origin_label)
                    .and_then(|s| s.strip_prefix(' '))
                    .unwrap_or(&row.headline);
                let who = sans(13., t.bold);
                canvas.text(f, &row.origin_label, IX + 19., at + 16., who, t.ink, A::L);
                let left = IX + 27. + f.width(&row.origin_label, who);
                let right = IX + IW - if hot { 32. } else { 8. };
                let time = Local
                    .timestamp_opt(row.observed_at as i64, 0)
                    .single()
                    .map_or(String::new(), |ts| ts.format("%H:%M").to_string());
                let clock = sans(12., t.regular);
                canvas.text(f, &time, right, at + 16., clock, t.quiet, A::R);
                single(
                    canvas,
                    f,
                    body,
                    left,
                    at + 16.,
                    right - f.width(&time, clock) - left - 9.,
                    14.,
                    t.ink,
                    t,
                );
                if hot {
                    canvas.rrect_line(IX + IW - 24., at + 2., 18., 18., 4., t.track, 1.);
                    canvas.text(
                        f,
                        "1",
                        IX + IW - 15.,
                        at + 15.,
                        sans(12., t.bold),
                        t.asked,
                        A::M,
                    );
                }
                hits.push((ObsCard::Bridge, idx, at + 11.));
                at += ITEM_H;
            }
            if section == b.card.addressed_heading() {
                if let Some(label) = overflow(b) {
                    canvas.text(f, &label, IX, at + 16., sans(13., t.medium), t.quiet, A::L);
                    at += ITEM_H;
                }
            }
        }
        canvas.text(
            f,
            &footer(b),
            IX,
            y + h - P,
            sans(12., t.regular),
            t.quiet,
            A::L,
        );
    } else {
        canvas.line(IX, at, IX + IW, at, 1., t.track);
        canvas.text(
            f,
            "Bridge is off · w turns it on",
            IX,
            at + 19.,
            sans(14., t.regular),
            t.ink,
            A::L,
        );
    }
    canvas.text(
        f,
        if b.enabled {
            "g all · w off"
        } else {
            "g all · w on"
        },
        IX + IW,
        y + h - P,
        sans(12., t.medium),
        t.quiet,
        A::R,
    );
}
