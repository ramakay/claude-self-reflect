//! Vendor parity checks: Codex and agy sessions read the same as Claude sessions without
//! hard-coded "Claude" words or false zeros.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::bridge::item::Provider;
use csr_engine::bridge::team::TeamMember;
use csr_engine::companion::{
    api_credit::{self, Credit, KeyNote},
    breakdown, bridge_view,
    coach::Reading,
    contract, flight, handed, lost, pages,
    pane::Pane,
    readings,
    render::{
        instrument::{draw, footer, Batch, Composition, Open},
        kitty::set_cell_override,
        observation::{self, ObsCard, PopupAt},
        text,
        theme::Theme,
    },
    same_page,
    session::Session,
    threads,
};
use pane_home::*;
use serde_json::{json, Value};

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
    let max_red_bias = |pix: &tiny_skia::Pixmap, run: &(f32, f32, f32, f32, String)| -> u8 {
        let scale = pix.width() as f32 / 605.0;
        let x0 = ((run.0 * scale - 1.0).max(0.0) as u32).min(pix.width().saturating_sub(1));
        let y0 = ((run.1 * scale - 1.0).max(0.0) as u32).min(pix.height().saturating_sub(1));
        let x1 = ((run.2 * scale + 1.0).ceil() as u32).min(pix.width());
        let y1 = ((run.3 * scale + 1.0).ceil() as u32).min(pix.height());
        let w = pix.width();
        let pixels = pix.pixels();
        let mut max_rb = 0_u8;
        for py in y0..y1 {
            for px in x0..x1 {
                let p = pixels[(py * w + px) as usize];
                max_rb = max_rb.max(p.red().saturating_sub(p.blue()));
            }
        }
        max_rb
    };
    for (provider, sid) in [("codex", "codex:cx-1"), ("agy", "agy:ag-1")] {
        let s = json!({"id": sid});
        let make_comp = |pct: u32| {
            let mut c = Composition::build(&json!({}), &s, NOW);
            c.bridge.team = vec![TeamMember {
                name: "work".into(),
                name_source: "thread_name".into(),
                provider: provider.into(),
                session: sid.split(':').nth(1).unwrap().into(),
                role: "peer".into(),
                you: true,
                ctx_percent: Some(pct),
                state: "busy".into(),
                ..TeamMember::default()
            }];
            c
        };
        let (pix_low, m_low) = draw(
            &make_comp(40),
            35 * 16,
            29 * 34,
            Theme::Dark,
            Open::default(),
            false,
        )
        .unwrap();
        let run_low = m_low.text_runs.iter().find(|r| r.4 == "ctx 40%").unwrap();
        let low_rb = max_red_bias(&pix_low, run_low);

        let (pix_high, m_high) = draw(
            &make_comp(90),
            35 * 16,
            29 * 34,
            Theme::Dark,
            Open::default(),
            false,
        )
        .unwrap();
        let head = m_high
            .cards
            .iter()
            .find(|card| card.title == "header")
            .unwrap();
        let run_high = m_high.text_runs.iter().find(|r| r.4 == "ctx 90%").unwrap();
        let high_rb = max_red_bias(&pix_high, run_high);
        assert!(
            high_rb >= 40 && low_rb <= 25,
            "{provider}: expected 90% risk tint (r-b={high_rb}) vs 40% quiet (r-b={low_rb})"
        );
        assert!(
            !m_high
                .text_runs
                .iter()
                .filter(|r| r.3 <= head.top + head.height)
                .any(|r| r.4.contains("Claude")),
            "{provider}: {:?}",
            m_high.text_runs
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
        assert!(all.contains(who), "{provider:?}: {all}");
        if provider != Provider::Claude {
            assert!(!all.contains("Claude"), "{provider:?}: {all}");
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
            assert!(all.contains(needle), "{provider:?} idx={idx}: {all}");
            if provider != Provider::Claude {
                assert!(!all.contains("Claude"), "{provider:?} idx={idx}: {all}");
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
        assert_eq!(d.heading, title);
        let all = observation::rows(&d, 80).join("\n");
        assert!(all.contains(cap), "{provider:?}: {all}");
        assert!(all.contains(earlier), "{provider:?}: {all}");
        assert!(all.contains(receipt), "{provider:?}: {all}");
        let draft = handed::draft_for(&handed_items[0], provider).unwrap();
        assert!(
            draft.contains(&format!("- {earlier}: 1")),
            "{provider:?}: {draft}"
        );
        if provider != Provider::Claude {
            assert!(!all.contains("Claude"), "{provider:?}: {all}");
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
        assert!(all.contains(hands_over), "{provider:?}: {all}");
        let keys = observation::footer_keys(Some(&d));
        assert!(keys.contains(&("s", enter_label)), "{provider:?}: {keys:?}");
        if provider != Provider::Claude {
            assert!(!all.contains("Claude"), "{provider:?}: {all}");
        }
    }
}

#[test]
fn lost_and_same_page_text_and_sprite_adapt_to_vendor() {
    for (sid, expected_stop, expected_next) in [
        (
            "codex:cx-9",
            "Cut off before Codex finished answering:",
            "Codex's prompt",
        ),
        (
            "agy:ag-9",
            "Cut off before agy finished answering:",
            "agy's prompt",
        ),
    ] {
        let mut prev = Session::new(sid);
        prev.data = json!({
            "id": sid,
            "typed": [[200.0, "please finish this"]],
            "turn_end": 100.0,
        });
        let th = lost::stopped_at(&prev).unwrap();
        assert!(th.text.contains(expected_stop), "{sid}: {}", th.text);
        assert!(!th.text.contains("Claude"), "{sid}: {}", th.text);

        let cards = same_page::card(
            &json!({
                "dreams": [{
                    "session": sid,
                    "at": 100.0,
                    "same_page": {
                        "asks": 2,
                        "missed": 1,
                        "unclear": 0,
                        "line": "Codex missed one check",
                        "misses": [{"turn": 2, "ask": "Run tests", "miss": "Skipped one"}],
                        "intents": ["Run tests"],
                        "next": "",
                    },
                }]
            }),
            &json!({"id": sid}),
            vec![],
        );
        let next = cards[0]["next"].as_str().unwrap();
        assert!(next.contains(expected_next), "{sid}: {next}");
        assert!(!next.contains("Claude"), "{sid}: {next}");
    }

    // Row 10: clay Claude sprite is drawn on Claude sessions, omitted on Codex and agy sessions.
    let sp_item = json!({
        "same_page": true,
        "mood": "calm",
        "numbers": "2 asks · 0 missed",
        "words": "On the same page",
        "line": "On the same page",
    });
    let mut title_xs = Vec::new();
    for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
        let mut c = Composition::build(&json!({}), &json!({"id": "s"}), NOW);
        c.bridge.card.viewer_provider = Some(provider);
        c.confusing = vec![sp_item.clone()];
        let (_pix, m) = draw(&c, 35 * 16, 40 * 34, Theme::Dark, Open::default(), false).unwrap();
        let sp_run = m
            .text_runs
            .iter()
            .find(|r| r.4 == same_page::TITLE)
            .unwrap_or_else(|| panic!("Same page? title missing for {provider:?}"));
        title_xs.push(sp_run.0);
    }
    assert!(
        title_xs[1] < title_xs[0] && title_xs[2] == title_xs[1],
        "expected Codex/agy Same page? title without sprite offset: {title_xs:?}"
    );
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
        assert!(r1.contains(&format!("tell {who}:")), "{p:?}: {r1}");
        assert!(r2.contains(&format!("tell {who}:")), "{p:?}: {r2}");
        if p != Provider::Claude {
            assert!(!r1.contains("Claude"), "{p:?}: {r1}");
            assert!(!r2.contains("Claude"), "{p:?}: {r2}");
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
        assert!(reuse.contains("Latest Claude reply"), "{reuse}");
    }

    // Row 48: threads::lost_asks + lost_rows_for
    let asks_cx = threads::lost_asks(&json!({
        "text": "Check bridge rollout",
        "origin_sid": "codex:019c0000-1111-7000-8000-000000000001",
        "last_seen": NOW,
    }));
    assert!(
        asks_cx["side"]
            .as_str()
            .unwrap()
            .contains("codex:019c0000-1111-7000-8000-000000000001"),
        "{asks_cx}"
    );
    let lost_item = json!({"key": "k1", "lost": "k1", "asks": asks_cx, "thread": {}});
    for (p, label, msg) in [
        (Provider::Claude, "Claude Code", "Claude's prompt"),
        (Provider::Codex, "Codex", "Codex's prompt"),
        (Provider::Agy, "agy", "agy's prompt"),
    ] {
        let rows = threads::lost_rows_for(&lost_item, 90, 4, &json!(["k1", true]), p);
        let joined: String = rows.iter().map(|(r, _)| text::plain(r)).collect();
        assert!(joined.contains(label), "{p:?}: {joined}");
        assert!(joined.contains(msg), "{p:?}: {joined}");
        if p != Provider::Claude {
            assert!(!joined.contains("Claude"), "{p:?}: {joined}");
        }
    }

    // Rows 49, 50, 51: pages, flight, readings
    for (p, sid, who) in [
        (Provider::Claude, "sess-1", "Claude"),
        (Provider::Codex, "codex:cx-1", "Codex"),
        (Provider::Agy, "agy:ag-1", "agy"),
    ] {
        let log = pages::page_log_for(&json!({"shifts": [], "total": 0}), p);
        assert!(
            log["head"]["facts"]
                .as_str()
                .unwrap()
                .contains(&format!("When {who} opens")),
            "{log}"
        );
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
        assert_eq!(coach["title"], format!("How {who} read you"));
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
        assert!(s_text.contains(&format!("CSR told {who}")), "{s_text}");
        assert!(s_text.contains(&format!("{who} last:")), "{s_text}");
        let legend = text::plain(&pages::lanes_legend(
            &json!({"id": sid, "gave": {"recalls": [1.0]}}),
            80,
            false,
        ));
        assert!(legend.contains(&format!("handed to {who}")), "{legend}");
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
        assert!(d.copy.contains(expected_event), "{p:?}: {}", d.copy);
    }
}

#[test]
fn live_pane_handoff_offer_is_gated_to_claude_sessions() {
    let git_dir = tempfile::tempdir().unwrap();
    let mut git = std::process::Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            git.env_remove(&k);
        }
    }
    assert!(git
        .args(["init", "-q"])
        .arg(git_dir.path())
        .status()
        .unwrap()
        .success());
    let repo = git_dir.path().canonicalize().unwrap();
    let (_home, paths) = owner_home();
    csr_engine::bridge::scope::set_enabled(
        &paths.keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let (room, worktree) = csr_engine::bridge::scope::resolve_room(
        &repo,
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .unwrap();
    let store = csr_engine::bridge::store::BridgeStore::open(
        &csr_engine::bridge::store::default_path(&paths.keep),
    )
    .unwrap();
    for (provider, sid) in [
        (Provider::Claude, "sess-now"),
        (Provider::Codex, "cx-offer"),
        (Provider::Agy, "ag-offer"),
    ] {
        csr_engine::bridge::store::explicit_join(
            &store,
            &room,
            &csr_engine::bridge::item::Origin {
                provider,
                session: sid.into(),
                worktree: worktree.clone(),
            },
            None,
            NOW - 120.,
        )
        .unwrap();
    }
    std::fs::write(paths.keep.join("model-limits.json"), r#"{"on": true}"#).unwrap();
    std::fs::write(
        paths.keep.join("claude-usage.json"),
        json!({
            "at": NOW - 60.,
            "scoped": [{
                "model": "Fable",
                "used": 100.0,
                "resets": NOW + 86400.,
                "of_week": 50.0,
                "allowance": 50.0
            }]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        paths.keep.join("agy-usage.json"),
        json!({
            "at": NOW - 60.,
            "groups": [{
                "name": "Gemini Models",
                "models": ["Gemini 4 Neon"],
                "buckets": [{"window": "weekly", "left": 0.85, "resets": NOW + 86400.}]
            }]
        })
        .to_string(),
    )
    .unwrap();

    set_cell_override(Some((26, 58)));
    for (sid, expect_offer) in [
        ("sess-now", true),
        ("codex:cx-offer", false),
        ("agy:ag-offer", false),
    ] {
        let mut a = args("main", sid, 35, 30);
        a.repo = repo.clone();
        let mut pane = Pane::new(paths.clone(), &a);
        pane.pixels = true;
        pane.enable_cards();
        pane.frame(35, 30, NOW);
        let m = pane.instrument_metrics.as_ref().expect("main metrics");
        let has_offer = m
            .text_runs
            .iter()
            .any(|r| r.4.contains("Handoff needs you"));
        assert_eq!(
            has_offer, expect_offer,
            "{sid}: unexpected offer state: {:?}",
            m.text_runs
        );
        if !expect_offer {
            assert!(
                !m.text_runs
                    .iter()
                    .any(|r| r.4.contains("Fable weekly at 100%")),
                "{sid}: {:?}",
                m.text_runs
            );
        }
    }
    set_cell_override(None);
}

#[test]
fn commits_page_open_row_names_session_vendor() {
    let data = json!({
        "total": 1,
        "shifts": [{
            "date": "2026-12-06",
            "oid": "abcdef1234567",
            "file": "src/lib.rs",
            "symbol": "foo",
            "verb": "changed",
            "subject": "Update foo",
        }],
    });
    for (p, who) in [
        (Provider::Claude, "Claude"),
        (Provider::Codex, "Codex"),
        (Provider::Agy, "agy"),
    ] {
        let page = pages::page_log_for(&data, p);
        let lines = pages::draw_page(&page, 80, 30, &json!({"open": "commit:abcdef1234567"}));
        let rendered: String = lines
            .rows
            .iter()
            .map(|r| text::plain(r))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rendered.contains(&format!(
                "When {who} opens one of these files, CSR gives it a Heads up."
            )),
            "{p:?}: {rendered}"
        );
        assert!(
            rendered.contains(&format!("↳ click again → {who}'s prompt")),
            "{p:?}: {rendered}"
        );
        if p != Provider::Claude {
            assert!(!rendered.contains("Claude"), "{p:?}: {rendered}");
        }
    }
}
