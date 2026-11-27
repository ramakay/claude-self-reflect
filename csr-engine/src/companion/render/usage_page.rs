use super::{fact_rows, figure_facts, figure_text_rows, text, Composition, Open};
use crate::companion::contract;

/// The same forecast, model meters and session accounting on a text terminal.
pub(super) fn rows(c: &Composition, cols: usize, open: Open, show_figure: bool) -> Vec<String> {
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
