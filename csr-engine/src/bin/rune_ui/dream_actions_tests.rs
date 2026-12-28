//! The answers under Home's dream, pressed as a terminal presses them: at the middle of a cell.
//! Each case runs in a process of its own, on a scratch home, for the pane reads its settings once.
use super::*;
use crate::native_cases::pane_home::{args, state_home, NOW};
use csr_engine::companion::{paths::Paths, render::kitty, send};
use rune::{Env, Runtime};
use std::path::PathBuf;

const KEYS: [(&str, &str); 4] = [
    ("helpful", "Helpful"),
    ("thought_of_it", "Considered"),
    ("not_relevant", "Not relevant"),
    ("ask_claude", "Ask the agent"),
];
/// Tall enough that the whole Home is over the bar.
const TALL: f32 = 1500.;
/// The view's width, and one terminal cell in points of it: the owner's 38 columns, the narrowest
/// view of the roomy rule, 30 columns and 25.
const SIZES: [(f32, f32, f32); 4] = [
    (556., 556. / 38., 29. * 556. / 494.),
    (402., 13., 29.),
    (390., 13., 29.),
    (330., 330. / 25., 29. * 330. / 325.),
];

fn alone(name: &str, looks: &[&str], case: impl FnOnce()) {
    if env::var_os("CSR_DREAM_CASE").is_some() {
        return case();
    }
    for look in looks {
        let test = format!("theme::bento::edition::dream_actions_tests::{name}");
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env("CSR_DREAM_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_RENDERER", "rune-v3-test")
            .env("CSR_NO_DREAMING", "1")
            .env("HERDR_BIN_PATH", "/usr/bin/false")
            .env_remove("HERDR_PANE_ID")
            .env_remove("CSR_ASK_SOCKET")
            .env_remove("CSR_RUNE_FLOW")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{look}: {said} {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

struct Home {
    _dir: tempfile::TempDir,
    log: PathBuf,
    rt: Runtime<State>,
    cell: (f32, f32),
    layout_only: bool,
}
impl Home {
    fn new((width, across, down): (f32, f32, f32)) -> Self {
        let (dir, paths) = state_home("02-running");
        let pane = args("main", "sess-now", 44, 38);
        Self::of(dir, paths, pane, (width, across, down))
    }
    fn of(
        dir: tempfile::TempDir,
        paths: Paths,
        mut args: csr_engine::companion::cli::PaneArgs,
        (width, across, down): (f32, f32, f32),
    ) -> Self {
        let log = paths.keep.join("dreams.jsonl");
        let (cols, rows) = grid(W, H);
        (args.cols, args.rows) = (cols, rows);
        kitty::set_cell_override(Some((22, 40)));
        let mut pane = Pane::new(paths, &args);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, cols, rows, Some(NOW));
        let rt = Runtime::new(state, crate::view, (width, TALL), Env::new(true, 1.));
        let mut home = Self {
            _dir: dir,
            log,
            rt,
            cell: (across, down),
            layout_only: false,
        };
        home.rt.frame(0.);
        home.rest();
        home
    }
    fn rest(&mut self) {
        if self.layout_only {
            crate::native_cases::settle_layout(&mut self.rt, 96);
            return;
        }
        for _ in 0..96 {
            self.rt.frame(0.016);
        }
    }
    fn rect(&self, key: &str) -> [f32; 4] {
        let all = self.rt.elements();
        all.iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no {key}"))
            .rect
    }
    fn label(&self, key: &str) -> Option<String> {
        let all = self.rt.elements();
        all.iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .and_then(|e| e.label.as_deref().map(str::to_owned))
    }
    fn says(&self, words: &str) -> bool {
        let all = self.rt.elements();
        all.iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(words))
    }
    /// The cells whose middle lies on the target, column by column.
    fn cells(&self, key: &str) -> Vec<(u16, u16)> {
        let [x, y, w, h] = self.rect(key);
        let (across, down) = self.cell;
        let on = |from: f32, size: f32, step: f32| {
            (0..200u16).filter(move |n| {
                let middle = (f32::from(*n) + 0.5) * step;
                (from..from + size).contains(&middle)
            })
        };
        on(y, h, down)
            .flat_map(|row| on(x, w, across).map(move |col| (col, row)))
            .collect()
    }
    fn press(&mut self, (col, row): (u16, u16)) {
        let x = (f32::from(col) + 0.5) * self.cell.0;
        let y = (f32::from(row) + 0.5) * self.cell.1;
        self.rt.pointer_down(x, y);
        self.rt.frame(0.016);
        self.rt.pointer_up(x, y);
        self.rest();
    }
    fn answers(&self) -> Vec<String> {
        let log = std::fs::read_to_string(&self.log).unwrap();
        log.lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .filter(|v| v["kind"] == "answer")
            .filter_map(|v| v["answer"].as_str().map(str::to_owned))
            .collect()
    }
}

#[test]
fn the_four_answers_are_one_row_of_whole_targets() {
    let name = "the_four_answers_are_one_row_of_whole_targets";
    alone(name, &["sage", "moss", "night"], || {
        // Two tiles share the width in the older looks: a pane under 31 columns has not the room
        // for four targets of three columns in one of them.
        let soft = matches!(env::var("CSR_RUNE_THEME").as_deref(), Ok("sage" | "moss"));
        for size in &SIZES[..if soft { 4 } else { 2 }] {
            let home = Home::new(*size);
            let card = home.rect("open-1");
            let mut right = card[0];
            let row = home.cells(KEYS[0].0)[0].1;
            for (key, title) in KEYS {
                let [x, y, w, h] = home.rect(key);
                assert!(
                    x >= right - 0.01 && x + w <= card[0] + card[2],
                    "{key} at {} leaves the card or its neighbour: {x} {w}",
                    size.0
                );
                assert!(y >= card[1] && y + h <= card[1] + card[3]);
                // One full row and three columns, wherever the grid falls.
                assert!(w >= 3. * size.1 - 0.01, "{key} at {}: {w} wide", size.0);
                assert!(h >= size.2, "{key} at {}: {h} high", size.0);
                let cells = home.cells(key);
                assert!(
                    cells.iter().filter(|(_, at)| *at == row).count() >= 3,
                    "{key} at {} is not on row {row} with the others: {cells:?}",
                    size.0
                );
                assert_eq!(home.label(key).as_deref(), Some(title));
                right = x + w;
            }
            // The question is whole, and over the answers.
            if soft {
                let [_, y, _, h] = home.rect("dream-question");
                assert!(y + h <= home.rect(KEYS[0].0)[1]);
            }
        }
    });
}

fn icon_edges(name: &str, look: &str) {
    alone(name, &[look], || {
        for size in &SIZES[..2] {
            for (key, title) in KEYS {
                for last in [false, true] {
                    let mut home = Home::new(*size);
                    home.layout_only = true;
                    let before = home.answers();
                    let was = KEYS.map(|(key, _)| home.rect(key));
                    let cells = home.cells(key);
                    home.press(cells[if last { cells.len() - 1 } else { 0 }]);
                    assert!(!home.rt.state.discovering, "{key} opened the Dreamer");
                    assert_eq!(home.rt.state.active(), 0);
                    if key == "ask_claude" {
                        // No agent stands beside this panel: it says so, and keeps nothing.
                        let said = "Claude is not at its prompt. Nothing was typed.";
                        assert!(home.says(said));
                        assert_eq!(home.answers(), before);
                        assert_eq!(home.label(key).as_deref(), Some(title));
                        // What it says does not move the answers from under the next press.
                        assert_eq!(KEYS.map(|(key, _)| home.rect(key)), was);
                    } else {
                        let said = format!("Marked {}", title.to_lowercase());
                        assert!(home.says(&said) && home.says("Undo"), "{key}");
                        // What it says does not move the answers from under the next press.
                        assert_eq!(KEYS.map(|(key, _)| home.rect(key)), was);
                        assert_eq!(home.answers()[before.len()..], [key], "at once");
                        home.rt.update(|s, _| assert!(s.settle_rating(true)));
                        home.rest();
                        assert_eq!(home.answers()[before.len()..], [key]);
                        assert!(!home.says("Marked") && !home.says("Undo"), "{key}");
                    }
                }
            }
        }
    });
}

macro_rules! icon_edge_looks {
    ($(($name:ident, $look:literal)),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                icon_edges(stringify!($name), $look);
            }
        )+
        #[test]
        fn icon_edge_looks_cover_the_original_appearances() {
            assert_eq!([$($look),+], ["sage", "night"]);
        }
    };
}
icon_edge_looks!((icon_edges_sage, "sage"), (icon_edges_night, "night"));

/// The Home is set tighter where that shows it whole. The note on the last press is longer than
/// nothing, and must not make the page set itself anew at any height.
#[test]
fn what_a_press_says_moves_no_answer_at_any_height() {
    let name = "what_a_press_says_moves_no_answer_at_any_height";
    alone(name, &["sage", "moss"], || {
        let mut home = Home::new(SIZES[0]);
        for tall in (700..1300).step_by(10) {
            home.rt.set_viewport((SIZES[0].0, tall as f32), 1.);
            let mut at = |said: Option<&'static str>| {
                home.rt.update(|s, _| {
                    s.deck.feedback = said;
                    s.draw("dream choice");
                });
                home.rest();
                KEYS.map(|(key, _)| home.rect(key).map(f32::round))
            };
            assert_eq!(
                at(None),
                at(Some("Claude is not at its prompt. Nothing was typed.")),
                "{tall} high"
            );
        }
    });
}

#[test]
fn the_words_above_the_icons_still_open_the_dreamer() {
    let name = "the_words_above_the_icons_still_open_the_dreamer";
    alone(name, &["sage", "night"], || {
        for size in &SIZES[..2] {
            let mut home = Home::new(*size);
            let before = home.answers();
            let (col, row) = home.cells("thought_of_it")[0];
            home.press((col, row - 1));
            assert!(home.rt.state.discovering, "at {}", size.0);
            assert_eq!(home.answers(), before);
        }
    });
}

#[test]
fn asked_beside_codex_the_dream_stays_open_for_a_rating() {
    let name = "asked_beside_codex_the_dream_stays_open_for_a_rating";
    alone(name, &["sage", "night"], || {
        use csr_engine::bridge::{
            item::{Origin, Provider},
            scope,
            store::{self, BridgeStore},
        };
        use std::os::unix::fs::PermissionsExt;
        const OWN: &str = "w1:p1";
        let session = "01a00000-0000-7000-8000-000000000001";
        let sid = format!("codex:{session}");
        let (dir, paths) = state_home("02-running");
        // A herdr that says: Codex is in front, in this session.
        let herdr = dir.path().join("herdr");
        let says = format!(
            r#"#!/bin/sh
case "$2" in
process-info) printf '{{"result":{{"process_info":{{"foreground_process_group_id":7,"foreground_processes":[{{"pid":7,"argv0":"codex","argv":["codex"]}}]}}}}}}' ;;
get) printf '{{"result":{{"pane":{{"pane_id":"w1:p1","agent":"codex","agent_status":"working","agent_session":{{"kind":"id","agent":"codex","value":"{session}"}}}}}}}}' ;;
esac
"#
        );
        std::fs::write(&herdr, says).unwrap();
        std::fs::set_permissions(&herdr, std::fs::Permissions::from_mode(0o755)).unwrap();
        env::set_var("HERDR_BIN_PATH", &herdr);
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let repo = repo.canonicalize().unwrap();
        let mut git = std::process::Command::new("git");
        for (key, _) in env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                git.env_remove(key);
            }
        }
        let made = git.args(["init", "-q"]).arg(&repo).status().unwrap();
        assert!(made.success());
        scope::set_enabled(&paths.keep, true, "test", &[Provider::Codex]).unwrap();
        let until = Instant::now() + Duration::from_secs(2);
        let (room, worktree) = scope::resolve_room_in(&paths.keep, &repo, until).unwrap();
        let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
        let origin = Origin {
            provider: Provider::Codex,
            session: session.into(),
            worktree,
        };
        store::explicit_join(&db, &room, &origin, None, store::now_secs()).unwrap();
        let typed = store::now_secs() - 5.;
        let drive = store::Mode::Interactive;
        db.note_presence(session, drive, true, typed).unwrap();
        let dream = json!({"kind":"dream","session":sid,"repo":repo,"at":NOW,
            "id":"0123456789abcdef0123456789abcdef","line":"What if the row were quiet?","text":"Fixture"});
        std::fs::write(paths.keep.join("dreams.jsonl"), format!("{dream}\n")).unwrap();
        let mut args = args("main", &sid, 44, 38);
        args.repo = repo;
        args.agent = Some(OWN.into());
        let mut home = Home::of(dir, paths, args, SIZES[0]);

        let ask = home.cells("ask_claude")[0];
        send::with_drafts(Some(OWN), || home.press(ask));
        // Codex works: the hook that runs in its turn gives it the dream.
        assert!(db
            .has_pending_addressed(session, store::now_secs())
            .unwrap());
        assert!(db
            .select_for_push(session, store::now_secs())
            .unwrap()
            .is_empty());
        let conn =
            rusqlite::Connection::open(store::default_path(home.log.parent().unwrap())).unwrap();
        let given = || {
            conn.query_row(
                "SELECT id, data FROM bridge_items WHERE origin_session='csr-duck-review'",
                [],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .unwrap()
        };
        let (id, data) = given();
        let data: Value = serde_json::from_str(&data).unwrap();
        // The same item as one that goes by itself, with the call for the verdict.
        let call = &data["answer_with"];
        assert_eq!(
            call["tool"],
            "csr_bridge_publish (server claude-self-reflect)"
        );
        assert_eq!(call["arguments"]["data"]["dream"], data["dream_id"]);
        assert_eq!(data["duck_review"], true);
        assert_eq!(home.label("ask_claude").as_deref(), Some("Queued"));
        assert!(home.says("Queued"));
        assert!(home.answers().is_empty(), "asking is no rating");
        // A second press asks nothing twice, and the mark stays. The note of the first one is the
        // room's newest now and has its line on Home, so the row stands lower.
        let ask = home.cells("ask_claude")[0];
        send::with_drafts(Some(OWN), || home.press(ask));
        assert!(home.says("Queued"));
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM bridge_items WHERE origin_session='csr-duck-review'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(given().0, id);
        // And the dream still takes its rating.
        let rate = home.cells("helpful")[0];
        home.press(rate);
        assert!(home.says("Marked helpful"));
        home.rt.update(|s, _| assert!(s.settle_rating(true)));
        assert_eq!(home.answers(), ["helpful"]);
    });
}
