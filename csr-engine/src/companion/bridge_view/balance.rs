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
    let meters: Vec<String> = ["Claude", "Codex", "Gemini"]
        .into_iter()
        .zip(card.weekly)
        .map(|(vendor, gauge)| meter(vendor, gauge))
        .collect();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn milestone_t1_4_meter_words_are_a_share_of_the_vendors_own_week() {
        let gauge = |percent, age_seconds| {
            Some(BridgeGauge {
                percent,
                age_seconds,
                resets_at: None,
            })
        };
        assert_eq!(meter("Claude", gauge(42., 30.)), "Claude 58%");
        assert_eq!(meter("Codex", gauge(90., 7200.)), "Codex 10% (old)");
        assert_eq!(meter("Gemini", None), "Gemini no reading");
    }
}
