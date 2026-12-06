//! "Where the work stands" drawn over the pane (DESIGN §4): the title and the session's name, the
//! four lines, the waterfall of CSR's cost and value in one unit, Neon's tokens outside the sum,
//! the four rings, and one footnote. The words and figures come from `stands::Sheet`; nothing is
//! read here.
//!
//! The sheet fits its page by folding, in this order: the rings become one row of words, then
//! the recalls note and the headline's second line go, then the Neon row. The waterfall's rows
//! share the height that is left, between [`ROW_MIN`] and [`ROW_MAX`].
use super::instrument::M;
use super::instrument_gfx::*;
use super::observation::{
    centred, float_panel, foot_h, one_line, popup_footer, Detail, KeyBox, POP_BODY_LINE,
    POP_BODY_SIZE, POP_CAPTION_LINE, POP_CAPTION_SIZE, POP_TITLE_LINE, POP_TITLE_SIZE, TEXT_W,
    TEXT_X,
};
use super::theme::{Tokens, S1, S2, S3, S4};
use crate::companion::stands::{self, Bar, Sheet};

/// The label chip in front of each of the four lines.
const CHIP_W: f32 = 78.;
const CHIP_H: f32 = 22.;
const CHIP_SIZE: f32 = 12.5;
const LINE_H: f32 = POP_BODY_LINE + 6.;
/// The chart's and the rings' headings.
const HEAD_SIZE: f32 = 19.5;
const HEAD_LINE: f32 = 30.;
/// A waterfall row's height, least and most.
pub const ROW_MIN: f32 = 22.;
pub const ROW_MAX: f32 = 46.;
/// The label column and the figure column of the waterfall.
const LABEL_W: f32 = 212.;
const NUM_W: f32 = 80.;
const HATCH_W: f32 = 44.;
const RING_R: f32 = 30.;
const RULE: f32 = S3 + 1.;

/// What the page keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Plan {
    rings: bool,
    recalls: bool,
    headline_lines: usize,
    neon: bool,
    row_h: f32,
    h: f32,
}

fn heights(sheet: &Sheet, d: &Detail, rings: bool, recalls: bool, lines: usize, neon: bool) -> f32 {
    let head = S4 + POP_TITLE_LINE + POP_CAPTION_LINE + S1 + RULE;
    let work = 4. * LINE_H + RULE;
    let chart = HEAD_LINE + lines as f32 * POP_BODY_LINE + S2;
    let neon = if neon && !sheet.gemini.is_empty() {
        S2 + 1. + POP_BODY_LINE
    } else {
        0.
    };
    let recalls = if recalls && !sheet.recalls.is_empty() {
        POP_CAPTION_LINE
    } else {
        0.
    };
    let rings = match (sheet.rings.is_empty(), rings) {
        (true, _) => 0.,
        (false, true) => RULE + HEAD_LINE + 2. * RING_R + S2 + POP_CAPTION_LINE + S2,
        (false, false) => RULE + POP_CAPTION_LINE + S1,
    };
    head + work + chart + neon + recalls + rings + POP_CAPTION_LINE + foot_h(d) + S4
}

fn plan(f: &Fonts, sheet: &Sheet, d: &Detail, room: f32, t: &Tokens) -> Plan {
    let body = sans(POP_BODY_SIZE, t.regular);
    let wrapped = f.wrap(&sheet.headline, body, TEXT_W).len().clamp(1, 2);
    let rows = sheet.bars.len().max(1) as f32;
    let steps = [
        (true, true, wrapped, true),
        (false, true, wrapped, true),
        (false, false, 1, true),
        (false, false, 1, false),
    ];
    let mut last = None;
    for (rings, recalls, lines, neon) in steps {
        let fixed = heights(sheet, d, rings, recalls, lines, neon);
        let row_h = ((room - fixed) / rows).min(ROW_MAX);
        let p = Plan {
            rings,
            recalls,
            headline_lines: lines,
            neon,
            row_h: row_h.max(ROW_MIN),
            // Not clamped to the room: a page too short for the last fold says so here.
            h: fixed + rows * row_h.max(ROW_MIN),
        };
        if row_h >= ROW_MIN {
            return p;
        }
        last = Some(p);
    }
    last.expect("four steps")
}

/// A box of diagonal lines: a figure that is not measured.
fn hatch(canvas: &mut Canvas, x: f32, y: f32, w: f32, h: f32, t: &Tokens) {
    canvas.rrect_line(x, y, w, h, 3., al(t.quiet, 0.7), 1.);
    let mut hx = x - h;
    while hx < x + w {
        let (a, z) = (hx.max(x), (hx + h).min(x + w));
        if z > a {
            canvas.line(
                a,
                y + h - (a - hx),
                z,
                y + h - (z - hx),
                1.2,
                al(t.quiet, 0.55),
            );
        }
        hx += 6.;
    }
}

/// A chip's colour: Blocked is amber only while something blocks the work.
fn chip_ink(line: &stands::Line, t: &Tokens) -> Rgba {
    match line.label.as_str() {
        "Done" => t.mint,
        "Now" => t.sky,
        "Next" => t.asked,
        _ if line.text == stands::NOTHING_BLOCKS => t.quiet,
        _ => t.amber,
    }
}

/// The waterfall's rows from `top`, each `row_h` tall. Returns the bottom.
fn waterfall(
    canvas: &mut Canvas,
    f: &Fonts,
    bars: &[Bar],
    top: f32,
    row_h: f32,
    t: &Tokens,
) -> f32 {
    let unknown_st = sans(POP_BODY_SIZE, t.medium);
    let number_width = bars
        .iter()
        .filter(|b| b.value.is_none() && b.text != "unknown")
        .fold(NUM_W, |width, b| width.max(f.width(&b.text, unknown_st)));
    let (x0, x1) = (TEXT_X + LABEL_W, TEXT_X + TEXT_W - number_width - S2);
    let scale = {
        let mut level = 0f64;
        let mut most = 1f64;
        for b in bars {
            if let Some(v) = b.value {
                level = match b.kind.as_str() {
                    "cost" => level,
                    "gain" => level + v,
                    _ => v,
                };
                most = most.max(level.abs()).max(v.abs());
            }
        }
        most
    };
    let x = |v: f64| x0 + (x1 - x0) * (v / scale).clamp(0., 1.) as f32;
    let label_st = sans(POP_BODY_SIZE, t.regular);
    let strong = sans(POP_BODY_SIZE, t.bold);
    let num_st = sans(POP_BODY_SIZE, t.bold);
    let bar_h = (row_h * 0.62).min(30.);
    let mut level: Option<f64> = Some(0.);
    let mut y = top;
    for b in bars {
        let total = matches!(b.kind.as_str(), "total" | "net");
        if total {
            canvas.hair(TEXT_X, y, TEXT_W, t.hair);
        }
        let base = centred(f, label_st, y, row_h);
        let (st, ink) = match b.kind.as_str() {
            "net" => (strong, t.ink),
            "cost" => (label_st, t.quiet),
            _ => (label_st, t.ink),
        };
        let label = one_line(f, &b.label, st, LABEL_W - S2);
        canvas.text(f, &label, TEXT_X, base, st, ink, A::L);
        let by = y + (row_h - bar_h) / 2.;
        match (b.value, b.kind.as_str()) {
            (None, kind) => {
                let at = match (kind, level) {
                    ("cost", Some(l)) => (x(l) - HATCH_W).max(x0),
                    _ => x0,
                };
                hatch(canvas, at, by, HATCH_W, bar_h, t);
                if kind != "cost" {
                    level = None;
                }
            }
            (Some(v), "gain") => {
                let from = level.unwrap_or(0.);
                if v != 0. {
                    let (a, z) = (x(from.min(from + v)), x(from.max(from + v)));
                    canvas.rrect(a, by, (z - a).max(1.), bar_h, 3., al(t.mint, 0.55));
                }
                level = Some(from + v);
            }
            (Some(v), "cost") => {
                if let Some(l) = level {
                    if v != 0. {
                        let (a, z) = (x((l - v).min(l)), x((l - v).max(l)));
                        canvas.rrect(a, by, (z - a).max(1.), bar_h, 3., al(t.risk, 0.7));
                    }
                    level = Some(l - v);
                }
            }
            (Some(v), kind) => {
                if v > 0. {
                    let col = if kind == "net" {
                        t.sky
                    } else {
                        al(t.mint, 0.55)
                    };
                    canvas.rrect(x0, by, (x(v) - x0).max(1.), bar_h, 3., col);
                }
                level = Some(v);
            }
        }
        let (nst, nink) = match (b.value, b.kind.as_str()) {
            (None, _) => (unknown_st, t.quiet),
            (_, "net") => (num_st, t.sky),
            _ => (num_st, t.ink),
        };
        canvas.text(f, &b.text, TEXT_X + TEXT_W, base, nst, nink, A::R);
        y += row_h;
    }
    y
}

/// The sheet over the pane. Returns where the footer keys sit.
pub(super) fn overlay(
    canvas: &mut Canvas,
    f: &Fonts,
    d: &Detail,
    sheet: &Sheet,
    height: f32,
    t: &Tokens,
) -> Vec<KeyBox> {
    let room = height - 2. * M;
    let p = plan(f, sheet, d, room, t);
    let y = float_panel(canvas, p.h, height, height, t);
    let title = serif(POP_TITLE_SIZE, t.bold);
    let (cap, cap_med) = (
        sans(POP_CAPTION_SIZE, t.regular),
        sans(POP_CAPTION_SIZE, t.medium),
    );
    let body = sans(POP_BODY_SIZE, t.regular);
    let head = serif(HEAD_SIZE, t.bold);
    let mut cursor = y + S4;
    canvas.text(
        f,
        &one_line(f, &d.heading, title, TEXT_W),
        TEXT_X,
        centred(f, title, cursor, POP_TITLE_LINE),
        title,
        t.ink,
        A::L,
    );
    cursor += POP_TITLE_LINE;
    // The name in ink, then its address and its age, quieter.
    let base = centred(f, cap_med, cursor, POP_CAPTION_LINE);
    let name = one_line(f, &sheet.name, cap_med, TEXT_W);
    let w = canvas.text(f, &name, TEXT_X, base, cap_med, t.ink, A::L);
    // The gap before the first `·` is drawn as space, not as text: a run's edge space is trimmed.
    let rest = [&sheet.address, &sheet.named]
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(|s| format!("\u{b7} {s}"))
        .collect::<Vec<_>>()
        .join(" ");
    let gap = f.width(" ", cap).max(3.);
    if !rest.is_empty() && TEXT_W - w - gap > 40. {
        let rest = one_line(f, &rest, cap, TEXT_W - w - gap);
        canvas.text(f, &rest, TEXT_X + w + gap, base, cap, t.quiet, A::L);
    }
    cursor += POP_CAPTION_LINE + S1;
    canvas.hair(TEXT_X, cursor + S3 / 2., TEXT_W, t.hair);
    cursor += RULE;
    // The four lines: a chip, then one sentence.
    let chip_st = sans(CHIP_SIZE, t.bold);
    for line in &sheet.lines {
        let ink = chip_ink(line, t);
        let top = cursor + (LINE_H - CHIP_H) / 2.;
        canvas.rrect(TEXT_X, top, CHIP_W, CHIP_H, 4., al(ink, 0.16));
        canvas.text(
            f,
            &line.label.to_uppercase(),
            TEXT_X + CHIP_W / 2.,
            top + (CHIP_H + f.cap(chip_st)) / 2.,
            chip_st,
            ink,
            A::M,
        );
        let x = TEXT_X + CHIP_W + S2;
        let room = TEXT_W - CHIP_W - S2;
        let base = centred(f, body, cursor, LINE_H);
        let text = one_line(f, &line.text, body, room);
        let w = canvas.text(f, &text, x, base, body, t.ink, A::L);
        if !line.note.is_empty() {
            let note = format!(" {}", line.note);
            if f.width(&note, cap) <= room - w {
                canvas.text(f, &note, x + w, base, cap, t.quiet, A::L);
            }
        }
        cursor += LINE_H;
    }
    canvas.hair(TEXT_X, cursor + S3 / 2., TEXT_W, t.hair);
    cursor += RULE;
    // The chart: its heading and unit, its one sentence, the waterfall.
    let head_base = centred(f, head, cursor, HEAD_LINE);
    canvas.text(f, stands::CHART, TEXT_X, head_base, head, t.ink, A::L);
    canvas.text(
        f,
        stands::UNIT,
        TEXT_X + TEXT_W,
        head_base,
        cap,
        t.quiet,
        A::R,
    );
    cursor += HEAD_LINE;
    for line in f.wrap_max(&sheet.headline, body, TEXT_W, p.headline_lines) {
        canvas.text(
            f,
            &line,
            TEXT_X,
            centred(f, body, cursor, POP_BODY_LINE),
            body,
            t.ink,
            A::L,
        );
        cursor += POP_BODY_LINE;
    }
    cursor += S2;
    cursor = waterfall(canvas, f, &sheet.bars, cursor, p.row_h, t);
    if p.neon && !sheet.gemini.is_empty() {
        canvas.hair(TEXT_X, cursor + S2 / 2., TEXT_W, t.hair);
        cursor += S2 + 1.;
        let base = centred(f, body, cursor, POP_BODY_LINE);
        canvas.text(f, "Neon looks", TEXT_X, base, body, t.quiet, A::L);
        let st = sans(POP_BODY_SIZE, t.bold);
        canvas.text(f, &sheet.gemini, TEXT_X + TEXT_W, base, st, t.ink, A::R);
        cursor += POP_BODY_LINE;
    }
    if p.recalls && !sheet.recalls.is_empty() {
        let base = centred(f, cap, cursor, POP_CAPTION_LINE);
        canvas.text(f, &sheet.recalls, TEXT_X, base, cap, t.quiet, A::L);
        cursor += POP_CAPTION_LINE;
    }
    // The rings, as the Usage card draws them; on a short page one row of words.
    if !sheet.rings.is_empty() {
        canvas.hair(TEXT_X, cursor + S3 / 2., TEXT_W, t.hair);
        cursor += RULE;
        if p.rings {
            let base = centred(f, head, cursor, HEAD_LINE);
            canvas.text(f, stands::RINGS, TEXT_X, base, head, t.ink, A::L);
            cursor += HEAD_LINE;
            let slot = TEXT_W / sheet.rings.len() as f32;
            let cy = cursor + RING_R;
            for (i, ring) in sheet.rings.iter().enumerate() {
                let x = TEXT_X + slot * (i as f32 + 0.5);
                let fill = ring.fill.map_or(1., |n| n.clamp(0., 1.) as f32);
                let drawn = if ring.fill.is_some() {
                    fill.max(6. / 360.)
                } else {
                    fill
                };
                canvas.ring(x, cy, RING_R, t.ring, t.track, &[(0., drawn, t.csr_share)]);
                let st = serif(17., t.medium);
                let inner = 2. * RING_R - 2. * S2;
                let st = serif(
                    st.size * inner / f.width(&ring.number, st).max(inner),
                    t.medium,
                );
                canvas.text(f, &ring.number, x, cy + st.size * 0.3, st, t.ink, A::M);
                let label = one_line(f, &ring.label, cap, slot - S2);
                canvas.text(
                    f,
                    &label,
                    x,
                    centred(f, cap, cy + RING_R + S2, POP_CAPTION_LINE),
                    cap,
                    t.quiet,
                    A::M,
                );
            }
        } else {
            let words = format!(
                "{}: {}",
                stands::RINGS,
                sheet
                    .rings
                    .iter()
                    .map(|r| format!("{} {}", r.number, r.label))
                    .collect::<Vec<_>>()
                    .join(" \u{b7} ")
            );
            let base = centred(f, cap_med, cursor, POP_CAPTION_LINE);
            canvas.text(
                f,
                &one_line(f, &words, cap_med, TEXT_W),
                TEXT_X,
                base,
                cap_med,
                t.ink,
                A::L,
            );
        }
    }
    // The one footnote, then the keys.
    let foot_top = y + p.h - S4 - foot_h(d);
    canvas.text(
        f,
        &one_line(f, stands::FOOTNOTE, cap, TEXT_W),
        TEXT_X,
        centred(f, cap, foot_top - POP_CAPTION_LINE, POP_CAPTION_LINE),
        cap,
        t.quiet,
        A::L,
    );
    popup_footer(canvas, f, d, foot_top, t, None)
}

#[cfg(test)]
#[path = "stands_sheet_tests.rs"]
mod tests;
