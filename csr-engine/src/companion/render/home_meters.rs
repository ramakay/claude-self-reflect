//! Stacked weekly usage meter rows shared by the Home card and Codex/AGY Usage view.
use super::instrument::single;
use super::instrument_gfx::*;
use super::theme::{self, Tokens};
use super::vendor_marks::{self, Vendor};
use crate::companion::bridge_view::{ApiMeter, BridgeGauge};

const LANES: [(Vendor, &str); 3] = [
    (Vendor::Claude, "Claude"),
    (Vendor::Codex, "Codex"),
    (Vendor::Antigravity, "Gemini"),
];

const MIN_PITCH: f32 = 25.;
/// Row pitch the compact Home card asks for (`roomy_height`): the label's cap height and
/// descender, 7 pt to the bar, the bar and 3 pt before the next label.
const ROOMY_PITCH: f32 = 28.;

/// The rows drawn: the three weekly meters, and a fourth for the API lanes when the user has an
/// API source (`ApiMeter` is `None` otherwise, and the block is the three rows it always was).
fn rows(api: Option<ApiMeter>) -> f32 {
    if api.is_some() {
        4.
    } else {
        3.
    }
}

pub(super) fn min_height(api: Option<ApiMeter>) -> f32 {
    rows(api) * MIN_PITCH + 4.
}

/// What the API row adds to the meters at the least pitch, and to the roomy block.
pub(super) fn api_extra(roomy: bool) -> f32 {
    if roomy {
        ROOMY_PITCH
    } else {
        MIN_PITCH
    }
}

/// The height of the stacked meters with full spacing, for a card that can spend it.
pub(super) fn roomy_height(api: Option<ApiMeter>) -> f32 {
    rows(api) * ROOMY_PITCH + 4.
}

/// Dollars as the row says them: whole from $10, cents under it.
fn money(x: f64) -> String {
    if x >= 10. {
        format!("${:.0}", x)
    } else {
        format!("${x:.2}")
    }
}

/// The API row's words (`API · $42 left · $98 today`, the credit left and what the ledger
/// spent since midnight) and the bar's fill: the share of the credit spent. `None` for the
/// share when no credit amount is on record (the bar stays empty, never a made-up share).
pub(super) fn api_label(a: &ApiMeter, fits: impl Fn(&str) -> bool) -> (String, Option<f32>) {
    let left = a.left.max(0.);
    let spent = a
        .amount
        .map(|amount| ((amount - left) / amount).clamp(0., 1.) as f32);
    let words = [
        format!(
            "API \u{b7} {} left \u{b7} {} today",
            money(left),
            money(a.today)
        ),
        format!("API \u{b7} {} left", money(left)),
    ];
    let pick = words.iter().find(|w| fits(w)).unwrap_or(&words[1]);
    (pick.clone(), spent)
}

/// Space above a label's cap height, the distance from its baseline to the top of its bar and
/// the bar's height, for a row of `row_pitch` pt. The gap to the bar is more than the label's
/// descender (about 0.22 of its size, 3.6 pt), so the bar never touches the letters; a row
/// under `ROOMY_PITCH` (the card at its least height) takes a point off the top and the bar.
fn row_spacing(row_pitch: f32) -> (f32, f32, f32) {
    match row_pitch {
        p if p >= 48. => (2., 7., 7.),
        p if p >= ROOMY_PITCH => (2., 7., 5.),
        _ => (1., 7., 4.),
    }
}

pub(super) fn label_for(
    name: &str,
    gauge: Option<BridgeGauge>,
    now: f64,
    fits: impl Fn(&str) -> bool,
) -> (String, f64, bool, bool) {
    let Some(g) = gauge else {
        return (format!("{name} · no reading"), 0., false, true);
    };
    let left = (100. - g.percent).clamp(0., 100.);
    let stale = g.stale();
    if stale {
        let mins = (g.age_seconds / 60.).floor();
        let candidates = [
            format!("{name} · {left:.0}% of the week left · {mins:.0}m old"),
            format!("{name} · {left:.0}% week left · {mins:.0}m old"),
            format!("{name} · {left:.0}% week left"),
        ];
        for c in &candidates {
            if fits(c) {
                return (c.clone(), left, true, false);
            }
        }
        return (candidates.last().unwrap().clone(), left, true, false);
    }
    if let Some((duration, short)) = g.reset_words(now) {
        for c in [
            format!("{name} · {left:.0}% of the week left · resets in {duration}"),
            format!("{name} · {left:.0}% week left · resets in {duration}"),
            format!("{name} · {left:.0}% week left · resets in {short}"),
            format!("{name} · {left:.0}% week left · {short}"),
        ] {
            if fits(&c) {
                return (c, left, false, false);
            }
        }
    }
    for c in [
        format!("{name} · {left:.0}% of the week left"),
        format!("{name} · {left:.0}% week left"),
    ] {
        if fits(&c) {
            return (c, left, false, false);
        }
    }
    (format!("{name} · {left:.0}% week left"), left, false, false)
}

/// The text rows, one per drawn meter row: the three weekly meters, then the API row.
pub(super) fn text_lines(
    weekly: [Option<BridgeGauge>; 3],
    api: Option<ApiMeter>,
    now: f64,
) -> Vec<String> {
    let mut lines: Vec<String> = LANES
        .into_iter()
        .zip(weekly)
        .map(|((_, name), g)| label_for(name, g, now, |_| true).0)
        .collect();
    lines.extend(api.map(|a| api_label(&a, |_| true).0));
    lines
}

/// Draw the stacked meters vertically filling up to `rect[3]` (`avail_h`): the three weekly
/// meters, and the API lanes' row under them when `api` is set. Returns height consumed.
pub(super) fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    weekly: [Option<BridgeGauge>; 3],
    api: Option<ApiMeter>,
    now: f64,
    rect: [f32; 4],
    t: &Tokens,
) -> f32 {
    let [x, y, w, avail_h] = rect;
    let n = rows(api);
    let row_pitch = (avail_h / n).clamp(MIN_PITCH, 76.);
    let body_size = theme::row_body_size();
    let st = sans(body_size, t.medium);
    let icon_size = 18.;
    let text_x = x + 22.;
    let avail_w = (w - 22.).max(40.);
    let colors = [t.dream, t.asked, t.sky];
    let (top_pad, bar_gap, bar_h) = row_spacing(row_pitch);
    let cap_h = f.cap(st);

    for (i, ((vendor, name), gauge)) in LANES.into_iter().zip(weekly).enumerate() {
        let row_y = y + i as f32 * row_pitch;
        let baseline = row_y + cap_h + top_pad;
        let (text, left, stale, missing) =
            label_for(name, gauge, now, |s| f.width(s, st) <= avail_w);
        vendor_marks::before(canvas, vendor, text_x, baseline - cap_h / 2., icon_size, t);
        let text_ink = if missing {
            t.quiet
        } else if stale {
            t.faint
        } else {
            t.ink
        };
        single(
            canvas, f, &text, text_x, baseline, avail_w, body_size, text_ink, t,
        );
        let bar_y = baseline + bar_gap;
        let bar_col = if missing || stale { t.faint } else { colors[i] };
        canvas.rrect(x, bar_y, w, bar_h, bar_h / 2., t.track);
        if !missing && left > 0. {
            canvas.rrect(
                x,
                bar_y,
                w * (left as f32 / 100.).clamp(0., 1.),
                bar_h,
                bar_h / 2.,
                bar_col,
            );
        }
    }
    if let Some(a) = api {
        // The API lanes' row: the credit's words, and a bar of the share spent (the Usage card's
        // API bar, in its colour). No vendor mark: the API is a billing route, not a vendor.
        let baseline = y + 3. * row_pitch + cap_h + top_pad;
        let (text, spent) = api_label(&a, |s| f.width(s, st) <= avail_w);
        single(
            canvas, f, &text, text_x, baseline, avail_w, body_size, t.ink, t,
        );
        let bar_y = baseline + bar_gap;
        canvas.rrect(x, bar_y, w, bar_h, bar_h / 2., t.track);
        if let Some(share) = spent.filter(|s| *s > 0.) {
            canvas.rrect(x, bar_y, w * share, bar_h, bar_h / 2., t.asked);
        }
    }
    n * row_pitch
}

#[cfg(test)]
#[path = "home_meters_tests.rs"]
mod tests;
