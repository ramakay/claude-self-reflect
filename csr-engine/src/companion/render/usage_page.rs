use super::{
    dash_sev_ink, fact_rows, figure_facts, figure_text_rows, panel, single, text, Composition,
    Open, IW, IX, P,
};
use crate::companion::contract;
use crate::companion::render::{
    home_meters,
    instrument_gfx::*,
    theme::{self, Tokens, S2, S3},
};
use serde_json::{json, Value};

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

pub(super) fn vendor_rows(c: &Composition) -> Option<Vec<String>> {
    use crate::bridge::item::Provider;
    if c.bridge.card.viewer() == Provider::Claude {
        return None;
    }
    // The limit warning is every vendor's (forecast.rs `headline`), in a Codex or agy session too.
    let mut rows: Vec<String> = contract::headline(c).map(|h| h.0).into_iter().collect();
    rows.push("Context and compaction are available in Claude sessions.".to_string());
    rows.extend(home_meters::text_lines(c.bridge.card.weekly, c.now));
    rows.extend(super::limits_chart::text_lines(&c.figure, c.now));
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
    // The limit warning is every vendor's (forecast.rs `headline`), here as on Claude's page.
    if let Some((text, sev)) = contract::headline(data) {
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
    let meters_y = cap_y + theme::row_caption_line() + S3;
    let avail = (y + h - P - meters_y).max(home_meters::min_height());
    // With every vendor's week to plot, the meters give up the lower part of the card to it, but
    // only when the plot fits there: else the meters keep the card (no blank tail).
    let n = crate::companion::array(&data.figure["series"]).len();
    let least = super::limits_chart::plot_block(n).0 + S2;
    let plotted = n > 0 && avail - home_meters::min_height() >= least;
    let meters_h = if plotted {
        home_meters::min_height()
            .max(avail * 0.4)
            .min(avail - least)
    } else {
        avail
    };
    home_meters::draw(
        c,
        f,
        data.bridge.card.weekly,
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
            (meters_y + meters_h + S2, y + h - P),
            &mut drawn,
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
    let mut lines = contract::headline(c).map_or_else(Vec::new, |(s, _)| wrap(&s));
    lines.append(&mut facts);
    for limit in contract::limits(c) {
        if matches!(limit.code.as_str(), "5H" | "7D") {
            // Claude's own windows are in the facts above.
            continue;
        }
        if limit.unknown || limit.group == "Codex" {
            // Codex's percent is in the facts; its pace (or its unknown meter) is said here.
            lines.extend(wrap(&limit.line));
        } else {
            let pace = limit
                .tick
                .map(|t| format!(" · ~{t:.0}% at reset (est.)"))
                .unwrap_or_default();
            lines.extend(wrap(&format!(
                "{} · {:.0}% used{pace}",
                limit.name, limit.used
            )));
        }
    }
    for line in super::limits_chart::text_lines(&c.figure, c.now) {
        lines.extend(wrap(&line));
    }
    if let Some(csr) = contract::csr_row(c) {
        lines.extend(wrap(&format!("{} {}", csr.lead, csr.parts.join(" · "))));
    }
    lines
}
