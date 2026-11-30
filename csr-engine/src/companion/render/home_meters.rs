//! Stacked weekly usage meter rows shared by the Home card and Codex/AGY Usage view.
use super::instrument::single;
use super::instrument_gfx::*;
use super::theme::{self, Tokens};
use super::vendor_marks::{self, Vendor};
use crate::companion::bridge_view::BridgeGauge;

const LANES: [(Vendor, &str); 3] = [
    (Vendor::Claude, "Claude"),
    (Vendor::Codex, "Codex"),
    (Vendor::Antigravity, "Gemini"),
];

const MIN_PITCH: f32 = 25.;
/// Row pitch the compact Home card asks for (`roomy_height`): the label's cap height and
/// descender, 7 pt to the bar, the bar and 3 pt before the next label.
const ROOMY_PITCH: f32 = 28.;

pub(super) fn min_height() -> f32 {
    3. * MIN_PITCH + 4.
}

/// The height of the stacked meters with full spacing, for a card that can spend it.
pub(super) fn roomy_height() -> f32 {
    3. * ROOMY_PITCH + 4.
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

pub(super) fn text_lines(weekly: [Option<BridgeGauge>; 3], now: f64) -> Vec<String> {
    LANES
        .into_iter()
        .zip(weekly)
        .map(|((_, name), g)| label_for(name, g, now, |_| true).0)
        .collect()
}

/// Draw the 3 stacked weekly meters vertically filling up to `rect[3]` (`avail_h`). Returns height consumed.
pub(super) fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    weekly: [Option<BridgeGauge>; 3],
    now: f64,
    rect: [f32; 4],
    t: &Tokens,
) -> f32 {
    let [x, y, w, avail_h] = rect;
    let row_pitch = (avail_h / 3.).clamp(MIN_PITCH, 76.);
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
    3. * row_pitch
}
