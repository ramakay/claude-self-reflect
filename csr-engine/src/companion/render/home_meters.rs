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

fn pick_fit(candidates: &[String], fits: impl Fn(&str) -> bool) -> String {
    candidates
        .iter()
        .find(|c| fits(c))
        .or_else(|| candidates.last())
        .cloned()
        .unwrap_or_default()
}

fn span_candidates(
    name: &str,
    span_long: &str,
    span_short: &str,
    gauge: BridgeGauge,
    now: f64,
) -> (Vec<String>, f64, bool) {
    let left = (100. - gauge.percent).clamp(0., 100.);
    let stale = gauge.stale();
    if stale {
        let mins = (gauge.age_seconds / 60.).floor();
        return (
            vec![
                format!("{name} · {left:.0}% {span_long} · {mins:.0}m old"),
                format!("{name} · {left:.0}% {span_short} · {mins:.0}m old"),
                format!("{name} · {left:.0}% {span_short}"),
            ],
            left,
            true,
        );
    }
    if let Some((duration, short)) = gauge.reset_words(now) {
        return (
            vec![
                format!("{name} · {left:.0}% {span_long} · resets in {duration}"),
                format!("{name} · {left:.0}% {span_short} · resets in {duration}"),
                format!("{name} · {left:.0}% {span_short} · resets in {short}"),
                format!("{name} · {left:.0}% {span_short} · {short}"),
                format!("{name} · {left:.0}% {span_short}"),
            ],
            left,
            false,
        );
    }
    (
        vec![
            format!("{name} · {left:.0}% {span_long}"),
            format!("{name} · {left:.0}% {span_short}"),
        ],
        left,
        false,
    )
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
    let (candidates, left, stale) = span_candidates(name, "of the week left", "week left", g, now);
    (pick_fit(&candidates, fits), left, stale, false)
}

pub(super) fn gemini_label_for(
    week: Option<BridgeGauge>,
    five_hour: Option<BridgeGauge>,
    now: f64,
    fits: impl Fn(&str) -> bool,
) -> (String, f64, bool, bool) {
    match (week, five_hour) {
        (None, None) => ("Gemini · no reading".to_owned(), 0., false, true),
        (Some(gw), None) => label_for("Gemini", Some(gw), now, fits),
        (None, Some(g5)) => {
            let (candidates, left, stale) =
                span_candidates("Gemini", "of 5h left", "5h left", g5, now);
            (pick_fit(&candidates, fits), left, stale, false)
        }
        (Some(gw), Some(g5)) => {
            let left_w = (100. - gw.percent).clamp(0., 100.);
            let left_5 = (100. - g5.percent).clamp(0., 100.);
            let stale = gw.stale() || g5.stale();
            let (tight_left, tight_gauge, span) = if left_5 < left_w {
                (left_5, g5, "5h")
            } else {
                (left_w, gw, "week")
            };
            let candidates = if stale {
                let mins = (gw.age_seconds.max(g5.age_seconds) / 60.).floor();
                vec![
                    format!(
                        "Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left · {mins:.0}m old"
                    ),
                    format!("Gemini · {left_w:.0}% week · {left_5:.0}% 5h left · {mins:.0}m old"),
                    format!("Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left"),
                    format!("Gemini · {left_w:.0}% wk · {left_5:.0}% 5h"),
                ]
            } else if let Some((duration, short)) = tight_gauge.reset_words(now) {
                vec![
                    format!(
                        "Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left · {span} resets in {duration}"
                    ),
                    format!(
                        "Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left · {span} resets in {short}"
                    ),
                    format!("Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left · {span} reset {short}"),
                    format!("Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left"),
                    format!("Gemini · {left_w:.0}% wk · {left_5:.0}% 5h"),
                ]
            } else {
                vec![
                    format!("Gemini · {left_w:.0}% week left · {left_5:.0}% 5h left"),
                    format!("Gemini · {left_w:.0}% wk · {left_5:.0}% 5h"),
                ]
            };
            (pick_fit(&candidates, fits), tight_left, stale, false)
        }
    }
}

/// Gemini's row: its reading, or why there is none and how to put it right.
fn gemini_row(
    week: Option<BridgeGauge>,
    (five_hour, login): Gemini,
    now: f64,
    fits: impl Fn(&str) -> bool,
) -> (String, f64, bool, bool) {
    match login {
        Some([why, fix]) if week.is_none() && five_hour.is_none() => {
            let words = [format!("Gemini: {why} · {fix}"), format!("Gemini: {why}")];
            (pick_fit(&words, fits), 0., false, true)
        }
        _ => gemini_label_for(week, five_hour, now, fits),
    }
}

/// Gemini's five-hour reading, and why agy gives none (`BridgeCardSnapshot::gemini_login`).
pub(super) type Gemini<'a> = (Option<BridgeGauge>, Option<&'a [String; 2]>);

/// The text rows, one per drawn meter row: the three weekly meters (with Gemini's 5h reading
/// inline when present), then the API row.
pub(super) fn text_lines(
    weekly: [Option<BridgeGauge>; 3],
    gemini: Gemini,
    api: Option<ApiMeter>,
    now: f64,
) -> Vec<String> {
    let mut lines: Vec<String> = LANES
        .into_iter()
        .zip(weekly)
        .map(|((vendor, name), g)| {
            if matches!(vendor, Vendor::Antigravity) {
                gemini_row(g, gemini, now, |_| true).0
            } else {
                label_for(name, g, now, |_| true).0
            }
        })
        .collect();
    lines.extend(api.map(|a| api_label(&a, |_| true).0));
    lines
}

/// Draw the stacked meters vertically filling up to `rect[3]` (`avail_h`): the three weekly
/// meters (with Gemini's 5h reading inline when present), and the API lanes' row under them when
/// `api` is set. Returns height consumed.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    canvas: &mut Canvas,
    f: &Fonts,
    weekly: [Option<BridgeGauge>; 3],
    gemini: Gemini,
    api: Option<ApiMeter>,
    now: f64,
    rect: [f32; 4],
    t: &Tokens,
) -> f32 {
    let [x, y, w, avail_h] = rect;
    let n = rows(api);
    let row_pitch = (avail_h / n).clamp(MIN_PITCH, 76.);
    let body_size = if super::instrument::material() && row_pitch >= 40. {
        14.
    } else {
        theme::row_body_size()
    };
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
        let (text, left, stale, missing) = if matches!(vendor, Vendor::Antigravity) {
            gemini_row(gauge, gemini, now, |s| f.width(s, st) <= avail_w)
        } else {
            label_for(name, gauge, now, |s| f.width(s, st) <= avail_w)
        };
        let stale = stale
            || (super::instrument::material()
                && gauge.is_some_and(|g| {
                    g.resets_at.is_some_and(|t| t <= now) || !(0.0..=100.).contains(&g.percent)
                }));
        let text = if stale && super::instrument::material() {
            match gauge {
                Some(g) if g.stale() => format!(
                    "{name} · unknown · last update {:.0} min ago",
                    g.age_seconds / 60.
                ),
                _ => format!("{name} · waiting for a new reading"),
            }
        } else {
            text
        };
        if super::instrument::material()
            && super::instrument::tide_type::journal()
            && (stale || missing)
        {
            let status = if stale {
                match gauge {
                    Some(g) if g.age_seconds.is_finite() && g.age_seconds >= 3600. => {
                        format!("Stale  ·  {} h ago", (g.age_seconds / 3600.).floor() as u32)
                    }
                    Some(g) if g.age_seconds.is_finite() && g.age_seconds > 0. => {
                        format!("Stale  ·  {:.0} min ago", g.age_seconds / 60.)
                    }
                    _ => "Waiting for data".to_owned(),
                }
            } else {
                "No reading".to_owned()
            };
            let minor = sans(theme::row_caption_size(), t.regular);
            canvas.text(f, name, x, baseline, st, t.ink, A::L);
            canvas.text(f, &status, x + w, baseline, minor, t.quiet, A::R);
            continue;
        }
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
        if stale && super::instrument::material() {
            for i in 0..(w / 10.) as usize {
                let start = x + i as f32 * 10. + 1.;
                canvas.line(start, bar_y + bar_h, start + 3., bar_y, 1., t.faint);
            }
        } else if !missing && left > 0. {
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
