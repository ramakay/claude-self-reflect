//! Vendor parity checks: Codex and agy sessions read the same as Claude sessions without
//! hard-coded "Claude" words or false zeros.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::bridge::item::Provider;
use csr_engine::bridge::team::TeamMember;
use csr_engine::companion::{
    api_credit::{self, Credit, KeyNote},
    bridge_view,
    coach::Reading,
    flight, handed, pages, readings,
    render::{
        instrument::{draw, footer, Batch, Composition, Open},
        observation::{self, ObsCard, PopupAt},
        text,
        theme::Theme,
    },
    threads,
};
use pane_home::*;
use serde_json::{json, Value};

#[test]
fn popups_name_session_vendor_for_codex_and_agy() {
    let confusing = vec![json!({
        "line": "Edited the wrong helper",
        "evidence": "Turn 3: user corrected",
    })];
    for (provider, who) in [
        (Provider::Claude, "Claude"),
        (Provider::Codex, "Codex"),
        (Provider::Agy, "agy"),
    ] {
        let d = observation::detail_for(
            &confusing,
            PopupAt {
                card: ObsCard::Confusing,
                index: 0,
                copied: false,
                note: None,
                scroll: 0,
            },
            provider,
        )
        .unwrap();
        let all = observation::rows(&d, 80).join("\n");
        assert!(all.contains(who));
        if provider != Provider::Claude {
            assert!(!all.contains("Claude"));
        }
    }

    let should_items = vec![
        json!({"kind": "skill", "line": "Run studio checks", "evidence": "Turn 2: repeated"}),
        json!({"kind": "rule", "line": "Keep under 2000 lines", "evidence": "Turn 4: repeated"}),
        json!({"kind": "tool", "line": "Check bridge queue", "evidence": "Turn 5: repeated"}),
    ];
    for (provider, expected_skill, expected_rule, expected_tool) in [
        (
            Provider::Claude,
            ".claude/skills/",
            "CLAUDE.md",
            "Claude can call",
        ),
        (
            Provider::Codex,
            ".agents/skills/",
            "AGENTS.md",
            "Codex can call",
        ),
        (
            Provider::Agy,
            ".agents/skills/",
            "GEMINI.md",
            "agy can call",
        ),
    ] {
        for (idx, needle) in [expected_skill, expected_rule, expected_tool]
            .into_iter()
            .enumerate()
        {
            let d = observation::detail_for(
                &should_items,
                PopupAt {
                    card: ObsCard::ShouldBe,
                    index: idx,
                    copied: false,
                    note: None,
                    scroll: 0,
                },
                provider,
            )
            .unwrap();
            let all = observation::rows(&d, 80).join("\n");
            assert!(all.contains(needle));
            if provider != Provider::Claude {
                assert!(!all.contains("Claude"));
            }
        }
    }

    let handed_told = "Before this compact: turns 1..4 of this session.\nEPISODE INDEX — earlier threads\n- [1d ago] Fix bridge — Done\n";
    let handed_items = vec![json!({
        "sid": "codex:cx-1",
        "text": handed_told,
        "source": "compact",
        "at": 1_800_000_000.,
        "threads": [{"text": "Open thread", "state": "open"}],
        "told_log": [],
    })];
    for (provider, title, cap, earlier, receipt) in [
        (
            Provider::Claude,
            "What CSR told Claude",
            "Claude reads all of this as history, not as tasks.",
            "Earlier threads Claude can look up",
            "Claude can read them back.",
        ),
        (
            Provider::Codex,
            "What CSR told Codex",
            "Codex reads all of this as history, not as tasks.",
            "Earlier threads Codex can look up",
            "Codex can read them back.",
        ),
        (
            Provider::Agy,
            "What CSR told agy",
            "agy reads all of this as history, not as tasks.",
            "Earlier threads agy can look up",
            "agy can read them back.",
        ),
    ] {
        let d = observation::detail_for(
            &handed_items,
            PopupAt {
                card: ObsCard::Handed,
                index: 0,
                copied: false,
                note: None,
                scroll: 0,
            },
            provider,
        )
        .unwrap();
        assert!(d.heading == title, "session-specific pane content");
        let all = observation::rows(&d, 80).join("\n");
        assert!(all.contains(cap));
        assert!(all.contains(earlier));
        assert!(all.contains(receipt));
        let draft = handed::draft_for(&handed_items[0], provider).unwrap();
        assert!(draft.contains(&format!("- {earlier}: 1")));
        if provider != Provider::Claude {
            assert!(!all.contains("Claude"));
        }
    }

    let lost_items = vec![json!({
        "text": "Finish parity tests",
        "origin_sid": "codex:cx-1",
        "facts": {"conv": "cx-1", "asked": "Add parity tests", "stopped": "mid-run"}
    })];
    for (provider, hands_over, enter_label) in [
        (
            Provider::Claude,
            "s types this into Claude, with CSR's notes on it.",
            "enter in Claude Code",
        ),
        (
            Provider::Codex,
            "s types this into Codex, with CSR's notes on it.",
            "enter in Codex",
        ),
        (
            Provider::Agy,
            "s types this into agy, with CSR's notes on it.",
            "enter in agy",
        ),
    ] {
        let d = observation::detail_for(
            &lost_items,
            PopupAt {
                card: ObsCard::Lost,
                index: 0,
                copied: false,
                note: None,
                scroll: 0,
            },
            provider,
        )
        .unwrap();
        let all = observation::rows(&d, 80).join("\n");
        assert!(all.contains(hands_over));
        let keys = observation::footer_keys(Some(&d));
        assert!(
            keys.contains(&("s", enter_label)),
            "missing session prompt shortcut"
        );
        if provider != Provider::Claude {
            assert!(!all.contains("Claude"));
        }
    }
}

#[test]
fn usage_text_views_and_team_vendor_adapt_to_codex_and_agy() {
    // Row 20: api_credit::row_for / rows_for
    let mut missing = Credit {
        left: 25.0,
        amount: Some(100.0),
        week: 10.0,
        key: KeyNote::Missing,
        ..Default::default()
    };
    let mut rejected = missing.clone();
    rejected.key = KeyNote::Rejected("usr".into());
    for (p, who) in [
        (Provider::Claude, "Claude"),
        (Provider::Codex, "Codex"),
        (Provider::Agy, "agy"),
    ] {
        let r1 = missing.row_for(p);
        let r2 = rejected.row_for(p);
        assert!(
            r1.contains(&format!("tell {who}:")),
            "missing key hint names the session vendor"
        );
        assert!(
            r2.contains(&format!("tell {who}:")),
            "rejected key hint names the session vendor"
        );
        if p != Provider::Claude {
            assert!(!r1.contains("Claude"), "missing key hint mentions Claude");
            assert!(!r2.contains("Claude"), "rejected key hint mentions Claude");
        }
        let rows = api_credit::rows_for(Some(&rejected), None, p);
        assert!(rows[0].contains(&format!("tell {who}:")));
    }
    missing.unconfigured = false;

    // Row 21: cache reuse line in usage page (Claude draw path; Codex/agy tested in usage_page::tests)
    {
        let mut c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        c.bridge.card.viewer_provider = Some(Provider::Claude);
        c.figure["cache"] = json!({"reuse_tokens": 1200, "reuse_percent": 75.0});
        let (_pix, m) = draw(
            &c,
            35 * 16,
            40 * 34,
            Theme::Dark,
            Open {
                usage: true,
                ..Open::default()
            },
            false,
        )
        .unwrap();
        let reuse = m
            .text_runs
            .iter()
            .find(|r| r.4.contains("1200 tokens reused"))
            .map(|r| r.4.as_str())
            .unwrap_or("");
        assert!(reuse.contains("Latest Claude reply"));
    }

    // Row 48: threads::lost_asks + lost_rows_for
    let asks_cx = threads::lost_asks(&json!({
        "text": "Check bridge rollout",
        "origin_sid": "codex:019c0000-1111-7000-8000-000000000001",
        "last_seen": NOW,
    }));
    assert!(asks_cx["side"]
        .as_str()
        .unwrap()
        .contains("codex:019c0000-1111-7000-8000-000000000001"));
    let lost_item = json!({"key": "k1", "lost": "k1", "asks": asks_cx, "thread": {}});
    for (p, label, msg) in [
        (Provider::Claude, "Claude Code", "Claude's prompt"),
        (Provider::Codex, "Codex", "Codex's prompt"),
        (Provider::Agy, "agy", "agy's prompt"),
    ] {
        let rows = threads::lost_rows_for(&lost_item, 90, 4, &json!(["k1", true]), p);
        let joined: String = rows.iter().map(|(r, _)| text::plain(r)).collect();
        assert!(joined.contains(label));
        assert!(joined.contains(msg));
        if p != Provider::Claude {
            assert!(!joined.contains("Claude"));
        }
    }

    // Rows 49, 50, 51: pages, flight, readings
    for (p, sid, who) in [
        (Provider::Claude, "sess-1", "Claude"),
        (Provider::Codex, "codex:cx-1", "Codex"),
        (Provider::Agy, "agy:ag-1", "agy"),
    ] {
        let log = pages::page_log_for(&json!({"shifts": [], "total": 0}), p);
        assert!(log["head"]["facts"]
            .as_str()
            .unwrap()
            .contains(&format!("When {who} opens")));
        let coach = readings::coach_section_for(
            &[Reading {
                words: "check".into(),
                read: "checked".into(),
                line: "check".into(),
                when: NOW,
                source: "dream".into(),
            }],
            p,
        );
        assert!(
            coach["title"] == format!("How {who} read you"),
            "session-specific pane content"
        );
        let fl = flight::flight_section_for(
            &json!({
                "agents": [{
                    "id": "a1",
                    "parent": null,
                    "description": "",
                    "type": "research",
                    "model": null,
                    "status": "running",
                    "started": NOW * 1000.,
                    "first_seen": NOW * 1000.,
                    "last_at": NOW * 1000.,
                    "tools": 1,
                    "tokens": 0,
                    "edits": [],
                    "edits_omitted": 0,
                    "overlaps": ["src/lib.rs"],
                    "overlaps_omitted": 0,
                    "last": "done",
                    "last_tool": null,
                    "current_turn": null,
                    "completion": null,
                    "listed": true,
                }],
                "omitted_agents": 0,
            }),
            &Value::Null,
            NOW,
            &[],
            p,
        )
        .unwrap();
        assert!(fl["items"][0]["flag"]
            .as_str()
            .unwrap()
            .contains(&format!("also edited by {who}")));

        let page = pages::page_main(
            &json!({"dreams": [], "repo": "/r"}),
            &json!({
                "id": sid,
                "told": {"at": NOW, "source": "startup", "text": "recap [1m ago]: fix it"},
                "last_session": {"id": "prev", "said": [NOW, "done"]},
                "lost": [],
            }),
            NOW,
            &json!({}),
            None,
        );
        let s_text = serde_json::to_string(&page).unwrap();
        assert!(s_text.contains(&format!("CSR told {who}")));
        assert!(s_text.contains(&format!("{who} last:")));
        let legend = text::plain(&pages::lanes_legend(
            &json!({"id": sid, "gave": {"recalls": [1.0]}}),
            80,
            false,
        ));
        assert!(
            legend.contains(&format!("handed to {who}")),
            "legend names the handoff recipient"
        );
    }

    // Row 39: TeamMember::vendor
    for (prov, expected) in [
        ("claude", "Claude"),
        ("codex", "Codex"),
        ("agy", "agy"),
        ("other", "unknown"),
    ] {
        let m = TeamMember {
            provider: prov.into(),
            ..TeamMember::default()
        };
        assert_eq!(m.vendor(), expected);
    }
}

#[test]
fn vendor_activity_offer_figure_key_and_hooks_match_vendor() {
    // Row 2: active Codex session is NOT empty; empty Codex session stays empty.
    let active = Composition::build(
        &json!({}),
        &json!({"id": "codex:cx-active", "messages": 2}),
        NOW,
    );
    assert!(!active.empty_session);
    assert_eq!(active.dream.state, Batch::Nothing);

    let empty = Composition::build(&json!({}), &json!({"id": "codex:cx-empty"}), NOW);
    assert!(empty.empty_session);
    assert_eq!(empty.dream.state, Batch::Empty);

    // Rows 11 & 19: evaluate_pane_offer and footer i-figure key are Claude-only.
    for (p, expect_figure_key) in [
        (Provider::Claude, true),
        (Provider::Codex, false),
        (Provider::Agy, false),
    ] {
        let mut c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        c.bridge.card.viewer_provider = Some(p);
        c.figure["limits"] =
            json!({"five_hour": {"used_percentage": 95.0, "resets_at": NOW + 300.}});
        if p != Provider::Claude {
            assert!(bridge_view::evaluate_pane_offer(&c, NOW).is_none());
        }
        assert_eq!(footer(&c).contains("i figure"), expect_figure_key, "{p:?}");
    }

    // Row 30: hook drafts name the active vendor's hook events.
    let hook_item = vec![json!({
        "kind": "hook",
        "line": "Run check after tool edits",
        "evidence": "Turn 2: repeated",
    })];
    for (p, expected_event) in [
        (
            Provider::Claude,
            "PreToolUse, PostToolUse, UserPromptSubmit or Stop",
        ),
        (
            Provider::Codex,
            "SessionStart, UserPromptSubmit, PostToolUse, Stop or SessionEnd",
        ),
        (
            Provider::Agy,
            "PreInvocation, UserPromptSubmit, PostToolUse or Stop",
        ),
    ] {
        let d = observation::detail_for(
            &hook_item,
            PopupAt {
                card: ObsCard::ShouldBe,
                index: 0,
                copied: false,
                note: None,
                scroll: 0,
            },
            p,
        )
        .unwrap();
        assert!(d.copy.contains(expected_event));
    }
}
