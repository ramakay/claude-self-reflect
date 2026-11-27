//! Full-pane T0 `"Bridge"` page renderer (picture + text fallback),
//! registered in `instrument::CARD_REGISTRY` as `titles: &["Bridge"], tier: 0`.
//!
//! Draws:
//! - Empty OFF state (`"Turn on the bridge"`, press `w`) — never displaces
//!   `"Dreams are off"` on the main hero.
//! - Empty ON state (peers list + waiting copy).
//! - Populated state: ≥3 newest rows at 35×30 (with plain verbs/sentences,
//!   delivery caption under each item, threaded `ask`/`answer` indentation,
//!   and click/number targets opening `ObsCard::Bridge`).

use super::instrument::{label, panel, single, IW, IX, MONOLOGUE_H, P};
use super::instrument_gfx::*;
use super::observation::ObsCard;
use super::text;
use super::theme::{self, Tokens, S2, S3};
use crate::companion::bridge_view::BridgeSnapshot;

pub(super) const BRIDGE_TITLE: &str = "Bridge";
pub(super) const BRIDGE_BAND_H: f32 = 42.;
pub(super) const BRIDGE_PITCH: f32 = 46.;
pub(super) const BRIDGE_GAP: f32 = BRIDGE_PITCH - BRIDGE_BAND_H;
pub(super) const BRIDGE_MIN_ROWS: usize = 3;

/// Compute `(fit_rows, from, scroll_max, footer)` for the Bridge page at `page_h`.
pub(super) fn bridge_page_plan(
    bridge: &BridgeSnapshot,
    page_h: f32,
    scroll: usize,
    drill_line: f32,
) -> (usize, usize, usize, String) {
    if !bridge.enabled || bridge.rows.is_empty() {
        return (0, 0, 0, String::new());
    }
    let spine = (page_h - P * 2. - MONOLOGUE_H).max(0.);
    let total = bridge.rows.len();
    let all = ((spine + BRIDGE_GAP) / BRIDGE_PITCH + 0.001).max(0.) as usize;
    if total <= all {
        (total, 0, 0, String::new())
    } else {
        let fit = (((spine - drill_line + BRIDGE_GAP) / BRIDGE_PITCH + 0.001).max(0.) as usize)
            .max(1)
            .min(total);
        let max = total - fit;
        let from = scroll.min(max);
        let footer = format!(
            "Showing {}-{} of {total} · j/k scroll",
            from + 1,
            from + fit
        );
        (fit, from, max, footer)
    }
}

fn subtitle(bridge: &BridgeSnapshot) -> String {
    if !bridge.enabled {
        return "Bridge is off · press w to turn on".to_string();
    }
    let peers: Vec<String> = bridge
        .peers
        .iter()
        .map(|p| {
            if p.muted {
                format!("{} (muted)", p.label)
            } else {
                p.label.clone()
            }
        })
        .collect();
    let who = if peers.is_empty() {
        "No peers yet".to_string()
    } else {
        peers.join(", ")
    };
    if bridge.unread > 0 {
        format!("{who} · {} unread · w off · u mute", bridge.unread)
    } else {
        format!("{who} · w off · u mute")
    }
}

fn kind_color(kind: &str, t: &Tokens) -> Rgba {
    match kind {
        "blocker" => t.risk,
        "ask" | "waiting_on" => t.amber,
        "answer" | "decision" => t.mint,
        "context_state" => t.sky,
        _ => t.dream,
    }
}

/// Draw the full-pane `"Bridge"` card at `y` with height `extra_h`.
/// Returns the `body_rows` count (always ≥ 1 for `PANE_RULES #6`) and appends
/// clickable `(ObsCard::Bridge, index, center_y)` entries into `observation_rows`.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_bridge_page(
    canvas: &mut Canvas,
    f: &Fonts,
    bridge: &BridgeSnapshot,
    y: f32,
    extra_h: f32,
    page_from: usize,
    page_rows: usize,
    page_footer: &str,
    drill_line: f32,
    t: &Tokens,
    observation_rows: &mut Vec<(ObsCard, usize, f32)>,
) -> usize {
    panel(canvas, y, extra_h, t);
    let title_st = serif(20., t.bold);
    let head = y + P + f.cap(title_st);
    canvas.text(f, BRIDGE_TITLE, IX, head, title_st, t.ink, A::L);
    single(
        canvas,
        f,
        &subtitle(bridge),
        IX,
        head + 16.,
        IW,
        theme::CAPTION_SIZE,
        t.quiet,
        t,
    );

    let top = y + P + MONOLOGUE_H;
    if !bridge.enabled {
        let cta_y = top + 14.;
        single(
            canvas,
            f,
            "Turn on the bridge",
            IX,
            cta_y,
            IW,
            theme::TITLE_SIZE,
            t.dream,
            t,
        );
        let desc_y = cta_y + theme::TITLE_LINE + S2;
        single(
            canvas,
            f,
            "Share sanitized edits, blockers, and questions across sessions in this repo.",
            IX,
            desc_y,
            IW,
            theme::BODY_SIZE,
            t.ink,
            t,
        );
        let hint_y = desc_y + theme::BODY_LINE + S3;
        single(
            canvas,
            f,
            "Press w to turn on · g or esc to go back.",
            IX,
            hint_y,
            IW,
            theme::CAPTION_SIZE,
            t.quiet,
            t,
        );
        return 3;
    }

    if bridge.rows.is_empty() {
        single(
            canvas,
            f,
            "No bridge updates yet in this repo. Edits, blockers, and asks appear here.",
            IX,
            top + 14.,
            IW,
            11.5,
            t.ink,
            t,
        );
        return 1;
    }

    let mut drawn = 0usize;
    for (slot, (idx, row)) in bridge
        .rows
        .iter()
        .enumerate()
        .skip(page_from)
        .take(page_rows)
        .enumerate()
    {
        let band_y = top + slot as f32 * BRIDGE_PITCH;
        let col = kind_color(&row.kind, t);
        let indent = if row.threaded_reply { 14. } else { 0. };
        canvas.rrect(
            IX - 6. + indent,
            band_y,
            IW + 12. - indent,
            BRIDGE_BAND_H,
            5.,
            al(col, 0.10),
        );
        canvas.rect(IX - 6. + indent, band_y + 3., 2., BRIDGE_BAND_H - 6., col);
        let num_prefix = if row.threaded_reply {
            "↳ ".to_string()
        } else if idx < 9 {
            format!("{}. ", idx + 1)
        } else {
            String::new()
        };
        let head_text = format!("{num_prefix}{}", row.headline);
        single(
            canvas,
            f,
            &head_text,
            IX + indent,
            band_y + 16.,
            (IW - indent).max(40.),
            11.5,
            t.ink,
            t,
        );
        single(
            canvas,
            f,
            &row.caption,
            IX + indent,
            band_y + 33.,
            (IW - indent).max(40.),
            9.5,
            t.quiet,
            t,
        );
        observation_rows.push((ObsCard::Bridge, idx, band_y + BRIDGE_BAND_H / 2.));
        drawn += 1;
    }

    if !page_footer.is_empty() {
        let line_top = y + extra_h - P - drill_line;
        label(
            canvas,
            f,
            page_footer,
            IX,
            line_top + 12.,
            11.5,
            t.quiet,
            t.regular,
        );
    }

    drawn.max(1)
}

/// Text-mode fallback rows for the open `"Bridge"` page.
pub(super) fn bridge_page_text_rows(
    bridge: &BridgeSnapshot,
    cols: usize,
    rows: usize,
    scroll: usize,
) -> Vec<String> {
    let wrap = |s: &str| text::wrap(s, cols.max(1), 1000);
    let mut out = wrap(&format!("{BRIDGE_TITLE} · {}", subtitle(bridge)));
    let mut body: Vec<String> = Vec::new();
    if !bridge.enabled {
        body.extend(wrap("Turn on the bridge"));
        body.extend(wrap(
            "Share sanitized edits, blockers, and questions across sessions in this repo.",
        ));
        body.extend(wrap("Press w to turn on · g or esc to go back."));
    } else if bridge.rows.is_empty() {
        body.extend(wrap("No bridge updates yet in this repo."));
    } else {
        for (idx, row) in bridge.rows.iter().enumerate() {
            let prefix = if row.threaded_reply {
                "  ↳ ".to_string()
            } else if idx < 9 {
                format!("{}. ", idx + 1)
            } else {
                String::new()
            };
            body.extend(wrap(&format!("{prefix}{}", row.headline)));
            body.extend(wrap(&format!("   {}", row.caption)));
        }
    }
    let room = rows.saturating_sub(1 + out.len()).max(1);
    if body.len() <= room {
        out.extend(body);
    } else {
        let shown = (room - 1).max(1);
        let from = scroll.min(body.len() - shown);
        out.extend(body.iter().skip(from).take(shown).cloned());
        out.extend(wrap(&format!(
            "Showing {}-{} of {} · j/k scroll",
            from + 1,
            from + shown,
            body.len()
        )));
    }
    out
}
