//! 10.1.3 T3.3 to T3.5 on the picture: the usage page at the live pane's size (35 x 30 cells).
use super::*;

/// A 35 x 30 pane's picture: 16 px a column, 34 px a row, less the legend row.
const LIVE: (u32, u32) = (35 * 16, 29 * 34);

fn words(m: &Metrics) -> String {
    m.text_runs
        .iter()
        .map(|r| r.4.as_str())
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The dashboard with Codex unknown and agy's Gemini week read, and every vendor's week.
fn vendors_composition() -> Composition {
    let mut c = dash_composition("ok");
    c.codex_week = Value::Null;
    c.figure["vendors"] = json!([
        {"vendor": "Codex", "kind": "codex:weekly", "code": "CX", "name": "Codex weekly",
         "known": false, "used": null, "at": c.now - 2. * 86400., "sev": "quiet",
         "line": "meter unknown · last read 2d 0h ago"},
    ]);
    let start = c.now - 2. * 86400.;
    c.figure["series"] = json!([
        {"vendor": "Claude", "start": start, "resets": start + 604800., "used": 45., "seen": 9,
         "at_reset": 71., "points": [[start + 3600., 5.], [c.now - 3600., 44.]]},
        {"vendor": "Gemini", "start": start - 86400., "resets": start + 518400., "used": 48.,
         "seen": 1, "at_reset": 96., "points": []},
    ]);
    c
}

#[test]
fn milestone_t3_3_the_usage_page_says_codex_is_unknown_not_zero_at_the_live_size() {
    let c = vendors_composition();
    let (_, m) = draw(&c, LIVE.0, LIVE.1, Theme::Dark, usage(false), false).expect("draws");
    let d = m.dash.as_ref().expect("the dashboard");
    assert!(d.limits.iter().any(|l| l.code == "CX"), "{:?}", d.limits);
    let all = words(&m);
    // The column says it: "?" over an empty column (its sentence is in the text rows only).
    assert!(all.contains("? | Codex"), "{all}");
    assert!(!all.contains("Codex 7D 0%"), "{all}");
}

#[test]
fn milestone_t3_4_the_forecast_plot_draws_each_vendor_to_its_reset() {
    let c = vendors_composition();
    // A tall pane has the room under the rows.
    let (_, m) = draw(&c, 560, 1600, Theme::Dark, usage(false), false).expect("draws");
    let d = m.dash.as_ref().expect("the dashboard");
    assert_eq!(
        d.forecast,
        ["Claude → 71%*", "Gemini → 96%* · 1 reading"],
        "{}",
        words(&m)
    );
    let all = words(&m);
    assert!(all.contains("Each vendor's week, to its reset"), "{all}");
    assert!(all.contains("resets by"), "{all}");
    assert!(all.contains("now"), "{all}");
}

#[test]
fn milestone_t3_4_a_codex_sessions_usage_page_plots_every_vendor_and_says_it_in_words() {
    let mut c = vendors_composition();
    c.bridge.card.viewer_provider = Some(crate::bridge::item::Provider::Codex);
    let (_, m) = draw(&c, LIVE.0, LIVE.1, Theme::Dark, usage(false), false).expect("draws");
    let all = words(&m);
    assert!(all.contains("Weekly limits"), "{all}");
    assert!(all.contains("Each vendor's week, to its reset"), "{all}");
    assert!(all.contains("Gemini → 96%* · 1 reading"), "{all}");
    assert!(all.contains("after now: * estimate"), "{all}");
    let rows = text_rows(&c, 60, 80, usage(false)).join("\n");
    assert!(
        rows.contains("Forecast · Claude 45% now → 71%* at its reset"),
        "{rows}"
    );
    // The `*` carries its footnote on the text page too.
    assert!(rows.contains("* Estimate."), "{rows}");
    assert!(rows.contains("Forecast · Gemini 48% now"), "{rows}");
    // With no series the meters keep the whole card: nothing is plotted, nothing left blank.
    c.figure["series"] = json!([]);
    let (_, m) = draw(&c, LIVE.0, LIVE.1, Theme::Dark, usage(false), false).expect("draws");
    assert!(!words(&m).contains("Each vendor's week"));
}

#[test]
fn usage_shows_credit_and_monthly_spend_for_claude_and_codex_in_text_and_picture() {
    use crate::bridge::item::Provider;
    use crate::companion::api_credit::Monthly;
    let mut c = vendors_composition();
    c.credit = Some(credit_of(12.34, 0., 0, 0.));
    c.monthly_api = Some(Monthly {
        spend: Some(56.78),
        tier_cap: Some(123.45),
        configured_cap: false,
        configured_tier: None,
        configured_auto_reload: None,
        reset: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
        has_report: true,
        ledger_estimate: false,
        stale: None,
    });
    c.figure["cache"]["reuse_percent"] = json!(87.);
    c.figure["cache"]["reuse_tokens"] = json!(30000);
    for provider in [Provider::Claude, Provider::Codex] {
        c.bridge.card.viewer_provider = Some(provider);
        let rows = text_rows(&c, 64, 80, usage(false)).join("\n");
        let (_, picture) = draw(&c, 560, 1600, Theme::Dark, usage(false), false).expect("draws");
        if provider == Provider::Claude {
            // The Usage card: the API lanes block holds the credit; the month and the tier cap
            // are its detail, which a tap on the block shows.
            let card = words(&picture);
            assert!(card.contains("$12.34 left"), "{card}");
            assert!(!card.contains("tier cap"), "{card}");
            assert!(card.contains("30000 tokens reused (87%)"), "{card}");
            let detail = picture
                .cuts
                .iter()
                .find(|cut| cut.title == "API lanes")
                .map(|cut| cut.full.clone())
                .unwrap_or_default();
            assert!(detail.contains("API month $56.78 spent"), "{detail}");
            assert!(detail.contains("$123.45 tier cap"), "{detail}");
        }
        if provider == Provider::Claude {
            // The text rows match the card: the API lanes block, no month or tier cap.
            assert!(rows.contains("API lanes $12.34 left"), "{rows}");
            assert!(!rows.contains("tier cap"), "{rows}");
            assert!(rows.contains("30000 tokens reused (87%)"), "{rows}");
            continue;
        }
        // A Codex or agy session's page says the API lanes in the same words as the card: the
        // block's title, legend and figures; the month and the tier cap stay on the Claude
        // card's tap.
        for output in [rows, words(&picture)] {
            assert!(output.contains("API lanes $12.34 left"), "{output}");
            assert!(!output.contains("API credit"), "{output}");
            assert!(!output.contains("tier cap"), "{output}");
        }
    }
}

#[test]
fn milestone_t3_5_the_self_reflect_row_is_a_tap_through_on_the_usage_page() {
    let c = vendors_composition();
    for (w, h) in [LIVE, (560, 1600)] {
        let (_, m) = draw(&c, w, h, Theme::Dark, usage(false), false).expect("draws");
        let cut = m
            .cuts
            .iter()
            .find(|cut| cut.title == crate::companion::csr_use::TITLE)
            .unwrap_or_else(|| panic!("{w}x{h}: no tap on the Self-Reflect row: {}", words(&m)));
        // It opens "What Self-Reflect used", not "What CSR told Claude".
        assert!(!cut.handed);
    }
}

#[test]
fn milestone_t3_5_the_usage_popup_draws_its_roles_at_the_live_size() {
    let mut c = vendors_composition();
    c.csr_cost.uses = json!({
        "activity": {"looks":{"latest":204,"previous":192,"change":12}, "usage_recorded":42,
                     "dreams":{"latest":12,"previous":null,"change":null}},
        "lost_found": {"latest":11,"previous":4,"change":7},
        "dreamer": {"claude": {"looks": 204, "look_usage": 42}, "neon": {"looks": 0, "look_usage": 0}},
        "compactions": {"count": 0}, "narratives": [], "lookups": [], "routed": [],
        "injections": {"recap": {"count": 1, "bytes": 2400}, "memory": {"count": 0, "bytes": 0}},
    });
    c.more = vec![
        json!({"title": crate::companion::csr_use::TITLE, "line": "Self-Reflect this session"}),
    ];
    let open = Open {
        popup: Some(PopupAt {
            card: ObsCard::More,
            index: 0,
            copied: false,
            note: None,
            scroll: 0,
        }),
        ..usage(false)
    };
    for (w, h) in [LIVE, (35 * 16, 19 * 34)] {
        let (_, m) = draw(&c, w, h, Theme::Dark, open, false).expect("draws");
        let all = words(&m);
        for want in [
            crate::companion::csr_use::TITLE,
            "Dreamer",
            "42/204",
            "Pane runner",
            "primary role",
        ] {
            assert!(all.contains(want), "{want:?} not drawn at {w}x{h}: {all}");
        }
    }
}

/// The tap-through's picture for the record: `CSR_SHOTS_DIR=<dir> cargo test --lib -- --ignored
/// usage_popup_shots` writes it at the live size, a page down too, with this week's B1 figures.
#[test]
#[ignore]
fn usage_popup_shots() {
    let Some(dir) = std::env::var_os("CSR_SHOTS_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    let mut c = vendors_composition();
    c.csr_cost.uses = json!({
        "dreamer": {"claude": {"looks": 204, "called": 0},
                    "neon": {"looks": 51, "dreams": 12, "called": 51,
                             "tokens": {"fresh": 1_025_767, "cached": 273_696, "out": 380_491}}},
        "compactions": {"count": 16, "by": {"ceiling": 10, "unattended": 4, "countdown": 2},
                        "ctx_before": 4_634_303., "recorded": 0},
        "narratives": [
            {"site": "story", "calls": 17, "tokens": {"fresh": 361_271, "cached": 16_035, "out": 20_489}},
            {"site": "briefing", "calls": 2, "tokens": {"fresh": 29_083, "cached": 1_298, "out": 4_199}}],
        "injections": {"recap": {"count": 23, "bytes": 42_616},
                       "memory": {"count": 20, "bytes": 27_891}, "partial": false},
        "lookups": [{"phase": "mcp_search", "items": 208, "sessions": 9},
                    {"phase": "prompt_submit", "items": 87, "sessions": 14}],
        "routed": [
            {"lane": "neon", "vendor": "Gemini", "runs": 32, "models": ["gemini-pro-orchestrator-neon"],
             "tokens": {"fresh": 27_600_000, "cached": 580_000_000, "out": 900_000},
             "high": {"fresh": 67_400_000, "cached": 1_180_000_000, "out": 2_100_000}, "unread": 0},
            {"lane": "sol", "vendor": "Codex", "runs": 51, "models": ["gpt-6.2-sol"],
             "tokens": {"fresh": 8_041_170, "cached": 529_044_096, "out": 1_418_454}, "unread": 0}],
    });
    c.csr_cost.share = Some(0.003);
    c.more = vec![
        json!({"title": crate::companion::csr_use::TITLE, "line": "Self-Reflect this session"}),
    ];
    std::fs::create_dir_all(&dir).unwrap();
    for (name, scroll) in [("usage-popup-35x30", 0), ("usage-popup-35x30-scrolled", 12)] {
        let open = Open {
            popup: Some(PopupAt {
                card: ObsCard::More,
                index: 0,
                copied: false,
                note: None,
                scroll,
            }),
            ..usage(false)
        };
        let (pm, m) = draw(&c, LIVE.0, LIVE.1, Theme::Dark, open, false).expect("draws");
        std::fs::write(
            dir.join(format!("{name}.png")),
            crate::companion::render::raster::png(&pm).unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join(format!("{name}.txt")), words(&m)).unwrap();
    }
}

#[test]
fn the_usage_card_has_no_pace_sentences_and_one_needs_you_strip_with_actions() {
    use crate::companion::api_credit::KeyNote;
    let mut c = vendors_composition();
    // Two days of credit left and a rejected admin key: two items, the credit first.
    let mut credit = credit_of(10., 35., 0, 0.);
    credit.key = KeyNote::Rejected("usr".into());
    c.credit = Some(credit);
    for (w, h) in [LIVE, (35 * 16, 19 * 34), (560, 1600)] {
        let (_, m) = draw(&c, w, h, Theme::Dark, usage(false), false).expect("draws");
        let card = words(&m);
        for banned in [
            "On pace",
            "Admin key",
            "auto-reload",
            "lasts",
            "\u{2264}",
            "ends in",
        ] {
            assert!(!card.contains(banned), "a banned word is on the card");
        }
        let d = m.dash.expect("a dashboard");
        assert_eq!(d.needs_you.len(), 2, "two items");
        assert!(
            d.needs_you[0].starts_with("API credit runs out in 2 d."),
            "the credit item is first"
        );
        assert!(
            d.needs_you[1].starts_with("Anthropic rejected the admin key."),
            "the admin key item is second"
        );
        assert!(
            d.needs_you
                .iter()
                .all(|i| i.contains("Run:") || i.contains("run:") || i.contains("Tell Claude:")),
            "every item has its action"
        );
        assert!(
            d.rows_bottom <= d.card_bottom + 0.5,
            "the strip is inside the card"
        );
    }
}
