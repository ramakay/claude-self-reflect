//! The load balancer in words, for the Bridge page (T1.4): who leads and why, each vendor's
//! meter as a share of its own week, and where the runs went. Every line is built from state the
//! snapshot already holds plus the owner's hand-off setting (`bridge status` prints the same
//! words); nothing here reads a transcript or a command. Three lines plus one per run, so the
//! turns below still fit at 35 x 30.

use std::path::Path;

use super::{BridgeCardSnapshot, BridgeGauge};

/// The Bridge page's load-balancer lines. The first line opens with `Load balancer`.
pub(crate) fn lines(card: &BridgeCardSnapshot, keep: &Path) -> Vec<String> {
    let lead = match card.room_lead_label.as_deref().map(str::trim) {
        Some(label) if !label.is_empty() => format!("Lead: {label}"),
        _ => "Lead: none yet".to_owned(),
    };
    let mut out = vec![format!("Load balancer · {lead}")];
    out.push(match crate::bridge::handoff_config::defaults(keep) {
        Ok(defaults) if defaults.auto_handoff => format!(
            "Auto lead hand-off: on (below floor + {} points)",
            defaults.auto_handoff_margin_pct
        ),
        _ => "Auto lead hand-off: off (setup can turn it on)".to_owned(),
    });
    let meters = [
        meter("Claude", card.weekly[0]),
        meter("Codex", card.weekly[1]),
        match &card.gemini_login {
            Some([why, _]) => format!("Gemini {why}"),
            None => gemini_meter(card.weekly[2], card.gemini_five_hour),
        },
    ];
    out.push(format!("Week left · {}", meters.join(" · ")));
    // Where the runs went: each run on a node, with its lane and state.
    for node in &card.nodes {
        if let Some(run) = &node.run {
            out.push(format!(
                "Run {} went to the {} lane ({}) · {}",
                run.label, run.lane, node.harness, run.state
            ));
        }
    }
    out
}

/// `Claude 58%`: the share of the vendor's own week that is left; a reading older than an
/// hour says so.
fn meter(vendor: &str, gauge: Option<BridgeGauge>) -> String {
    match gauge {
        Some(g) => format!(
            "{vendor} {:.0}%{}",
            (100. - g.percent).clamp(0., 100.),
            if g.stale() { " (old)" } else { "" }
        ),
        None => format!("{vendor} no reading"),
    }
}

/// `Gemini 31% (5h 99%)` when both windows are read; preserves single-window and `no reading`.
fn gemini_meter(week: Option<BridgeGauge>, five_hour: Option<BridgeGauge>) -> String {
    match (week, five_hour) {
        (Some(gw), Some(g5)) => {
            let w = (100. - gw.percent).clamp(0., 100.);
            let f = (100. - g5.percent).clamp(0., 100.);
            let old = if gw.stale() || g5.stale() {
                " (old)"
            } else {
                ""
            };
            format!("Gemini {w:.0}% (5h {f:.0}%){old}")
        }
        (Some(gw), None) => meter("Gemini", Some(gw)),
        (None, Some(g5)) => {
            let f = (100. - g5.percent).clamp(0., 100.);
            let old = if g5.stale() { " (old)" } else { "" };
            format!("Gemini 5h {f:.0}%{old}")
        }
        (None, None) => "Gemini no reading".to_owned(),
    }
}
