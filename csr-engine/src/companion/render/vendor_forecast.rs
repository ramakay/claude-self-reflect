//! The forecast plot under the usage page's card (10.1.3 T3.4): one line per vendor (Claude,
//! Codex, Gemini, agy's Claude/GPT group when it has used some), each from its week's start
//! (0%) through its readings to now, then dashed to where the forecast puts its reset, with
//! the reset marked. The part after now is an estimate (forecast.rs `estimate`: live pace,
//! blended with past peaks) and the legend says so; a line that stands on one reading says that.
//! It takes the room the card has left under its rows and is not drawn when that is too little.
use super::super::*;
use crate::companion::{array, num, string};
use serde_json::Value;

/// The least room the plot is drawn in, and the most it takes.
const PLOT_MIN: f32 = 96.;
const PLOT_MAX: f32 = 150.;
/// The width of a vendor's line, and of the dashes of its estimate.
const LINE_W: f32 = 1.6;
const DASH: f32 = 4.;

/// One vendor's week as `forecast::outlook_with` hands it over (`series`).
#[derive(Clone, Debug)]
pub(crate) struct Series {
    vendor: String,
    start: f64,
    resets: f64,
    used: f64,
    at_reset: Option<f64>,
    runs_out: Option<f64>,
    seen: usize,
    points: Vec<(f64, f64)>,
}

impl Series {
    pub(crate) fn all(v: &Value) -> Vec<Series> {
        array(v)
            .iter()
            .filter_map(|s| {
                let (start, resets) = (s["start"].as_f64()?, s["resets"].as_f64()?);
                (resets > start).then(|| Series {
                    vendor: string(&s["vendor"]).to_owned(),
                    start,
                    resets,
                    used: num(&s["used"]),
                    at_reset: s["at_reset"].as_f64(),
                    runs_out: s["runs_out"].as_f64(),
                    seen: s["seen"].as_u64().unwrap_or(0) as usize,
                    points: array(&s["points"])
                        .iter()
                        .filter_map(|p| Some((p[0].as_f64()?, p[1].as_f64()?)))
                        .collect(),
                })
            })
            .collect()
    }

    /// The words the legend gives this vendor.
    fn legend(&self) -> String {
        let one = if self.seen <= 1 { ", 1 reading" } else { "" };
        match (self.runs_out, self.at_reset) {
            (Some(_), _) => format!("{} runs out before reset (est.{one})", self.vendor),
            (None, Some(at)) => format!(
                "{} → ~{}% (est.{one})",
                self.vendor,
                at.min(100.).round() as i64
            ),
            (None, None) => format!("{} {}%, no pace yet", self.vendor, self.used.round() as i64),
        }
    }
}

fn ink(vendor: &str, t: &Tokens) -> Rgba {
    match vendor {
        "Claude" => t.csr_share,
        "Codex" => t.sky,
        "Gemini" => t.mint,
        _ => t.amber,
    }
}

/// A dashed segment from (x0, y0) to (x1, y1).
fn dashed(c: &mut Canvas, (x0, y0): (f32, f32), (x1, y1): (f32, f32), col: Rgba) {
    let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
    if len <= 0. {
        return;
    }
    let n = (len / (2. * DASH)).ceil().max(1.) as usize;
    for i in 0..n {
        let a = (i as f32 * 2. * DASH / len).min(1.);
        let b = ((i as f32 * 2. + 1.) * DASH / len).min(1.);
        c.line(
            x0 + (x1 - x0) * a,
            y0 + (y1 - y0) * a,
            x0 + (x1 - x0) * b,
            y0 + (y1 - y0) * b,
            LINE_W,
            col,
        );
    }
}

/// Draws the plot from `top` within `bottom` when the room allows; returns the y under it.
pub(crate) fn plot(
    c: &mut Canvas,
    f: &Fonts,
    t: &Tokens,
    ls: &super::Limits,
    (top, bottom): (f32, f32),
    dash: &mut Dash,
) -> f32 {
    let series = &ls.series;
    let caption = sans(theme::row_caption_size(), t.regular);
    let legend_lines = legend_rows(f, series, caption);
    let words = drow() + S1 + legend_lines.len() as f32 * drow() + drow();
    let room = bottom - top - S2;
    if series.is_empty() || room < PLOT_MIN + words - drow() {
        return top;
    }
    let now = ls.now;
    let t0 = series.iter().map(|s| s.start).fold(f64::MAX, f64::min);
    let t1 = series
        .iter()
        .map(|s| s.resets)
        .fold(f64::MIN, f64::max)
        .max(now);
    if t1 <= t0 {
        return top;
    }
    let mut y = top + S2;
    c.text(
        f,
        "Each vendor's week, to its reset",
        IX,
        y + f.cap(caption),
        caption,
        t.ink,
        A::L,
    );
    c.text(
        f,
        "after now: est.",
        IX + IW,
        y + f.cap(caption),
        caption,
        t.quiet,
        A::R,
    );
    y += drow() + S1;
    let ph = (room - words).clamp(PLOT_MIN - drow() * 2., PLOT_MAX);
    let (py0, py1) = (y, y + ph);
    let x = |at: f64| IX + ((at - t0) / (t1 - t0)) as f32 * IW;
    let yv = |used: f64| py1 - (used.clamp(0., 100.) / 100.) as f32 * ph;
    // The frame: 0 and 100% and now.
    c.hair(IX, py1, IW, t.track);
    c.hair(IX, yv(100.), IW, t.risk);
    let small = sans(theme::row_caption_size() * 0.85, t.regular);
    c.text(f, "100%", IX + IW, yv(100.) - 2., small, t.quiet, A::R);
    let nx = x(now);
    c.line(nx, py0, nx, py1, t.hair_width, t.quiet);
    c.text(f, "now", nx + 2., py0 + f.cap(small), small, t.quiet, A::L);
    for s in series {
        let col = ink(&s.vendor, t);
        // From the window's start, where a week begins at 0, through its readings to now.
        let mut path: Vec<(f32, f32)> = vec![(x(s.start), yv(0.))];
        path.extend(
            s.points
                .iter()
                .filter(|(at, _)| *at >= s.start && *at <= now)
                .map(|(at, used)| (x(*at), yv(*used))),
        );
        path.push((nx, yv(s.used)));
        for w in path.windows(2) {
            c.line(w[0].0, w[0].1, w[1].0, w[1].1, LINE_W, col);
        }
        // Then dashed to where the estimate puts the reset, or flat with no estimate.
        let end_used = s.runs_out.map_or(s.at_reset.unwrap_or(s.used), |_| 100.);
        let end_at = s.runs_out.unwrap_or(s.resets);
        dashed(c, (nx, yv(s.used)), (x(end_at), yv(end_used)), col);
        // The reset, marked: a tick across the line where it ends, and a dot.
        let rx = x(s.resets);
        let ry = yv(s.at_reset.unwrap_or(s.used));
        c.line(rx, ry - 5., rx, ry + 5., LINE_W, col);
        c.rrect(rx - 2.5, ry - 2.5, 5., 5., 2.5, col);
    }
    y = py1 + S1;
    // Under the axis: when the earliest week began and the latest reset.
    let from = crate::companion::forecast::clock(t0, now);
    let to = crate::companion::forecast::clock(t1, now);
    c.text(f, &from, IX, y + f.cap(small), small, t.quiet, A::L);
    c.text(
        f,
        &format!("resets by {to}"),
        IX + IW,
        y + f.cap(small),
        small,
        t.quiet,
        A::R,
    );
    y += drow();
    for line in legend_lines {
        let mut lx = IX;
        for (i, s) in line {
            let words = series[i].legend();
            c.rrect(
                lx,
                y + f.cap(caption) / 2. - 2.,
                8.,
                3.,
                1.5,
                ink(&s.vendor, t),
            );
            lx += 8. + S1;
            c.text(f, &words, lx, y + f.cap(caption), caption, t.ink, A::L);
            lx += f.width(&words, caption) + S3;
        }
        y += drow();
    }
    dash.forecast = series.iter().map(Series::legend).collect();
    y
}

/// The legend's lines: each vendor's words, packed to the card's width.
fn legend_rows<'a>(f: &Fonts, series: &'a [Series], st: St) -> Vec<Vec<(usize, &'a Series)>> {
    let mut lines: Vec<Vec<(usize, &Series)>> = vec![];
    let mut width = 0.;
    for (i, s) in series.iter().enumerate() {
        let w = 8. + S1 + f.width(&s.legend(), st);
        match lines.last_mut() {
            Some(line) if width + S3 + w <= IW => {
                line.push((i, s));
                width += S3 + w;
            }
            _ => {
                lines.push(vec![(i, s)]);
                width = w;
            }
        }
    }
    lines
}
