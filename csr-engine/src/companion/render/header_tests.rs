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
