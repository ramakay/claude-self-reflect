//! The pages other than Bridge, as a person reads them: what each says of a room at work, and what
//! it says when there is nothing. Each case runs in a process of its own, for the panel's settings
//! are read once.
use super::room_export::{room, Room};
use crate::native_cases::pane_home::{args, repo, state_home, NOW};
use crate::nav::Spot;
use crate::{Pane, State};
use csr_engine::bridge::{
    goals::store::Proposal,
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use csr_engine::companion::{paths::Paths, render::kitty};
use rune::{Env, Runtime};
use serde_json::json;
use std::io::{Read, Seek};
use std::process::Stdio;
use std::time::{Duration, Instant};

const ASK: &str = "Do we keep the old order when two scores are equal?";
const NOTE: &str = "The install page keeps one command";
/// The view of the owner's panel (38x30 cells), of 35x30 and of 30x40, in points.
const OWNER: (f32, f32) = (556., 979.);
const NARROW: (f32, f32) = (512., 979.);
const SLIM: (f32, f32) = (390., 1160.);

fn alone(name: &str, case: impl FnOnce()) {
    if std::env::var_os("CSR_PAGE_CASE").is_some() {
        csr_engine::companion::bridge_view::keep_room_reads(true);
        return case();
    }
    // As the panel sets it for itself.
    let (name_here, here) = csr_engine::companion::panel::SETTINGS[0];
    // Room fixtures can outlive the child test. Capture into files so waiting for
    // its exit does not also wait for a descendant to close an inherited pipe.
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .env(name_here, here)
        .args([
            "--exact",
            &format!("theme::pages_tests::{name}"),
            "--nocapture",
        ])
        .env("CSR_PAGE_CASE", "1")
        .env("CSR_RUNE_LAYOUT", "journal")
        .env("CSR_RUNE_HOME", "edition")
        .env("CSR_RUNE_STUDY", "tide")
        .env("CSR_RUNE_THEME", "sage")
        .env("CSR_RUNE_IN_PANE", "1")
        .env("CSR_NO_DREAMING", "1")
        .env("CSR_NO_AI_NARRATIVES", "1")
        .env_remove("CSR_RUNE_FLOW")
        .env_remove("CSR_RUNE_SNAPSHOT")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout.try_clone().unwrap()))
        .stderr(Stdio::from(stderr.try_clone().unwrap()))
        .status()
        .unwrap();
    let read = |file: &mut std::fs::File| {
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        bytes
    };
    let out = std::process::Output {
        status,
        stdout: read(&mut stdout),
        stderr: read(&mut stderr),
    };
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said} {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn origin(provider: Provider, session: &str) -> Origin {
    Origin {
        provider,
        session: session.into(),
        worktree: repo().to_string_lossy().into_owned(),
    }
}
fn open_room(paths: &Paths) -> (BridgeStore, String) {
    let until = Instant::now() + Duration::from_secs(5);
    let (name, _) = scope::resolve_room(&repo(), until).unwrap();
    let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    (db, name)
}
fn say(paths: &Paths, kind: ItemKind, words: &str, to: Option<&str>, ago: f64) {
    let (db, room) = open_room(paths);
    let request = PublishRequest {
        room,
        origin: origin(Provider::Codex, "c0de-review"),
        kind,
        summary: words.into(),
        data: json!({}),
        to: to.map(str::to_owned),
        body: None,
        enforce_body_cap: true,
        trust: Trust::Observed,
        event_key: words.into(),
        caused_by: None,
        observed_at: NOW - ago,
        ttl_secs: None,
    };
    db.publish(request, Some(&paths.keep)).unwrap();
}
/// The full room, with a question for this session and a note for all.
pub(crate) fn asked() -> Room {
    let room = room("full");
    say(&room.paths, ItemKind::Decision, NOTE, None, 260.);
    say(&room.paths, ItemKind::Ask, ASK, Some("sess-now"), 50.);
    room
}

struct Panel<T> {
    _home: T,
    rt: Runtime<State>,
    layout_only: bool,
}
impl Panel<Room> {
    fn of(room: Room, size: (f32, f32)) -> Self {
        let paths = room.paths.clone();
        Self::open(room, paths, "sess-now", size)
    }
}
impl Panel<tempfile::TempDir> {
    /// A session with no Bridge.
    fn state(name: &str, size: (f32, f32)) -> Self {
        let (home, paths) = state_home(name);
        Self::open(home, paths, "sess-now", size)
    }
}
impl<T> Panel<T> {
    fn open(home: T, paths: Paths, sid: &str, (w, h): (f32, f32)) -> Self {
        kitty::set_cell_override(Some((26, 58)));
        let mut a = args("main", sid, 38, 30);
        a.repo = repo();
        a.frame = false;
        let mut pane = Pane::new(paths, &a);
        pane.enable_cards();
        pane.pixels = true;
        let state = State::new(pane, 38, 30, Some(NOW));
        let mut rt = Runtime::new(state, crate::view, (w, h), Env::new(true, 1.));
        rt.frame(0.);
        let mut panel = Self {
            _home: home,
            rt,
            layout_only: false,
        };
        panel.rest();
        panel
    }
    fn rest(&mut self) {
        if self.layout_only {
            crate::native_cases::settle_layout(&mut self.rt, 60);
            return;
        }
        for _ in 0..60 {
            self.rt.frame(0.016);
        }
    }
    fn key(&mut self, k: &str) {
        let k = k.to_owned();
        self.rt.update(move |s, _| s.key(&k));
        self.rest();
    }
    fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let all = self.rt.elements();
        let found = all
            .iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting);
        found.map(|e| e.rect)
    }
    /// Everything written on the page, one text to a line.
    fn words(&self) -> String {
        let all = self.rt.elements();
        let texts = all.iter().filter(|e| !e.exiting);
        let texts: Vec<String> = texts.filter_map(|e| e.text.clone()).collect();
        texts.join("\n")
    }
    fn says(&self, words: &str) {
        let all = self.words();
        assert!(
            all.contains(words),
            "the page does not say {words:?}:\n{all}"
        );
    }
    fn never(&self, words: &str) {
        let all = self.words();
        assert!(!all.contains(words), "the page says {words:?}:\n{all}");
    }
    fn tap(&mut self, key: &str) {
        let [x, y, w, h] = self
            .rect(key)
            .unwrap_or_else(|| panic!("no {key} on the page:\n{}", self.words()));
        self.rt.pointer_down(x + w / 2., y + h / 2.);
        self.rt.frame(0.016);
        self.rt.pointer_up(x + w / 2., y + h / 2.);
        self.rest();
    }
}

/// The page read the agents' own file only, and said "none" while the Bridge knew of eight.
#[test]
fn agents_names_the_subagents_the_bridge_knows() {
    alone("agents_names_the_subagents_the_bridge_knows", || {
        let mut panel = Panel::of(room("full"), OWNER);
        panel.key("a");
        panel.never("started no agents");
        panel.says("Goals card and idle CPU");
        panel.says("Check contrast on every surface");
        // With nothing at work it says so, once.
        let mut quiet = Panel::of(room("one"), OWNER);
        quiet.key("a");
        quiet.says("No agents");
    });
}

/// From every page a mark on the dock says that something behind a tab waits for a person.
#[test]
fn the_dock_marks_the_tab_that_waits_for_a_person() {
    alone("the_dock_marks_the_tab_that_waits_for_a_person", || {
        let mut panel = Panel::of(stopped(asked()), OWNER);
        assert!(panel.rect("calls-Usage").is_some(), "the service is down");
        assert!(panel.rect("calls-Bridge").is_some(), "a question waits");
        // A tap shows at once what it is, without a scroll.
        panel.tap("Usage");
        let line = panel.rect("service-line").expect("the line on Usage");
        assert!(line[1] < 80.);
        let well = Panel::of(served(room("full")), OWNER);
        assert!(well.rect("calls-Bridge").is_none() && well.rect("calls-Usage").is_none());
    });
}

/// A room whose background service does not run.
fn stopped(room: Room) -> Room {
    let _ = std::fs::remove_file(room.paths.home.join(".claude-self-reflect/daemon.lock"));
    room
}
/// A room whose background service runs: this process stands for it.
fn served(room: Room) -> Room {
    let lock = room.paths.home.join(".claude-self-reflect/daemon.lock");
    std::fs::write(lock, std::process::id().to_string()).unwrap();
    room
}

/// Six goals of this project that wait for a yes.
fn with_goals(room: Room) -> Room {
    let (db, name) = open_room(&room.paths);
    for n in 1..=6 {
        let title = format!("Pillar {n}: the pane stays still while nothing happens");
        let goal = Proposal {
            scope: "project",
            title: &title,
            actor: "Charter",
            origin: "Charter of 10.1.6",
            alias: &title,
            shared: false,
            candidate: true,
            criterion: "",
        };
        db.propose_goal(&name, &goal).unwrap();
    }
    room
}
/// The answers under a dream were below the first screen where the room is full, the service is
/// down and goals wait.
#[test]
fn a_dream_and_its_answers_stand_on_the_first_screen_of_a_full_home() {
    let name = "a_dream_and_its_answers_stand_on_the_first_screen_of_a_full_home";
    alone(name, || {
        // 38x60 cells of the owner's panel.
        const TALL: (f32, f32) = (556., 1958.);
        for size in [OWNER, NARROW, SLIM, TALL] {
            for dark in [false, true] {
                for dreams in [true, false] {
                    let room = with_goals(stopped(asked()));
                    if !dreams {
                        std::fs::write(room.paths.keep.join("dreams.jsonl"), "").unwrap();
                    }
                    let mut panel = Panel::of(room, size);
                    if dark {
                        panel.key("b");
                    }
                    assert_eq!(panel.rt.state.look.light(), !dark);
                    // Bridge, Usage, shared Dream/Duck, then goals; also without a dream.
                    let cards = ["bridge-field", "open-4", "open-1", "open-0"];
                    let rects = cards.map(|key| panel.rect(key).unwrap_or_else(|| panic!("{key}")));
                    for (two, keys) in rects.windows(2).zip(cards.windows(2)) {
                        let over = two[0][1] + two[0][3] <= two[1][1];
                        assert!(over, "{size:?}: {keys:?} {two:?}");
                    }
                    let dream = panel.rect("open-1").unwrap();
                    let duck = panel.rect("open-rsi").unwrap();
                    assert!(duck[0] >= dream[0] && duck[0] + duck[2] <= dream[0] + dream[2]);
                    assert!(duck[1] >= dream[1] && duck[1] + duck[3] <= dream[1] + dream[3]);
                    let bar = panel.rect("pulse-dock").unwrap()[1];
                    assert!(
                        duck[1] + duck[3] <= bar,
                        "{size:?}, dark {dark}: Duck is below dock"
                    );
                    if dreams {
                        for key in ["dream-question", "helpful", "not_relevant", "ask_claude"] {
                            let [_, y, _, h] = panel.rect(key).unwrap();
                            assert!(y + h <= bar, "{size:?}, dark {dark}: {key} at {y}");
                        }
                    }
                }
            }
        }
    });
}

/// It was two clicks deep, behind "Forecast and usage history", and spoke of a daemon.
#[test]
fn a_service_that_is_down_is_said_first_on_home_and_usage() {
    alone(
        "a_service_that_is_down_is_said_first_on_home_and_usage",
        || {
            for size in [OWNER, NARROW, SLIM] {
                let mut panel = Panel::of(stopped(asked()), size);
                for page in ["", "v"] {
                    if !page.is_empty() {
                        panel.key(page);
                    }
                    panel.says("Self-Reflect's background service is not running.");
                    panel.says("Tell Claude: start the Self-Reflect service.");
                    panel.never("daemon");
                    let [x, y, w, h] = panel.rect("service-line").unwrap();
                    assert!(x >= 0. && x + w <= size.0 && y < 80. && h < 80.);
                    if page.is_empty() {
                        // It pushes the cards down and lies on none.
                        assert!(y + h <= panel.rect("bridge-field").unwrap()[1]);
                    }
                }
                // With the service up, the line and its room are gone.
                let mut well = Panel::of(served(asked()), size);
                assert!(well.rect("service-line").is_none());
                let [lower, higher] = [&panel, &well].map(|p| p.rect("title-line").unwrap()[1]);
                assert_eq!(lower, higher);
                well.key("v");
                assert!(well.rect("service-line").is_none());
            }
        },
    );
}

/// Every page there is, by the way it is opened.
fn every_spot() -> Vec<Spot> {
    let mut all = vec![
        Spot::Dreamer,
        Spot::Duck,
        Spot::Figure,
        Spot::Agents,
        Spot::Menu,
        Spot::Summary,
        Spot::Log,
        Spot::Work,
        Spot::Goals(None),
        Spot::Card(5),
        Spot::Card(6),
        Spot::Card(7),
    ];
    all.extend((1..=5).map(Spot::Tab));
    all
}
impl<T> Panel<T> {
    fn go(&mut self, to: &Spot) {
        let to = to.clone();
        self.rt.update(move |s, _| s.go(to));
        self.rest();
    }
    /// The cards draw what is open, with the one bar, whatever that is.
    fn is_ours(&self, at: &str) {
        assert!(self.rect("pulse-dock").is_some(), "{at}: no bar");
        assert!(self.rect("csr-page").is_none(), "{at}: the old page");
        let all = self.words();
        for old in ["q close", "b theme", "v back", "i figure", "g bridge ("] {
            assert!(!all.contains(old), "{at}: {old:?} in\n{all}");
        }
    }
}

/// Back went to Home from everywhere, and "v back" to the old Home.
fn back_pages(name: &str, range: std::ops::Range<usize>) {
    alone(name, || {
        let mut panel = Panel::of(asked(), OWNER);
        panel.layout_only = true;
        for first in &every_spot()[range] {
            for second in every_spot() {
                panel.go(&Spot::Home);
                panel.go(first);
                let one = panel.rt.state.spot();
                assert_ne!(one, Spot::Home, "{first:?} did not open");
                panel.go(&second);
                let two = panel.rt.state.spot();
                let way = format!("{first:?} then {second:?}");
                panel.is_ours(&way);
                if one != two {
                    panel.tap("back");
                    assert_eq!(panel.rt.state.spot(), one, "back from {way}");
                }
                panel.key("escape");
                assert_eq!(panel.rt.state.spot(), Spot::Home, "home from {way}");
                assert!(panel.rect("back").is_none(), "Home has no way back");
            }
        }
    });
}

/// No key opens the old panel's page inside this one, from any page.
fn old_panel_keys(name: &str, range: std::ops::Range<usize>) {
    alone(name, || {
        let mut keys: Vec<String> = ('a'..='z').map(String::from).collect();
        keys.extend(["G", "T", "N", "B", "?", "1", "4", "enter", "tab", "escape"].map(Into::into));
        keys.extend(["up", "down", "left", "right", "shift+tab", "backspace"].map(Into::into));
        let mut spots = every_spot();
        spots.push(Spot::Home);
        for spot in &spots[range] {
            let mut panel = Panel::of(asked(), OWNER);
            panel.layout_only = true;
            for k in &keys {
                panel.go(spot);
                panel.is_ours(&format!("{spot:?}"));
                panel.key(k);
                panel.is_ours(&format!("{k} on {spot:?}"));
                panel.key("escape");
                panel.is_ours(&format!("{k}, escape on {spot:?}"));
            }
        }
    });
}

// One partition of the first page, for both navigation matrices. Each test is independently
// schedulable, while the inner key and destination-page sequences retain their original order.
macro_rules! navigation_cases {
    ($(($back:ident, $keys:ident, $start:literal, $end:literal)),+ $(,)?) => {
        $(
            #[test]
            fn $back() {
                back_pages(stringify!($back), $start..$end.min(every_spot().len()));
            }
            #[test]
            fn $keys() {
                old_panel_keys(stringify!($keys), $start..$end);
            }
        )+
        #[test]
        fn navigation_partitions_cover_every_page_once() {
            let all: Vec<_> = [$($start..$end),+].into_iter().flatten().collect();
            assert_eq!(all, (0..=every_spot().len()).collect::<Vec<_>>());
            let back: Vec<_> = [$($start..$end.min(every_spot().len())),+]
                .into_iter().flatten().collect();
            assert_eq!(back, (0..every_spot().len()).collect::<Vec<_>>());
        }
    };
}
navigation_cases!(
    (back_dream_duck_figure, no_old_page_dream_duck_figure, 0, 3),
    (
        back_agents_menu_summary,
        no_old_page_agents_menu_summary,
        3,
        6
    ),
    (back_log_work_goals, no_old_page_log_work_goals, 6, 9),
    (back_cards, no_old_page_cards, 9, 12),
    (back_first_tabs, no_old_page_first_tabs, 12, 15),
    (back_last_tabs, no_old_page_last_tabs_and_home, 15, 18),
);

/// One bar, at the foot. A page that is not on it marks no tab.
#[test]
fn the_bar_marks_the_page_or_nothing() {
    alone("the_bar_marks_the_page_or_nothing", || {
        for size in [OWNER, NARROW, SLIM] {
            let mut panel = Panel::of(asked(), size);
            let bar = panel.rect("pulse-dock").unwrap();
            assert_eq!(panel.said("dock-name").as_deref(), Some("Home"));
            for spot in every_spot() {
                panel.go(&spot);
                let name = panel.said("dock-name");
                assert!(panel.rect("folded-cards").is_none(), "{spot:?}: two bars");
                let tab = match spot {
                    Spot::Tab(i) => Some(crate::NAV[i].0),
                    Spot::Dreamer => Some("Dreams"),
                    _ => None,
                };
                assert_eq!(name.as_deref(), tab, "{spot:?}");
                assert_eq!(panel.rect("pulse-selection").is_some(), tab.is_some());
                if let Some(tab) = tab {
                    // The whole name stands on the mark.
                    let ([x, _, w, _], word) = (
                        panel.rect("pulse-selection").unwrap(),
                        panel.rect("dock-name").unwrap(),
                    );
                    assert!(word[0] >= x && word[0] + word[2] <= x + w, "{tab} {size:?}");
                    assert!(x >= bar[0] && x + w <= bar[0] + bar[2], "{tab} {size:?}");
                }
            }
        }
    });
}

/// The team was on three pages. It is on one, the Bridge page's map.
#[test]
fn the_team_on_home_opens_the_map() {
    alone("the_team_on_home_opens_the_map", || {
        let mut panel = Panel::of(served(asked()), OWNER);
        let sheet = |panel: &Panel<Room>, at: &str| {
            assert_eq!(panel.rt.state.spot(), Spot::Tab(5), "{at}");
            assert!(!panel.rt.state.roster_open, "{at}");
            panel.never("sess-now");
        };
        for member in ["member-0", "member-1"] {
            // Twice: a second press on the same person must not close them.
            for _ in 0..2 {
                panel.go(&Spot::Home);
                panel.tap(member);
                sheet(&panel, member);
                assert!(panel.rect("map-detail").is_some(), "{member} is not open");
            }
        }
        for (from, key) in [(Spot::Home, "team-more"), (Spot::Agents, "title-people")] {
            panel.go(&from);
            panel.tap(key);
            sheet(&panel, key);
        }
        // The old team page's key, from every page, from an open sheet, and pressed again.
        for spot in every_spot() {
            panel.go(&spot);
            panel.key("T");
            sheet(&panel, &format!("T on {spot:?}"));
        }
        panel.go(&Spot::Home);
        panel.key("N");
        assert!(panel.rt.state.pane.edition.detail.is_some(), "no sheet");
        panel.key("T");
        sheet(&panel, "T on the sheet");
        panel.key("T");
        sheet(&panel, "T again");
        // The title and the ground of the card.
        panel.go(&Spot::Home);
        let [x, y, ..] = panel.rect("bridge-field").unwrap();
        panel.rt.pointer_down(x + 30., y + 20.);
        panel.rt.frame(0.016);
        panel.rt.pointer_up(x + 30., y + 20.);
        panel.rest();
        sheet(&panel, "the card");
    });
}

/// One name for a thing on Home, in the menu and on its page.
#[test]
fn a_thing_has_one_name() {
    alone("a_thing_has_one_name", || {
        let mut panel = Panel::of(asked(), OWNER);
        for name in ["Same page?", "Skills", "Dreams"] {
            panel.says(name);
        }
        panel.go(&Spot::Menu);
        for name in ["Same page?", "Skills", "Where the work stands"] {
            panel.says(name);
        }
        for old in ["folded card", "old panel", "whole", "Dreamer"] {
            panel.never(old);
        }
        panel.go(&Spot::Card(6));
        panel.says("Same page?");
        panel.go(&Spot::Card(7));
        panel.says("Skills");
    });
}

#[test]
fn home_shows_the_question_that_waits_and_opens_it() {
    alone("home_shows_the_question_that_waits_and_opens_it", || {
        for size in [OWNER, NARROW, SLIM] {
            let mut panel = Panel::of(asked(), size);
            panel.says(ASK);
            let [x, y, w, h] = panel.rect("home-ask").expect("a row for the question");
            assert!(x >= 0. && x + w <= size.0 && y + h < size.1 - 74.);
            panel.tap("home-ask");
            assert!(
                panel.rt.state.pane.edition.detail.is_some(),
                "it did not open"
            );
            panel.says(ASK);
            panel.key("escape");
            assert!(panel.rt.state.pane.edition.detail.is_none());
            assert_eq!(panel.rt.state.active(), 0, "back on Home");
        }
        // No question, no row.
        let panel = Panel::of(room("full"), OWNER);
        assert!(panel.rect("home-ask").is_none());
    });
}

#[test]
fn home_shows_the_newest_note_and_where_the_work_stands() {
    alone(
        "home_shows_the_newest_note_and_where_the_work_stands",
        || {
            let room = room("full");
            say(&room.paths, ItemKind::Decision, NOTE, None, 260.);
            let mut panel = Panel::of(room, OWNER);
            panel.says(NOTE);
            panel.says("Text parity is ready for review.");
            panel.tap("home-work");
            panel.says("Where the work stands");
            panel.says("3 notes kept");
        },
    );
}

/// The title, and one quiet line under it, on every page. A narrow panel drops words, never the
/// question. (By the cell, with every kind of session: title_cases.rs.)
#[test]
fn the_title_bar_names_the_session_its_context_and_who_waits() {
    alone(
        "the_title_bar_names_the_session_its_context_and_who_waits",
        || {
            for size in [OWNER, NARROW, SLIM] {
                let mut panel = Panel::of(asked(), size);
                for page in ["", "v", "l"] {
                    if !page.is_empty() {
                        panel.key(page);
                    }
                    let line = panel.title_line();
                    let title = panel.said("title-name");
                    assert_eq!(title.as_deref(), Some("Rune panel"), "{size:?}");
                    assert!(line.contains("19%"), "{size:?} {line}");
                    assert!(line.contains("1 waits for you"), "{size:?} {line}");
                    if page.is_empty() {
                        // Home has the count once, on its Bridge card.
                        assert_eq!(panel.said("title-people"), None);
                    } else if size != SLIM {
                        let who = panel.said("title-people").expect("who is in the room");
                        assert!(who.contains("subagents"), "{size:?} {who}");
                    }
                }
            }
            // Alone, it counts nobody.
            let alone = Panel::state("02-running", OWNER);
            assert!(!alone.title_line().contains("wait"));
            assert_eq!(alone.said("title-people"), None);
        },
    );
}
impl<T> Panel<T> {
    /// What the bar's own line says, in reading order.
    fn title_line(&self) -> String {
        let all = self.rt.elements();
        let bar = all
            .iter()
            .find(|e| e.key.as_deref() == Some("title-line") && !e.exiting)
            .map(|e| e.rect);
        let Some([x, y, w, h]) = bar else {
            return String::new();
        };
        assert!(y + h <= 56., "it leaves the bar");
        let mode = self.rect("appearance").expect("the light button");
        assert!(x + w <= mode[0], "it runs under the button");
        let inside = all.iter().filter(|e| {
            !e.exiting && e.rect[0] >= x - 0.5 && e.rect[1] >= y - 0.5 && e.rect[1] < y + h
        });
        let words: Vec<String> = inside.filter_map(|e| e.text.clone()).collect();
        words.join(" ")
    }
}

/// The title bar said 4 agents and 3 peers, the card under it 6 participants.
#[test]
fn every_page_counts_the_room_the_same_way() {
    alone("every_page_counts_the_room_the_same_way", || {
        let mut panel = Panel::of(asked(), OWNER);
        let count = panel.rt.state.pane.edition.facts.count;
        let team = panel.rt.state.pane.native_team_members();
        assert_eq!(team.len(), count.sessions + count.workers, "on the card");
        assert!(count.sessions > 1 && count.subagents > 0);
        assert_eq!(
            count.by_vendor.iter().sum::<usize>(),
            count.sessions + count.workers + count.subagents
        );
        let people = count.people();
        let said = panel.words().lines().filter(|l| *l == people).count();
        assert_eq!(said, 1, "once on Home, on the Bridge card");
        panel.never("participant");
        panel.key("a");
        assert_eq!(panel.said("title-people"), Some(people));
        panel.says(&format!("{} subagents", count.subagents));
        // The map has a session that is away and the card has no icon for it: "+1 more" is that one.
        let one = Panel::of(room("one"), OWNER);
        let count = one.rt.state.pane.edition.facts.count;
        let drawn = one.rt.state.pane.native_team_members().len();
        assert_eq!((drawn, count.people().as_str()), (1, "2 sessions"));
        one.says("2 sessions");
        one.says("+1 more");
    });
}
impl<T> Panel<T> {
    /// The words on one element or straight under it.
    fn said(&self, key: &str) -> Option<String> {
        let all = self.rt.elements();
        let at = all
            .iter()
            .position(|e| e.key.as_deref() == Some(key) && !e.exiting)?;
        let [x, y, w, h] = all[at].rect;
        let inside = |r: [f32; 4]| {
            r[0] >= x - 0.5 && r[1] >= y - 0.5 && r[0] + r[2] <= x + w + 2. && r[1] <= y + h
        };
        all[at..]
            .iter()
            .filter(|e| !e.exiting && inside(e.rect))
            .find_map(|e| e.text.clone())
    }
}

#[test]
fn a_name_under_an_icon_ends_at_a_word_that_can_stand_there() {
    alone(
        "a_name_under_an_icon_ends_at_a_word_that_can_stand_there",
        || {
            for size in [OWNER, NARROW, SLIM] {
                let panels = ["full", "nine"].map(|name| Panel::of(room(name), size));
                let team = panels[0].rt.state.pane.native_team_members();
                let whole: Vec<&str> = team.iter().filter_map(|m| m["name"].as_str()).collect();
                let all = panels.each_ref().map(Panel::words).join("\n");
                let you = |l: &&str| ["You", "You · Lead"].contains(l);
                assert_eq!(all.lines().filter(you).count(), 2, "{size:?}\n{all}");
                for line in all.lines() {
                    let name = line.trim_end_matches(" · Lead");
                    let last = name.split_whitespace().last().unwrap_or_default();
                    for bad in ["the…", "of…", "a…", "for…", "and…", "…", "·…"] {
                        assert!(last != bad, "{size:?} {line:?} in\n{all}");
                    }
                    // A title that is cut says so.
                    let cut = whole
                        .iter()
                        .any(|t| name.contains(' ') && t.len() > name.len() && t.starts_with(name));
                    assert!(!cut, "{size:?} {line:?} is cut without a mark in\n{all}");
                }
            }
        },
    );
}

/// Idle people stood on Home while the ones at work were behind "+N more".
#[test]
fn who_works_stands_on_home_before_who_is_idle() {
    alone("who_works_stands_on_home_before_who_is_idle", || {
        for name in ["nine", "members7"] {
            let room = room(name);
            // The one that joined last of all is at work.
            let (db, id) = open_room(&room.paths);
            let last = match name {
                "nine" => "c0de-8",
                _ => "c0de-m6",
            };
            let who = origin(Provider::Codex, last);
            db.begin_turn(&id, &who, "turn-9", Some("Reads."), NOW - 60.)
                .unwrap();
            let panel = Panel::of(room, OWNER);
            let s = &panel.rt.state;
            let at = s.pane.native_team_members().iter();
            let at = at.take_while(|m| !m["session"].as_str().unwrap_or("").ends_with(last));
            let member = format!("member-{}", at.count());
            assert!(panel.rect(&member).is_some(), "{name}: {member} hides");
            let team = s.pane.native_team_members();
            assert!(team.len() > 5, "{name} fits");
            let rank = |i: usize| {
                let m = &team[i];
                let key = csr_engine::bridge::team::bare(m["session"].as_str().unwrap());
                let act = s.pane.edition.map.node(key).map(|n| n.act);
                m["role"] == "lead"
                    || m["you"] == true
                    || act == Some(csr_engine::companion::bridge_view::map::Act::Working)
            };
            let (shown, hidden): (Vec<usize>, Vec<usize>) =
                (0..team.len()).partition(|i| panel.rect(&format!("member-{i}")).is_some());
            assert_eq!(shown.len(), 5, "{name}");
            if hidden.iter().any(|&i| rank(i)) {
                assert!(shown.iter().all(|&i| rank(i)), "{name}: one at work hides");
            }
        }
    });
}

/// "Goals unavailable" was all that said so.
#[test]
fn a_bridge_that_is_off_says_so_and_how_to_turn_it_on() {
    alone("a_bridge_that_is_off_says_so_and_how_to_turn_it_on", || {
        for size in [OWNER, NARROW, SLIM] {
            let room = asked();
            let off = json!({"at": 1, "from": "test", "on": false, "vendors": []});
            std::fs::write(room.paths.keep.join("bridge.json"), off.to_string()).unwrap();
            let mut panel = Panel::of(room, size);
            assert!(!panel.rt.state.pane.edition.bridge_enabled);
            panel.says("Off: agents do not see each other");
            panel.says("Need the Bridge, which is off");
            panel.tap("team-more");
            assert_eq!(panel.rt.state.spot(), Spot::Tab(5));
            panel.says("Turn bridge on");
        }
    });
}

/// The old panel answered the dream on Home with 1 to 4 and opened it with y.
#[test]
fn the_old_keys_still_answer_the_dream_on_home() {
    alone("the_old_keys_still_answer_the_dream_on_home", || {
        for (key, answer) in [
            ("1", "helpful"),
            ("2", "thought_of_it"),
            ("3", "not_relevant"),
        ] {
            let mut panel = Panel::state("02-running", OWNER);
            let dream = crate::theme::bento::home_dream(&panel.rt.state).expect("a dream");
            // On another page the key answers nothing there.
            panel.go(&Spot::Card(6));
            panel.key(key);
            assert!(panel.rt.state.deck.rating.is_none());
            panel.go(&Spot::Home);
            panel.key(key);
            let rated = panel.rt.state.rating_of(&dream).map(|r| r.choice.clone());
            assert_eq!(rated.as_deref(), Some(answer));
            panel.key("u");
            assert!(panel.rt.state.deck.rating.is_none());
        }
        let mut panel = Panel::state("02-running", OWNER);
        panel.key("y");
        assert_eq!(panel.rt.state.spot(), Spot::Dreamer);
    });
}

/// The next dream took the place of a rated one at once, with no word and no way back, and a
/// second press rated it too.
#[test]
fn a_rating_is_said_and_can_be_taken_back() {
    alone("a_rating_is_said_and_can_be_taken_back", || {
        for page in [Spot::Home, Spot::Dreamer, Spot::Tab(3)] {
            let (home, paths) = state_home("02-running");
            let written = answers_after(&paths);
            let lock = paths.clone();
            let mut panel = Panel::open(home, paths, "sess-now", OWNER);
            panel.go(&page);
            let question = panel.rt.state.pane.edition.question.clone();
            let dreams = panel.rt.state.pane.native_dreams();
            // Twice in a row, as a hasty hand does: it is one rating, and the dream stays.
            panel.tap("helpful");
            assert_eq!(written(), ["helpful"], "{page:?}: written at once");
            let rated = panel.rt.state.deck.rating.as_ref().unwrap().id.clone();
            let others: Vec<_> = dreams.iter().filter(|d| d["id"] != *rated).collect();
            panel.tap("helpful");
            panel.says("Marked helpful");
            assert_eq!(panel.rt.state.pane.edition.question, question, "{page:?}");
            assert_eq!(panel.rt.state.pane.native_dreams(), dreams, "{page:?}");
            // While another program holds the log, the rating stands and the Undo stays there.
            let held = hold(&lock);
            panel.tap("dream-undo");
            panel.says("Couldn’t undo");
            drop(held);
            panel.tap("dream-undo");
            panel.never("Marked");
            assert_eq!(written(), ["helpful", "undone"], "{page:?}");
            assert_eq!(panel.rt.state.pane.native_dreams(), dreams, "open again");
            // Changed for another one, then left alone: the last one counts.
            panel.tap("helpful");
            panel.tap("not_relevant");
            panel.says("Marked not relevant");
            panel.go(&Spot::Card(5));
            let last = ["helpful", "undone", "not_relevant"];
            assert_eq!(written()[2..], last, "{page:?}: once each");
            panel.go(&page);
            let shown = |panel: &Panel<tempfile::TempDir>| panel.rt.state.pane.native_dreams();
            assert!(shown(&panel).iter().eq(others.clone()), "{page:?}");
            panel.never("Marked");
            // One that could not be written is not shown as marked, and the dream stays.
            let held = hold(&lock);
            panel.tap("helpful");
            panel.says("Couldn’t save");
            panel.never("Marked");
            drop(held);
            assert!(shown(&panel).iter().eq(others), "{page:?}");
            assert_eq!(written().len(), 5, "{page:?}");
        }
    });
}
/// The answers that came into the dream log after this call.
fn answers_after(paths: &Paths) -> impl Fn() -> Vec<String> {
    let file = paths.keep.join("dreams.jsonl");
    let read = move || std::fs::read_to_string(&file).unwrap();
    let before = read().lines().count();
    move || {
        let log = read();
        let rows = log.lines().skip(before).map(|line| {
            let row: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(row["kind"], "answer", "a dream is never written again");
            row["answer"].as_str().unwrap().to_owned()
        });
        rows.collect()
    }
}
/// Another program writes the dream log for as long as this is held.
fn hold(paths: &Paths) -> std::fs::File {
    let lock = std::fs::File::open(paths.keep.join(".dreams.lock")).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    lock
}

/// A rating waited eight seconds in memory, so a crash or a restart of the panel lost it.
#[test]
fn a_panel_killed_a_second_after_the_press_has_kept_the_answer() {
    let name = "a_panel_killed_a_second_after_the_press_has_kept_the_answer";
    alone(name, || {
        const HOME: &str = "CSR_PAGE_KILLED_IN";
        const PRESS: &str = "CSR_PAGE_KILLED_AFTER";
        if let Some(home) = std::env::var_os(HOME) {
            let paths = Paths::new(home.into());
            let pressed = paths.keep.join("pressed");
            let mut panel = Panel::open((), paths, "sess-now", OWNER);
            for key in std::env::var(PRESS).unwrap().split(' ') {
                panel.tap(key);
            }
            std::fs::write(pressed, "").unwrap();
            std::thread::sleep(Duration::from_secs(60));
            panic!("nobody killed this panel");
        }
        let test = format!("theme::pages_tests::{name}");
        for (press, kept) in [
            ("helpful", &["helpful"][..]),
            ("helpful dream-undo", &["helpful", "undone"][..]),
        ] {
            let (home, paths) = state_home("02-running");
            let written = answers_after(&paths);
            let first = Panel::open((), paths.clone(), "sess-now", OWNER);
            let on_home = crate::theme::bento::home_dream(&first.rt.state).unwrap();
            let mut dreams = first.rt.state.pane.native_dreams();
            if kept.len() == 1 {
                dreams.retain(|d| *d != on_home);
            }
            let mut panel = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture"])
                .env(HOME, &paths.home)
                .env(PRESS, press)
                .spawn()
                .unwrap();
            let until = Instant::now() + Duration::from_secs(60);
            while !paths.keep.join("pressed").exists() {
                assert!(Instant::now() < until && panel.try_wait().unwrap().is_none());
                std::thread::sleep(Duration::from_millis(20));
            }
            std::thread::sleep(Duration::from_secs(1));
            // Signal 9: nothing of the panel runs after it.
            panel.kill().unwrap();
            assert!(!panel.wait().unwrap().success());
            assert_eq!(written(), kept, "{press}");
            // The next panel of this session reads the same.
            let next = Panel::open(home, paths, "sess-now", OWNER);
            assert_eq!(next.rt.state.pane.native_dreams(), dreams, "{press}");
        }
    });
}

/// The strip of a dream that the agent has stood in the place of the note with the Undo.
#[test]
fn a_dream_the_agent_has_can_be_rated_and_the_rating_taken_back() {
    let name = "a_dream_the_agent_has_can_be_rated_and_the_rating_taken_back";
    alone(name, || {
        let (home, paths) = state_home("02-running");
        let first = Panel::open((), paths.clone(), "sess-now", OWNER);
        let dream = crate::theme::bento::home_dream(&first.rt.state).expect("a dream");
        let sent = json!({"kind":"duck","id":dream["id"],"state":"sent","at":NOW - 5.});
        csr_engine::companion::dreams::keep(&paths, &sent).unwrap();
        let written = answers_after(&paths);
        let mut panel = Panel::open(home, paths, "sess-now", OWNER);
        panel.says("Sent to the agent");
        panel.tap("helpful");
        panel.says("Marked helpful");
        panel.tap("dream-undo");
        panel.says("Sent to the agent");
        assert_eq!(written(), ["helpful", "undone"]);
    });
}

/// What a person is told to do names the agent beside the panel.
#[test]
fn a_step_names_the_agent_of_this_session() {
    alone("a_step_names_the_agent_of_this_session", || {
        let codex = "codex:01a00000-0000-7000-8000-000000000001";
        for (sid, who) in [("sess-now", "Claude"), (codex, "Codex")] {
            let room = stopped(asked());
            let paths = room.paths.clone();
            let mut panel = Panel::open(room, paths, sid, OWNER);
            let step = format!("Tell {who}: start the Self-Reflect service.");
            panel.says(&step);
            panel.key("v");
            panel.says(&step);
        }
    });
}

/// A new session opened on nothing: the old panel had what the last one here did.
#[test]
fn a_new_session_says_what_the_last_one_did() {
    alone("a_new_session_says_what_the_last_one_did", || {
        let mut panel = Panel::state("01-empty", OWNER);
        panel.rt.update(|s, _| {
            s.pane.edition.facts.work = Default::default();
            s.pane.edition.before = vec![
                ("Last time here, 17m ago".into(), "Fixed the reader.".into()),
                ("Earlier here, 2d ago, done".into(), "Name the panel".into()),
            ];
        });
        panel.rest();
        panel.says("Last time");
        panel.says("Fixed the reader.");
        let page = crate::theme::bento::work_page(&panel.rt.state);
        assert_eq!(page.rows.len(), 2);
        assert!(page.rows[1].0.starts_with("Earlier here"));
        // It stands where the empty goals card stood, whole, and opens the page with all of it.
        let [x, y, w, h] = panel.rect("open-0").unwrap();
        let [_, duck, _, tall] = panel.rect("open-rsi").unwrap();
        assert!(duck + tall <= y && y + h <= panel.rect("pulse-dock").unwrap()[1]);
        assert!(x >= 0. && x + w <= OWNER.0);
        panel.says("Earlier here, 2d ago, done: Name the panel");
        assert!(panel.rect("goals-all").is_some(), "no way to the goals");
        panel.tap("open-0");
        assert_eq!(panel.rt.state.spot(), Spot::Work);
        panel.says("Earlier here, 2d ago, done");
    });
}

impl<T> Panel<T> {
    /// Give the reader of the room its time, as the pane's own tick does.
    fn read_room(&mut self, paths: &Paths) {
        self.rt.state.reader = crate::reader::Reader::new(&paths.keep, &repo());
        for _ in 0..200 {
            let on = self.rt.state.reads_room();
            if self.rt.state.reader.tick(on, NOW) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.rt.update(|_, _| {});
        self.rest();
    }
}

/// Beside a session with no thread of its own the page was empty, though the room had notes.
#[test]
fn threads_without_one_of_their_own_show_the_rooms() {
    alone("threads_without_one_of_their_own_show_the_rooms", || {
        const NONE: &str = "This session has no threads yet.";
        // Threads of its own: the room's notes stand between them, with no heading.
        let room = asked();
        let paths = room.paths.clone();
        let mut own = Panel::of(room, OWNER);
        own.key("t");
        own.read_room(&paths);
        own.says(NOTE);
        own.never(NONE);
        assert!(own.rect("room-threads").is_none());
        // A press on a note opens the note, and Back is the list again.
        own.tap("note-0");
        assert_eq!(own.rt.state.spot(), Spot::Detail);
        own.says(ASK);
        own.key("escape");
        assert_eq!(own.rt.state.spot(), Spot::Tab(2));
        // None of its own, in the same room.
        let room = asked();
        let paths = room.paths.clone();
        let mut new = Panel::open(room, paths.clone(), "sess-fresh", OWNER);
        new.go(&Spot::Tab(2));
        assert_eq!(new.rt.state.spot(), Spot::Tab(2));
        new.read_room(&paths);
        new.says(NONE);
        new.says("In this room");
        new.says(NOTE);
        // No room at all.
        let (home, paths) = state_home("01-empty");
        let mut alone = Panel::open(home, paths.clone(), "sess-fresh", OWNER);
        alone.go(&Spot::Tab(2));
        alone.read_room(&paths);
        alone.says("No threads recorded for this session.");
        alone.never("In this room");
    });
}

#[test]
fn bridge_notes_in_threads_keep_the_sender_side_and_exact_item() {
    alone(
        "bridge_notes_in_threads_keep_the_sender_side_and_exact_item",
        || {
            let room = room("chat");
            let paths = room.paths.clone();
            let mut panel = Panel::of(room, (455., 2600.));
            panel.key("t");
            panel.read_room(&paths);
            let own = panel
                .rt
                .state
                .reader
                .rows
                .iter()
                .position(|r| r.session == "sess-now" && r.summary.starts_with("Yes."))
                .unwrap();
            let peer = panel
                .rt
                .state
                .reader
                .rows
                .iter()
                .position(|r| r.session == "chat-codex" && r.summary.starts_with("Should"))
                .unwrap();
            let incoming = panel.rect(&format!("chat-bubble-{peer}")).unwrap();
            let outgoing = panel.rect(&format!("chat-bubble-{own}")).unwrap();
            assert!(incoming[0] < outgoing[0]);
            panel.tap(&format!("note-{peer}"));
            assert_eq!(panel.rt.state.spot(), Spot::Detail);
            panel.says("Should the equal scores keep their original order?");
        },
    );
}

/// Every row looked like a button, and a press on a whole one only darkened it.
#[test]
fn a_row_that_is_whole_is_no_button() {
    alone("a_row_that_is_whole_is_no_button", || {
        let mut panel = Panel::state("02-running", OWNER);
        panel.key("l");
        // One with a commit opens the commits, and Back is the list again.
        assert!(panel.rt.state.pane.edition.facts.changes[0]
            .commit
            .is_some());
        panel.tap("story-0");
        assert_eq!(panel.rt.state.spot(), Spot::Log);
        panel.key("escape");
        assert_eq!(panel.rt.state.spot(), Spot::Tab(1));
        // Nothing proves the third: it lies flat until there is more of it to read.
        assert!(panel.rt.state.pane.edition.facts.changes[2]
            .commit
            .is_none());
        let press = |panel: &mut Panel<tempfile::TempDir>| {
            panel.tap("story-2");
            panel.rt.state.chosen.is_some()
        };
        assert!(!press(&mut panel), "a short change opened");
        let long = "The reader streams chunks. ".repeat(12);
        panel
            .rt
            .update(move |s, _| s.pane.edition.facts.changes[2].now = long);
        panel.rest();
        assert!(press(&mut panel), "a long one stays shut");
    });
}

/// With no goal the card took six rows to say so.
#[test]
fn no_goals_take_one_line() {
    alone("no_goals_take_one_line", || {
        let panel = Panel::of(room("full"), OWNER);
        assert!(panel.rect("open-0").unwrap()[3] <= 48.);
        panel.says("None yet");
    });
}

#[test]
fn changes_say_what_was_there_before_and_what_proves_them() {
    alone(
        "changes_say_what_was_there_before_and_what_proves_them",
        || {
            let mut panel = Panel::state("02-running", OWNER);
            panel.key("l");
            panel.says("The reader streams chunks.");
            panel.says("The reader loaded a whole transcript.");
            panel.says("8e4e3f27");
            panel.says("Unverified");
        },
    );
}

#[test]
fn the_quota_figure_speaks_in_words() {
    alone("the_quota_figure_speaks_in_words", || {
        let mut panel = Panel::state("02-running", OWNER);
        panel.key("i");
        panel.never("7D 52%»");
        for words in [
            "5 hours",
            "Runs out about",
            "192k of 1M",
            "Messages",
            "Summary",
            "Fresh tokens in each turn",
        ] {
            panel.says(words);
        }
    });
}

#[test]
fn a_dream_shows_how_sure_it_is_and_where_it_comes_from() {
    alone(
        "a_dream_shows_how_sure_it_is_and_where_it_comes_from",
        || {
            let mut panel = Panel::state("02-running", OWNER);
            panel.key("d");
            panel.says("0.82");
            panel.says("6ca2a4d5");
            panel.says("pane redesign");
            // The four answers are Home's row of small icons, inside the question's card.
            let card = panel.rect("expanded-story").unwrap();
            for key in ["helpful", "thought_of_it", "not_relevant", "ask_claude"] {
                let [x, y, w, h] = panel.rect(key).unwrap();
                assert!(w < 140. && x >= card[0] && x + w <= card[0] + card[2]);
                assert!(y >= card[1] && y + h <= card[1] + card[3]);
            }
            let next = panel.rt.state.deck.neighbor(1).unwrap();
            panel.tap("dream-next");
            assert_eq!(panel.rt.state.deck.index, next);
        },
    );
}

#[test]
fn threads_carry_a_mark_for_their_kind() {
    alone("threads_carry_a_mark_for_their_kind", || {
        let mut panel = Panel::state("02-running", OWNER);
        panel.key("t");
        let rows = &panel.rt.state.pane.edition.timeline;
        assert!(rows.len() > 5);
        let mut kinds: Vec<String> = (rows.iter().take(12))
            .map(|r| match r.lead == "! " {
                true => "risk".into(),
                false => format!("{:?}", r.kind).to_lowercase(),
            })
            .collect();
        kinds.sort();
        kinds.dedup();
        assert!(kinds.len() > 2, "{kinds:?}");
        for kind in kinds {
            if kind == "compact" {
                assert!(panel.rect("event-compact").is_some());
                assert!(panel.rect("kind-compact").is_none());
                continue;
            }
            assert!(
                panel.rect(&format!("kind-{kind}")).is_some(),
                "no mark for {kind}"
            );
        }
    });
}

/// The log could be reached only with an option on the command line.
#[test]
fn the_log_opens_from_the_more_page() {
    alone("the_log_opens_from_the_more_page", || {
        let mut panel = Panel::state("02-running", OWNER);
        panel.key("?");
        let rows = panel.rt.elements();
        let row = rows
            .iter()
            .find(|e| e.key.is_some() && e.label.as_deref() == Some("Commit log"));
        let row = row.and_then(|e| e.key.clone()).expect("a row for the log");
        panel.tap(&row);
        assert_eq!(panel.rt.state.spot(), Spot::Log, "it did not open");
        panel.says("Commits under your past work");
        panel.key("escape");
        assert!(panel.rt.state.summary.is_none());
    });
}

/// No session, no dreams, no Bridge: every page opens and says so in words.
#[test]
fn every_page_stands_with_nothing_to_show() {
    alone("every_page_stands_with_nothing_to_show", || {
        for name in ["01-empty", "08b-nothing", "05-compacting"] {
            for size in [OWNER, SLIM] {
                let mut panel = Panel::state(name, size);
                for page in [
                    "a", "a", "v", "i", "v", "d", "d", "l", "escape", "t", "escape", "?",
                ] {
                    panel.key(page);
                    let words = panel.words();
                    assert!(words.lines().count() > 2, "{name} {page}: {words}");
                    for bad in ["NaN", "null", "inf"] {
                        assert!(!words.contains(bad), "{name} {page}: {words}");
                    }
                }
            }
        }
    });
}
