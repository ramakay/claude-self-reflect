//! The Usage card's dashboard: what it holds (`DashPlan`), its heights and its draw. Moved out of
//! `instrument.rs`, which still holds the fit (`FIT_STEPS`) that decides what the card keeps.
use super::*;

#[path = "needs_you.rs"]
pub(super) mod needs_you;
#[path = "usage_api.rs"]
pub(super) mod usage_api;

/// The card's one footnote for the estimate mark `*`.
pub(super) const FOOTNOTE: &str = "* Estimate. Tap a figure for its source.";

/// A ring's number and words with one estimate mark: `*` after the figure, no "~", "≈" or
/// "(est.)" (STE100: one mark, one word).
pub(super) fn one_mark(number: &str, label: &str) -> (String, String) {
    let est = label.contains("(est.)") || number.starts_with(['~', '\u{2248}']);
    let bare = |s: &str| {
        s.replace(" (est.)", "")
            .trim_start_matches(['~', '\u{2248}'])
            .to_owned()
    };
    let (mut number, mut label) = (bare(number), bare(label));
    if est {
        number.push('*');
        label = match label.split_once(' ') {
            Some((figure, rest)) => format!("{figure}* {rest}"),
            None => format!("{label}*"),
        };
    }
    (number, label)
}

pub(super) struct DashPlan {
    pub(super) head: Vec<String>,
    pub(super) head_sev: String,
    pub(super) head_multi: Option<usage_page::HeadPlan>,
    /// The API lanes block on top of the vendor columns, when an API source or the ledger has
    /// a credit on record (usage_api.rs).
    pub(super) api: Option<usage_api::ApiBlock>,
    /// The "Needs you" strip at the card's foot: each item's lines (needs_you.rs).
    pub(super) needs: Vec<Vec<String>>,
    /// Every quota window, as the limits chart draws it (limits_chart.rs).
    pub(super) limits: limits_chart::Limits,
    pub(super) ctx: Option<(f64, f64, &'static str)>,
    /// Claude Code's auto-compact buffer at the window's end, when its window is known.
    pub(super) buffer: Option<f64>,
    pub(super) parts: Vec<(&'static str, f64, Rgba)>,
    /// The parts' one-line legend: the parts on each line, one line unless it cannot fit.
    pub(super) legend: Vec<Vec<usize>>,
    pub(super) estimated: bool,
    pub(super) turn: Option<String>,
    pub(super) cache: Option<(String, bool)>,
    pub(super) csr: Vec<CsrRing>,
    /// The most lines any ring's label wraps to.
    pub(super) csr_label_lines: usize,
    /// "Self-Reflect this session" as one line of words, for a pane too short for its rings.
    pub(super) csr_compact: bool,
    /// Drop the Context section's "this turn" note and cache line.
    pub(super) lean: bool,
    /// Drop "Self-Reflect this session" as well.
    pub(super) bare: bool,
    pub(super) status: Option<(String, bool)>,
    /// What the session started with and what CSR handed it, while the session is new.
    pub(super) start: Option<StartPlan>,
    /// After a compact (or past the first replies) the start block is gone, but CSR's text is
    /// not: "CSR handed over: <clause>", above the Self-Reflect row.
    pub(super) told_row: Option<Handed>,
}

/// What the layout dropped from the dashboard to keep the text size.
#[derive(Clone, Copy)]
pub(super) struct DashFit {
    pub(super) credit: bool,
    pub(super) compact_rings: bool,
    pub(super) lean: bool,
    pub(super) bare: bool,
}
impl DashPlan {
    pub(super) fn fit(&mut self, fit: DashFit) {
        // The API block keeps its title row and bar; the fit drops its legend and figures.
        if let Some(api) = self.api.as_mut() {
            api.full = fit.credit;
        }
        self.csr_compact = fit.compact_rings;
        self.lean = fit.lean;
        self.bare = fit.bare;
    }
}

/// One ring of "Self-Reflect this session": the number in it, the words under it, and the fraction of the
/// ring it fills when that fraction means something. A count has none: it is a full ring.
#[derive(Clone, Debug)]
pub(super) struct CsrRing {
    number: String,
    label: String,
    fill: Option<f64>,
}
/// The radius of a "Self-Reflect this session" ring, in layout points.
pub(super) const CSR_RING_R: f32 = 24.;

pub(super) fn dash_plan(f: &Fonts, c: &Composition, t: &Tokens) -> Option<DashPlan> {
    let g = &c.figure;
    // A figure can ask for the older ring layouts, which the checks of their geometry draw.
    if g["layout"] == "rings" {
        return None;
    }
    let tokens = g["ctx"]["tokens"].as_f64().filter(|n| *n > 0.);
    let model_size = g["ctx"]["size"].as_f64().filter(|n| *n > 0.);
    // No reading yet: the dashboard is for a new session that tells its start, else the older
    // layout (the quotas alone) stays.
    let mut start = start_plan(f, c, t);
    if tokens.is_none() && start.is_none() || tokens.is_some() && model_size.is_none() {
        return None;
    }
    if let Some(start) = start.as_mut() {
        start.live = tokens.is_some();
    }
    // The bar spans the window Claude Code compacts to (`autoCompactWindow` or its env var, as
    // the compactor reads it), as /context does; its last NATIVE_UNDER is the auto-compact
    // buffer. With none set, the model's own window and no buffer.
    // Any positive window is the one configured (as `native_window_of` accepts it); a window of
    // 33k or less is all buffer.
    let native = g["ctx"]["window"].as_f64().filter(|w| *w > 0.);
    let size = native.or(model_size);
    if let Some(start) = start.as_mut() {
        start.window = size;
    }
    let buffer = native.map(|w| crate::companion::app::compactor::rules::NATIVE_UNDER.min(w));
    let (head, head_sev, mut head_multi) = usage_page::plan_head(f, c, t);
    // The pace lines under the headline go: the columns' pace marks say the same. One line
    // stays: where Claude work can go (plan, agy, API), when a source is read.
    if let Some(hp) = head_multi.as_mut() {
        hp.lines = crate::companion::contract::usage_head(c)
            .and_then(|uh| uh.claude_models)
            .map(|line| (line, "ok".to_owned()))
            .into_iter()
            .collect();
    }
    let api = c.credit.as_ref().map(|credit| {
        usage_api::ApiBlock::of(credit, usage_api::detail(credit, &usage_page::api_rows(c)))
    });
    // The windows (a figure with no outlook still shows its windows, with no pace), the Codex
    // week and agy's are worded once (contract.rs), for this pane and any other.
    let limits = limits_chart::Limits::of(c);
    let ctx_state = match string(&g["ctx"]["sev"]) {
        "red" => "red",
        "amber" => "amber",
        _ => "ok",
    };
    // The parts are named once (contract.rs); each ink maps to this theme's colour.
    let (named, estimated) = crate::companion::contract::context_parts(c);
    let parts: Vec<(&'static str, f64, Rgba)> = named
        .into_iter()
        .map(|(name, n, ink)| {
            let colour = match ink {
                "setup" => t.faint,
                "messages" => t.sky,
                "tools" => t.asked,
                "csr" => t.csr_share,
                _ => t.mint,
            };
            (name, n, colour)
        })
        .collect();
    let turn = breakdown_of(g)
        .and_then(|b| b["caption"].as_str())
        .map(str::to_owned);
    // The prompt cache as the status line measured it: warm with its time left, or cold with what
    // re-reading would cost. No claim that CSR kept it warm: no feed says so.
    let cache = g["cache"]["long"]
        .as_str()
        .filter(|l| *l != "--" && !l.is_empty())
        .map(|l| {
            let words = l.replacen("WARM", "warm", 1).replacen("COLD", "cold", 1);
            let line = usage_page::cache_reuse(c).map_or_else(
                || format!("Cache {words}"),
                |reuse| format!("Cache {words} · {reuse}"),
            );
            (line, g["cache"]["cold"] == true)
        })
        .or_else(|| {
            usage_page::cache_reuse(c).map(|reuse| (format!("Prompt cache · {reuse}"), false))
        });
    // Only what was measured gets a ring. A count has no fraction of anything: a full ring. The
    // words are the contract's (contract.rs), the same for every pane.
    let csr: Vec<CsrRing> = crate::companion::contract::csr_parts(c)
        .into_iter()
        .map(|(number, label, fill)| {
            let (number, label) = one_mark(&number, &label);
            CsrRing {
                number,
                label,
                fill,
            }
        })
        .collect();
    let slot = IW / csr.len().max(1) as f32 - S2;
    let csr_label_lines = csr
        .iter()
        .map(|r| {
            f.wrap(
                &r.label,
                sans(theme::row_caption_size(), t.medium),
                slot - SWATCH_LEAD,
            )
            .len()
            .min(2)
        })
        .max()
        .unwrap_or(0);
    let status = csr_status(g).map(|(line, sev)| (line, sev == "red"));
    let items = needs_you::items_for(
        c.credit.as_ref(),
        status.as_ref().map(|s| s.0.as_str()),
        &c.fault_lines,
        crate::companion::vendor_copy::composition_provider(c),
    );
    // The daemon's item in the strip says it with its action: the status row does not repeat it.
    let status = status.filter(|(line, _)| {
        !line.contains("daemon down") || !items.iter().any(|i| needs_you::covers_daemon_down(i))
    });
    let needs = needs_you::lines(f, &items, t);
    let legend = legend_lines(f, &parts, t);
    Some(DashPlan {
        head,
        head_sev,
        head_multi,
        api,
        needs,
        limits,
        ctx: tokens
            .zip(size)
            .map(|(tokens, size)| (tokens, size, ctx_state)),
        buffer,
        parts,
        legend,
        estimated,
        turn,
        cache,
        csr,
        csr_label_lines,
        csr_compact: false,
        lean: false,
        bare: false,
        status,
        told_row: start.is_none().then(|| told_row(c)).flatten(),
        start,
    })
}

/// The heights of the dashboard's sections: (headline, limits, context, CSR) and their sum with
/// the card's padding. `full` lists the parts one to a row; the compact layout sets two to a row.
fn dash_heights(p: &DashPlan, full: bool) -> (f32, f32, f32, f32, f32) {
    dash_heights_with(
        p,
        full,
        true,
        p.csr_compact,
        u8::from(p.lean) + u8::from(p.bare),
    )
}
/// `dash_heights` with the API credit row and the rings of "Self-Reflect this session" kept or dropped.
pub(super) fn dash_heights_with(
    p: &DashPlan,
    full: bool,
    credit: bool,
    compact: bool,
    level: u8,
) -> (f32, f32, f32, f32, f32) {
    let (lean, bare) = (level > 0, level > 1);
    let head = usage_page::head_height(p.head_multi.as_ref(), &p.head, level);
    let limits = limits_chart::height(&p.limits, lean)
        + p.api
            .as_ref()
            .map_or(0., |api| api.height(credit && api.full));
    let _ = full;
    let rows = if lean { 0. } else { p.legend.len() as f32 };
    let note = !lean && (p.turn.is_some() || (p.estimated && p.turn.is_none()));
    // As `draw_dashboard` draws it: the gap, the heading, the bar, the legend lines, the notes.
    let ctx = if p.ctx.is_some() {
        S2 + dash_name_line()
            + S1
            + PARTS_BAR_H
            + S2
            + rows * drow()
            + if note { drow() } else { 0. }
            + if p.cache.is_some() && !lean {
                drow()
            } else {
                0.
            }
            + S2
    } else {
        0.
    };
    // The start of a new session: its own Context block (with the cache line the live block
    // would hold) or one line under the live one, and what CSR handed over.
    let ctx = ctx
        + p.start.as_ref().map_or(0., |start| {
            start.height(compact)
                + if start.own_block() && p.cache.is_some() {
                    drow()
                } else {
                    0.
                }
        })
        // The row of CSR's text after a compact: the first thing the Context card gives up
        // (with its note and cache line), before the Self-Reflect row.
        + if p.start.is_none() && p.told_row.is_some() && !lean {
            handed_row()
        } else {
            0.
        };
    let csr = if p.csr.is_empty() || bare {
        0.
    } else if compact {
        dash_lead_line()
    } else {
        theme::row_title_line()
            + S2
            + 2. * CSR_RING_R
            + S2
            + p.csr_label_lines.max(1) as f32 * theme::row_caption_line()
            + S2
    } + if p.status.is_some() { drow() + S1 } else { 0. }
        + needs_you::height(&p.needs)
        + if starred(p, credit, level) {
            drow()
        } else {
            0.
        };
    (head, limits, ctx, csr, P + head + limits + ctx + csr + P)
}

/// Whether a figure on the card carries the estimate mark `*`: the API block's "runs out", a
/// ring's number, or the columns' pace marks (their legend ends in `*`).
fn starred(p: &DashPlan, credit: bool, level: u8) -> bool {
    let api = p
        .api
        .as_ref()
        .is_some_and(|a| credit && a.full && a.figures.contains('*'));
    let rings = level < 2 && p.csr.iter().any(|r| r.number.contains('*'));
    let pace = level == 0 && p.limits.iter().any(|l| l.tick.is_some());
    api || rings || pace
}

pub(super) fn dash_full_h(p: &DashPlan) -> f32 {
    dash_heights(p, true).4
}
pub(super) fn dash_compact_h(p: &DashPlan) -> f32 {
    dash_heights(p, false).4
}

/// The session-mix donut and its verdict at the right end of a parts bar's line (no row of its
/// own), when there is a mix. Returns the width the bar then has.
fn draw_bar_mix(
    c: &mut Canvas,
    f: &Fonts,
    dash: &mut Dash,
    mix: Option<([f64; 3], &'static str)>,
    bar_y: f32,
    t: &Tokens,
) -> f32 {
    let caption = sans(theme::row_caption_size(), t.regular);
    match mix {
        Some((shares, verdict)) => {
            let vw = f.width(verdict, caption);
            let cx = IX + IW - vw - S1 - MIX_R - MIX_W / 2.;
            let cy = bar_y + PARTS_BAR_H / 2.;
            draw_mix_donut(c, cx, cy, &shares, t);
            c.text(
                f,
                verdict,
                IX + IW,
                cy + f.cap(caption) / 2.,
                caption,
                t.quiet,
                A::R,
            );
            dash.mix = Some((
                verdict.to_owned(),
                shares.map(|s| s as f32),
                (cx, cy, MIX_R + MIX_W / 2.),
            ));
            (cx - MIX_R - MIX_W / 2. - S3 - IX).max(IW / 2.)
        }
        None => IW,
    }
}
/// The parts' legend from `at` down: a small filled circle, the part's short name and size, the
/// parts of a line side by side. Returns each part's legend words (its index and text).
fn draw_legend(
    c: &mut Canvas,
    f: &Fonts,
    parts: &[(&'static str, f64, Rgba)],
    legend: &[Vec<usize>],
    at: f32,
    t: &Tokens,
) -> Vec<(usize, String)> {
    let caption = sans(theme::row_caption_size(), t.regular);
    let mut out = vec![];
    for (line, items) in legend.iter().enumerate() {
        let base = at + line as f32 * drow() + f.cap(caption) + 1.;
        let mut lx = IX;
        for &i in items {
            let (name, n, ink) = &parts[i];
            c.circle(
                lx + LEGEND_DOT_R,
                base - f.cap(caption) / 2.,
                LEGEND_DOT_R,
                *ink,
            );
            lx += 2. * LEGEND_DOT_R + S1;
            let short_name = part_short_name(name);
            lx += c.text(f, short_name, lx, base, caption, t.quiet, A::L) + S1;
            lx += c.text(
                f,
                &short(*n),
                lx,
                base,
                sans(theme::row_caption_size(), t.medium),
                t.ink,
                A::L,
            ) + S3;
            out.push((i, format!("{short_name} {}", short(*n))));
        }
    }
    out
}

/// Draw the dashboard in the card at `y` of height `h`. `chart` asks for the fresh-tokens chart
/// in what room is left under the rows.
/// One row of what CSR handed the session: a bar, its lead words and its text. A Lost and found
/// row opens the handoff popup of its thread, as the monologue's rows do; a "CSR handed over" row
/// opens what CSR told Claude.
fn draw_handed_row(c: &mut Canvas, f: &Fonts, dash: &mut Dash, t: &Tokens, row: &Handed, at: f32) {
    let st = sans(dash_lead(), t.medium);
    let lead_st = sans(dash_lead(), t.bold);
    let lead_text = format!("{}: ", row.lead);
    let lead_w = f.width(&lead_text, lead_st);
    let base = at + 2. + f.cap(st);
    let room = IW - 10. - lead_w;
    let whole = icons::line(&format!("{}{}", row.text, row.tail));
    let said = if f.width(&whole, st) <= room {
        whole
    } else {
        icons::line(&row.text)
    };
    c.rrect(IX, at, 3., theme::pick(20., 15.), 1.5, t.csr_share);
    c.text(f, &lead_text, IX + 10., base, lead_st, t.csr_share, A::L);
    let rest = f.fit(&said, st, room);
    c.text(f, &rest, IX + 10. + lead_w, base, st, t.ink, A::L);
    dash.handed.push(format!("{lead_text}{rest}"));
    if let Some(thread) = row.thread.as_ref().filter(|_| !c.dry) {
        c.cuts.push(Cut {
            y: base - 4.,
            size: 8.,
            title: "Lost and found",
            full: row.text.clone(),
            lost: Some(thread.clone()),
            handed: false,
        });
    } else if row.opens_handed && !c.dry {
        c.cuts.push(Cut {
            y: base - 4.,
            size: 8.,
            title: "CSR handed over",
            full: row.text.clone(),
            lost: None,
            handed: true,
        });
    }
}

pub(super) fn draw_dashboard(
    c: &mut Canvas,
    f: &Fonts,
    data: &Composition,
    p: &DashPlan,
    y: f32,
    h: f32,
    chart: bool,
    t: &Tokens,
) {
    let full = h + 0.5 >= dash_full_h(p);
    let (head_h, _, ctx_h, _, total) = dash_heights(p, full);
    // A lean card cuts its headline to one line, but not when the card has room for the second:
    // a cut headline loses the words that say how it ends.
    let whole_head = p.head_multi.is_none()
        && p.lean
        && p.head.len() > 1
        && h - total >= theme::row_title_line();
    let head_h = head_h
        + if whole_head {
            theme::row_title_line()
        } else {
            0.
        };
    let total = total
        + if whole_head {
            theme::row_title_line()
        } else {
            0.
        };
    let slack = (h - total).max(0.);
    // The spare room goes between the sections, never into one section's rows.
    let chart_room = if chart && fresh_bar_heights(&data.requests).is_some() {
        DASH_CHART_WANT
    } else {
        0.
    };
    let gap = ((slack - chart_room) / 3.).clamp(0., S4);
    let mut dash = Dash {
        full,
        ..Dash::default()
    };
    let mut at = y + P;
    // A. the headline
    at = usage_page::draw_head(
        c,
        f,
        p.head_multi.as_ref(),
        &p.head,
        &p.head_sev,
        p.lean,
        p.bare,
        whole_head,
        head_h,
        gap,
        at,
        &mut dash,
        t,
    );
    // B. the API lanes, on top of the vendor columns (usage_api.rs).
    if let Some(api) = &p.api {
        at = usage_api::draw(c, f, t, api, at, &mut dash);
    }
    // C. the limits: every quota window as a column, grouped by whose it is (limits_chart.rs).
    let name_st = sans(dash_name(), t.medium);
    let caption = sans(theme::row_caption_size(), t.regular);
    at = limits_chart::draw(c, f, t, &p.limits, p.lean, at, &mut dash.limits);
    at += gap;
    // C. the context
    if let Some((tokens, size, state)) = p.ctx {
        at += S2;
        let base = at + f.cap(name_st);
        c.text(f, "Context", IX, base, name_st, t.ink, A::L);
        // As /context says it: what is used of the window, and what is free short of the
        // auto-compact buffer.
        let used = format!(
            "{} of {} ({:.0}%)",
            short(tokens),
            short(size),
            (tokens / size * 100.).round()
        );
        let name_w = f.width("Context", name_st);
        c.text(
            f,
            &used,
            IX + name_w + S2,
            base,
            sans(dash_name(), t.bold),
            dash_sev_ink(state, t),
            A::L,
        );
        let buffer = p.buffer.unwrap_or(0.);
        let free = match p.buffer {
            Some(b) => format!(
                "{} left · {} buffer",
                short((size - tokens - b).max(0.)),
                short(b)
            ),
            None => format!("{} left", short((size - tokens).max(0.))),
        };
        c.text(f, &free, IX + IW, base, caption, t.quiet, A::R);
        dash.context_head = Some(format!("{used} · {free}"));
        at += dash_name_line();
        // One bar of the window cut into the parts, each its own segment with a gap between: no
        // pace tick and square ends, unlike the rounded limit bars above it.
        let bar_y = at + S1;
        // The session mix: a small donut and its one-word verdict at the bar's right end, on
        // the bar's own line (no row of its own).
        let mix = if p.estimated {
            session_mix(&p.parts)
        } else {
            None
        };
        let bar_w = draw_bar_mix(c, f, &mut dash, mix, bar_y, t);
        // Claude Code's auto-compact buffer: the window's last part, dimmed and hatched, drawn
        // first so the parts lie over it once the context reaches it.
        let buffer_x = IX + ((size - buffer) / size) as f32 * bar_w;
        if buffer > 0. {
            c.rrect(
                buffer_x,
                bar_y,
                IX + bar_w - buffer_x,
                PARTS_BAR_H,
                1.5,
                t.track,
            );
            let mut hx = buffer_x - PARTS_BAR_H;
            while hx < IX + bar_w {
                // One diagonal per 3 pt, cut to the segment.
                let (x0, x1) = (hx.max(buffer_x), (hx + PARTS_BAR_H).min(IX + bar_w));
                if x1 > x0 {
                    c.line(
                        x0,
                        bar_y + PARTS_BAR_H - (x0 - hx),
                        x1,
                        bar_y + PARTS_BAR_H - (x1 - hx),
                        0.75,
                        t.faint,
                    );
                }
                hx += 3.;
            }
            dash.buffer = Some((buffer_x, IX + bar_w - buffer_x));
        }
        let mut x = IX;
        let mut segs = vec![];
        for (name, n, ink) in &p.parts {
            // The least visible width first, then the bar's end: a context past the window, or a
            // tiny part at its end, never runs a segment off the bar.
            let w = ((*n / size) as f32 * bar_w)
                .max(PARTS_GAP + 1.5)
                .min((IX + bar_w - x).max(0.));
            if w > PARTS_GAP {
                c.rrect(x, bar_y, w - PARTS_GAP, PARTS_BAR_H, 1.5, *ink);
            }
            segs.push(DashSegment {
                name: (*name).into(),
                tokens: *n,
                x,
                w,
                legend: None,
            });
            x += w;
        }
        let track_end = if buffer > 0. {
            buffer_x - PARTS_GAP
        } else {
            IX + bar_w
        };
        if x < track_end - 1. {
            c.rrect(x, bar_y, track_end - x, PARTS_BAR_H, 1.5, t.track);
        }
        // Where Claude Code compacts on its own: a tick at the buffer's start, in the gaps above
        // and below the bar (CSR's own band ends before it).
        if buffer > 0. {
            c.line(
                buffer_x,
                bar_y - 3.,
                buffer_x,
                bar_y + PARTS_BAR_H + 3.,
                1.25,
                t.quiet,
            );
            dash.window = Some(size);
        }
        dash.context_bar = Some((IX, bar_y, bar_w, PARTS_BAR_H));
        at = bar_y + PARTS_BAR_H + S2;
        // The legend: a small filled circle and the part's short name and size, on one line.
        // A lean card keeps the bar and its heading and drops the legend under it.
        let legend: &[Vec<usize>] = if p.lean { &[] } else { &p.legend };
        for (i, text) in draw_legend(c, f, &p.parts, legend, at, t) {
            segs[i].legend = Some(text);
        }
        dash.segments = segs;
        at += legend.len() as f32 * drow();
        match (&p.turn, p.estimated && !p.lean) {
            (Some(line), _) if !p.lean => {
                single(
                    c,
                    f,
                    line,
                    IX,
                    at + 1. + f.cap(caption),
                    IW,
                    theme::row_caption_size(),
                    t.quiet,
                    t,
                );
                dash.est_marks += line.matches("est.").count();
                dash.turn = Some(line.clone());
                at += drow();
            }
            (None, true) => {
                let line = "Part sizes est., scaled to the real total.";
                single(
                    c,
                    f,
                    line,
                    IX,
                    at + 1. + f.cap(caption),
                    IW,
                    theme::row_caption_size(),
                    t.quiet,
                    t,
                );
                dash.est_marks += 1;
                at += drow();
            }
            _ => {}
        }
        if let Some((line, cold)) = p.cache.as_ref().filter(|_| !p.lean) {
            single(
                c,
                f,
                line,
                IX,
                at + 1. + f.cap(caption),
                IW,
                theme::row_caption_size(),
                if *cold { t.amber } else { t.quiet },
                t,
            );
            dash.cache_row = Some(line.clone());
            at += drow();
        }
        at += S2 + gap;
        let _ = ctx_h;
    }
    // C2. A new session's start. With no reading yet it is the Context section itself: the parts
    // the transcript and CSR's hook measured, as a bar, a legend and one note of what is
    // estimated and what is unmeasured. With a reading it is one line under the live section.
    // Then what CSR handed this session, a row each.
    if let Some(start) = &p.start {
        if start.own_block() {
            at += S2;
            let base = at + f.cap(name_st);
            c.text(f, "Context", IX, base, name_st, t.ink, A::L);
            let name_w = f.width("Context", name_st);
            let head = "no reading yet";
            let head_w = c.text(
                f,
                head,
                IX + name_w + S2,
                base,
                sans(dash_name(), t.bold),
                t.quiet,
                A::L,
            );
            // Every size shown is an estimate, in every layout: the marker rides the heading, so
            // it stays when the pane is too short for the note under the legend. A short pane
            // also says how many parts are unmeasured, as the note names them.
            let mut marks = String::new();
            if !start.parts.is_empty() {
                marks.push_str(" · sizes est.");
            }
            if p.csr_compact && !start.unmeasured.is_empty() {
                marks.push_str(&format!(" · {} unmeasured", start.unmeasured.len()));
            }
            if !marks.is_empty() {
                c.text(
                    f,
                    &marks,
                    IX + name_w + S2 + head_w,
                    base,
                    sans(theme::row_caption_size(), t.regular),
                    t.quiet,
                    A::L,
                );
            }
            dash.est_marks += marks.matches("est.").count();
            dash.context_head = Some(format!("Context · {head}{marks}"));
            dash.no_reading = true;
            at += dash_name_line();
            let bar_y = at + S1;
            let bar_w = draw_bar_mix(c, f, &mut dash, start.mix, bar_y, t);
            c.rrect(IX, bar_y, bar_w, PARTS_BAR_H, 1.5, t.track);
            // The bar spans the window as the live section's does. With no window known, two
            // measured parts or more share the bar between them; one alone is a sliver, never a
            // bar that reads as the whole context.
            let total: f64 = start.parts.iter().map(|part| part.1).sum();
            let scale = start
                .window
                .or_else(|| (start.parts.len() >= 2).then_some(total))
                .unwrap_or(f64::INFINITY);
            let mut x = IX;
            let mut segs = vec![];
            for (name, n, ink) in &start.parts {
                let w = ((*n / scale) as f32 * bar_w)
                    .max(PARTS_GAP + 1.5)
                    .min((IX + bar_w - x).max(0.));
                if w > PARTS_GAP {
                    c.rrect(x, bar_y, w - PARTS_GAP, PARTS_BAR_H, 1.5, *ink);
                }
                segs.push(DashSegment {
                    name: (*name).into(),
                    tokens: *n,
                    x,
                    w,
                    legend: None,
                });
                x += w;
            }
            dash.context_bar = Some((IX, bar_y, bar_w, PARTS_BAR_H));
            at = bar_y + PARTS_BAR_H + S2;
            for (i, text) in draw_legend(c, f, &start.parts, &start.legend, at, t) {
                segs[i].legend = Some(text);
            }
            dash.segments = segs;
            at += start.legend.len() as f32 * drow();
            if !p.csr_compact {
                let note = start.note();
                single(
                    c,
                    f,
                    &note,
                    IX,
                    at + 1. + f.cap(caption),
                    IW,
                    theme::row_caption_size(),
                    t.quiet,
                    t,
                );
                dash.est_marks += note.matches("est.").count();
                dash.start_note = Some(note);
                at += drow();
            }
            if let Some((line, cold)) = &p.cache {
                single(
                    c,
                    f,
                    line,
                    IX,
                    at + 1. + f.cap(caption),
                    IW,
                    theme::row_caption_size(),
                    if *cold { t.amber } else { t.quiet },
                    t,
                );
                dash.cache_row = Some(line.clone());
                at += drow();
            }
            at += S2 + gap;
        } else {
            let line = start.started_line();
            single(
                c,
                f,
                &line,
                IX,
                at + 1. + f.cap(caption),
                IW,
                theme::row_caption_size(),
                t.quiet,
                t,
            );
            dash.est_marks += line.matches("est.").count();
            dash.start_row = Some(line);
            at += drow();
        }
        for row in &start.handed {
            draw_handed_row(c, f, &mut dash, t, row, at);
            at += handed_row();
        }
        if !start.handed.is_empty() || !start.own_block() {
            at += S3;
        }
    }
    // After a compact the start block is gone but CSR's text is not: its first clause, above the
    // Self-Reflect row.
    if p.start.is_none() && !p.lean {
        if let Some(row) = &p.told_row {
            draw_handed_row(c, f, &mut dash, t, row, at);
            at += handed_row();
        }
    }
    // D. what CSR did this session: a ring to each measured value, its words under it
    if !p.csr.is_empty() && !p.bare && p.csr_compact {
        let st = sans(dash_lead(), t.medium);
        let lead = "Self-Reflect this session: ";
        let lead_w = f.width(lead, sans(dash_lead(), t.bold));
        let mut parts: Vec<&str> = p.csr.iter().map(|r| r.label.as_str()).collect();
        while parts.len() > 1 && lead_w + f.width(&parts.join(" · "), st) > IW - 10. {
            parts.pop();
        }
        let base = at + 2. + f.cap(st);
        c.rrect(IX, at, 3., theme::pick(20., 15.), 1.5, t.csr_share);
        c.text(
            f,
            lead,
            IX + 10.,
            base,
            sans(dash_lead(), t.bold),
            t.csr_share,
            A::L,
        );
        let rest = f.fit(&parts.join(" · "), st, IW - 10. - lead_w);
        c.text(f, &rest, IX + 10. + lead_w, base, st, t.ink, A::L);
        dash.csr_row = Some(format!("{lead}{rest}"));
        if !c.dry {
            c.cuts.push(Cut {
                y: base - 4.,
                size: 8.,
                title: crate::companion::csr_use::TITLE,
                full: format!("{lead}{rest}"),
                lost: None,
                handed: false,
            });
        }
        at += dash_lead_line();
    } else if !p.csr.is_empty() && !p.bare {
        label(
            c,
            f,
            "Self-Reflect this session",
            IX,
            at + f.cap(dash_heading(t)),
            theme::row_title_size(),
            t.ink,
            t.bold,
        );
        if !c.dry {
            c.cuts.push(Cut {
                y: at + 4. + usage_page::csr_tap(p.csr_label_lines),
                size: usage_page::csr_tap(p.csr_label_lines),
                title: crate::companion::csr_use::TITLE,
                full: "Self-Reflect this session".to_owned(),
                lost: None,
                handed: false,
            });
        }
        at += theme::row_title_line() + S2;
        let slot = IW / p.csr.len() as f32;
        let cy = at + CSR_RING_R;
        for (i, ring) in p.csr.iter().enumerate() {
            let x = IX + slot * (i as f32 + 0.5);
            let fill = ring.fill.map_or(1., |n| n.clamp(0., 1.) as f32);
            // A sliver is still seen; a count fills the ring.
            let drawn = if ring.fill.is_some() {
                fill.max(6. / 360.)
            } else {
                fill
            };
            c.ring(
                x,
                cy,
                CSR_RING_R,
                t.ring,
                t.track,
                &[(0., drawn, t.csr_share)],
            );
            let st = serif((CSR_RING_R * 0.6).clamp(10., 18.), t.medium);
            let room = 2. * CSR_RING_R - 2. * S2;
            let st = serif(
                st.size * room / f.width(&ring.number, st).max(room),
                t.medium,
            );
            c.text(f, &ring.number, x, cy + st.size * 0.3, st, t.ink, A::M);
            quota_label(
                c,
                f,
                &ring.label,
                x,
                cy + CSR_RING_R + S2 + f.cap(caption),
                slot - S2,
                theme::row_caption_size(),
                t.quiet,
                Some(Swatch::Disc(t.csr_share)),
                t,
            );
            dash.csr_rings.push(DashRing {
                number: ring.number.clone(),
                label: ring.label.clone(),
                fill: ring.fill.map(|n| n.clamp(0., 1.) as f32),
                center: (x, cy),
                radius: CSR_RING_R,
            });
        }
        dash.csr_row = Some(format!(
            "Self-Reflect this session: {}",
            p.csr
                .iter()
                .map(|r| r.label.as_str())
                .collect::<Vec<_>>()
                .join(" · ")
        ));
        at +=
            2. * CSR_RING_R + S2 + p.csr_label_lines.max(1) as f32 * theme::row_caption_line() + S2;
    }
    if let Some((line, red)) = &p.status {
        c.icon(
            f,
            Icon::CircleAlert,
            IX,
            at + f.cap(caption) + 1.,
            12.,
            10.,
            if *red { t.risk } else { t.amber },
        );
        single(
            c,
            f,
            line,
            IX + 18.,
            at + f.cap(caption) + 1.,
            IW - 18.,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
        at += drow() + S1;
    }
    // The week plot takes the room left, above the "Needs you" strip and the footnote.
    let level = u8::from(p.lean) + u8::from(p.bare);
    let foot = if starred(p, true, level) { drow() } else { 0. };
    let strip = needs_you::height(&p.needs) + foot;
    at = limits_chart::plot(
        c,
        f,
        t,
        &p.limits,
        (at, y + h - P - chart_room - strip),
        &mut dash,
    );
    at = needs_you::draw(c, f, t, &p.needs, at, &mut dash);
    if foot > 0. {
        single(
            c,
            f,
            FOOTNOTE,
            IX,
            at + 1. + f.cap(caption),
            IW,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
        dash.footnote = Some(FOOTNOTE.to_owned());
        at += drow();
    }
    dash.rows_bottom = at + P;
    dash.card_bottom = y + h;
    // E. the fresh tokens per turn, under it all
    if chart && fresh_bar_heights(&data.requests).is_some() {
        let top = at;
        let room = y + h - top - S2;
        if room >= DASH_CHART_MIN {
            let given = room.min(DASH_CHART_WANT + S5 * 3.);
            history_plot(c, f, data, top, given, t);
            dash.chart = true;
        }
    }
    c.dash = Some(dash);
}
