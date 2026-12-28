//! The forecast plot under the usage page's card (10.1.3 T3.4): one line per vendor (Claude,
//! Codex, Gemini, agy's Claude/GPT group when it has used some), each from its week's start
//! (0%) through its readings to now, then dashed to where the forecast puts its reset, with
//! the reset marked. The part after now is an estimate (forecast.rs `estimate`: live pace,
//! blended with past peaks) and the legend says so; a line that stands on one reading says that.
//! It takes the room the card has left under its rows and is not drawn when that is too little.
use super::super::*;
use crate::companion::{array, num, string};
use serde_json::Value;

/// The least height of the plot area it is drawn with, and the most a card makes room for.
const PLOT_MIN: f32 = 56.;
const PLOT_MAX: f32 = 150.;

/// The words around the plot area: title row, axis row and `legend` legend rows.
fn words_h(legend: usize) -> f32 {
    drow() + S1 + legend as f32 * drow() + drow()
}

/// The room the whole plot block takes under the rows for `n` vendors, at least and at most.
/// The plot fills whatever it is given in between, to the card's last row (no hollow tail).
pub(crate) fn block(n: usize) -> (f32, f32) {
    let fixed = S2 + words_h(n) + S1;
    (fixed + PLOT_MIN, fixed + PLOT_MAX)
}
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
    current: bool,
}

impl Series {
    pub(crate) fn all(v: &Value) -> Vec<Series> {
        array(v)
            .iter()
            .filter_map(|s| {
                let (start, resets) = (s["start"].as_f64()?, s["resets"].as_f64()?);
                (resets > start).then(|| Series {
                    vendor: string(&s["vendor"]).to_owned(),
                    current: true,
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

    pub(crate) fn for_frame(c: &Composition) -> Vec<Self> {
        let mut series = Self::all(&c.figure["series"]);
        if crate::companion::render::instrument::material() {
            for s in &mut series {
                s.current = super::current_vendor(
                    c,
                    &s.vendor,
                    s.used,
                    s.resets,
                    s.points.last().map(|v| v.0),
                );
            }
        }
        series
    }

    /// The words the legend gives this vendor.
    fn legend(&self) -> String {
        if crate::companion::render::instrument::material() {
            let remaining = |used: f64| (100. - used).clamp(0., 100.).round() as u8;
            if !self.current {
                return format!("{} · history only", self.vendor);
            }
            let sample = if self.seen <= 1 { " · 1 reading" } else { "" };
            return match (self.runs_out, self.at_reset) {
                (Some(_), _) => format!("{} runs out before reset*{sample}", self.vendor),
                (_, Some(v)) => format!("{} → {}% left*{sample}", self.vendor, remaining(v)),
                _ => format!(
                    "{} {}% left, no pace yet",
                    self.vendor,
                    remaining(self.used)
                ),
            };
        }
        if !self.current {
            return format!("{} · last {:.0}% used", self.vendor, self.used);
        }
        // A figure that is an estimate carries the card's one `*` (its footnote says so).
        let one = if self.seen <= 1 {
            " \u{b7} 1 reading"
        } else {
            ""
        };
        match (self.runs_out, self.at_reset) {
            (Some(_), _) => format!("{} runs out before reset*{one}", self.vendor),
            (None, Some(at)) => format!("{} → {}%*{one}", self.vendor, at.min(100.).round() as i64),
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
    let caption = sans(
        if material() {
            13.0
        } else {
            theme::row_caption_size()
        },
        t.regular,
    );
    let legend_lines = legend_rows(f, series, caption);
    // The plot area takes all the room the words leave, so the block ends on `bottom`.
    let ph = bottom - top - S2 - words_h(legend_lines.len()) - S1;
    if series.is_empty() || ph < PLOT_MIN {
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
    let remaining = crate::companion::render::instrument::material();
    let mut y = top + S2;
    c.text(
        f,
        if remaining {
            "Weekly quota left until reset"
        } else {
            "Each vendor's week, to its reset"
        },
        IX,
        y + f.cap(caption),
        caption,
        t.ink,
        A::L,
    );
    c.text(
        f,
        "after now: * estimate",
        IX + IW,
        y + f.cap(caption),
        caption,
        t.quiet,
        A::R,
    );
    y += drow() + S1;
    let (py0, py1) = (y, y + ph);
    let x = |at: f64| IX + ((at - t0) / (t1 - t0)) as f32 * IW;
    let yv = |used: f64| {
        let fraction = (used.clamp(0., 100.) / 100.) as f32;
        if remaining {
            py0 + fraction * ph
        } else {
            py1 - fraction * ph
        }
    };
    // The frame: 0 and 100% and now.
    c.hair(IX, yv(0.), IW, t.track);
    c.hair(IX, yv(100.), IW, t.risk);
    let small = sans(
        if material() {
            12.5
        } else {
            theme::row_caption_size() * 0.85
        },
        t.regular,
    );
    // Inside the plot, under its line at the left: the title row above stays clear.
    c.text(
        f,
        if remaining { "100% left" } else { "100%" },
        IX + 2.,
        py0 + 2. + f.cap(small),
        small,
        t.quiet,
        A::L,
    );
    let nx = x(now);
    c.line(nx, py0, nx, py1, t.hair_width, t.quiet);
    // At the foot of its line, clear of the "100%" label at the top.
    c.text(f, "now", nx + 2., py1 - 3., small, t.quiet, A::L);
    for s in series {
        let col = ink(&s.vendor, t);
        // From the window's start, where a week begins at 0, through its readings to now.
        let mut path: Vec<(f32, f32)> = if s.current {
            vec![(x(s.start), yv(0.))]
        } else {
            Vec::new()
        };
        path.extend(
            s.points
                .iter()
                .filter(|(at, _)| *at >= s.start && *at <= now)
                .map(|(at, used)| (x(*at), yv(*used))),
        );
        if s.current {
            path.push((nx, yv(s.used)));
        }
        for w in path.windows(2) {
            c.line(w[0].0, w[0].1, w[1].0, w[1].1, LINE_W, col);
        }
        if !s.current {
            if let Some(&(px, py)) = path.last() {
                c.rrect(px - 2.5, py - 2.5, 5., 5., 2.5, col);
            }
            continue;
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

/// The plot in words, a vendor a line, for the text pane and the Codex or agy session's page:
/// "Forecast · Codex 44% now, runs out around Wed 6:40 am*" (the `*` is the card's estimate mark).
pub(crate) fn text_lines(c: &Composition) -> Vec<String> {
    let now = c.now;
    use crate::companion::forecast::clock;
    Series::for_frame(c)
        .iter()
        .map(|s| {
            if crate::companion::render::instrument::material() {
                if !s.current {
                    return format!("{} · history only · stale", s.vendor);
                }
                let head = format!(
                    "Forecast · {} {:.0}% left",
                    s.vendor,
                    (100. - s.used).clamp(0., 100.)
                );
                return match (s.runs_out, s.at_reset) {
                    (Some(at), _) => format!("{head}, runs out around {}*", clock(at, now)),
                    (_, Some(at)) => format!(
                        "{head} → {:.0}% left* at reset {}",
                        (100. - at).clamp(0., 100.),
                        clock(s.resets, now)
                    ),
                    _ => format!("{head}, resets {}, no pace yet", clock(s.resets, now)),
                };
            }
            if !s.current {
                return format!("History · {} last {:.0}% used · stale", s.vendor, s.used);
            }
            let one = if s.seen <= 1 { " \u{b7} 1 reading" } else { "" };
            let head = format!("Forecast · {} {}% now", s.vendor, s.used.round() as i64);
            match (s.runs_out, s.at_reset) {
                (Some(at), _) => format!("{head}, runs out around {}*{one}", clock(at, now)),
                (None, Some(at)) => format!(
                    "{head} → {}%* at its reset {}{one}",
                    at.min(100.).round() as i64,
                    clock(s.resets, now)
                ),
                (None, None) => format!("{head}, resets {}, no pace yet", clock(s.resets, now)),
            }
        })
        .collect()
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
