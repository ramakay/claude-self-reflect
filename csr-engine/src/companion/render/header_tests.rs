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
            let team_row = w.iter().any(|r| r.starts_with("lead astra-01a2 · team 2"));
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
fn header_draws_dream_name_and_sheet_keeps_address() {
    use super::super::observation::{ObsCard, PopupAt};

    let (_dir, mut c) = dream_named_composition(true);
    let m = frame(&c, Open::default());
    let w = words(&m);
    assert!(w.iter().any(|r| r == "Masthead name research"));
    assert!(w.iter().any(|r| r == "lead Release 10.1.4 lead · team 2"));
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
