//! Vendor parity checks: Codex and agy sessions read the same as Claude sessions without
//! hard-coded "Claude" words or false zeros.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::bridge::item::Provider;
use csr_engine::bridge::team::TeamMember;
use csr_engine::companion::{
    breakdown, contract,
    pane::Pane,
    render::{
        instrument::{draw, Composition, Open},
        text,
        theme::Theme,
    },
};
use pane_home::*;
use serde_json::json;

fn plain(pane: &mut Pane, cols: usize, rows: usize) -> String {
    pane.frame(cols, rows, NOW)
        .iter()
        .map(|l| text::plain(l).trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn home_cards_name_codex_and_agy_without_claude_sell_lines() {
    for (sid, expected_sell, expected_rule) in [
        (
            "sess-now",
            "Code changed? CSR warns Claude.",
            "CLAUDE.md rule",
        ),
        (
            "codex:sess-now",
            "Code changed? CSR warns Codex.",
            "AGENTS.md rule",
        ),
        (
            "agy:sess-now",
            "Code changed? CSR warns agy.",
            "GEMINI.md rule",
        ),
    ] {
        // 08-offer draws both the sell lines and an empty/offer Home card.
        let (_home, paths) = state_home("08-offer");
        let mut pane = Pane::new(paths, &args("main", sid, 38, 30));
        pane.pixels = false;
        let out = plain(&mut pane, 38, 30);
        assert!(out.contains(expected_sell), "{sid}: {out}");
        if sid != "sess-now" {
            assert!(
                !out.contains("Code changed? CSR warns Claude."),
                "{sid}: {out}"
            );
        }

        // 02-running has Should-be items; verify rule label adapts per vendor.
        let (_home, paths) = state_home("02-running");
        let mut pane = Pane::new(paths, &args("main", sid, 60, 40));
        pane.pixels = true;
        pane.enable_cards();
        pane.frame(60, 40, NOW);
        let mut comp = Composition::build(&json!({"dreams": []}), &json!({"id": sid}), NOW);
        comp.should_be = vec![json!({"kind": "rule", "line": "Check tests", "evidence": "Turn 2"})];
        comp.bridge.card.viewer_provider = Some(match sid.split(':').next() {
            Some("codex") => Provider::Codex,
            Some("agy") => Provider::Agy,
            _ => Provider::Claude,
        });
        let card = contract::cards(&comp)
            .into_iter()
            .find(|c| c.id == "should_be")
            .unwrap();
        assert!(
            card.lines[0].text.starts_with(expected_rule),
            "{sid}: {:?}",
            card.lines
        );
    }
}

#[test]
fn csr_parts_suppresses_claude_only_rings_for_codex_and_agy() {
    for (provider, expect_claude) in [
        (Provider::Claude, true),
        (Provider::Codex, false),
        (Provider::Agy, false),
    ] {
        let mut c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        c.tally = json!({"by_csr": 3, "payback": 1_800_000.});
        c.csr_cost.share = Some(1.5);
        c.figure["asks"] = json!(2);
        c.bridge.card.viewer_provider = Some(provider);
        let labels: Vec<String> = contract::csr_parts(&c).into_iter().map(|p| p.1).collect();
        if expect_claude {
            assert_eq!(labels.len(), 4, "{provider:?}: {labels:?}");
        } else {
            assert_eq!(labels, ["2 recalls used"], "{provider:?}: {labels:?}");
            assert!(
                labels.iter().all(|l| !l.contains("Claude")),
                "{provider:?}: {labels:?}"
            );
        }
    }
}

#[test]
fn header_ctx_color_falls_back_to_percent_thresholds_for_codex_and_agy() {
    for (provider, sid) in [("codex", "codex:cx-1"), ("agy", "agy:ag-1")] {
        let s = json!({"id": sid});
        let mut c = Composition::build(&json!({}), &s, NOW);
        c.bridge.team = vec![TeamMember {
            name: "work".into(),
            name_source: "thread_name".into(),
            provider: provider.into(),
            session: sid.split(':').nth(1).unwrap().into(),
            role: "peer".into(),
            you: true,
            ctx_percent: Some(90),
            state: "busy".into(),
            ..TeamMember::default()
        }];
        let m = draw(&c, 35 * 16, 29 * 34, Theme::Dark, Open::default(), false)
            .unwrap()
            .1;
        let head = m.cards.iter().find(|card| card.title == "header").unwrap();
        assert!(m.text_runs.iter().any(|r| r.4 == "ctx 90%"));
        assert!(
            !m.text_runs
                .iter()
                .filter(|r| r.3 <= head.top + head.height)
                .any(|r| r.4.contains("Claude")),
            "{provider}: {:?}",
            m.text_runs
        );
    }
}

#[test]
fn breakdown_caption_names_session_vendor() {
    let kept = json!({
        "total": 20_000.,
        "floor": 4_000.,
        "chars": {"text": 8000, "tool": 1000, "you": 500, "csr": 500},
        "turn": {"from": 10_000., "chars": {"text": 8000, "tool": 500, "you": 500, "csr": 500}}
    });
    assert!(
        breakdown::figure_for(&kept, 20_000., 200_000., Provider::Claude)["caption"]
            .as_str()
            .unwrap()
            .contains("Claude ")
    );
    assert!(
        breakdown::figure_for(&kept, 20_000., 200_000., Provider::Codex)["caption"]
            .as_str()
            .unwrap()
            .contains("Codex ")
    );
    assert!(
        breakdown::figure_for(&kept, 20_000., 200_000., Provider::Agy)["caption"]
            .as_str()
            .unwrap()
            .contains("agy ")
    );
}
