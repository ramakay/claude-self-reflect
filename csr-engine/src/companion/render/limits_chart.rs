//! The Context card's limits as one column chart: every quota window the account has is a column
//! (Claude's 5 Hour and Weekly, each model's own weekly share, the Codex week, each agy group's
//! 5 Hour and Weekly), grouped by whose limit it is. A column fills from the bottom with the
//! percent used; its percent sits on top and its window under it, the group's name under that. A
//! model's part of the week is stacked into Claude's Weekly column in the model's own colour, the
//! colour of the model's column. Under the chart, one line of words per window that has something
//! to say (its pace, its reset, the models a group's limit covers), each led by whose it is.
//!
//! `height` and `draw` read the same rows, so the card's plan and its picture never disagree.
use super::*;
use crate::companion::contract::Limit;

#[path = "vendor_forecast.rs"]
mod vendor_forecast;
pub(super) use vendor_forecast::{block as plot_block, plot, text_lines};

/// The usage page's limits: the chart's columns (contract.rs `limits`), and each vendor's week for
/// the forecast plot under the card (vendor_forecast.rs). Reads as the columns.
pub(super) struct Limits {
    cols: Vec<Limit>,
    series: Vec<vendor_forecast::Series>,
    now: f64,
    /// When each column runs out before its reset at this pace (the forecast's `runs_out`, an
    /// estimate), else None: the chip under the column.
    outs: Vec<Option<f64>>,
}

/// Reading age is independent of the quota percentage and its reset time.
pub(super) fn current_at(at: Option<f64>, now: f64) -> bool {
    at.is_some_and(|at| at > 0. && at <= now + 60. && now - at <= 3600.)
}

/// The three card gauges share the current frame with the rendered meters.
pub(super) fn current_vendor(
    c: &Composition,
    vendor: &str,
    used: f64,
    resets: f64,
    last: Option<f64>,
) -> bool {
    if resets <= c.now || !(0.0..=100.).contains(&used) {
        return false;
    }
    let index = match vendor {
        "Claude" => Some(0),
        "Codex" => Some(1),
        "Gemini" => Some(2),
        _ => None,
    };
    if let Some(index) = index {
        let Some(g) = c.bridge.card.weekly[index] else {
            return false;
        };
        if g.stale()
            || (g.percent - used).abs() > 0.5
            || g.resets_at.is_none_or(|t| {
                t <= c.now || (t - resets).abs() >= crate::companion::forecast::SAME_WINDOW
            })
        {
            return false;
        }
        if index == 0 {
            return current_at(last, c.now);
        }
    }
    array(&c.figure["vendors"]).iter().any(|v| {
        v["vendor"] == vendor
            && v["known"] == true
            && v["len"].as_f64().is_some_and(|n| n >= 604800.)
            && current_at(v["at"].as_f64(), c.now)
            && v["resets"].as_f64().is_none_or(|at| at > c.now)
    })
}

pub(super) fn stale_week(c: &Composition) -> bool {
    crate::companion::render::instrument::material()
        && array(&c.figure["series"]).iter().any(|s| {
            !current_vendor(
                c,
                string(&s["vendor"]),
                num(&s["used"]),
                num(&s["resets"]),
                array(&s["points"]).last().and_then(|p| p[0].as_f64()),
            )
        })
}

impl Limits {
    pub(super) fn of(c: &Composition) -> Limits {
        let mut cols = crate::companion::contract::limits(c);
        if crate::companion::render::instrument::material() {
            for col in &mut cols {
                if !current_at(col.at, c.now) && !col.unknown {
                    col.tick = None;
                    col.parts.clear();
                    col.sev = "quiet".into();
                    col.line = format!("Last reading {:.0}% used · stale", col.used);
                    col.used = 0.;
                    col.unknown = true;
                }
            }
        }
        // Claude's windows are the outlook's, every other vendor's the forecast's meters.
        let rows: Vec<&Value> = array(&c.figure["outlook"]["windows"])
            .iter()
            .chain(array(&c.figure["vendors"]))
            .collect();
        let outs = cols
            .iter()
            .map(|l| {
                rows.iter()
                    .find(|r| r["code"] == l.code.as_str())
                    .and_then(|r| r["runs_out"].as_f64())
                    .filter(|_| !l.unknown)
            })
            .collect();
        Limits {
            cols,
            series: vendor_forecast::Series::for_frame(c),
            now: c.now,
            outs,
        }
    }
}

impl Limits {
    /// The text path's rows, one per column (a model's own share of the week is a part of
    /// Claude's Weekly column, so it has no row), in the columns' words:
    /// `Codex Weekly 40% → 61%* at reset · runs out Tue`. A meter with no reading says
    /// "unknown". No rows when there is no window.
    pub(super) fn text_rows(&self) -> Vec<String> {
        let rows: Vec<String> = self
            .cols
            .iter()
            .zip(&self.outs)
            .filter(|(l, _)| !is_model(l))
            .map(|(l, out)| {
                // Its own line says why there is no reading and how to put it right.
                if !l.why.is_empty() && !l.line.is_empty() {
                    return l.line.clone();
                }
                let mut row = format!(
                    "{} {} {}",
                    l.group,
                    l.label,
                    crate::companion::contract::used_text(l)
                );
                if let Some(tick) = l.tick.filter(|_| !l.unknown) {
                    row.push_str(&format!(" \u{2192} {tick:.0}%* at reset"));
                }
                if let Some(at) = out {
                    row.push_str(&format!(" \u{b7} {}", chip(*at, self.now)));
                }
                row
            })
            .collect();
        if rows.is_empty() {
            return rows;
        }
        let mut out = vec!["Vendors: % used".to_owned()];
        out.extend(rows);
        out
    }
}

/// The chip under a column that runs out before its reset: "runs out Tue", or "runs out today".
fn chip(at: f64, now: f64) -> String {
    use chrono::{Local, TimeZone};
    let day = |t: f64| Local.timestamp_opt(t as i64, 0).single();
    match (day(at), day(now)) {
        (Some(a), Some(n)) if a.date_naive() == n.date_naive() => "runs out today".into(),
        (Some(a), _) => format!("runs out {}", a.format("%a")),
        _ => "runs out".into(),
    }
}

/// The pace legend under the columns, when a column has a pace mark.
pub(super) const PACE_LEGEND: &str = "Bars: % used. \u{25b8} = % used at reset, at this pace.*";

impl std::ops::Deref for Limits {
    type Target = [Limit];
    fn deref(&self) -> &[Limit] {
        &self.cols
    }
}

/// The columns' height, full and when the card is lean: the chart of Claude's two windows and
/// the Codex week is no taller than the three bars it replaced.
const COL_H: f32 = 40.;
const COL_H_LEAN: f32 = 28.;
/// The widest a column gets, and the gaps between two columns of a group and two groups.
const COL_MAX_W: f32 = 46.;
const COL_GAP: f32 = 12.;
const GROUP_GAP_MIN: f32 = 14.;
const GROUP_GAP_MAX: f32 = 56.;

/// The row of group names is drawn only when a group other than Claude's has more than one
/// column (agy's): Claude's windows are the pane's own, and a one-column group is named under
/// its column.
fn group_row(ls: &[Limit]) -> bool {
    ls.iter()
        .any(|l| l.group != "Claude" && ls.iter().filter(|o| o.group == l.group).count() > 1)
}

/// The words under a column: its window, or a one-column group's name.
fn col_label<'a>(l: &'a Limit, ls: &[Limit]) -> &'a str {
    if ls.iter().filter(|o| o.group == l.group).count() == 1 && !l.group.is_empty() {
        &l.group
    } else {
        &l.label
    }
}

fn col_h(lean: bool) -> f32 {
    if lean {
        COL_H_LEAN
    } else {
        COL_H
    }
}

/// A model's own weekly window: a Claude column that is neither of the account's two windows.
fn is_model(l: &Limit) -> bool {
    l.group == "Claude" && !matches!(l.code.as_str(), "5H" | "7D")
}

/// The pace legend is drawn when a column has a pace mark, and not on a lean card.
fn shows_legend(ls: &Limits, lean: bool) -> bool {
    !lean && ls.iter().any(|l| l.tick.is_some())
}

/// The chart's height: the percents, the columns, their labels, the group names, the chips of
/// the windows that run out before their reset, and the pace legend. The windows' sentences are
/// not on the card (they stay in the text rows, `text_lines`).
pub(super) fn height(ls: &Limits, lean: bool) -> f32 {
    if ls.is_empty() {
        return 0.;
    }
    drow()
        + S1
        + col_h(lean)
        + S1
        + drow()
        + if group_row(ls) { drow() } else { 0. }
        + if ls.outs.iter().any(Option::is_some) {
            drow()
        } else {
            0.
        }
        + if shows_legend(ls, lean) {
            S1 + drow()
        } else {
            0.
        }
}

/// Each column's left edge, the columns' width, and each group's (name, left, right).
fn layout(ls: &[Limit]) -> (Vec<f32>, f32, Vec<(String, f32, f32)>) {
    let n = ls.len() as f32;
    let groups = 1 + ls.windows(2).filter(|w| w[0].group != w[1].group).count();
    let inner = (ls.len() - groups) as f32;
    let spaced = (groups - 1) as f32;
    let w = ((IW - inner * COL_GAP - spaced * GROUP_GAP_MIN) / n).min(COL_MAX_W);
    let group_gap = if groups > 1 {
        ((IW - n * w - inner * COL_GAP) / spaced).clamp(GROUP_GAP_MIN, GROUP_GAP_MAX)
    } else {
        0.
    };
    let mut xs = Vec::with_capacity(ls.len());
    let mut spans: Vec<(String, f32, f32)> = vec![];
    let mut x = IX;
    for (i, l) in ls.iter().enumerate() {
        if i > 0 {
            x += w + if ls[i - 1].group == l.group {
                COL_GAP
            } else {
                group_gap
            };
        }
        xs.push(x);
        match spans.last_mut() {
            Some(span) if span.0 == l.group => span.2 = x + w,
            _ => spans.push((l.group.clone(), x, x + w)),
        }
    }
    (xs, w, spans)
}

/// Draws the chart from `at` and records each column for the metrics; returns the y under it.
pub(super) fn draw(
    c: &mut Canvas,
    f: &Fonts,
    t: &Tokens,
    ls: &Limits,
    lean: bool,
    at: f32,
    out: &mut Vec<DashLimit>,
) -> f32 {
    if ls.is_empty() {
        return at;
    }
    let pct_st = sans(theme::row_caption_size(), t.bold);
    let label_st = sans(theme::row_caption_size(), t.regular);
    let group_st = sans(theme::row_caption_size(), t.medium);
    let h = col_h(lean);
    let top = at + drow() + S1;
    let (xs, w, spans) = layout(ls);
    for (l, &x) in ls.iter().zip(&xs) {
        let ink = dash_sev_ink(&l.sev, t);
        let mid = x + w / 2.;
        // An unknown meter is an empty column under why ("signed out") or a "?", never a 0%.
        let pct = if l.unknown && !l.why.is_empty() {
            f.fit(&l.why, pct_st, w + 2. * COL_GAP)
        } else if l.unknown {
            "?".to_owned()
        } else {
            format!("{}%", l.used.round() as i64)
        };
        c.text(f, &pct, mid, at + f.cap(pct_st), pct_st, ink, A::M);
        c.rrect(x, top, w, h, 3., t.track);
        // An unknown column's `used` is 0 and it has no parts: nothing fills it.
        let fill = (l.used / 100.).clamp(0., 1.) as f32;
        if l.parts.is_empty() {
            if l.used > 0. {
                let fh = (h * fill).max(3.);
                let col = if is_model(l) { t.asked } else { ink };
                c.rrect(x, top + h - fh, w, fh, 3., col);
            }
        } else {
            // A model's part at the bottom in its colour, the rest of the week above it.
            let mut y = top + h;
            for (i, (_, n)) in l.parts.iter().enumerate() {
                let ph = h * (n / 100.).clamp(0., 1.) as f32;
                if ph > 0. {
                    let col = if i + 1 < l.parts.len() { t.asked } else { ink };
                    c.rrect(x, y - ph, w, ph, 2., col);
                    y -= ph + 1.;
                }
            }
        }
        let tick = l.tick.map(|n| (n / 100.).clamp(0., 1.) as f32);
        // The pace mark: where the window ends at this pace, in the column's colour, with a
        // small arrowhead at its right end. It is the card's only sign of pace.
        if let Some(frac) = tick {
            let ty = (top + h * (1. - frac)).max(top + 1.5);
            let ink = if l.unknown { t.quiet } else { ink };
            c.rect(x - 3., ty - 1.5, w + 6., 3., ink);
            c.line(x + w + 3., ty - 3.5, x + w + 6.5, ty, 1.5, ink);
            c.line(x + w + 6.5, ty, x + w + 3., ty + 3.5, 1.5, ink);
        }
        let label = f.fit(col_label(l, ls), label_st, w + 2. * COL_GAP);
        c.text(
            f,
            &label,
            mid,
            top + h + S1 + f.cap(label_st),
            label_st,
            t.quiet,
            A::M,
        );
        out.push(DashLimit {
            code: l.code.clone(),
            name: l.name.clone(),
            bar: (x, top, w, h),
            fill,
            tick,
            line: l.line.clone(),
        });
    }
    let mut y = top + h + S1 + drow();
    if group_row(ls) {
        for (i, (name, left, right)) in spans.iter().enumerate() {
            // A one-column group is already named under its column.
            if ls.iter().filter(|l| &l.group == name).count() == 1 {
                continue;
            }
            // Centred under its columns, as wide as the halfway points to its neighbours allow.
            let mid = (left + right) / 2.;
            let lo = if i > 0 {
                (spans[i - 1].2 + left) / 2. + S1
            } else {
                IX
            };
            let hi = spans
                .get(i + 1)
                .map_or(IX + IW, |next| (right + next.1) / 2. - S1);
            let room = 2. * (mid - lo).min(hi - mid);
            let shown = f.fit(name, group_st, room);
            c.text(f, &shown, mid, y + f.cap(group_st), group_st, t.ink, A::M);
        }
        y += drow();
    }
    // A window that runs out before its reset: one chip under it, "runs out Tue", centred on
    // its column, as wide as the halfway points to the next chips allow.
    if ls.outs.iter().any(Option::is_some) {
        let chip_st = sans(theme::row_caption_size(), t.bold);
        for (i, (l, &x)) in ls.iter().zip(&xs).enumerate() {
            let Some(at) = ls.outs[i] else { continue };
            let mid = x + w / 2.;
            let lo = (0..i)
                .rev()
                .find(|j| ls.outs[*j].is_some())
                .map_or(IX, |j| (xs[j] + w / 2. + mid) / 2. + S1);
            let hi = (i + 1..ls.len())
                .find(|j| ls.outs[*j].is_some())
                .map_or(IX + IW, |j| (mid + xs[j] + w / 2.) / 2. - S1);
            let room = 2. * (mid - lo).min(hi - mid);
            let words = f.fit(&chip(at, ls.now), chip_st, room);
            let ink = if l.sev == "red" { t.risk } else { t.amber };
            c.text(f, &words, mid, y + f.cap(chip_st), chip_st, ink, A::M);
        }
        y += drow();
    }
    if shows_legend(ls, lean) {
        y += S1;
        single(
            c,
            f,
            PACE_LEGEND,
            IX,
            y + f.cap(label_st),
            IW,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
        y += drow();
    }
    y
}

#[cfg(test)]
mod freshness_tests {
    use super::*;

    #[test]
    fn reading_age_is_bounded_and_requires_a_timestamp() {
        assert!(current_at(Some(6400.), 10000.));
        assert!(!current_at(Some(6399.), 10000.));
        assert!(!current_at(None, 10000.));
        assert!(!current_at(Some(10061.), 10000.));
        assert!(current_at(Some(10060.), 10000.));
    }
}
