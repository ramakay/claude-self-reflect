//! The pages other than Bridge, as a person reads them: what each says of a room at work, and what
//! it says when there is nothing. Each case runs in a process of its own, for the panel's settings
//! are read once.
use super::room_export::{room, Room};
use crate::native_cases::pane_home::{args, repo, NOW};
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
