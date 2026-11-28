//! The Bridge page uses the home strip above the room's open and completed turns.
use super::bridge_card;
use super::instrument::{panel, single, IW, IX, P};
use super::instrument_gfx::*;
use super::observation::ObsCard;
use super::text;
use super::theme::Tokens;
use crate::companion::bridge_view::{BridgeSnapshot, BridgeTurnStatus, BridgeTurnView};
use chrono::{Local, TimeZone};

pub(super) const BRIDGE_TITLE: &str = "Bridge";
pub(super) const MIN_HEIGHT: f32 = bridge_card::ROW_TOP + 145.;
const SECTION: f32 = 24.;
const STEP: f32 = 17.;

fn header_nodes(
    b: &BridgeSnapshot,
) -> impl DoubleEndedIterator<Item = &crate::companion::bridge_view::BridgeNode> {
    [
        crate::companion::bridge_view::BridgeLane::Claude,
        crate::companion::bridge_view::BridgeLane::Codex,
        crate::companion::bridge_view::BridgeLane::Neon,
        crate::companion::bridge_view::BridgeLane::Agy,
    ]
    .into_iter()
    .filter_map(|lane| b.card.nodes.iter().find(|n| n.lane == lane))
}

fn waiting_count(b: &BridgeSnapshot) -> String {
    format!(
        "{} for {}",
        b.card.waiting_rows.len(),
        super::super::bridge_view::provider_display(b.card.viewer())
    )
}

fn section(turn: &BridgeTurnView, b: &BridgeSnapshot) -> &'static str {
    if turn.status.waiting() {
        b.card.addressed_heading()
    } else if turn.open {
        "Now"
    } else {
        "Earlier"
    }
}

fn heading(turn: &BridgeTurnView, number: usize) -> String {
    let who = &turn.origin_label;
    if turn.known_start {
        if turn.prompt.is_empty() {
            format!("{number}. {who} started a turn")
        } else {
            format!("{number}. {who} started: {}", turn.prompt)
        }
    } else {
        format!("{number}. {who} update")
    }
}

pub(crate) fn page_text_hits(
    b: &BridgeSnapshot,
    cols: usize,
    scroll: usize,
    lines: &[String],
) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    for (slot, turn) in b
        .turns
        .iter()
        .skip(scroll.min(b.turns.len().saturating_sub(1)))
        .take(9)
        .enumerate()
    {
        let title = text::wrap(&heading(turn, slot + 1), cols.max(1), 1000);
        if let Some(start) = lines.windows(title.len()).position(|lines| lines == title) {
            hits.extend((start..start + title.len()).map(|row| (row, turn.popup_index)));
        }
    }
    hits
}

fn status(turn: &BridgeTurnView, b: &BridgeSnapshot) -> &'static str {
    match turn.status {
        BridgeTurnStatus::Working => "working",
        BridgeTurnStatus::Done => "done",
        BridgeTurnStatus::NeedsYou => "needs you",
        BridgeTurnStatus::AgentTurn => match b.card.viewer() {
            crate::bridge::item::Provider::Claude => "Claude's turn",
            crate::bridge::item::Provider::Codex => "Codex's turn",
            crate::bridge::item::Provider::Agy => "agy's turn",
        },
        BridgeTurnStatus::Read => "read",
        BridgeTurnStatus::NotReadYet => "not read yet",
        BridgeTurnStatus::NotAnswered => "not answered",
    }
}

fn clock(at: f64) -> String {
    Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

fn details(turn: &BridgeTurnView) -> Vec<String> {
    let mut lines = turn.steps.clone();
    if turn.overflow > 0 {
        if let Some(last) = lines.last_mut() {
            last.push_str(&format!(" · and {} more", turn.overflow));
        }
    }
    if let Some(reply) = &turn.reply {
        lines.push(format!(
            "{reply} · {} {}",
            turn.files,
            if turn.files == 1 { "file" } else { "files" }
        ));
    } else if !turn.open && turn.files > 0 {
        lines.push(format!(
            "{} {} changed",
            turn.files,
            if turn.files == 1 { "file" } else { "files" }
        ));
    }
    lines
}

fn block_height(turn: &BridgeTurnView) -> f32 {
    52. + STEP * details(turn).len() as f32
}

fn extra_windows(
    b: &BridgeSnapshot,
) -> impl Iterator<Item = &crate::companion::bridge_view::BridgeContextWindow> {
    b.context_windows.iter().filter(|w| {
        !b.card.nodes.iter().any(|n| {
            n.sessions.len() == 1 && n.sessions[0] == w.session && n.state.starts_with("window ")
        })
    })
}

fn window_lines(b: &BridgeSnapshot, now: f64) -> Vec<String> {
    extra_windows(b)
        .map(|w| {
            let sid: String = w.session.chars().take(8).collect();
            let agent = b
                .card
                .nodes
                .iter()
                .find(|n| n.sessions.contains(&w.session))
                .map_or("Session", |n| n.name.split(" ×").next().unwrap_or(&n.name));
            let stamp = bridge_card::reading_age(w.observed_at, now);
            format!("{agent} {sid} · window {:.0}%{stamp}", w.percent)
        })
        .collect()
}

fn strip_height(b: &BridgeSnapshot) -> f32 {
    bridge_card::ROW_TOP + STEP * extra_windows(b).count() as f32
}

/// Fit whole turns; one key always opens one complete block.
pub(super) fn bridge_page_plan(
    b: &BridgeSnapshot,
    height: f32,
    scroll: usize,
    line: f32,
) -> (usize, usize, usize, String) {
    let turns = &b.turns;
    if turns.is_empty() || !b.enabled {
        return (0, 0, 0, String::new());
    }
    let space = height - strip_height(b) - P;
    let fit = |from: usize, space: f32| {
        let mut used = 0.;
        let mut last = None;
        let mut count = 0;
        for turn in &turns[from..] {
            let group = section(turn, b);
            used += block_height(turn) + if last == Some(group) { 0. } else { SECTION };
            if count > 0 && (used > space || count == 9) {
                break;
            }
            count += 1;
            last = Some(group);
        }
        count
    };
    if fit(0, space) == turns.len() {
        return (turns.len(), 0, 0, String::new());
    }
    let mut end = turns.len() - 1;
    while end > 0 && fit(end - 1, space - line) == turns.len() - end + 1 {
        end -= 1;
    }
    let from = scroll.min(end);
    let count = fit(from, space - line);
    (
        count,
        from,
        end,
        format!(
            "{}–{} of {} · j/k scroll",
            from + 1,
            from + count,
            turns.len()
        ),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_bridge_page(
    canvas: &mut Canvas,
    f: &Fonts,
    b: &BridgeSnapshot,
    now: f64,
    y: f32,
    height: f32,
    from: usize,
    count: usize,
    footer: &str,
    _drill_line: f32,
    t: &Tokens,
    hits: &mut Vec<(ObsCard, usize, f32)>,
) -> usize {
    panel(canvas, y, height, t);
    canvas.text(
        f,
        BRIDGE_TITLE,
        IX,
        y + 31.,
        serif(22.5, t.bold),
        t.ink,
        A::L,
    );
    let st = sans(13.75, t.medium);
    let base = y + 31.;
    let mut right = IX + IW;
    right -= canvas.text(
        f,
        &format!(" · {}", waiting_count(b)),
        right,
        base,
        st,
        t.quiet,
        A::R,
    );
    for node in header_nodes(b).rev() {
        right -= canvas.text(f, &node.name, right, base, st, t.quiet, A::R);
        super::vendor_marks::before(
            canvas,
            node.lane.into(),
            right,
            base - f.cap(st) / 2.,
            16.,
            t,
        );
        right -= 26.;
    }
    bridge_card::draw_nodes(canvas, f, b, y, now, t);
    let mut at = y + bridge_card::ROW_TOP;
    for window in window_lines(b, now) {
        canvas.text(f, &window, IX, at + 12., sans(12., t.medium), t.quiet, A::L);
        at += STEP;
    }
    if !b.enabled || b.turns.is_empty() {
        let empty = if b.enabled {
            "No turns yet in this repository."
        } else {
            "Turn on the bridge · w"
        };
        single(canvas, f, empty, IX, at + 18., IW, 14., t.ink, t);
        return 1;
    }
    let mut last = None;
    let mut rows = 0;
    for (slot, turn) in b.turns.iter().skip(from).take(count).enumerate() {
        let group = section(turn, b);
        if last != Some(group) {
            canvas.text(f, group, IX, at + 15., sans(13., t.medium), t.quiet, A::L);
            at += SECTION;
            last = Some(group);
        }
        let h = block_height(turn);
        canvas.rrect(IX - 3., at, IW + 6., h - 6., 8., al(t.quiet, 0.09));
        let col = match turn.status {
            BridgeTurnStatus::NeedsYou | BridgeTurnStatus::NotReadYet => t.amber,
            BridgeTurnStatus::Working => t.mint,
            _ => t.quiet,
        };
        canvas.rrect(IX + 4., at + 7., 3., 25., 1.5, col);
        let tag = status(turn, b);
        let chip = sans(12., t.medium);
        let badge_w = f.width(tag, chip) + 14.;
        canvas.rrect(IX + IW - badge_w, at + 6., badge_w, 20., 5., al(col, 0.14));
        canvas.text(f, tag, IX + IW - 7., at + 20., chip, col, A::R);
        single(
            canvas,
            f,
            &heading(turn, slot + 1),
            IX + 14.,
            at + 19.,
            IW - badge_w - 25.,
            14.,
            t.ink,
            t,
        );
        canvas.text(
            f,
            &clock(turn.started_at),
            IX + 14.,
            at + 35.,
            sans(11., t.regular),
            t.quiet,
            A::L,
        );
        for (i, line) in details(turn).iter().enumerate() {
            single(
                canvas,
                f,
                line,
                IX + 14.,
                at + 51. + STEP * i as f32,
                IW - 24.,
                12.5,
                t.ink,
                t,
            );
            rows += 1;
        }
        hits.push((ObsCard::Bridge, turn.popup_index, at + h / 2.));
        at += h;
        rows += 1;
    }
    let hint = if footer.is_empty() {
        "1–9 open · g back · w off"
    } else {
        footer
    };
    let hint = if b.turns.get(from).is_some_and(|t| t.status.waiting()) {
        format!(
            "s send to {} · x dismiss · {hint}",
            super::super::bridge_view::provider_display(b.card.viewer())
        )
    } else {
        hint.into()
    };
    canvas.text(
        f,
        b.action_notice.as_deref().unwrap_or(&hint),
        IX + IW,
        y + height - 7.,
        sans(11., t.medium),
        t.quiet,
        A::R,
    );
    rows.max(1)
}

pub(super) fn bridge_page_text_rows(
    b: &BridgeSnapshot,
    cols: usize,
    rows: usize,
    scroll: usize,
    now: f64,
) -> Vec<String> {
    let wrap = |s: &str| text::wrap(s, cols.max(1), 1000);
    let names = header_nodes(b)
        .map(|n| n.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = wrap(&format!("Bridge · {names} · {}", waiting_count(b)));
    if let Some(notice) = &b.action_notice {
        out.extend(wrap(notice));
    }
    for node in bridge_card::node_lines(b, now)
        .into_iter()
        .chain(window_lines(b, now))
    {
        out.extend(wrap(&node));
    }
    if !b.enabled {
        out.extend(wrap("Turn on the bridge · w"));
        return out;
    }
    if b.turns.is_empty() {
        out.extend(wrap("No turns yet in this repository."));
        return out;
    }
    let mut last = None;
    let start = scroll.min(b.turns.len() - 1);
    for (i, turn) in b.turns.iter().skip(start).enumerate().take(9) {
        let group = section(turn, b);
        if last != Some(group) {
            out.extend(wrap(group));
            last = Some(group);
        }
        out.extend(wrap(&heading(turn, i + 1)));
        out.extend(wrap(&format!(
            "{} · {}",
            clock(turn.started_at),
            status(turn, b)
        )));
        for step in details(turn) {
            out.extend(wrap(&step));
        }
        if out.len() >= rows.saturating_sub(1) {
            break;
        }
    }
    out
}
