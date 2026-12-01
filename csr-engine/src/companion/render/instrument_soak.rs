//! Session-mix donut helpers and CSR performance (`soak`) card layout/drawing,
//! split out of `instrument.rs` to keep the main instrument file under its cap.

use super::instrument::{
    dash_sev_ink, heading, label, more_line, panel, single, DASH_HEAD_LINE, DASH_ROW, IW, IX, P,
};
use super::instrument_gfx::*;
use super::instrument_icons::{self as icons, Icon};
use super::theme::{self, Tokens, S1, S2, S3};

/// A slice is "heavy" at half the session or more.
const MIX_HEAVY: f64 = 0.5;
/// The session-mix donut on the parts bar's line: its radius and stroke, in pt. Its outer edge
/// (radius + half the stroke = 7 pt) stays inside the S1 gap above the bar and the S2 gap below.
pub(crate) const MIX_R: f32 = 5.25;
pub(crate) const MIX_W: f32 = 3.5;

/// The session mix the Context card's donut shows, from the breakdown's parts alone (no new
/// read): Tools = tool results; Context = messages and system text (`breakdown.rs` counts tool
/// calls' input into the message text, so they land here); Other = the rest (CSR injected).
/// Shares are of the three together. The verdict names a slice holding at least
/// `MIX_HEAVY` (half) of it, else "mixed".
pub fn session_mix(parts: &[(&'static str, f64, Rgba)]) -> Option<([f64; 3], &'static str)> {
    let mut mix = [0f64; 3];
    for (name, n, _) in parts {
        let slot = match *name {
            "Tool results" => 0,
            "Setup" | "Summary + setup" | "Messages" => 1,
            "In use" => return None,
            _ => 2,
        };
        mix[slot] += n.max(0.);
    }
    let total: f64 = mix.iter().sum();
    if total <= 0. {
        return None;
    }
    let shares = mix.map(|n| n / total);
    let verdict = if shares[0] >= MIX_HEAVY {
        "tool-heavy"
    } else if shares[1] >= MIX_HEAVY {
        "context-heavy"
    } else {
        "mixed"
    };
    Some((shares, verdict))
}

/// `session_mix` for a session whose three sizes are known directly (a transcript's bytes, not
/// the live breakdown's parts): the same shares and the same verdict words and threshold.
pub fn session_mix_of(tools: f64, context: f64, other: f64) -> Option<([f64; 3], &'static str)> {
    let ink = [0u8; 4];
    session_mix(&[
        ("Tool results", tools, ink),
        ("Messages", context, ink),
        ("CSR injected", other, ink),
    ])
}

/// The session-mix donut at (`cx`, `cy`): a track and one arc per slice (Tools, Context, Other)
/// with a hairline gap between slices, as between the parts bar's segments.
pub(crate) fn draw_mix_donut(c: &mut Canvas, cx: f32, cy: f32, shares: &[f64; 3], t: &Tokens) {
    draw_mix_donut_sized(c, cx, cy, MIX_R, MIX_W, shares, t);
}

/// [`draw_mix_donut`] at another size: ring radius `r` and stroke `w`, in pt. The slice inks
/// (Tools, Context, Other) are the Context card's.
fn draw_mix_donut_sized(
    c: &mut Canvas,
    cx: f32,
    cy: f32,
    r: f32,
    w: f32,
    shares: &[f64; 3],
    t: &Tokens,
) {
    c.arc(cx, cy, r, 0., 1., w, t.track, false);
    let mut from = 0f32;
    for (share, ink) in shares.iter().zip(mix_inks(t)) {
        let to = from + *share as f32;
        // a hairline gap between slices, as between the parts bar's segments
        c.arc(cx, cy, r, from, (to - 0.012).max(from), w, ink, false);
        from = to;
    }
}

/// The slices' inks: Tools, Context, Other.
fn mix_inks(t: &Tokens) -> [Rgba; 3] {
    [t.asked, t.sky, t.csr_share]
}

/// The CSR performance card's lines, fitted, and its height.
pub(super) struct SoakPlan {
    pub head: Vec<String>,
    pub h: f32,
    /// Whether the clock line and its progress bar are drawn.
    pub clock: bool,
    /// 2: every check row. 1 and 0: only a failing check; 0 also drops the clock and bar.
    pub level: u8,
    /// The check rows drawn, and how many `level` has: fewer drawn ends in a "+N more" row.
    pub shown: usize,
    pub total: usize,
    /// Whether the road line is drawn under the checks.
    pub road: bool,
}

/// The height of the progress bar under the card's clock line.
const SOAK_BAR_H: f32 = 6.;

pub(super) fn soak_plan(
    f: &Fonts,
    card: &crate::companion::live_eval::Card,
    t: &Tokens,
    level: u8,
    max_rows: usize,
) -> SoakPlan {
    let head: Vec<String> = f
        .wrap(&card.line1, heading(t), IW)
        .into_iter()
        .take(2)
        .collect();
    let clock = level >= 1 && !card.line2.is_empty();
    let total = soak_rows(card, level).count();
    let shown = total.min(max_rows.max(1));
    let road = level >= 1 && card.road.is_some();
    let rows = shown + usize::from(card.warning.is_some()) + usize::from(road);
    let h = P
        + theme::TITLE_LINE
        + S2
        + head.len() as f32 * DASH_HEAD_LINE
        + if clock {
            S1 + theme::CAPTION_LINE + S1 + SOAK_BAR_H
        } else {
            0.
        }
        + if rows > 0 { S2 } else { 0. }
        + rows as f32 * DASH_ROW
        + if road { S1 } else { 0. }
        + P;
    SoakPlan {
        head,
        h,
        clock,
        level,
        shown,
        total,
        road,
    }
}

/// The check rows a card shows at `level`: all of them at 2, only the failing ones below.
pub(super) fn soak_rows(
    card: &crate::companion::live_eval::Card,
    level: u8,
) -> impl Iterator<Item = &crate::companion::live_eval::Row> {
    card.rows
        .iter()
        .filter(move |row| level >= 2 || row.sev == "red")
}

/// The trial label `"<words> <sha>"` fitted to `room` pt: unchanged when it fits, else its words
/// are cut with an ellipsis and the trailing short sha stays whole. `None` when not even the sha
/// fits.
fn fit_candidate(f: &Fonts, candidate: &str, st: St, room: f32) -> Option<String> {
    if candidate.is_empty() || room <= 0. {
        return None;
    }
    if f.width(candidate, st) <= room {
        return Some(candidate.to_owned());
    }
    let Some((words, sha)) = candidate
        .rsplit_once(' ')
        .filter(|(_, s)| s.len() >= 7 && s.chars().all(|ch| ch.is_ascii_hexdigit()))
    else {
        let shown = f.fit(candidate, st, room);
        return (shown != "\u{2026}").then_some(shown);
    };
    if f.width(sha, st) > room {
        return None;
    }
    let tail = format!(" {sha}");
    let cut = f.fit(words, st, room - f.width(&tail, st));
    Some(
        if cut == "\u{2026}" && f.width(&format!("\u{2026}{tail}"), st) > room {
            sha.to_owned()
        } else {
            format!("{cut}{tail}")
        },
    )
}

/// The CSR performance card at `y`: its heading, the big number and headline, the clock with its
/// progress bar, then a line to each check and the stale-data warning.
pub(super) fn draw_soak(
    c: &mut Canvas,
    f: &Fonts,
    card: &crate::companion::live_eval::Card,
    plan: &SoakPlan,
    y: f32,
    t: &Tokens,
) {
    panel(c, y, plan.h, t);
    let caption = sans(theme::CAPTION_SIZE, t.regular);
    let ink = dash_sev_ink(&card.sev, t);
    label(
        c,
        f,
        &card.title,
        IX,
        y + P + f.cap(heading(t)),
        theme::TITLE_SIZE,
        t.ink,
        t.bold,
    );
    let room = IW - f.width(&icons::line(&card.title), heading(t)) - S3;
    if let Some(shown) = fit_candidate(f, &card.candidate, caption, room) {
        c.text(
            f,
            &shown,
            IX + IW,
            y + P + f.cap(caption),
            caption,
            t.quiet,
            A::R,
        );
    }
    let mut at = y + P + theme::TITLE_LINE + S2;
    let st = heading(t);
    for (i, line) in plan.head.iter().enumerate() {
        let shown = if i + 1 == plan.head.len() && plan.head.len() == 2 {
            f.fit(line, st, IW)
        } else {
            line.clone()
        };
        c.text(f, &shown, IX, at + f.cap(st), st, ink, A::L);
        at += DASH_HEAD_LINE;
    }
    if plan.clock {
        at += S1;
        single(
            c,
            f,
            &card.line2,
            IX,
            at + f.cap(caption),
            IW,
            theme::CAPTION_SIZE,
            t.quiet,
            t,
        );
        at += theme::CAPTION_LINE + S1;
        c.rrect(IX, at, IW, SOAK_BAR_H, SOAK_BAR_H / 2., t.track);
        if card.progress > 0. {
            let w = (IW * card.progress as f32).clamp(SOAK_BAR_H, IW);
            c.rrect(IX, at, w, SOAK_BAR_H, SOAK_BAR_H / 2., ink);
        }
        at += SOAK_BAR_H;
    }
    if plan.shown > 0 || card.warning.is_some() || plan.road {
        at += S2;
    }
    let row_st = sans(11., t.regular);
    let cut = plan.shown < plan.total;
    let kept = if cut { plan.shown - 1 } else { plan.shown };
    for row in soak_rows(card, plan.level).take(kept) {
        let mark = match row.sev.as_str() {
            "ok" => t.mint,
            "red" => t.risk,
            _ => t.quiet,
        };
        let base = at + f.cap(row_st);
        c.text(f, &row.mark, IX, base, sans(11., t.bold), mark, A::L);
        single(
            c,
            f,
            &row.text,
            IX + 16.,
            base,
            IW - 16.,
            11.,
            if row.sev == "quiet" { t.quiet } else { t.ink },
            t,
        );
        at += DASH_ROW;
    }
    if cut {
        c.text(
            f,
            &more_line(plan.total - kept),
            IX + 16.,
            at + f.cap(row_st),
            row_st,
            t.quiet,
            A::L,
        );
        at += DASH_ROW;
    }
    if let Some(road) = card.road.as_ref().filter(|_| plan.road) {
        c.rect(IX, at + S1 / 2., IW, t.hair_width, t.hair);
        at += S1;
        let mark = match road.sev.as_str() {
            "ok" => t.mint,
            "red" => t.risk,
            _ => t.quiet,
        };
        let base = at + f.cap(row_st);
        c.text(f, &road.mark, IX, base, sans(11., t.bold), mark, A::L);
        single(c, f, &road.text, IX + 16., base, IW - 16., 11., t.ink, t);
        at += DASH_ROW;
    }
    if let Some(warning) = &card.warning {
        c.icon(
            f,
            Icon::CircleAlert,
            IX,
            at + f.cap(caption) + 1.,
            12.,
            10.,
            t.amber,
        );
        single(
            c,
            f,
            warning,
            IX + 18.,
            at + f.cap(caption) + 1.,
            IW - 18.,
            theme::CAPTION_SIZE,
            t.amber,
            t,
        );
    }
}
