use super::{
    dash_heading, dash_sev_ink, fact_rows, figure_facts, figure_text_rows, panel, single, text,
    Composition, Open, IW, IX, P,
};
use crate::companion::contract;
use crate::companion::render::{
    home_meters,
    instrument_gfx::*,
    theme::{self, Tokens, S1, S2, S3},
};
use serde_json::{json, Value};

fn usage_head(c: &Composition) -> Option<contract::UsageHead> {
    if super::limits_chart::stale_week(c) {
        return Some(contract::UsageHead {
            lines: Vec::new(),
            direction: "Only fresh readings show a forecast.".into(),
            direction_sev: "quiet".into(),
            sev: "quiet".into(),
            claude_models: None,
        });
    }
    contract::usage_head(c)
}

fn headline(c: &Composition) -> Option<(String, String)> {
    if super::limits_chart::stale_week(c) {
        None
    } else {
        contract::headline(c)
    }
}

pub(super) struct HeadPlan {
    pub(super) lines: Vec<(String, String)>,
    pub(super) dir_lines: Vec<String>,
    pub(super) dir_full: String,
    pub(super) dir_sev: String,
    pub(super) sev: String,
}

impl HeadPlan {
    pub(super) fn combined(&self) -> String {
        let mut parts = vec![self.dir_full.clone()];
        parts.extend(self.lines.iter().map(|(t, _)| t.clone()));
        parts.join("\n")
    }
}

pub(super) fn plan_head(
    f: &Fonts,
    c: &Composition,
    t: &Tokens,
) -> (Vec<String>, String, Option<HeadPlan>) {
    if let Some(uh) = usage_head(c) {
        let st = sans(theme::row_body_size(), t.bold);
        let mut dir_lines = f.wrap(&uh.direction, st, IW);
        // The advice for a plan under its floor (`bridge::capacity`) names where Claude work can
        // go, so it keeps a third line before a cut loses those words.
        let most = if uh.direction.starts_with("Claude plan is low") {
            3
        } else {
            2
        };
        if dir_lines.len() > most {
            let tail = dir_lines[most - 1..].join(" ");
            dir_lines.truncate(most - 1);
            dir_lines.push(f.fit(&tail, st, IW));
        }
        let lines = uh.lines.into_iter().map(|l| (l.text, l.sev)).collect();
        return (
            vec![],
            String::new(),
            Some(HeadPlan {
                lines,
                dir_lines,
                dir_full: uh.direction,
                dir_sev: uh.direction_sev,
                sev: uh.sev,
            }),
        );
    }
    match headline(c) {
        Some((text, sev)) => (
            f.wrap(&text, dash_heading(t), IW)
                .into_iter()
                .take(2)
                .collect(),
            sev,
            None,
        ),
        None => (vec![], String::new(), None),
    }
}

pub(super) fn head_height(multi: Option<&HeadPlan>, head: &[String], level: u8) -> f32 {
    let (lean, bare) = (level > 0, level > 1);
    if let Some(hp) = multi {
        if bare {
            theme::row_caption_line()
                + S1
                + hp.lines.len().div_ceil(2) as f32 * theme::row_caption_line()
                + S2
        } else if lean {
            theme::row_body_line() + S1 + hp.lines.len() as f32 * theme::row_caption_line() + S2
        } else {
            hp.dir_lines.len().max(1) as f32 * theme::row_body_line()
                + S1
                + hp.lines.len() as f32 * theme::row_caption_line()
                + S2
        }
    } else if head.is_empty() {
        0.
    } else {
        head.len().min(if lean { 1 } else { 2 }) as f32 * theme::row_title_line() + S2
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_head(
    c: &mut Canvas,
    f: &Fonts,
    multi: Option<&HeadPlan>,
    head: &[String],
    head_sev: &str,
    lean: bool,
    bare: bool,
    whole_head: bool,
    head_h: f32,
    gap: f32,
    at: f32,
    dash: &mut Dash,
    t: &Tokens,
) -> f32 {
    if let Some(hp) = multi {
        let mut y_cursor = at;
        let dir_ink = if hp.dir_sev == "ok" {
            t.ink
        } else {
            dash_sev_ink(&hp.dir_sev, t)
        };
        let body_bold_st = sans(theme::row_body_size(), t.bold);
        let cap_bold_st = sans(theme::row_caption_size(), t.bold);
        let cap_st = sans(theme::row_caption_size(), t.medium);
        if bare {
            let shown = f.fit(&hp.dir_full, cap_bold_st, IW);
            c.text(
                f,
                &shown,
                IX,
                y_cursor + f.cap(cap_bold_st),
                cap_bold_st,
                dir_ink,
                A::L,
            );
            y_cursor += theme::row_caption_line() + S1;
            let col_w = (IW - S2) / 2.;
            for chunk in hp.lines.chunks(2) {
                for (col, (text, sev)) in chunk.iter().enumerate() {
                    let x = if col == 0 { IX } else { IX + col_w + S2 };
                    let shown = f.fit(text, cap_st, col_w);
                    c.text(
                        f,
                        &shown,
                        x,
                        y_cursor + f.cap(cap_st),
                        cap_st,
                        dash_sev_ink(sev, t),
                        A::L,
                    );
                }
                y_cursor += theme::row_caption_line();
            }
        } else if lean {
            let shown = f.fit(&hp.dir_full, body_bold_st, IW);
            c.text(
                f,
                &shown,
                IX,
                y_cursor + f.cap(body_bold_st),
                body_bold_st,
                dir_ink,
                A::L,
            );
            y_cursor += theme::row_body_line() + S1;
            for (text, sev) in &hp.lines {
                let shown = f.fit(text, cap_st, IW);
                c.text(
                    f,
                    &shown,
                    IX,
                    y_cursor + f.cap(cap_st),
                    cap_st,
                    dash_sev_ink(sev, t),
                    A::L,
                );
                y_cursor += theme::row_caption_line();
            }
        } else {
            for line in &hp.dir_lines {
                c.text(
                    f,
                    line,
                    IX,
                    y_cursor + f.cap(body_bold_st),
                    body_bold_st,
                    dir_ink,
                    A::L,
                );
                y_cursor += theme::row_body_line();
            }
            y_cursor += S1;
            for (text, sev) in &hp.lines {
                let shown = f.fit(text, cap_st, IW);
                c.text(
                    f,
                    &shown,
                    IX,
                    y_cursor + f.cap(cap_st),
                    cap_st,
                    dash_sev_ink(sev, t),
                    A::L,
                );
                y_cursor += theme::row_caption_line();
            }
        }
        dash.headline = Some((hp.combined(), hp.sev.clone()));
        return at + head_h + gap;
    }
    if !head.is_empty() {
        let st = dash_heading(t);
        let ink = dash_sev_ink(head_sev, t);
        let shown_lines: Vec<String> = if lean && head.len() > 1 && !whole_head {
            vec![f.fit(&head.join(" "), st, IW)]
        } else {
            head.to_vec()
        };
        for (i, line) in shown_lines.iter().enumerate() {
            let shown = if i + 1 == shown_lines.len() && shown_lines.len() == 2 {
                f.fit(line, st, IW)
            } else {
                line.clone()
            };
            c.text(
                f,
                &shown,
                IX,
                at + f.cap(st) + i as f32 * theme::row_title_line(),
                st,
                ink,
                A::L,
            );
        }
        dash.headline = Some((head.join(" "), head_sev.to_owned()));
        return at + head_h + gap;
    }
    at
}

/// The figure as the usage page draws it: its layout, Claude Code's window, and the other
/// vendors' meters and every vendor's week from the forecast (`forecast::outlook_with`).
pub(super) fn with_layout(mut figure: Value, rings: &Value, data: &Value) -> Value {
    let native_window = &data["native_window"];
    if *rings == true {
        figure["layout"] = json!("rings");
    }
    for key in ["vendors", "series"] {
        if data["forecast"][key].is_array() {
            figure[key] = data["forecast"][key].clone();
        }
    }
    if figure["ctx"].is_object() && native_window.as_f64().is_some_and(|w| w > 0.) {
        figure["ctx"]["window"] = native_window.clone();
    }
    // When Claude's windows were read: this session's, else the account's, as `gauges` picks
    // them. Whole minutes: the figure is part of the draw key.
    let own = data["claude_fields"]["rate_limits"]
        .as_object()
        .is_some_and(|rates| !rates.is_empty());
    let read = &data[if own { "claude_at" } else { "limits_at" }];
    if let Some(at) = read.as_f64().filter(|at| *at > 0.) {
        figure["at"] = json!((at / 60.).floor() * 60.);
    }
    figure
}

/// The usage card's height: as tall as its rows need, and taller by the forecast plot
/// (vendor_forecast.rs) when the page has the room for it. The plot fills what it is given to
/// the card's last row, so the card never ends in a hollow tail; the dashboard's gaps may take
/// up to three `S4` of the surplus first.
pub(super) fn card_h(c: &Composition, room: f32, want: f32) -> f32 {
    let n = crate::companion::array(&c.figure["series"]).len();
    let (least, most) = super::limits_chart::plot_block(n);
    if n > 0 && room - want >= least + 3. * theme::S4 {
        room.min(want + most + 3. * theme::S4)
    } else {
        room.min(want)
    }
}

/// The tap target over the "Self-Reflect this session" title and its rings, as a `Cut`'s `size`
/// (its `y` is the block's top, 4 pt in so the row above keeps its own target, plus this):
/// pane.rs makes rows from `y - size` to `y + 0.3 size`.
pub(super) fn csr_tap(label_lines: usize) -> f32 {
    let block = theme::row_title_line()
        + S2
        + 2. * super::CSR_RING_R
        + S2
        + label_lines.max(1) as f32 * theme::row_caption_line()
        + S2;
    block / 1.3
}

pub(super) fn api_rows(c: &Composition) -> Vec<String> {
    crate::companion::api_credit::rows_for(
        c.credit.as_ref(),
        c.monthly_api.as_ref(),
        crate::companion::vendor_copy::composition_provider(c),
    )
}

/// The API lanes' words on every Usage page, in the API block's words: its title, legend and
/// figures (`usage_api::text_rows`). With no credit on record the card draws no block, so the
/// month's rows are the only words.
pub(super) fn api_text(c: &Composition) -> Vec<String> {
    match &c.credit {
        Some(credit) => super::dashboard::usage_api::text_rows(credit),
        None => api_rows(c),
    }
}

/// The API credit row as one-line items: its parts (cut at " · ") packed into lines that each
/// fit `w`, a part never split across two lines. At most `max` lines; a part still wider than
/// the line ends in "…", and so does the last line when parts were left out.
fn credit_lines(f: &Fonts, row: &str, st: St, w: f32, max: usize) -> Vec<String> {
    let parts: Vec<&str> = row.split(" · ").collect();
    let last = parts.len().saturating_sub(1);
    let tokens: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i < last {
                format!("{p} ·")
            } else {
                (*p).to_owned()
            }
        })
        .collect();
    let mut lines: Vec<String> = vec![];
    let mut cur = String::new();
    for token in tokens {
        let joined = if cur.is_empty() {
            token.clone()
        } else {
            format!("{cur} {token}")
        };
        if f.width(&joined, st) <= w || cur.is_empty() {
            cur = joined;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = token;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    let cut = lines.len() > max;
    lines.truncate(max);
    if cut {
        if let Some(l) = lines.last_mut() {
            l.push('…');
        }
    }
    lines.iter().map(|l| f.fit(l, st, w)).collect()
}

/// The API rows that sit at the foot of the figure card, wrapped to the card's width, and the
/// height they take; both empty/zero when there is none or the card is too short to spare it.
fn api_band(f: &Fonts, data: &Composition, h: f32, t: &Tokens) -> (Vec<String>, f32) {
    let st = sans(theme::row_caption_size(), t.regular);
    let lines: Vec<_> = api_rows(data)
        .iter()
        .flat_map(|row| credit_lines(f, row, st, IW, 2))
        .collect();
    let band_h = 2. * P + lines.len() as f32 * theme::row_caption_line();
    if !lines.is_empty() && h >= band_h + S2 + 110. {
        (lines, band_h + S2)
    } else {
        (vec![], 0.)
    }
}

/// The height the figure's own content keeps once the API rows take their place at the foot.
pub(super) fn api_band_split(f: &Fonts, data: &Composition, h: f32, t: &Tokens) -> f32 {
    h - api_band(f, data, h, t).1
}

/// The figure card's panel, whole, with the API rows inside it below `y + content_h`. The rows
/// are part of the card, not a second panel: every panel drawn is one registered card region.
pub(super) fn figure_panel(
    c: &mut Canvas,
    f: &Fonts,
    data: &Composition,
    y: f32,
    h: f32,
    t: &Tokens,
) {
    panel(c, y, h, t);
    let st = sans(theme::row_caption_size(), t.regular);
    let (lines, taken) = api_band(f, data, h, t);
    let top = y + h - taken + S2;
    for (i, line) in lines.iter().enumerate() {
        let at = top + P + i as f32 * theme::row_caption_line() + f.cap(st);
        c.text(f, line, IX, at, st, t.quiet, A::L);
    }
}

pub(super) fn cache_reuse(c: &Composition) -> Option<String> {
    let cache = &c.figure["cache"];
    let tokens = cache["reuse_tokens"].as_u64()?;
    let percent = cache["reuse_percent"].as_f64();
    let who = crate::companion::vendor_copy::vendor_name(
        crate::companion::vendor_copy::composition_provider(c),
    );
    let mut row = format!("Latest {who} reply · {tokens} tokens reused");
    if let Some(percent) = percent {
        row.push_str(&format!(" ({percent:.0}%)"));
    }
    Some(row)
}

pub(super) fn vendor_rows(c: &Composition) -> Option<Vec<String>> {
    use crate::bridge::item::Provider;
    if c.bridge.card.viewer() == Provider::Claude {
        return None;
    }
    // The limit warning is every vendor's (forecast.rs `headline` or `forecast_head`), in a Codex or agy session too.
    let mut rows: Vec<String> = if let Some(uh) = usage_head(c) {
        let mut out = vec![uh.direction];
        out.extend(uh.lines.into_iter().map(|l| l.text));
        out
    } else {
        headline(c).map(|h| h.0).into_iter().collect()
    };
    rows.push("Context and compaction are available in Claude sessions.".to_string());
    rows.extend(api_text(c));
    rows.extend(home_meters::text_lines(
        c.bridge.card.weekly,
        c.bridge.card.gemini(),
        None,
        c.now,
    ));
    rows.extend(super::limits_chart::text_lines(c));
    if rows.iter().any(|l| l.contains('*')) {
        rows.push(super::dashboard::FOOTNOTE.to_owned());
    }
    Some(rows)
}

pub(super) fn draw_vendor(
    c: &mut Canvas,
    f: &Fonts,
    data: &Composition,
    y: f32,
    h: f32,
    t: &Tokens,
) -> bool {
    use crate::bridge::item::Provider;
    if data.bridge.card.viewer() == Provider::Claude {
        return false;
    }
    panel(c, y, h, t);
    let title_st = serif(theme::row_title_size(), t.bold);
    let title_base = y + P + f.cap(title_st);
    c.text(f, "Weekly limits", IX, title_base, title_st, t.ink, A::L);
    let mut cap_y = y + P + theme::row_title_line() + S2;
    let cap_st = sans(theme::row_caption_size(), t.regular);
    // The limit warning is every vendor's (forecast.rs `headline` or `forecast_head`), here as on Claude's page.
    if let Some(uh) = usage_head(data) {
        let dir_st = sans(theme::row_caption_size(), t.bold);
        let dir_ink = if uh.direction_sev == "ok" {
            t.ink
        } else {
            dash_sev_ink(&uh.direction_sev, t)
        };
        let shown_dir = f.fit(&uh.direction, dir_st, IW);
        c.text(
            f,
            &shown_dir,
            IX,
            cap_y + f.cap(dir_st),
            dir_st,
            dir_ink,
            A::L,
        );
        cap_y += theme::row_caption_line() + S1;
        for l in &uh.lines {
            single(
                c,
                f,
                &l.text,
                IX,
                cap_y + f.cap(cap_st),
                IW,
                theme::row_caption_size(),
                dash_sev_ink(&l.sev, t),
                t,
            );
            cap_y += theme::row_caption_line();
        }
        cap_y += S2;
    } else if let Some((text, sev)) = headline(data) {
        single(
            c,
            f,
            &text,
            IX,
            cap_y + f.cap(cap_st),
            IW,
            theme::row_caption_size(),
            dash_sev_ink(&sev, t),
            t,
        );
        cap_y += theme::row_caption_line() + S2;
    }
    single(
        c,
        f,
        "Context and compaction are available in Claude sessions.",
        IX,
        cap_y + f.cap(cap_st),
        IW,
        theme::row_caption_size(),
        t.quiet,
        t,
    );
    cap_y += theme::row_caption_line() + S3;
    let max = ((y + h - P - home_meters::min_height(None) - S2 - cap_y) / theme::row_caption_line())
        .floor()
        .max(0.) as usize;
    let (account, rest) = if max >= 2 { (max.min(5), S2) } else { (0, 0.) };
    let mut api_lines = api_text(data)
        .into_iter()
        .flat_map(|row| credit_lines(f, &row, cap_st, IW, 3))
        .take(account)
        .peekable();
    if api_lines.peek().is_some() {
        for line in api_lines {
            c.text(f, &line, IX, cap_y + f.cap(cap_st), cap_st, t.quiet, A::L);
            cap_y += theme::row_caption_line();
        }
        cap_y += rest;
    }
    let meters_y = cap_y;
    let need_foot = vendor_rows(data).is_some_and(|rows| rows.iter().any(|l| l.contains('*')));
    let foot_h =
        if need_foot && (y + h - P - meters_y) >= home_meters::min_height(None) + super::drow() {
            super::drow()
        } else {
            0.
        };
    let avail = (y + h - P - foot_h - meters_y).max(home_meters::min_height(None));
    // With every vendor's week to plot, the meters give up the lower part of the card to it, but
    // only when the plot fits there: else the meters keep the card (no blank tail).
    let n = crate::companion::array(&data.figure["series"]).len();
    let least = super::limits_chart::plot_block(n).0 + S2;
    let plotted = n > 0 && avail - home_meters::min_height(None) >= least;
    let meters_h = if plotted {
        home_meters::min_height(None)
            .max(if super::material() {
                (avail * 0.46).min(198.)
            } else {
                avail * 0.4
            })
            .min(avail - least)
    } else {
        avail
    };
    home_meters::draw(
        c,
        f,
        data.bridge.card.weekly,
        data.bridge.card.gemini(),
        None,
        data.now,
        [IX, meters_y, IW, meters_h],
        t,
    );
    if plotted {
        let limits = super::limits_chart::Limits::of(data);
        let mut drawn = Dash::default();
        super::limits_chart::plot(
            c,
            f,
            t,
            &limits,
            (meters_y + meters_h + S2, y + h - P - foot_h),
            &mut drawn,
        );
    }
    if foot_h > 0. {
        single(
            c,
            f,
            super::dashboard::FOOTNOTE,
            IX,
            y + h - P - foot_h + 1. + f.cap(cap_st),
            IW,
            theme::row_caption_size(),
            t.quiet,
            t,
        );
    }
    true
}

/// The same forecast, model meters and session accounting on a text terminal.
pub(super) fn rows(c: &Composition, cols: usize, open: Open, show_figure: bool) -> Vec<String> {
    if let Some(rows) = vendor_rows(c) {
        return rows
            .iter()
            .flat_map(|s| text::wrap(s, cols.max(1), 1000))
            .collect();
    }
    let mut facts: Vec<String> = if show_figure || open.figure {
        figure_text_rows(c, cols, open.figure, open.gauge)
    } else {
        figure_facts(c)
            .1
            .into_iter()
            .flat_map(|line| fact_rows(&line, cols))
            .collect()
    };
    if open.figure {
        return facts;
    }
    let wrap = |s: &str| text::wrap(s, cols.max(1), 1000);
    // The card's words, in the card's order: the direction (the pace lines are the vendor rows
    // below, as the columns' marks are on the card), API lanes, the figure's facts, the vendors,
    // the rings, Needs you and the one footnote.
    let mut lines = if let Some(uh) = usage_head(c) {
        let mut out = wrap(&uh.direction);
        out.extend(uh.claude_models.iter().flat_map(|line| wrap(line)));
        out
    } else {
        headline(c).map_or_else(Vec::new, |(s, _)| wrap(&s))
    };
    for row in api_text(c) {
        lines.extend(wrap(&row));
    }
    lines.append(&mut facts);
    if let Some(reuse) = cache_reuse(c) {
        lines.extend(wrap(&format!("Prompt cache · {reuse}")));
    }
    for row in super::limits_chart::Limits::of(c).text_rows() {
        lines.extend(wrap(&row));
    }
    let rings: Vec<String> = contract::csr_parts(c)
        .into_iter()
        .map(|(number, label, _)| super::dashboard::one_mark(&number, &label).1)
        .collect();
    if !rings.is_empty() {
        lines.extend(wrap(&format!(
            "{} {}",
            contract::CSR_LEAD,
            rings.join(" \u{b7} ")
        )));
    }
    let status = super::csr_status(&c.figure);
    let items = super::dashboard::needs_you::items_for(
        c.credit.as_ref(),
        status.as_ref().map(|s| s.0.as_str()),
        &c.fault_lines,
        crate::companion::vendor_copy::composition_provider(c),
    );
    if !items.is_empty() {
        lines.push("Needs you:".to_owned());
        for item in &items {
            lines.extend(wrap(&format!("\u{2022} {item}")));
        }
    }
    if lines.iter().any(|l| l.contains('*')) {
        lines.extend(wrap(super::dashboard::FOOTNOTE));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::item::Provider;

    #[test]
    fn cache_reuse_names_session_vendor() {
        for (p, who) in [
            (Provider::Claude, "Claude"),
            (Provider::Codex, "Codex"),
            (Provider::Agy, "agy"),
        ] {
            let mut c = Composition::build(&json!({}), &json!({"id": "s"}), 1_792_320_000.);
            c.bridge.card.viewer_provider = Some(p);
            c.figure["cache"] = json!({"reuse_tokens": 1200, "reuse_percent": 75.0});
            let got = cache_reuse(&c).unwrap();
            assert!(
                got == format!("Latest {who} reply · 1200 tokens reused (75%)"),
                "usage headline"
            );
        }
    }
}
