//! The goals card and its pages, pressed the way a terminal presses them: by the cell. Each case
//! runs in a process of its own, for the pane's settings are read once, on a scratch home.
use super::*;
use csr_engine::bridge::{
    goals::store::{Goal, Proposal},
    scope,
    store::{default_path, BridgeStore},
};
use native_cases::pane_home::{args, repo, state_home, NOW};
use std::path::PathBuf;

const TITLES: [&str; 6] = [
    "Pillar 1: every upgrade leaves the new engine in use",
    "Pillar 2: the pane stays still while nothing happens",
    "Pillar 3: search finds a paraphrase in the top five, also when the words are all different and the note is old",
    "Pillar 4: keep the installed build under 150 MB",
    "Pillar 5: a new user sees value on day one",
    "Pillar 6: no hook ever blocks the session",
];

/// Run `case` with the pane's own settings, at the owner's cell and zoom.
fn alone(name: &str, case: impl FnOnce()) {
    if env::var_os("CSR_GOAL_CASE").is_some() {
        csr_engine::companion::bridge_view::keep_room_reads(true);
        return case();
    }
    // A Linux runner has no GPU: the panel is the classic one there (`companion::panel`).
    if !cfg!(target_os = "macos") && Painter::new(Page::of(10, 6, None)).is_err() {
        eprintln!("{name}: skipped, no GPU here");
        return;
    }
    // As the panel sets it for itself: without it no answer is taken.
    let (setting, on) = csr_engine::companion::panel::SETTINGS[0];
    for look in ["sage", "moss"] {
        let test = format!("pane_mode::goal_cases::{name}");
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env(setting, on)
            .env("CSR_GOAL_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_CELL_SCALE", "2.5,1,36")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env_remove("CSR_RUNE_FLOW")
            .env_remove("CSR_RUNE_SNAPSHOT")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let told = String::from_utf8_lossy(&out.stderr);
        eprint!("{told}");
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{look}: {said} {told}"
        );
    }
}

struct Card {
    _home: tempfile::TempDir,
    keep: PathBuf,
    room: String,
    pane: RunePane,
}
impl Card {
    fn new(goals: usize, rows: usize) -> Self {
        let card = Self::sized(goals, 38, rows);
        let wide = card.pane.size.view().1 .0;
        assert_eq!(wide.round(), 556., "the owner's width");
        card
    }

    fn sized(goals: usize, cols: usize, rows: usize) -> Self {
        kitty::set_cell_override(Some((26, 58)));
        Self::with_size(goals, Page::of(cols, rows, None))
    }
    fn with_size(goals: usize, size: Page) -> Self {
        let (home, paths) = state_home("02-running");
        native_cases::isolate_room(&paths);
        let keep = paths.keep.clone();
        let until = Instant::now() + Duration::from_secs(5);
        let (room, _) = scope::resolve_room(&repo(), until).unwrap();
        let db = BridgeStore::open(&default_path(&keep)).unwrap();
        for title in &TITLES[..goals] {
            db.propose_goal(&room, &candidate(title, title)).unwrap();
        }
        let mut a = args("main", "sess-now", size.cols, size.rows);
        a.frame = false;
        let mut card = Self {
            _home: home,
            keep,
            room,
            pane: built(Pane::new(paths, &a), Some(NOW), None, size).unwrap(),
        };
        card.rest();
        card
    }
    /// The pane as its loop leaves it: data read, laid out, at rest.
    fn rest(&mut self) {
        self.pane.rt.update(|s, _| s.draw("due"));
        for _ in 0..80 {
            if !self.pane.rt.frame(0.05) {
                break;
            }
        }
    }

    /// The wheel, so many steps down, with the pointer on this row.
    fn wheel(&mut self, steps: usize, row: u16) {
        for _ in 0..steps {
            let middle = self.pane.size.cols as u16 / 2;
            self.pane.scroll(middle, row, false);
        }
        for _ in 0..80 {
            if !self.pane.rt.frame(0.05) {
                break;
            }
        }
    }

    /// What the loop does until the answer is written.
    fn written(&mut self) {
        let from = Instant::now();
        while !self.pane.pane().native_goals_settled() {
            assert!(from.elapsed() < Duration::from_secs(9), "no word came");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.rest();
    }
    fn db(&self) -> BridgeStore {
        BridgeStore::open(&default_path(&self.keep)).unwrap()
    }
    fn goals(&self) -> Vec<Goal> {
        self.db().goals(&self.room, "project", false).unwrap()
    }
    fn accepted(&self) -> Vec<i64> {
        let goals = self.goals();
        let yes = goals.iter().filter(|g| g.feedback == "accepted");
        yes.inspect(|g| assert!(g.shared)).map(|g| g.id).collect()
    }
    /// The middle cell of the target with this key.
    fn cell(&self, key: &str) -> (u16, u16) {
        let cells = self.cells(key);
        *cells
            .get(cells.len() / 2)
            .unwrap_or_else(|| panic!("no cell reaches {key}"))
    }
    /// Every cell whose press goes to the target with this key.
    fn cells(&self, key: &str) -> Vec<(u16, u16)> {
        let (cols, rows) = (self.pane.size.cols as u16, self.pane.size.rows as u16);
        (0..rows)
            .flat_map(|row| (0..cols).map(move |col| (col, row)))
            .filter(|&(col, row)| {
                let (x, y) = self.pane.size.point(col, row);
                self.pane.goal_at(x, y).as_deref() == Some(key)
            })
            .collect()
    }
    fn click(&mut self, key: &str) {
        let (col, row) = self.cell(key);
        self.pane.click(col, row);
    }
    /// A press on a button of the page, by its key.
    fn button(&mut self, key: &str) {
        let (col, row) = self.over(key);
        self.pane.click(col, row);
    }
    /// The cell whose middle is nearest to the middle of this target.
    fn over(&self, key: &str) -> (u16, u16) {
        let [x, y, w, h] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        let far = |(col, row): (u16, u16)| {
            let (a, b) = self.pane.size.point(col, row);
            (a - x - w / 2.).abs() + (b - y - h / 2.).abs()
        };
        let (cols, rows) = (self.pane.size.cols as u16, self.pane.size.rows as u16);
        let all = (0..rows).flat_map(|row| (0..cols).map(move |col| (col, row)));
        all.min_by(|a, b| far(*a).total_cmp(&far(*b))).unwrap()
    }
    fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let all = self.pane.rt.elements();
        all.iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
            .map(|e| e.rect)
    }
    fn says(&self, words: &str) -> bool {
        let all = self.pane.rt.elements();
        all.iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(words)))
    }
    /// What the picture shows of one goal: a filled circle, and the word under the title.
    fn shows(&self, id: i64) -> (bool, bool) {
        let [_, top, _, tall] = self.rect(&format!("goal-yes-{id}")).expect("its row");
        let all = self.pane.rt.elements();
        let inside = |y: f32| (top..top + tall).contains(&y);
        let mut live = all.iter().filter(|e| !e.exiting && inside(e.rect[1]));
        let on = live.clone().any(|e| e.key.as_deref() == Some("goal-on"));
        (on, live.any(|e| e.text.as_deref() == Some("Accepted")))
    }
}
fn candidate<'a>(title: &'a str, alias: &'a str) -> Proposal<'a> {
    Proposal {
        scope: "project",
        title,
        actor: "Charter",
        origin: "Charter of 10.1.6",
        alias,
        shared: false,
        candidate: true,
        criterion: "",
    }
}

#[test]
fn the_full_list_has_both_targets_for_every_goal() {
    alone("the_full_list_has_both_targets_for_every_goal", || {
        let mut card = Card::new(6, 60);
        let ids: Vec<i64> = card.goals().iter().map(|g| g.id).collect();
        card.button("goals-all");
        card.rest();
        assert!(card.pane.pane().native_goals_shown());
        assert!(card.says("6 to accept"));
        for (n, id) in ids.iter().enumerate() {
            card.click(&format!("goal-yes-{id}"));
            assert_eq!(card.shows(*id), (true, true));
            card.written();
            assert_eq!(card.accepted(), ids[..=n]);
            assert!(card.pane.pane().native_goals_shown(), "it stays open");
        }
        assert!(card.says("All accepted"));
        card.click(&format!("goal-read-{}", ids[3]));
        card.rest();
        assert_eq!(card.pane.pane().native_goal_page(), Some(ids[3]));
        // Undo and accept from the page.
        card.button("goal-answer");
        card.written();
        assert!(!card.accepted().contains(&ids[3]));
        card.button("goal-answer");
        card.written();
        assert!(card.accepted().contains(&ids[3]));
        // Reject asks once, for there is no way back from it.
        card.button("goal-reject");
        card.pane.rt.frame(0.);
        assert!(card.says("Yes, reject"));
        assert_eq!(card.goals().len(), 6);
        card.button("goal-reject");
        card.written();
        assert_eq!(card.goals().len(), 5);
        assert!(card.pane.pane().native_goals_shown());
        assert!(card.rect(&format!("goal-yes-{}", ids[3])).is_none());
        // From a page of the list back to the list, and out.
        card.click(&format!("goal-read-{}", ids[0]));
        card.rest();
        card.button("goal-correct");
        card.rest();
        assert!(card.pane.pane().editing_goal());
        card.pane.key("!");
        card.pane.key("enter");
        card.rest();
        assert_eq!(card.goals()[0].title, format!("{}!", TITLES[0]));
        assert_eq!(card.pane.pane().native_goal_page(), Some(ids[0]));
        card.pane.key("escape");
        card.rest();
        assert!(card.pane.pane().native_goals_shown());
        assert_eq!(card.pane.pane().native_goal_page(), None);
        card.pane.key("escape");
        card.rest();
        assert!(!card.pane.pane().native_goals().2);
    });
}

#[test]
fn tab_space_and_enter_do_what_the_two_clicks_do() {
    alone("tab_space_and_enter_do_what_the_two_clicks_do", || {
        let mut card = Card::new(3, 40);
        let ids: Vec<i64> = card.goals().iter().map(|g| g.id).collect();
        let focused = |card: &Card| {
            let all = card.pane.rt.elements();
            all.into_iter().find(|e| e.focused).and_then(|e| e.key)
        };
        card.pane.key("tab");
        card.rest();
        assert_eq!(focused(&card), Some(format!("goal-yes-{}", ids[0])));
        card.pane.key(" ");
        card.written();
        assert_eq!(card.accepted(), [ids[0]]);
        card.pane.key("tab");
        card.rest();
        assert_eq!(focused(&card), Some(format!("goal-read-{}", ids[0])));
        card.pane.key("shift+tab");
        card.rest();
        assert_eq!(focused(&card), Some(format!("goal-yes-{}", ids[0])));
        card.pane.key("tab");
        card.pane.key("enter");
        card.rest();
        assert_eq!(card.pane.pane().native_goal_page(), Some(ids[0]));
        card.pane.key("escape");
        card.rest();
        // Without a Tab, Space scrolls the page and answers nothing.
        card.pane.key(" ");
        card.rest();
        assert_eq!(card.accepted(), [ids[0]]);
        let all = card.pane.rt.elements();
        for (role, name) in [("checkbox", "Accept goal: "), ("link", "Read goal: ")] {
            let named = |e: &&rune::ElementInfo| {
                e.role == role && e.label.as_deref().is_some_and(|l| l.starts_with(name))
            };
            assert_eq!(all.iter().filter(named).count(), 3, "{name}");
        }
    });
}

/// The wheel turned and a press came before the page that shows it: what moved away is not
/// pressed, nor what came in its place. What stands still, the bar, is.
#[test]
fn a_press_behind_the_wheel_finds_what_stood_still() {
    alone("a_press_behind_the_wheel_finds_what_stood_still", || {
        // At the owner's height the page is longer than the screen.
        let mut card = Card::sized(6, 35, 30);
        let cells = (0..30).flat_map(|row| (0..35).map(move |col| (col, row)));
        let cells: Vec<(u16, u16)> = cells.collect();
        // The innermost target under the middle of every cell.
        let under = |card: &Card| {
            let all = card.pane.targets();
            let name = |&(col, row): &(u16, u16)| {
                let (x, y) = card.pane.size.point(col, row);
                let over = all.iter().filter(|(_, [left, top, w, h])| {
                    (*left..left + w).contains(&x) && (*top..top + h).contains(&y)
                });
                let least = over.min_by(|(_, a), (_, b)| (a[2] * a[3]).total_cmp(&(b[2] * b[3])));
                least.map(|(name, _)| name.clone())
            };
            cells.iter().map(name).collect::<Vec<_>>()
        };
        let was = under(&card);
        let (at, line) = card.over("Bridge");
        card.wheel(1, 15);
        let is = under(&card);
        let mut moved = 0;
        for (n, &(col, row)) in cells.iter().enumerate() {
            let plain = card.pane.aim(col, row) == card.pane.size.point(col, row);
            if plain && was[n].is_some() && was[n] != is[n] {
                moved += 1;
                let why = format!("{col}, {row}: {:?}, now {:?}", was[n], is[n]);
                assert!(!card.pane.late_click(col, row), "{why}");
            }
        }
        assert!(moved > 0, "the page did not move");
        assert_eq!(card.accepted(), [0i64; 0]);
        assert!(card.pane.late_click(at, line));
        assert_eq!(card.pane.rt.state.spot(), crate::nav::Spot::Tab(5));
    });
}
