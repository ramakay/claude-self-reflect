//! The home Bridge card. Positions are in the instrument's layout points.
use super::home_meters;
use super::instrument::{panel, single, IW, IX, P};
use super::instrument_gfx::*;
use super::observation::ObsCard;
use super::theme::{self, Tokens, S2};
use crate::companion::bridge_view::node_status;
use crate::companion::bridge_view::{children, BridgeLane, BridgeNode, BridgeRow, BridgeSnapshot};
use chrono::{Local, TimeZone};

pub(crate) const TITLE: &str = "Bridge overview";
const NODE_Y: f32 = 64.;
pub(super) const ROW_TOP: f32 = 176.;
const ITEM_H: f32 = 26.;
const NEXT_ROW: f32 = 16.;
const STOP_ROW: f32 = 16.;

fn has_next(b: &BridgeSnapshot) -> bool {
    b.card
        .nodes
        .iter()
        .any(|node| b.card.next_for(node).is_some())
}

fn node_bottom(b: &BridgeSnapshot) -> f32 {
    let stops = b
        .card
        .nodes
        .iter()
        .filter(|node| manual_stop_attribution(node).is_some())
        .count();
    ROW_TOP + if has_next(b) { NEXT_ROW } else { 0. } + STOP_ROW * stops as f32
}

pub(crate) fn compact(b: &BridgeSnapshot) -> bool {
    if b.card.has_live_run || has_next(b) || children::any_attached(b) {
        return false;
    }
    let non_neon: usize = b
        .card
        .nodes
        .iter()
        .filter(|n| n.lane != BridgeLane::Neon)
        .map(BridgeNode::session_count)
        .sum();
    non_neon <= 1
}

pub(crate) fn state_words(b: &BridgeSnapshot) -> String {
    if !b.enabled {
        return "Bridge off · w turns it on".to_owned();
    }
    if let Some(notice) = &b.action_notice {
        return notice.clone();
    }
    if compact(b) {
        return "Bridge on · no other agents in this repo · g opens Bridge".to_owned();
    }
    let peers: usize = b
        .card
        .nodes
        .iter()
        .filter(|n| n.lane != BridgeLane::Neon)
        .map(BridgeNode::session_count)
        .sum();
    if b.card.item_count > 0 {
        format!(
            "Bridge on · {peers} peers · {} item{} moved · g opens Bridge",
            b.card.item_count,
            if b.card.item_count == 1 { "" } else { "s" }
        )
    } else {
        format!("Bridge on · {peers} peers active · items relay automatically · g opens Bridge")
    }
}

/// The workers by vendor, in the masthead row 2's words (`header::counts_with` is the one
/// counting rule): `Claude 0 · Codex 1 · API 1 · agy 0`. "API off" is not a count, so with no API
/// source the word is left out here (the masthead row says it).
fn vendor_words(b: &BridgeSnapshot, now: f64) -> String {
    let api = b.card.api.map(|a| a.active);
    super::header::counts_with(b, api, now).vendors(false)
}

/// The Home Bridge card's header, longest first: the counts and the asks addressed to this
/// session ("0 for Claude"), then the counts alone.
pub(super) fn header_candidates(b: &BridgeSnapshot, now: f64) -> Vec<String> {
    let counts = vendor_words(b, now);
    vec![
        format!(
            "{counts} · {} for {}",
            b.card.waiting_rows.len(),
            b.card.addressed_heading().trim_start_matches("For ")
        ),
        counts,
    ]
}

/// The Bridge page's header, longest first: the counts and the unread requests addressed to
/// this session, then the counts alone.
pub(super) fn page_header_candidates(b: &BridgeSnapshot, now: f64) -> Vec<String> {
    let counts = vendor_words(b, now);
    vec![
        format!("{counts} · {} waiting for you", b.card.waiting_rows.len()),
        counts,
    ]
}

/// The first of `candidates` that `fits`, else the last.
pub(super) fn first_fitting(candidates: &[String], fits: impl Fn(&str) -> bool) -> &str {
    candidates
        .iter()
        .find(|c| fits(c))
        .or(candidates.last())
        .map_or("", String::as_str)
}

/// The Bridge section's first text row, as the form that takes the fewest rows of `cols` (the
/// first of equals, so the longest): each header with the `Bridge · ` lead, then without it. A
/// header that is one row at 35 columns keeps its lead only when the lead fits too.
pub(super) fn header_row(candidates: &[String], cols: usize) -> String {
    candidates
        .iter()
        .flat_map(|c| [format!("Bridge \u{b7} {c}"), c.clone()])
        .map(|s| (super::text::wrap(&s, cols.max(1), 1000).len(), s))
        .reduce(|best, next| if next.0 < best.0 { next } else { best })
        .map_or_else(String::new, |(_, s)| s)
}

/// Only the displayed age and the grey threshold affect cached pictures.
pub(super) fn quantize_ages(b: &mut BridgeSnapshot, now: f64) {
    for g in b
        .card
        .nodes
        .iter_mut()
        .filter_map(|n| n.gauge.as_mut())
        .chain(b.card.weekly.iter_mut().flatten())
        .chain(b.card.gemini_five_hour.as_mut())
    {
        g.resets_at = g.reset_units(now).map(|(n, unit)| (n * unit) as f64);
        g.age_seconds = match g.age_seconds {
            age if age <= 600. => 0.,
            3600. => 3600.,
            age => (age / 60.).floor() * 60. + 0.01,
        };
    }
    children::quantize(b, now);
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
    for node in &b.card.nodes {
        if uses_peer_status(b, node) {
            node_status::deadlines(node, now, due);
        } else if let Some(at) = node.working_since {
            due.push(minute(at));
        }
    }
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
    children::deadlines(b, now, due);
    for g in b
        .card
        .nodes
        .iter()
        .filter_map(|n| n.gauge)
        .chain(b.card.weekly.into_iter().flatten())
        .chain(b.card.gemini_five_hour)
    {
        if let (Some(reset), Some((n, unit))) = (g.resets_at, g.reset_units(now)) {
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

fn list_height(b: &BridgeSnapshot) -> f32 {
    if !b.enabled {
        return theme::row_body_line() + 6.;
    }
    let waiting_lines = b.card.waiting_rows.len().min(2);
    let items: f32 = [waiting_lines, b.card.recent.len()]
        .into_iter()
        .filter(|&n| n > 0)
        .map(|n| theme::row_caption_line() + 4. + ITEM_H * n as f32)
        .sum();
    if items > 0. {
        items
    } else {
        theme::row_body_line() + 6.
    }
}

/// The compact card (Bridge off, or nothing to show): meters from `COMPACT_TOP` under the card's
/// top, `COMPACT_GAP` between the last bar and the divider, then the state words. `height` and
/// `draw` both read these, so the divider falls below the last bar, never across its label.
const COMPACT_TOP: f32 = 14.;
const COMPACT_GAP: f32 = 2.;

/// From the divider to the card's bottom: the first line sits `S2 + cap + 2` below the divider,
/// then the line advance for each further line, the descenders and a bottom margin.
fn compact_state_h(b: &BridgeSnapshot) -> f32 {
    let lines = if b.enabled && b.action_notice.is_some() {
        2.
    } else {
        1.
    };
    theme::row_body_line() * lines + 11.
}

/// The API lanes' meter row, drawn only when the card was given room for it: `height` (the least
/// the layout reserves) holds the three weekly rows, so a pane that is full (35x20, where the
/// card with a fourth row needs 806 pt of 800, PANE_RULES #1 and #2; or 35x30 with every card
/// open, where a fourth row would push out the Lost and found card) has no API row. The Usage
/// card keeps the API block there. The card takes the pane's spare height (`figure_h`), so a
/// pane with 25 pt (28 pt for the compact card) to spare shows the row.
fn api_row(b: &BridgeSnapshot, h: f32) -> Option<crate::companion::bridge_view::ApiMeter> {
    let need = home_meters::api_extra(compact(b));
    b.card.api.filter(|_| h >= height(b) + need)
}

pub(super) fn height(b: &BridgeSnapshot) -> f32 {
    let goal = if b.room.is_some() {
        theme::row_caption_line()
    } else {
        0.
    };
    if compact(b) {
        return COMPACT_TOP
            + home_meters::roomy_height(None)
            + COMPACT_GAP
            + compact_state_h(b)
            + goal;
    }
    let meters = home_meters::min_height(None);
    node_bottom(b) + 10. + meters + 8. + list_height(b) + 28. + goal
}

pub(super) fn color(lane: BridgeLane, t: &Tokens) -> Rgba {
    match lane {
        BridgeLane::Claude => t.dream,
        BridgeLane::Codex => t.asked,
        BridgeLane::Neon => t.sky,
        BridgeLane::Agy => t.mint,
        BridgeLane::Pi => t.sky,
    }
}

pub(crate) fn node_center(b: &BridgeSnapshot, top: f32, index: usize) -> (f32, f32) {
    let count = b.card.nodes.len().max(1);
    let col_w = IW / count as f32;
    (IX + col_w * (index as f32 + 0.5), top + NODE_Y)
}

pub(crate) fn viewer_node(b: &BridgeSnapshot) -> Option<usize> {
    b.card.nodes.iter().position(|n| n.is_self).or_else(|| {
        b.card
            .nodes
            .iter()
            .position(|n| n.lane == b.card.viewer_lane())
    })
}

pub(crate) fn row_origin(b: &BridgeSnapshot, row: &BridgeRow) -> Option<usize> {
    b.card
        .nodes
        .iter()
        .position(|n| n.sessions.contains(&row.origin_session))
        .or_else(|| {
            b.card
                .nodes
                .iter()
                .position(|n| n.name.starts_with(&row.origin_label))
        })
}

pub(super) fn node_subline(
    b: &BridgeSnapshot,
    n: &BridgeNode,
    is_last: bool,
    bridge: bool,
) -> String {
    let folded_nodes = b.card.folded_nodes;
    let fold = n
        .fold_words()
        .or_else(|| (is_last && folded_nodes > 0).then(|| format!("+{folded_nodes} more")));
    let role = if bridge {
        n.routing_role.map(|job| job.label()).or(n.role.as_deref())
    } else {
        n.role.as_deref()
    };
    match (role, fold) {
        (Some(role), Some(f)) => format!("{role} · {f}"),
        (Some(role), None) => role.to_owned(),
        (None, Some(f)) => f,
        (None, None) if n.is_self => {
            if b.team.iter().any(|member| member.is_lead() && !member.you) {
                "viewed session".to_owned()
            } else {
                "this session".to_owned()
            }
        }
        (None, None) => String::new(),
    }
}

fn next_line(b: &BridgeSnapshot, n: &BridgeNode) -> Option<String> {
    b.card.next_for(n).map(|task| format!("next: {task}"))
}

pub(super) fn routing_line(b: &BridgeSnapshot, n: &BridgeNode) -> Option<String> {
    if let Some(next) = next_line(b, n) {
        return Some(next);
    }
    if let Some(rank) = n.routing_rank {
        let suffix = match (rank % 100, rank % 10) {
            (11..=13, _) => "th",
            (_, 1) => "st",
            (_, 2) => "nd",
            (_, 3) => "rd",
            _ => "th",
        };
        return Some(format!("{rank}{suffix}"));
    }
    n.routing_reason.clone()
}

pub(super) fn uses_peer_status(b: &BridgeSnapshot, n: &BridgeNode) -> bool {
    b.enabled && !n.is_self
}

pub(super) fn manual_stop_attribution(n: &BridgeNode) -> Option<&str> {
    n.state.starts_with("stopped by ").then_some(&n.state)
}

fn legacy_activity(n: &BridgeNode, now: f64) -> String {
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

pub(super) fn legacy_state_line(n: &BridgeNode, now: f64) -> String {
    let activity = legacy_activity(n, now);
    let active = !activity.is_empty() && activity != "idle";
    if n.state.is_empty() || (n.state == "running" && active) {
        activity
    } else if active && n.state != activity {
        format!("{} · {activity}", n.state)
    } else {
        n.state.clone()
    }
}

fn legacy_draw_lines(n: &BridgeNode, now: f64) -> [Option<String>; 2] {
    let activity = legacy_activity(n, now);
    let show_state =
        !n.state.is_empty() && !(n.state == "running" && activity.starts_with("working"));
    let show_activity =
        !activity.is_empty() && activity != n.state && (activity != "idle" || !show_state);
    [
        show_state.then(|| n.state.clone()),
        show_activity.then_some(activity),
    ]
}

pub(super) fn node_display_lines(
    b: &BridgeSnapshot,
    n: &BridgeNode,
    now: f64,
) -> impl Iterator<Item = String> {
    let lines = if uses_peer_status(b, n) {
        let (state, time) = node_status::lines(n, now);
        let context = || {
            (n.state.starts_with("window ") || n.state.starts_with("context "))
                .then(|| n.state.clone())
        };
        [Some(state), time.or_else(context)]
    } else {
        legacy_draw_lines(n, now)
    };
    lines.into_iter().flatten().filter(|s| !s.is_empty())
}

pub(super) fn node_lines(b: &BridgeSnapshot, now: f64, bridge: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let total = b.card.nodes.len();
    for (index, n) in b.card.nodes.iter().enumerate() {
        let sub = children::with_count(b, n, node_subline(b, n, index + 1 == total, bridge));
        let title = if n.name.is_empty() {
            n.harness.as_str()
        } else {
            n.name.as_str()
        };
        let peer_status = uses_peer_status(b, n);
        let state = if peer_status {
            String::new()
        } else {
            legacy_state_line(n, now)
        };
        lines.push(
            [title, sub.as_str(), state.as_str()]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        );
        if peer_status {
            lines.extend(node_display_lines(b, n, now));
        }
        lines.extend(if bridge {
            routing_line(b, n)
        } else {
            next_line(b, n)
        });
    }
    lines
}

/// The Home card's text rows. `used` rows are above them in a pane of `rows`, and the key row
/// is below. The card sits at the bottom and cuts the content above it to fit, so the API
/// lanes' row is added only when the pane has a row to spare for it (as the picture adds its
/// row only from spare height); the three weekly rows and the rest never give way for it.
pub(super) fn text_rows(
    b: &BridgeSnapshot,
    cols: usize,
    now: f64,
    rows: usize,
    used: usize,
) -> Vec<String> {
    let full = text_rows_with(b, cols, now, true);
    if full.len() + used < rows {
        full
    } else {
        text_rows_with(b, cols, now, false)
    }
}

fn text_rows_with(b: &BridgeSnapshot, cols: usize, now: f64, api: bool) -> Vec<String> {
    let api = b.card.api.filter(|_| api);
    let mut lines: Vec<String> = home_meters::text_lines(b.card.weekly, b.card.gemini(), api, now);
    if compact(b) {
        lines.push(state_words(b));
        lines.extend(super::goals::summary(b));
        return lines
            .into_iter()
            .flat_map(|l| super::text::wrap(&l, cols.max(1), 1000))
            .collect();
    }
    lines.push(header_row(&header_candidates(b, now), cols));
    lines.extend(node_lines(b, now, false));
    lines.push(state_words(b));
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
        lines.extend(super::goals::summary(b));
        if (b.card.first_waiting().is_some() || !b.card.recent.is_empty())
            && b.card.folded_updates > 0
        {
            lines.push(footer(b));
        }
        if b.card.first_waiting().is_some() || !b.card.recent.is_empty() {
            if let Some(notice) = &b.action_notice {
                lines.push(notice.clone());
            } else {
                lines.push("g opens Bridge".into());
            }
        }
    }
    lines
        .into_iter()
        .flat_map(|l| super::text::wrap(&l, cols.max(1), 1000))
        .collect()
}

/// Bind the text fallback to the same popup indices as the picture.
pub(crate) fn home_text_hits(
    b: &BridgeSnapshot,
    cols: usize,
    lines: &[String],
) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    if let Some(summary) = super::goals::summary(b) {
        let wrapped = super::text::wrap(&summary, cols.max(1), 1000);
        if let Some(start) = lines.windows(wrapped.len()).position(|w| w == wrapped) {
            hits.extend((start..start + wrapped.len()).map(|r| (r, b.rows.len() + b.turns.len())));
        }
    }
    if compact(b) || !b.enabled {
        return hits;
    }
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
    node_hits: &mut Vec<(f32, f32, f32, f32)>,
) {
    let total = b.card.nodes.len();
    let col_w = IW / total.max(1) as f32;
    let max_text = (col_w - 4.).max(24.);
    if total > 1 {
        let (first, cy) = node_center(b, y, 0);
        let (last, _) = node_center(b, y, total - 1);
        canvas.line(first, cy, last, cy, 2., t.track);
    }
    let name_bold = sans(theme::row_caption_size(), t.bold);
    let name_med = sans(theme::row_caption_size(), t.medium);
    let meta_st = sans(theme::row_caption_size(), t.regular);
    let role_st = sans(theme::row_caption_size(), t.medium);
    let two_line_names = b.card.nodes.iter().any(|n| {
        let raw = if n.name.is_empty() {
            n.harness.as_str()
        } else {
            n.name.as_str()
        };
        f.width(raw, name_med) > max_text && raw.contains(" (")
    });
    for (i, n) in b.card.nodes.iter().enumerate() {
        let (x, cy) = node_center(b, y, i);
        let col_x = IX + col_w * i as f32;
        let ink = color(n.lane, t);
        let next = next_line(b, n);
        canvas.rrect(x - 16., cy - 16., 32., 32., 8., mix(t.ground, ink, 0.15));
        if next.is_some() {
            canvas.rrect_line(x - 20., cy - 20., 40., 40., 10., t.asked, 2.5);
        } else if n.is_self || n.working_since.is_some() {
            canvas.rrect_line(x - 20., cy - 20., 40., 40., 10., ink, 1.5);
        }
        super::vendor_marks::centered(canvas, n.lane.into(), x, cy, 32., t);
        node_hits.push((col_x, cy - 22., col_w, 114.));

        let raw_name = if n.name.is_empty() {
            n.harness.as_str()
        } else {
            n.name.as_str()
        };
        let unique;
        let raw_name = if super::instrument::material()
            && b.card
                .nodes
                .iter()
                .filter(|other| other.name == n.name)
                .count()
                > 1
            && !n.sessions.is_empty()
        {
            let id = &n.sessions[0];
            let suffix = id
                .chars()
                .skip(id.chars().count().saturating_sub(4))
                .collect::<String>();
            unique = format!("{} · {}", raw_name, suffix);
            unique.as_str()
        } else {
            raw_name
        };
        let mut next_y = cy + 36.;
        let st = if f.width(raw_name, name_bold) <= max_text {
            name_bold
        } else {
            name_med
        };
        if two_line_names {
            if let Some((head, tail)) = raw_name.split_once(" (") {
                canvas.text(f, &f.fit(head, st, max_text), x, next_y, st, t.ink, A::M);
                canvas.text(
                    f,
                    &f.fit(&format!("({tail}"), name_med, max_text),
                    x,
                    next_y + 15.,
                    name_med,
                    t.ink,
                    A::M,
                );
            } else {
                canvas.text(
                    f,
                    &f.fit(raw_name, st, max_text),
                    x,
                    next_y,
                    st,
                    t.ink,
                    A::M,
                );
            }
            next_y += 32.;
        } else {
            canvas.text(
                f,
                &f.fit(raw_name, st, max_text),
                x,
                next_y,
                st,
                t.ink,
                A::M,
            );
            next_y += 17.;
        }
        let sub = children::with_count(b, n, node_subline(b, n, i + 1 == total, false));
        if !sub.is_empty() {
            canvas.text(
                f,
                &f.fit(&sub, role_st, max_text),
                x,
                next_y,
                role_st,
                ink,
                A::M,
            );
            next_y += 16.;
        }
        for line in node_display_lines(b, n, now) {
            let display = if manual_stop_attribution(n) == Some(line.as_str()) {
                "stopped"
            } else if n.lane == BridgeLane::Neon && f.width(&line, meta_st) > max_text {
                line.strip_prefix("Neon ")
                    .and_then(|s| s.split(" · ").next())
                    .unwrap_or(&line)
            } else {
                &line
            };
            canvas.text(
                f,
                &f.fit(display, meta_st, max_text),
                x,
                next_y,
                meta_st,
                t.quiet,
                A::M,
            );
            next_y += 15.;
        }
        if let Some(next) = next {
            canvas.text(
                f,
                &f.fit(&next, role_st, max_text),
                x,
                next_y,
                role_st,
                t.asked,
                A::M,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_card(
    canvas: &mut Canvas,
    f: &Fonts,
    b: &BridgeSnapshot,
    y: f32,
    alloc_h: f32,
    t: &Tokens,
    now: f64,
    cards: &mut Vec<super::instrument::CardRegion>,
    hits: &mut Vec<(ObsCard, usize, f32)>,
    node_hits: &mut Vec<(f32, f32, f32, f32)>,
) -> f32 {
    let h = alloc_h.max(height(b));
    draw(canvas, f, b, y, h, t, now, hits, node_hits);
    let body_rows = if compact(b) {
        4
    } else {
        4 + b.card.nodes.len() + b.card.recent.len() + usize::from(b.card.first_waiting().is_some())
    };
    cards.push(super::instrument::CardRegion::new(TITLE, y, h, body_rows));
    h
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    b: &BridgeSnapshot,
    y: f32,
    alloc_h: f32,
    t: &Tokens,
    now: f64,
    hits: &mut Vec<(ObsCard, usize, f32)>,
    node_hits: &mut Vec<(f32, f32, f32, f32)>,
) {
    let min_h = height(b);
    let h = alloc_h.max(min_h);
    panel(canvas, y, h, t);
    let body_st = sans(theme::row_body_size(), t.medium);
    let cap_st = sans(theme::row_caption_size(), t.medium);
    let cap_reg = sans(theme::row_caption_size(), t.regular);
    // On Journal Home the native goal selector owns both the status and the hit target.
    let journal_home = canvas.heading_runs.is_some();
    let goal = if journal_home {
        None
    } else {
        super::goals::summary(b)
    };
    let goal_h = if goal.is_some() {
        theme::row_caption_line()
    } else {
        0.
    };
    let draw_goal = |canvas: &mut Canvas, hits: &mut Vec<_>| {
        let Some(line) = &goal else { return };
        let base = y + h - P - if compact(b) { 0. } else { goal_h };
        single(
            canvas,
            f,
            line,
            IX,
            base,
            IW,
            theme::row_caption_size(),
            t.ink,
            t,
        );
        hits.push((ObsCard::Bridge, b.rows.len() + b.turns.len(), base - 6.));
    };

    if compact(b) {
        let state_h = compact_state_h(b) + goal_h;
        let avail_meters =
            (h - COMPACT_TOP - COMPACT_GAP - state_h).max(home_meters::roomy_height(None));
        let drawn = home_meters::draw(
            canvas,
            f,
            b.card.weekly,
            b.card.gemini(),
            api_row(b, h),
            now,
            [IX, y + COMPACT_TOP, IW, avail_meters],
            t,
        );
        let div_y = (y + COMPACT_TOP + drawn + COMPACT_GAP).min(y + h - state_h);
        canvas.line(IX, div_y, IX + IW, div_y, 1., t.track);
        let state = if journal_home && b.enabled && b.action_notice.is_none() {
            "Bridge on  ·  No other agents in this repo".to_owned()
        } else {
            state_words(b)
        };
        let base = div_y + S2 + f.cap(body_st) + 2.;
        draw_state_lines(canvas, f, &state, base, body_st, t);
        draw_goal(canvas, hits);
        return;
    }

    let title_w = canvas.text(
        f,
        "Bridge",
        IX,
        y + 30.,
        serif(theme::row_title_size(), t.bold),
        t.ink,
        A::L,
    );
    let room = (IW - title_w - 14.).max(40.);
    let words = header_candidates(b, now);
    canvas.text(
        f,
        &f.fit(
            first_fitting(&words, |s| f.width(s, cap_st) <= room),
            cap_st,
            room,
        ),
        IX + IW,
        y + 30.,
        cap_st,
        t.quiet,
        A::R,
    );
    draw_nodes(canvas, f, b, y, now, t, node_hits);

    let extra = (h - min_h).max(0.);
    let meter_y = y + node_bottom(b) + 6.;
    let stops =
        b.card.nodes.iter().rev().filter_map(|node| {
            manual_stop_attribution(node).map(|attribution| (node, attribution))
        });
    for (index, (node, attribution)) in stops.enumerate() {
        let at = meter_y - 8. - STOP_ROW * index as f32;
        let attribution_width = f.width(attribution, cap_st).min(IW);
        let label_width = IW - attribution_width - S2;
        if label_width > 0. {
            let label = f.fit(&node.full_label(), cap_st, label_width);
            canvas.text(f, &label, IX, at, cap_st, color(node.lane, t), A::L);
        }
        let attribution = f.fit(attribution, cap_st, IW);
        canvas.text(f, &attribution, IX + IW, at, cap_st, t.quiet, A::R);
    }
    canvas.line(IX, meter_y, IX + IW, meter_y, 1., t.track);
    let meter_h = home_meters::draw(
        canvas,
        f,
        b.card.weekly,
        b.card.gemini(),
        api_row(b, h),
        now,
        [IX, meter_y + 8., IW, home_meters::min_height(None) + extra],
        t,
    );
    let mut at = meter_y + 8. + meter_h + 6.;

    let waiting = b.card.first_waiting();
    if b.enabled && (waiting.is_some() || !b.card.recent.is_empty()) {
        let addressed = b.card.addressed_heading();
        for (section, indices) in [
            (addressed.as_str(), waiting.as_slice()),
            ("Recent", b.card.recent.as_slice()),
        ] {
            if indices.is_empty() {
                continue;
            }
            canvas.line(IX, at, IX + IW, at, 1., t.track);
            canvas.text(f, section, IX, at + 15., cap_st, t.quiet, A::L);
            at += theme::row_caption_line() + 2.;
            for &idx in indices {
                let Some(row) = b.rows.get(idx) else { continue };
                let hot = section == addressed;
                if hot {
                    canvas.rrect(IX, at, IW, ITEM_H - 2., 6., al(t.asked, 0.13));
                }
                canvas.circle(IX + 9., at + 12., 3., if hot { t.asked } else { t.quiet });
                let body = row
                    .headline
                    .strip_prefix(&row.origin_label)
                    .and_then(|s| s.strip_prefix(' '))
                    .unwrap_or(&row.headline);
                let who = sans(theme::row_caption_size(), t.bold);
                canvas.text(f, &row.origin_label, IX + 19., at + 16., who, t.ink, A::L);
                let left = IX + 27. + f.width(&row.origin_label, who);
                let right = IX + IW - if hot { 32. } else { 8. };
                let time = Local
                    .timestamp_opt(row.observed_at as i64, 0)
                    .single()
                    .map_or(String::new(), |ts| ts.format("%H:%M").to_string());
                canvas.text(f, &time, right, at + 16., cap_reg, t.quiet, A::R);
                single(
                    canvas,
                    f,
                    body,
                    left,
                    at + 16.,
                    right - f.width(&time, cap_reg) - left - 9.,
                    theme::row_body_size(),
                    t.ink,
                    t,
                );
                if hot {
                    canvas.rrect_line(IX + IW - 24., at + 3., 18., 18., 4., t.track, 1.);
                    canvas.text(
                        f,
                        "1",
                        IX + IW - 15.,
                        at + 16.,
                        sans(theme::row_caption_size(), t.bold),
                        t.asked,
                        A::M,
                    );
                }
                hits.push((ObsCard::Bridge, idx, at + 12.));
                at += ITEM_H;
            }
            if section == b.card.addressed_heading() {
                if let Some(label) = overflow(b) {
                    canvas.text(f, &label, IX, at + 16., cap_st, t.quiet, A::L);
                    at += ITEM_H;
                }
            }
        }
        if let Some(notice) = b.action_notice.as_deref() {
            let lines = f.wrap(notice, cap_st, IW);
            let line_h = theme::row_caption_line();
            let start_y = y + h - P - (lines.len().min(2).saturating_sub(1) as f32) * line_h;
            for (i, line) in lines.iter().take(2).enumerate() {
                canvas.text(
                    f,
                    line,
                    IX,
                    start_y + i as f32 * line_h,
                    cap_st,
                    t.ink,
                    A::L,
                );
            }
        } else {
            canvas.text(f, &footer(b), IX, y + h - P, cap_reg, t.quiet, A::L);
            canvas.text(
                f,
                if b.enabled {
                    "g opens Bridge"
                } else {
                    "g opens Bridge · w turns on"
                },
                IX + IW,
                y + h - P,
                cap_st,
                t.quiet,
                A::R,
            );
        }
    } else {
        canvas.line(IX, at, IX + IW, at, 1., t.track);
        let state = state_words(b);
        draw_state_lines(canvas, f, &state, at + f.cap(body_st) + 6., body_st, t);
    }
    draw_goal(canvas, hits);
}

fn draw_state_lines(canvas: &mut Canvas, f: &Fonts, state: &str, base: f32, st: St, t: &Tokens) {
    let lines = f.wrap(state, st, IW);
    if lines.len() <= 1 {
        single(
            canvas,
            f,
            state,
            IX,
            base,
            IW,
            theme::row_body_size(),
            t.ink,
            t,
        );
    } else {
        for (i, line) in lines.iter().take(2).enumerate() {
            canvas.text(
                f,
                line,
                IX,
                base + i as f32 * theme::row_body_line(),
                st,
                t.ink,
                A::L,
            );
        }
    }
}
