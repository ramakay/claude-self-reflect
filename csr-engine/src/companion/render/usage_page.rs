use super::{
    fact_rows, figure_facts, figure_text_rows, panel, single, text, Composition, Open, IW, IX, P,
};
use crate::companion::contract;
use crate::companion::render::{
    home_meters,
    instrument_gfx::*,
    theme::{self, Tokens, S2, S3},
};
use serde_json::{json, Value};

pub(super) fn with_layout(mut figure: Value, rings: &Value, native_window: &Value) -> Value {
    if *rings == true {
        figure["layout"] = json!("rings");
    }
    if figure["ctx"].is_object() && native_window.as_f64().is_some_and(|w| w > 0.) {
        figure["ctx"]["window"] = native_window.clone();
    }
    figure
}

pub(super) fn vendor_rows(c: &Composition) -> Option<Vec<String>> {
    use crate::bridge::item::Provider;
    if c.bridge.card.viewer() == Provider::Claude {
        return None;
    }
    let mut rows = vec!["Context and compaction are available in Claude sessions.".to_string()];
    rows.extend(home_meters::text_lines(c.bridge.card.weekly, c.now));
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
    let cap_y = y + P + theme::row_title_line() + S2;
    let cap_st = sans(theme::row_caption_size(), t.regular);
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
    home_meters::draw(
        c,
        f,
        data.bridge.card.weekly,
        data.now,
        [IX, meters_y, IW, avail],
        t,
    );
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
        if !matches!(limit.code.as_str(), "5H" | "7D" | "codex" | "codex7d")
            && limit.group != "Codex"
        {
            lines.extend(wrap(&format!("{} · {:.0}% used", limit.name, limit.used)));
        }
    }
    if let Some(csr) = contract::csr_row(c) {
        lines.extend(wrap(&format!("{} {}", csr.lead, csr.parts.join(" · "))));
    }
    lines
}
