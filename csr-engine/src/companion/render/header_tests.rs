//! Release bar T1.6: the header names the pane's session and its context on every page.
use super::super::instrument::{draw, Composition, Metrics, Open};
use super::super::theme::Theme;
use crate::bridge::team::TeamMember;
use crate::companion::bridge_view::attach_team;
use crate::companion::paths::Paths;
use serde_json::json;

const SID: &str = "4c1d2b7e-0000-4000-8000-00000000a1b2";
const NAME: &str = "anukriti-campaigns-88";

/// A home whose Claude Code session registry names `SID`.
fn home() -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().unwrap();
    let sessions = dir.path().join(".claude/sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("4242.json"),
        json!({"pid": 4242, "sessionId": SID, "name": NAME, "status": "busy"}).to_string(),
    )
    .unwrap();
    let paths = Paths::new(dir.path().to_owned());
    (dir, paths)
}

fn composition(paths: &Paths, tokens: Option<f64>, room: bool) -> Composition {
    let s = json!({"id": SID});
    let mut c = Composition::build(&json!({}), &s, 1_800_000_000.);
    if let Some(tokens) = tokens {
        c.figure["ctx"] = json!({"tokens": tokens, "size": 200000.});
    }
    if room {
        c.bridge.enabled = true;
        c.bridge.room = Some("room".into());
        c.bridge.team = vec![
            TeamMember {
                name: "astra-01a2".into(),
                name_source: "thread_name".into(),
                provider: "codex".into(),
                session: "01a22d07-d1f6-76e2-bf7d-2da41682925c".into(),
                role: "lead".into(),
                state: "idle".into(),
                ..TeamMember::default()
            },
            TeamMember {
                name: "claude-4c1d".into(),
                name_source: "fallback".into(),
                provider: "claude".into(),
                session: SID.into(),
                role: "peer".into(),
                you: true,
                state: "busy".into(),
                ..TeamMember::default()
            },
        ];
    }
    attach_team(&mut c, paths, SID, &s);
    c
}

fn frame(c: &Composition, open: Open) -> Metrics {
    draw(c, 35 * 16, 29 * 34, Theme::Dark, open, false)
        .expect("the instrument drew")
        .1
}

#[test]
fn narrow_header_keeps_whole_counts_beside_a_long_lead_title() {
    use super::super::bridge_card::node_subline;
    use crate::companion::bridge_view::{BridgeLane, BridgeNode};

    let (_dir, paths) = home();
    let mut c = composition(&paths, Some(124_000.), true);
    let lead = c.bridge.team.iter_mut().find(|m| m.is_lead()).unwrap();
    lead.name = "Assess the earlier handoff and plan the next release ".repeat(3);
    c.bridge.team.push(TeamMember {
        name: "Previous handoff lead".into(),
        provider: "codex".into(),
        session: "previous-lead".into(),
        role: "peer".into(),
        ..TeamMember::default()
    });
    c.bridge.card.nodes.push(BridgeNode {
        lane: BridgeLane::Codex,
        sessions: vec!["worker".into()],
        ..BridgeNode::default()
    });
    c.bridge.card.waiting_rows = vec![0];
    let m = frame(&c, Open::default());
    let w = words(&m);
    let row = w.iter().find(|r| r.starts_with("lead ")).unwrap();
    assert!(
        row.starts_with("lead Assess the earlier handoff")
            && row.ends_with("… · Codex 1 · 2 peers"),
        "{row}"
    );
    assert!(w.iter().any(|r| r == NAME), "{w:?}");
    assert!(!row.contains("Previous handoff lead"), "{row}");
    assert!(w.iter().any(|r| r == " · 1 ask"), "{w:?}");
    header_on_top(&m, "narrow header");

    let viewer = BridgeNode {
        is_self: true,
        ..BridgeNode::default()
    };
    assert_eq!(
        node_subline(&c.bridge, &viewer, false, false),
        "viewed session"
    );
    c.bridge.team.retain(|member| !member.is_lead());
    assert_eq!(
        node_subline(&c.bridge, &viewer, false, false),
        "this session"
    );
}

#[test]
fn codex_masthead_uses_the_current_thread_title_even_with_another_lead() {
    let (_dir, paths) = home();
    std::fs::create_dir_all(paths.home.join(".codex")).unwrap();
    let index = paths.home.join(".codex/session_index.jsonl");
    let sid = "codex:01a22d07-d1f6-76e2-bf7d-2da41682925c";
    let id = crate::bridge::team::bare(sid);
    let s = json!({"id": sid});
    for title in ["Plan the handoff", "Review the merged handoff"] {
        std::fs::write(&index, json!({"id": id, "thread_name": title}).to_string()).unwrap();
        let mut c = Composition::build(&json!({}), &s, 1_800_000_000.);
        c.bridge.enabled = true;
        c.bridge.team = vec![TeamMember {
            name: "Previous lead".into(),
            provider: "claude".into(),
            session: SID.into(),
            role: "lead".into(),
            ..TeamMember::default()
        }];
        attach_team(&mut c, &paths, sid, &s);
        let viewer = c.bridge.team.iter().find(|m| m.you).unwrap();
        assert_eq!(viewer.provider, "codex");
        assert_eq!(viewer.name, title);
        assert!(words(&frame(&c, Open::default()))
            .iter()
            .any(|r| r == title));
    }
}

fn words(m: &Metrics) -> Vec<String> {
    m.text_runs.iter().map(|r| r.4.clone()).collect()
}

/// The header is the top card and nothing else starts inside it.
fn header_on_top(m: &Metrics, what: &str) {
    let head = m
        .cards
        .iter()
        .find(|c| c.title == "header")
        .unwrap_or_else(|| panic!("{what}: no header card in {:?}", m.cards));
    for card in m.cards.iter().filter(|c| c.title != "header") {
        assert!(
            card.top >= head.top + head.height,
            "{what}: {} at {} starts inside the header ({}..{})",
            card.title,
            card.top,
            head.top,
            head.top + head.height
        );
    }
}

#[test]
fn milestone_t1_6_header_names_session_and_ctx() {
    let (_dir, paths) = home();
    let pages = [
        ("home", Open::default()),
        (
            "bridge",
            Open {
                bridge: true,
                ..Open::default()
            },
        ),
        (
            "usage",
            Open {
                usage: true,
                ..Open::default()
            },
        ),
    ];
    for room in [false, true] {
        let c = composition(&paths, Some(124_000.), room);
        let me = c
            .bridge
            .team
            .iter()
            .find(|m| m.you)
            .expect("you are in the team");
        assert_eq!(me.name, NAME, "the registry names this session");
        assert_eq!(me.ctx_percent, Some(62));
        for (page, open) in pages {
            let what = format!("{page} room={room}");
            let m = frame(&c, open);
            let w = words(&m);
            assert!(w.iter().any(|r| r == NAME), "{what}: no name in {w:?}");
            assert!(w.iter().any(|r| r == "ctx 62%"), "{what}: no ctx in {w:?}");
            header_on_top(&m, &what);
            let team_row = w
                .iter()
                .any(|r| r.starts_with("lead astra-01a2 \u{b7} Claude 0"));
            assert_eq!(
                team_row, room,
                "{what}: the team row shows only in a room: {w:?}"
            );
        }
    }
    // A short pane has no height to spare: one line inside the top margin, every page.
    let c = composition(&paths, Some(124_000.), true);
    for (page, open) in pages {
        let m = draw(&c, 35 * 16, 15 * 34, Theme::Light, open, false)
            .expect("the instrument drew")
            .1;
        let w = words(&m);
        assert!(w.iter().any(|r| r == NAME), "short {page}: {w:?}");
        assert!(w.iter().any(|r| r == "ctx 62%"), "short {page}: {w:?}");
        header_on_top(&m, &format!("short {page}"));
        let first = m
            .cards
            .iter()
            .filter(|c| c.title != "header")
            .map(|c| c.top);
        assert!(
            first.fold(f32::MAX, f32::min) >= 16.,
            "short {page}: cards moved"
        );
    }
    // No reading yet: `ctx --`, never 0%.
    let c = composition(&paths, None, false);
    for (page, open) in pages {
        let w = words(&frame(&c, open));
        assert!(w.iter().any(|r| r == "ctx --"), "{page}: {w:?}");
        assert!(!w.iter().any(|r| r == "ctx 0%"), "{page}: {w:?}");
    }
}

fn dream_named_composition(with_dream_names: bool) -> (tempfile::TempDir, Composition) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().to_owned());
    let lead_sid = "01a22d07-d1f6-76e2-bf7d-2da41682925c";
    let peer_sid = SID;
    if with_dream_names {
        crate::bridge::team::write_dream_name(
            &paths.keep,
            peer_sid,
            "Masthead name research",
            1_800_000_000.,
        )
        .unwrap();
        crate::bridge::team::write_dream_name(
            &paths.keep,
            lead_sid,
            "Release 10.1.4 lead",
            1_800_000_000.,
        )
        .unwrap();
    }
    let s = json!({"id": peer_sid});
    let mut c = Composition::build(&json!({}), &s, 1_800_000_000.);
    c.figure["ctx"] = json!({"tokens": 124_000., "size": 200_000.});
    c.bridge.enabled = true;
    c.bridge.room = Some("room".into());
    let (lead_name, lead_src) = crate::bridge::team::name_of(
        &paths.home,
        crate::bridge::item::Provider::Codex,
        lead_sid,
        Default::default(),
    );
    let (me_name, me_src) = crate::bridge::team::name_of(
        &paths.home,
        crate::bridge::item::Provider::Claude,
        peer_sid,
        Default::default(),
    );
    c.bridge.team = vec![
        TeamMember {
            name: lead_name,
            name_source: lead_src.into(),
            provider: "codex".into(),
            model: "Astra".into(),
            session: lead_sid.into(),
            role: "lead".into(),
            state: "idle".into(),
            ..TeamMember::default()
        },
        TeamMember {
            name: me_name,
            name_source: me_src.into(),
            provider: "claude".into(),
            model: "Opus".into(),
            session: peer_sid.into(),
            role: "peer".into(),
            you: true,
            ctx_percent: Some(62),
            state: "busy".into(),
            ..TeamMember::default()
        },
    ];
    attach_team(&mut c, &paths, peer_sid, &s);
    (dir, c)
}

#[test]
fn row_two_counts_workers_by_vendor_and_no_session_twice() {
    use super::{counts, Counts};
    use crate::bridge::team::RunRef;
    let (_dir, paths) = home();
    let mut c = composition(&paths, Some(124_000.), true);
    let run = |label: &str| {
        Some(RunRef {
            id: "r1".into(),
            label: label.into(),
            lane: "lane".into(),
            task_item: None,
        })
    };
    // The roster: you (Claude), an enrolled Codex window (a peer), a Codex worker run, and an
    // API-lane run (counted from the API live files, not as Claude).
    c.bridge.team.push(TeamMember {
        name: "usage-card".into(),
        provider: "codex".into(),
        session: "s-codex-run".into(),
        role: "worker".into(),
        state: "running".into(),
        run: run("usage card"),
        ..TeamMember::default()
    });
    c.bridge.team.push(TeamMember {
        name: "md".into(),
        provider: "claude".into(),
        session: "s-api-run".into(),
        role: "worker".into(),
        state: "running".into(),
        run: run("md (API)"),
        ..TeamMember::default()
    });
    c.credit = Some(crate::companion::api_credit::Credit {
        active: 1,
        ..Default::default()
    });
    let n = counts(&c);
    assert_eq!(
        n,
        Counts {
            claude: 0,
            codex: 1,
            api: Some(1),
            agy: 0,
            peers: 1,
            asks: 0
        }
    );
    assert_eq!(
        n.words().0,
        "Claude 0 \u{b7} Codex 1 \u{b7} API 1 \u{b7} agy 0 \u{b7} 1 peer"
    );
    // No API source set up: "API off", never "API 0".
    c.credit = Some(crate::companion::api_credit::Credit {
        unconfigured: true,
        ..Default::default()
    });
    assert!(counts(&c).words().0.contains("API off"));
    c.credit = None;
    assert!(counts(&c).words().0.contains("API off"));
    // The picture's row 2 says the counts; you lead: no lead words before them.
    for m in c.bridge.team.iter_mut() {
        m.role = if m.you { "lead".into() } else { "peer".into() };
    }
    let w = words(&frame(&c, Open::default()));
    assert!(w.iter().any(|r| r.starts_with("Claude 0 \u{b7} Codex 1")));
}

#[test]
fn an_api_run_with_its_own_label_and_an_unknown_provider_are_not_claude_workers() {
    use super::counts;
    use crate::bridge::team::RunRef;
    let (_dir, paths) = home();
    let mut c = composition(&paths, Some(124_000.), true);
    let worker = |session: &str, provider: &str, label: &str| TeamMember {
        name: session.into(),
        provider: provider.into(),
        session: session.into(),
        role: "worker".into(),
        state: "running".into(),
        run: Some(RunRef {
            id: session.into(),
            label: label.into(),
            lane: "lane".into(),
            task_item: None,
        }),
        ..TeamMember::default()
    };
    // `name (lane, API)` is the label an API run gets when it has its own label.
    c.bridge
        .team
        .push(worker("s-named-api", "claude", "usage card (md, API)"));
    c.bridge.team.push(worker("s-new", "newvendor", "x"));
    c.bridge.team.push(worker("s-plan", "claude", "review"));
    c.credit = Some(crate::companion::api_credit::Credit {
        active: 1,
        ..Default::default()
    });
    let n = counts(&c);
    assert_eq!((n.claude, n.api), (1, Some(1)), "only the plan-billed run");
    assert_eq!((n.codex, n.agy), (0, 0));
}

#[test]
fn both_bridge_headers_say_the_counts_the_masthead_says() {
    use super::counts;
    use crate::companion::render::bridge_card::{header_candidates, page_header_candidates};
    let (_dir, paths) = home();
    let mut c = composition(&paths, Some(124_000.), true);
    c.credit = Some(crate::companion::api_credit::Credit {
        active: 2,
        ..Default::default()
    });
    c.bridge.card.api = crate::companion::bridge_view::ApiMeter::of(&json!({
        "api_credit": {"left": 42., "amount": 200., "active": 2, "running_caps": 0.,
                       "week": 98., "today": 3.}
    }));
    let want = counts(&c).vendors(false);
    assert_eq!(want, "Claude 0 \u{b7} Codex 0 \u{b7} API 2 \u{b7} agy 0");
    let home = header_candidates(&c.bridge, c.now);
    assert_eq!(home[0], format!("{want} \u{b7} 0 for Claude"));
    assert_eq!(home[1], want);
    let page = page_header_candidates(&c.bridge, c.now);
    assert_eq!(page[0], format!("{want} \u{b7} 0 waiting for you"));
    assert_eq!(page[1], want);
    // No API source: the card headers carry no API word; the masthead row says "API off".
    c.bridge.card.api = None;
    c.credit = None;
    assert_eq!(
        header_candidates(&c.bridge, c.now)[1],
        "Claude 0 \u{b7} Codex 0 \u{b7} agy 0"
    );
    assert!(counts(&c).words().0.contains("API off"));
}

#[test]
fn the_name_is_drawn_at_the_title_size() {
    let (_dir, paths) = home();
    let c = composition(&paths, Some(124_000.), false);
    let m = frame(&c, Open::default());
    let run = m
        .text_runs
        .iter()
        .find(|r| r.4 == NAME)
        .expect("the name is drawn");
    let ctx = m
        .text_runs
        .iter()
        .find(|r| r.4 == "ctx 62%")
        .expect("ctx is drawn");
    // 22.5 pt against ctx's 13.75 on large rows, 17 against 10.5 on small ones (theme::pick).
    assert!(
        run.3 - run.1 > 1.4 * (ctx.3 - ctx.1),
        "the name is at the title size"
    );
}

#[test]
fn the_held_work_name_and_address_reach_both_mastheads() {
    use super::super::instrument::text_rows;
    use crate::companion::work_name::offer;

    let (_dir, paths) = home();
    std::fs::write(
        paths.home.join(".claude/sessions/4242.json"),
        json!({"pid": 4242, "sessionId": SID, "name": "csr-engine-50", "nameSource": "derived"})
            .to_string(),
    )
    .unwrap();
    let registry = composition(&paths, Some(124_000.), true);
    offer(&paths.keep, SID, "Release work", registry.now).unwrap();
    let held = composition(&paths, Some(124_000.), true);
    let open = Open::default();

    for rows in [30, 20] {
        let render = |c| {
            draw(c, 35 * 26, (rows - 1) as u32 * 58, Theme::Dark, open, false)
                .unwrap()
                .1
        };
        let plain = render(&registry);
        let named = render(&held);
        let w = words(&plain);
        assert!(w.iter().any(|r| r == "csr-engine-50"));
        assert!(!w.iter().any(|r| r == "Release work"));
        let w = words(&named);
        assert!(w.iter().any(|r| r == "Release work"));
        assert!(w.iter().any(|r| r == "· csr-engine-50"));
        let head = |m: &Metrics| {
            let h = m.cards.iter().find(|c| c.title == "header").unwrap();
            (h.top, h.height, h.body_rows)
        };
        assert_eq!(head(&plain), head(&named));
        assert_eq!(text_rows(&registry, 35, rows, open)[0], "csr-engine-50");
        assert_eq!(
            text_rows(&held, 35, rows, open)[0],
            "Release work · csr-engine-50"
        );
        assert_eq!(text_rows(&held, 20, rows, open)[0], "Rel… · csr-engine-50");
        assert_eq!(text_rows(&held, 13, rows, open)[0], "csr-engine-50");
    }
}

#[test]
fn masthead_keeps_the_registry_handle_when_the_work_name_is_long() {
    use super::super::instrument::text_rows;
    use crate::companion::work_name::offer;

    let (_dir, paths) = home();
    std::fs::write(
        paths.home.join(".claude/sessions/4242.json"),
        json!({"sessionId": SID, "name": "csr-engine-50", "nameSource": "derived"}).to_string(),
    )
    .unwrap();
    let work = "Worldwide rollout and masthead verification work";
    offer(&paths.keep, SID, work, 1_800_000_000.).unwrap();
    let c = composition(&paths, Some(124_000.), false);
    let open = Open::default();
    for rows in [30, 20] {
        let (_, m) = draw(
            &c,
            35 * 26,
            (rows - 1) as u32 * 58,
            Theme::Dark,
            open,
            false,
        )
        .unwrap();
        let header = m.cards.iter().find(|c| c.title == "header").unwrap();
        assert_eq!(header.body_rows, 1, "35x{rows}: header height changed");
        let w = words(&m);
        assert!(
            w.iter().any(|r| r == "· csr-engine-50"),
            "35x{rows}: no session handle in {w:?}"
        );
        assert!(w.iter().any(|r| r.starts_with("Worldwide ")));
        let lines = text_rows(&c, 35, rows, open);
        assert!(lines[0].starts_with("Worldwide "), "{lines:?}");
        assert!(lines[0].ends_with("… · csr-engine-50"), "{lines:?}");
        assert_eq!(lines[0].chars().count(), 35);
    }
}

#[test]
fn masthead_pairs_an_auto_title_with_the_session_handle() {
    use super::super::instrument::text_rows;

    let (_dir, paths) = home();
    std::fs::write(
        paths.home.join(".claude/sessions/4242.json"),
        json!({"sessionId": SID, "name": "Auto work title", "nameSource": "auto"}).to_string(),
    )
    .unwrap();
    let c = composition(&paths, Some(124_000.), false);
    let open = Open::default();
    let w = words(&frame(&c, open));
    assert!(w.iter().any(|r| r == "Auto work title"));
    assert!(w.iter().any(|r| r == "· claude-4c1d"), "{w:?}");
    assert_eq!(
        text_rows(&c, 35, 30, open)[0],
        "Auto work title · claude-4c1d"
    );
}

#[test]
fn cjk_work_name_leaves_the_full_handle_inside_twenty_cells() {
    let (_dir, paths) = home();
    std::fs::write(
        paths.home.join(".claude/sessions/4242.json"),
        json!({"sessionId": SID, "name": "csr-engine-4e", "nameSource": "derived"}).to_string(),
    )
    .unwrap();
    crate::companion::work_name::offer(&paths.keep, SID, "日本語の仕事", 1_800_000_000.).unwrap();
    let c = composition(&paths, None, false);
    let row = super::text_row(&c, 20).unwrap();
    assert!(row.ends_with("· csr-engine-4e"), "{row}");
    assert!(ratatui::text::Span::raw(&row).width() <= 20, "{row}");
    assert_eq!(row, "日… · csr-engine-4e");
}

#[test]
fn masthead_shows_the_dream_and_fallback_without_repeating_the_handle() {
    use super::super::instrument::text_rows;

    let (_dir, bare) = dream_named_composition(false);
    let (_dir, dreamed) = dream_named_composition(true);
    let open = Open::default();
    let w = words(&frame(&bare, open));
    assert_eq!(w.iter().filter(|r| r.as_str() == "claude-4c1d").count(), 1);
    assert_eq!(text_rows(&bare, 35, 30, open)[0], "claude-4c1d");
    let w = words(&frame(&dreamed, open));
    assert!(w.iter().any(|r| r == "Masthead name research"));
    assert!(w.iter().any(|r| r == "· claude-4c1d"), "{w:?}");
    assert_eq!(
        text_rows(&dreamed, 40, 30, open)[0],
        "Masthead name research · claude-4c1d"
    );
}

#[test]
fn header_draws_dream_name_and_sheet_keeps_address() {
    use super::super::observation::{ObsCard, PopupAt};

    let (_dir, mut c) = dream_named_composition(true);
    let m = frame(&c, Open::default());
    let w = words(&m);
    assert!(w.iter().any(|r| r == "Masthead name research"));
    assert!(w
        .iter()
        .any(|r| r.starts_with("lead Release 10.1.4 lead \u{b7} ")));
    header_on_top(&m, "dream-named header");

    let item = c
        .bridge_items
        .iter()
        .find(|i| i["id"] == crate::companion::bridge_view::TEAM_ID)
        .unwrap();
    let copy = item["copy"].as_str().unwrap();
    assert!(copy.contains(SID));
    assert!(copy.contains("01a22d07-d1f6-76e2-bf7d-2da41682925c"));
    assert!(copy.contains("csr_bridge_publish to=<address>"));

    let sheet_open = Open {
        popup: Some(PopupAt {
            card: ObsCard::Bridge,
            index: 0,
            copied: false,
            note: None,
            scroll: 0,
        }),
        ..Open::default()
    };
    let sheet_words = words(&frame(&c, sheet_open));
    assert!(sheet_words.iter().any(|r| r == "Masthead name research"));
    assert!(sheet_words
        .iter()
        .any(|r| r == "Claude · Opus · claude-4c1d · ctx 62% · busy"));
    assert!(sheet_words
        .iter()
        .any(|r| r == "id 4c1d2b7e-0000-4000-8000-00000000a1b2"));

    // When a dream-named Claude member carries a SendMessage registry name, draw that address.
    if let Some(me) = c.bridge.team.iter_mut().find(|m| m.you) {
        me.send_name = Some("csr-engine-3b".into());
    }
    let updated_item = crate::companion::bridge_view::team_item(&c.bridge.team);
    if let Some(slot) = c
        .bridge_items
        .iter_mut()
        .find(|i| i["id"] == crate::companion::bridge_view::TEAM_ID)
    {
        *slot = updated_item;
    }
    let send_words = words(&frame(&c, sheet_open));
    assert!(send_words
        .iter()
        .any(|r| r == "Claude · Opus · csr-engine-3b · ctx 62% · busy"));
}

#[test]
#[ignore]
fn s3_dream_name_shots() {
    use super::super::observation::{ObsCard, PopupAt};
    let Some(out_dir) = std::env::var_os("CSR_SHOTS_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&out_dir).unwrap();
    let (_d_before, before) = dream_named_composition(false);
    let (_d_after, after) = dream_named_composition(true);

    let shots = [
        ("before-35x30", &before, Open::default()),
        ("after-35x30", &after, Open::default()),
        (
            "after-team-sheet-35x30",
            &after,
            Open {
                popup: Some(PopupAt {
                    card: ObsCard::Bridge,
                    index: 0,
                    copied: false,
                    note: None,
                    scroll: 0,
                }),
                ..Open::default()
            },
        ),
    ];
    for (stem, comp, open) in shots {
        let (pm, metrics) = draw(comp, 35 * 16, 29 * 34, Theme::Dark, open, false).unwrap();
        std::fs::write(
            out_dir.join(format!("{stem}.png")),
            super::super::raster::png(&pm).unwrap(),
        )
        .unwrap();
        let text: Vec<String> = metrics.text_runs.into_iter().map(|r| r.4).collect();
        std::fs::write(out_dir.join(format!("{stem}.txt")), text.join("\n")).unwrap();
    }
}
