use super::{fact_rows, figure_facts, figure_text_rows, text, Composition, Open};
use crate::companion::contract;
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
    for (name, gauge) in ["Claude", "Codex", "Gemini"]
        .into_iter()
        .zip(c.bridge.card.weekly)
    {
        let value = gauge.map_or_else(|| "no reading".into(), |g| g.node_label(c.now, |_| true));
        rows.push(format!("{name} · {value}"));
    }
    Some(rows)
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
