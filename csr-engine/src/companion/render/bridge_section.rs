//! The Bridge page uses a router-style node map above node detail blocks and room turns.
use super::bridge_card;
use super::instrument::{panel, single, IW, IX, P};
use super::instrument_gfx::*;
use super::node_map::{self, DetailBlock};
use super::observation::ObsCard;
use super::text;
use super::theme::{self, Tokens};
use crate::companion::bridge_view::{
    children::BranchMode, BridgeSnapshot, BridgeTurnStatus, BridgeTurnView,
};
use chrono::{Local, TimeZone};

pub(super) const BRIDGE_TITLE: &str = "Bridge";
pub(super) const MIN_HEIGHT: f32 = node_map::FULL_MAP_H + 170.;
const SECTION: f32 = 24.;
const STEP: f32 = 17.;
/// The routing card's rows are 12 px at a 14 px step (the size the loose lines had), so the
/// turns below keep their room at 35 x 24 and 35 x 30.
const ROUTING_STEP: f32 = 14.;
const ROUTING_TEXT: f32 = 12.;

/// The routing card's lines, in reading order: who leads, the route per task, then the
/// hand-off setting, each vendor's week and the runs. The words come from `balance` and
/// `card.routing_lines`; only the order is chosen here.
fn routing_card_lines(b: &BridgeSnapshot, now: f64) -> Vec<String> {
    let mut lines: Vec<String> = b.card.balance.first().cloned().into_iter().collect();
    lines.extend(b.card.routing_lines.iter().cloned());
    for line in b.card.balance.iter().skip(1) {
        if super::instrument::material() && line.starts_with("Week left · ") {
            let mut meters = Vec::new();
            let mut unknown = Vec::new();
            for (name, reading) in ["Claude", "Codex", "Gemini"].into_iter().zip(b.card.weekly) {
                if let Some(r) = reading.filter(|r| {
                    !r.stale()
                        && r.resets_at.is_none_or(|t| t > now)
                        && (0.0..=100.).contains(&r.percent)
                }) {
                    meters.push(format!("{name} {:.0}%", 100. - r.percent));
                } else {
                    unknown.push(name)
                }
            }
            if !unknown.is_empty() {
                meters.push(format!("{} unknown", unknown.join("/")))
            }
            lines.push(format!("Pane now · Week left · {}", meters.join(" · ")));
            if let Some(g) = b
                .card
                .gemini_five_hour
                .filter(|g| !g.stale() && g.resets_at.is_none_or(|t| t > now))
            {
                lines.push(format!("Gemini · {:.0}% left in 5 hours", 100. - g.percent));
            }
        } else {
            lines.push(line.clone())
        }
    }
    // Context windows that belong to no node close the card, so no text sits outside it.
    lines.extend(window_lines(b, now));
    lines
}

/// Height of the routing card with its gap: 15 down to the first baseline, 8 under the last,
/// 6 between cards, and a step per line after the first.
fn routing_card_height(lines: usize) -> f32 {
    29. + ROUTING_STEP * lines.saturating_sub(1) as f32
}

/// Share rows between routes to keep the helper tally and both call types within the
/// original height budget for the turns below.
fn routing_card_rows(lines: &[String]) -> Vec<(&str, Option<&str>)> {
    let mut rows = Vec::new();
    let tally = lines.iter().any(|line| line.starts_with("Today: "));
    let mut lines = lines.iter().peekable();
    while let Some(line) = lines.next() {
        let beside = if (tally
            && line.starts_with("Browser → ")
            && lines
                .peek()
                .is_some_and(|next| next.starts_with("Review / install → ")))
            || (line.starts_with("Build → ")
                && lines
                    .peek()
                    .is_some_and(|next| next.starts_with("Architecture → ")))
        {
            lines.next().map(String::as_str)
        } else {
            None
        };
        rows.push((line.as_str(), beside));
    }
    rows
}

/// The routing card, drawn like a node card. Its first line (the load balancer) is the
/// bold title, so there is no separate heading. Returns the height used.
fn draw_routing_card(canvas: &mut Canvas, f: &Fonts, lines: &[String], at: f32, t: &Tokens) -> f32 {
    if lines.is_empty() {
        return 0.;
    }
    let rows = routing_card_rows(lines);
    let h = routing_card_height(rows.len());
    canvas.rrect(IX - 3., at, IW + 6., h - 6., 8., al(t.quiet, 0.08));
    canvas.rrect(IX + 4., at + 6., 3., h - 18., 1.5, t.quiet);
    for (i, (line, beside)) in rows.into_iter().enumerate() {
        let y = at + 15. + ROUTING_STEP * i as f32;
        if i == 0 {
            let style = sans(ROUTING_TEXT, t.bold);
            canvas.text(
                f,
                &f.fit(line, style, IW - 24.),
                IX + 14.,
                y,
                style,
                t.ink,
                A::L,
            );
        } else if let Some(beside) = beside {
            let width = (IW - 36.) / 2.;
            single(
                canvas,
                f,
                line,
                IX + 14.,
                y,
                width,
                ROUTING_TEXT,
                t.quiet,
                t,
            );
            single(
                canvas,
                f,
                beside,
                IX + 14. + width + 12.,
                y,
                width,
                ROUTING_TEXT,
                t.quiet,
                t,
            );
        } else {
            single(
                canvas,
                f,
                line,
                IX + 14.,
                y,
                IW - 24.,
                ROUTING_TEXT,
                t.quiet,
                t,
            );
        }
    }
    h
}

enum PageEntry<'a> {
    Node(DetailBlock),
    Turn(&'a BridgeTurnView),
}

fn section(turn: &BridgeTurnView, b: &BridgeSnapshot) -> String {
    if turn.status.waiting() {
        b.card.addressed_heading()
    } else if turn.open {
        "Now".to_owned()
    } else {
        "Earlier".to_owned()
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
            crate::bridge::item::Provider::Pi => "Pi's turn",
            crate::bridge::item::Provider::Agy => "agy's turn",
        },
        BridgeTurnStatus::Read => "read",
        BridgeTurnStatus::NotReadYet => "not read yet",
        BridgeTurnStatus::NotAnswered => "not answered",
        BridgeTurnStatus::Sent => "sent",
        BridgeTurnStatus::Queued => "queued",
        BridgeTurnStatus::NotConfirmed => "not confirmed",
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

fn strip_height_with(b: &BridgeSnapshot, mode: BranchMode) -> f32 {
    // The number of lines does not depend on the clock.
    let routing = routing_card_rows(&routing_card_lines(b, 0.)).len();
    node_map::PAGE_INSET
        + node_map::map_height_with(b, mode)
        + if routing > 0 {
            routing_card_height(routing)
        } else {
            0.
        }
}

fn fit_page_entries(
    b: &BridgeSnapshot,
    entries: &[PageEntry<'_>],
    from: usize,
    space: f32,
) -> (usize, usize) {
    let mut used = 0.;
    let mut last: Option<String> = None;
    let mut count = 0;
    let mut turn_keys = 0;
    for entry in &entries[from..] {
        match entry {
            PageEntry::Node(block) => {
                let head = "Nodes";
                used += block.height()
                    + if last.as_deref() == Some(head) || !b.card.teams.is_empty() {
                        0.
                    } else {
                        SECTION
                    };
                if count > 0 && used > space {
                    break;
                }
                count += 1;
                last = Some(head.to_owned());
            }
            PageEntry::Turn(turn) => {
                let group = section(turn, b);
                used += block_height(turn)
                    + if last.as_deref() == Some(group.as_str()) {
                        0.
                    } else {
                        SECTION
                    };
                if count > 0 && (used > space || turn_keys == 9) {
                    break;
                }
                count += 1;
                turn_keys += 1;
                last = Some(group);
            }
        }
    }
    (count, turn_keys)
}

fn page1_fit(
    b: &BridgeSnapshot,
    entries: &[PageEntry<'_>],
    height: f32,
    line: f32,
    mode: BranchMode,
) -> (usize, usize) {
    let space = height - strip_height_with(b, mode) - P;
    let all = fit_page_entries(b, entries, 0, space);
    if all.0 == entries.len() {
        all
    } else {
        fit_page_entries(b, entries, 0, space - line)
    }
}

/// Budget router-map branch rows against the turns visible on page 1 without branches:
/// `Full` -> `Folded` (`└ N subs`) -> `Hidden` (preserve page-1 turns above all else).
fn branch_mode_for_entries(
    b: &BridgeSnapshot,
    entries: &[PageEntry<'_>],
    height: f32,
    line: f32,
) -> BranchMode {
    if b.turns.is_empty() || b.card.children.is_empty() || (!b.enabled && b.card.nodes.is_empty()) {
        return BranchMode::Full;
    }
    let base_turns = page1_fit(b, entries, height, line, BranchMode::Hidden).1;
    if base_turns == 0 {
        return BranchMode::Full;
    }
    if page1_fit(b, entries, height, line, BranchMode::Full).1 >= base_turns {
        BranchMode::Full
    } else if page1_fit(b, entries, height, line, BranchMode::Folded).1 >= base_turns {
        BranchMode::Folded
    } else {
        BranchMode::Hidden
    }
}

pub(crate) fn branch_mode(b: &BridgeSnapshot, height: f32, line: f32) -> BranchMode {
    if b.turns.is_empty() || b.card.children.is_empty() || (!b.enabled && b.card.nodes.is_empty()) {
        return BranchMode::Full;
    }
    let entries = page_entries(b, 0.);
    branch_mode_for_entries(b, &entries, height, line)
}

fn page_entries<'a>(b: &'a BridgeSnapshot, now: f64) -> Vec<PageEntry<'a>> {
    let mut entries: Vec<PageEntry<'a>> = node_map::detail_blocks(b, now)
        .into_iter()
        .map(PageEntry::Node)
        .collect();
    if b.enabled {
        entries.extend(b.turns.iter().map(PageEntry::Turn));
    }
    entries
}

/// Fit whole detail blocks and turns; one key always opens one complete turn.
pub(super) fn bridge_page_plan(
    b: &BridgeSnapshot,
    height: f32,
    scroll: usize,
    line: f32,
) -> (usize, usize, usize, String) {
    let entries = page_entries(b, 0.);
    if entries.is_empty() || (!b.enabled && b.card.nodes.is_empty()) {
        return (0, 0, 0, String::new());
    }
    let mode = branch_mode_for_entries(b, &entries, height, line);
    let space = height - strip_height_with(b, mode) - P;
    let fit = |from: usize, space: f32| fit_page_entries(b, &entries, from, space).0;
    if fit(0, space) == entries.len() {
        return (entries.len(), 0, 0, String::new());
    }
    let mut end = entries.len() - 1;
    while end > 0 && fit(end - 1, space - line) == entries.len() - end + 1 {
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
            entries.len()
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
    drill_line: f32,
    t: &Tokens,
    hits: &mut Vec<(ObsCard, usize, f32)>,
) -> usize {
    panel(canvas, y, height, t);
    let title_w = canvas.text(
        f,
        BRIDGE_TITLE,
        IX,
        y + 31.,
        serif(theme::row_title_size(), t.bold),
        t.ink,
        A::L,
    );
    // The counts at the body size (DESIGN §3), the caption size when the body size does not
    // fit beside the title.
    let room = (IW - title_w - 14.).max(40.);
    let words = bridge_card::page_header_candidates(b, now);
    let body = sans(theme::row_body_size(), t.medium);
    let caption = sans(theme::row_caption_size(), t.medium);
    let (hdr_st, shown) = match words.iter().find(|w| f.width(w, body) <= room) {
        Some(w) => (body, w.clone()),
        None => (
            caption,
            f.fit(
                bridge_card::first_fitting(&words, |s| f.width(s, caption) <= room),
                caption,
                room,
            ),
        ),
    };
    canvas.text(f, &shown, IX + IW, y + 31., hdr_st, t.quiet, A::R);
    let mode = branch_mode(b, height, drill_line);
    let mut at = y + node_map::PAGE_INSET;
    at += node_map::draw_router_map(canvas, f, b, at, now, mode, t);
    at += draw_routing_card(canvas, f, &routing_card_lines(b, now), at, t);
    let entries = page_entries(b, now);
    let mut last: Option<String> = None;
    let mut rows = 0;
    let mut turn_slot = 0usize;
    for entry in entries.into_iter().skip(from).take(count) {
        match entry {
            PageEntry::Node(block) => {
                if last.as_deref() != Some("Nodes") {
                    // With teams, each group's heading is the section label.
                    if b.card.teams.is_empty() {
                        canvas.text(f, "Nodes", IX, at + 15., sans(13., t.medium), t.quiet, A::L);
                        at += SECTION;
                    }
                    last = Some("Nodes".to_owned());
                }
                at += node_map::draw_detail_block(canvas, f, &block, at, t);
                rows += 1;
            }
            PageEntry::Turn(turn) => {
                let group = section(turn, b);
                if last.as_deref() != Some(group.as_str()) {
                    canvas.text(f, &group, IX, at + 15., sans(13., t.medium), t.quiet, A::L);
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
                    &heading(turn, turn_slot + 1),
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
                turn_slot += 1;
                rows += 1;
            }
        }
    }
    if !b.enabled || b.turns.is_empty() {
        let empty = if b.enabled {
            "No turns yet in this repository."
        } else {
            "Turn on the bridge · w"
        };
        single(canvas, f, empty, IX, at + 18., IW, 14., t.ink, t);
    }
    let default_hint = if b.enabled {
        "1–9 open · g back"
    } else {
        "1–9 open · g back · w turns on"
    };
    let hint = if footer.is_empty() {
        default_hint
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
    if let Some(notice) = b.action_notice.as_deref() {
        let notice_st = sans(10.5, t.medium);
        let lines = f.wrap(notice, notice_st, IW);
        let line_h = 13.;
        let start_y = y + height - 7. - (lines.len().min(2).saturating_sub(1) as f32) * line_h;
        for (i, line) in lines.iter().take(2).enumerate() {
            canvas.text(
                f,
                line,
                IX,
                start_y + i as f32 * line_h,
                notice_st,
                t.ink,
                A::L,
            );
        }
    } else {
        canvas.text(
            f,
            &hint,
            IX + IW,
            y + height - 7.,
            sans(11., t.medium),
            t.quiet,
            A::R,
        );
    }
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
    let mut out = wrap(&bridge_card::header_row(
        &bridge_card::page_header_candidates(b, now),
        cols,
    ));
    if let Some(notice) = &b.action_notice {
        out.extend(wrap(notice));
    }
    for node in bridge_card::node_lines(b, now, true)
        .into_iter()
        .chain(routing_card_lines(b, now))
    {
        out.extend(wrap(&node));
    }
    for block in node_map::detail_blocks(b, now) {
        for line in block.text_lines() {
            out.extend(wrap(&line));
        }
    }
    if !b.enabled {
        out.extend(wrap("Turn on the bridge · w"));
        return out;
    }
    if b.turns.is_empty() {
        out.extend(wrap("No turns yet in this repository."));
        return out;
    }
    let mut last: Option<String> = None;
    let start = scroll.min(b.turns.len() - 1);
    for (i, turn) in b.turns.iter().skip(start).enumerate().take(9) {
        let group = section(turn, b);
        if last.as_deref() != Some(group.as_str()) {
            out.extend(wrap(&group));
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
