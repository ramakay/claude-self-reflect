//! The goals card and its pages, pressed the way a terminal presses them: by the cell. Each case
//! runs in a process of its own, for the pane's settings are read once, on a scratch home.
use super::*;
use csr_engine::bridge::{
    goals::store::{Feedback, Goal, Proposal},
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
    /// The same on a plain screen: letters of half the size, which fill little of what holds them.
    fn small(goals: usize, rows: usize) -> Self {
        env::set_var("CSR_COMPANION_CELL_SCALE", "1,1,36");
        kitty::set_cell_override(Some((13, 29)));
        let size = Page::of(38, rows, None);
        assert!(size.pixels().0 < 600, "{:?}", size.pixels());
        Self::with_size(goals, size)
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
    /// What a pane reads on threads of its own is there: whether the duck is on, and what
    /// Self-Reflect told the agent. The page stands without them until then, on a full machine
    /// for longer (5 of 342 runs, 114 side by side), and the loop looks again. So must
    /// a case that compares the pages of two panes.
    fn answered(&mut self) {
        use csr_engine::companion::{duck_words::DuckMode, render::observation::ObsCard};
        let from = Instant::now();
        loop {
            let pane = self.pane.pane();
            pane.native_duck_tick();
            let duck = pane.native_duck_mode() != DuckMode::Unknown;
            if duck && !pane.native_lines(ObsCard::Handed).is_empty() {
                break;
            }
            assert!(from.elapsed() < Duration::from_secs(30), "no answer came");
            std::thread::sleep(Duration::from_millis(10));
            self.rest();
        }
        self.rest();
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
    /// The pictures of the loop until nothing is on its way any more.
    fn arrive(&mut self, cols: usize, rows: usize) {
        self.rest();
        let from = Instant::now();
        loop {
            self.pane.draw(cols, rows, false, false);
            if !self.pane.moving() {
                break;
            }
            assert!(from.elapsed() < Duration::from_secs(9), "it never rests");
            std::thread::sleep(FRAME);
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
    fn badge(&self) -> Option<String> {
        let [x, y, w, h] = self.rect("goals-waiting")?;
        let all = self.pane.rt.elements();
        all.iter()
            .filter(|e| !e.exiting && e.rect[0] >= x && e.rect[1] >= y)
            .filter(|e| e.rect[0] + e.rect[2] <= x + w && e.rect[1] + e.rect[3] <= y + h)
            .find_map(|e| e.text.clone())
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
fn one_click_on_a_circle_accepts_exactly_that_goal() {
    alone("one_click_on_a_circle_accepts_exactly_that_goal", || {
        let mut card = Card::new(6, 40);
        assert_eq!(card.badge().as_deref(), Some("6"));
        let ids: Vec<i64> = card.goals().iter().map(|g| g.id).collect();
        let shown: Vec<i64> = ids
            .iter()
            .copied()
            .filter(|id| card.rect(&format!("goal-yes-{id}")).is_some())
            .collect();
        assert!(shown.len() >= 2, "{shown:?}");
        // The targets: large enough, side by side, and no cell in two of them.
        for id in &shown {
            let yes = card.rect(&format!("goal-yes-{id}")).unwrap();
            let read = card.rect(&format!("goal-read-{id}")).unwrap();
            assert!(yes[2] >= 28. && yes[3] >= 28., "{yes:?}");
            assert!(yes[0] + yes[2] <= read[0] + 0.01, "{yes:?} {read:?}");
            assert!(card.cells(&format!("goal-yes-{id}")).len() >= 2);
            assert!(card.cells(&format!("goal-read-{id}")).len() >= 20);
        }
        for (n, id) in shown.iter().enumerate() {
            // Every cell of the circle, not only its middle: the first or the last by turns.
            let cells = card.cells(&format!("goal-yes-{id}"));
            let (col, row) = cells[n % 2 * (cells.len() - 1)];
            let before = card.rect(&format!("goal-yes-{id}"));
            card.pane.click(col, row);
            // At once: before the word from the store.
            assert_eq!(card.shows(*id), (true, true), "goal {id}");
            card.written();
            assert_eq!(card.accepted(), shown[..=n], "one click, one goal");
            assert_eq!(card.shows(*id), (true, true), "goal {id} after the write");
            assert_eq!(card.badge(), Some((5 - n).to_string()));
            assert_eq!(card.rect(&format!("goal-yes-{id}")), before, "no row moved");
            assert!(!card.pane.pane().native_goals().2, "no sheet opened");
        }
    });
}

#[test]
fn a_click_on_the_words_reads_and_never_accepts() {
    alone("a_click_on_the_words_reads_and_never_accepts", || {
        let mut card = Card::new(3, 40);
        let goal = card.goals()[2].clone();
        let key = format!("goal-read-{}", goal.id);
        let cells = card.cells(&key);
        for at in [0, cells.len() / 2, cells.len() - 1] {
            let (col, row) = cells[at];
            card.pane.click(col, row);
            card.rest();
            assert_eq!(card.pane.pane().native_goal_page(), Some(goal.id));
            for words in [
                TITLES[2],
                "What proves it",
                "Latest check",
                "Where it came from",
                "Charter of 10.1.6",
                "Accept",
                "Correct",
                "Reject",
            ] {
                assert!(card.says(&words.replace('-', "\u{2011}")), "{words}");
            }
            // It came from Home, so one step back is Home.
            card.pane.key("escape");
            card.rest();
            assert!(!card.pane.pane().native_goals().2);
            assert!(card.accepted().is_empty());
        }
        // Nothing was written.
        assert!(card.goals().iter().all(|g| g.revision == 1));
    });
}

#[test]
fn a_second_click_takes_the_yes_back() {
    alone("a_second_click_takes_the_yes_back", || {
        let mut card = Card::new(1, 40);
        let id = card.goals()[0].id;
        let key = format!("goal-yes-{id}");
        card.click(&key);
        card.written();
        assert_eq!(card.accepted(), [id]);
        assert_eq!(card.badge(), None, "nothing waits");
        card.click(&key);
        assert_eq!(card.shows(id), (false, false), "at once");
        card.written();
        let goal = card.goals().remove(0);
        assert_eq!((goal.feedback.as_str(), goal.shared), ("candidate", false));
        assert_eq!(goal.revision, 3);
        assert_eq!(card.badge().as_deref(), Some("1"));
        // Two quick clicks: both are written, in their order.
        card.click(&key);
        card.click(&key);
        card.written();
        card.pane.pane().native_goals_settled();
        std::thread::sleep(Duration::from_millis(300));
        card.pane.pane().native_goals_settled();
        card.rest();
        assert_eq!(card.shows(id), (false, false));
        assert!(card.accepted().is_empty());
    });
}

#[test]
fn a_failed_write_turns_back_and_says_why() {
    alone("a_failed_write_turns_back_and_says_why", || {
        let mut card = Card::new(2, 40);
        let id = card.goals()[1].id;
        let key = format!("goal-yes-{id}");
        // Another session holds the store for longer than the write waits.
        let other = rusqlite::Connection::open(default_path(&card.keep)).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let from = Instant::now();
        card.click(&key);
        // Shown before the write returns: the click waits for nothing.
        assert!(from.elapsed() < Duration::from_millis(1500));
        assert_eq!(card.shows(id), (true, true));
        card.written();
        assert_eq!(card.shows(id), (false, false), "turned back");
        assert!(card.says("Not saved. The store is busy."));
        other.execute_batch("ROLLBACK").unwrap();
        assert!(card.accepted().is_empty());
        card.click(&key);
        card.written();
        assert_eq!(card.accepted(), [id]);
        assert_eq!(card.shows(id), (true, true));
        assert!(!card.says("Not saved."));
        // The bridge is turned off under the picture.
        scope::set_enabled(&card.keep, false, "test", &[]).unwrap();
        card.click(&key);
        card.pane.rt.frame(0.);
        let from = Instant::now();
        while !card.pane.pane().native_goals_settled() {
            assert!(from.elapsed() < Duration::from_secs(9));
        }
        card.pane.rt.update(|_, _| {});
        card.pane.rt.frame(0.);
        assert!(card.says("Not saved. The bridge is off."));
        assert!(card.shows(id).0, "still accepted");
    });
}

#[test]
fn a_redraw_between_press_and_release_keeps_the_click() {
    alone("a_redraw_between_press_and_release_keeps_the_click", || {
        let mut card = Card::new(3, 40);
        let ids: Vec<i64> = card.goals().iter().map(|g| g.id).collect();
        for (n, id) in ids.iter().enumerate() {
            let (col, row) = card.cell(&format!("goal-yes-{id}"));
            let (x, y) = card.pane.size.point(col, row);
            card.pane.rt.pointer_down(x, y);
            card.pane.rt.frame(0.016);
            card.pane.rt.update(|s, _| s.draw("due"));
            card.pane.rt.frame(0.016);
            card.pane.rt.pointer_up(x, y);
            card.pane.rt.frame(0.);
            card.written();
            assert_eq!(card.accepted(), ids[..=n]);
        }
        // The same for the words.
        let (col, row) = card.cell(&format!("goal-read-{}", ids[1]));
        let (x, y) = card.pane.size.point(col, row);
        card.pane.rt.pointer_down(x, y);
        card.pane.rt.frame(0.016);
        card.pane.rt.update(|s, _| s.draw("due"));
        card.pane.rt.frame(0.016);
        card.pane.rt.pointer_up(x, y);
        card.rest();
        assert_eq!(card.pane.pane().native_goal_page(), Some(ids[1]));
    });
}

#[test]
fn a_click_during_a_redraw_finds_only_the_same_goal() {
    alone("a_click_during_a_redraw_finds_only_the_same_goal", || {
        let mut card = Card::new(3, 40);
        let ids: Vec<i64> = card.goals().iter().map(|g| g.id).collect();
        let (col, row) = card.cell(&format!("goal-yes-{}", ids[1]));
        // There was no picture before this one.
        assert!(!card.pane.late_click(col, row));
        card.click(&format!("goal-yes-{}", ids[0]));
        assert!(card.pane.late_click(col, row));
        card.written();
        card.pane.pane().native_goals_settled();
        std::thread::sleep(Duration::from_millis(300));
        card.pane.pane().native_goals_settled();
        assert_eq!(card.accepted(), ids[..2]);
        // Another page came under the pointer: that click was for the page before.
        let (at, line) = card.cell(&format!("goal-yes-{}", ids[2]));
        card.click(&format!("goal-read-{}", ids[0]));
        card.rest();
        assert!(!card.pane.late_click(at, line));
        assert_eq!(card.accepted(), ids[..2]);
    });
}

#[test]
fn a_goal_that_moved_on_is_read_again_and_accepted() {
    alone("a_goal_that_moved_on_is_read_again_and_accepted", || {
        let mut card = Card::new(2, 40);
        let id = card.goals()[1].id;
        let db = card.db();
        // The charter says it in other words since the picture was drawn.
        db.propose_goal(&card.room, &candidate("Pillar 2, said better", TITLES[1]))
            .unwrap();
        card.click(&format!("goal-yes-{id}"));
        card.written();
        assert_eq!(card.accepted(), [id]);
        assert!(card.says("Pillar 2, said better"));
        // Rejected elsewhere: the row says so instead of nothing.
        let first = card.goals()[0].clone();
        db.goal_feedback(&card.room, first.id, first.revision, Feedback::Reject)
            .unwrap();
        card.click(&format!("goal-yes-{}", first.id));
        while !card.pane.pane().native_goals_settled() {}
        card.pane.rt.update(|_, _| {});
        card.pane.rt.frame(0.);
        assert!(card.says("Not saved. This goal was rejected."));
    });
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

/// Tab put a ring on every target, and Enter did nothing on most of them.
#[test]
fn enter_presses_whatever_tab_reaches_as_space_does() {
    alone("enter_presses_whatever_tab_reaches_as_space_does", || {
        for page in ["", "a", "l", "v", "?"] {
            let mut card = Card::new(2, 40);
            if !page.is_empty() {
                card.pane.key(page);
                card.rest();
            }
            // What one press of this key does at the nth target: the page and what is open there.
            let mut tried = 0;
            for nth in 1..=6 {
                let does = |key: &str| {
                    let mut card = Card::new(2, 40);
                    if !page.is_empty() {
                        card.pane.key(page);
                        card.rest();
                    }
                    for _ in 0..nth {
                        card.pane.key("tab");
                    }
                    let all = card.pane.rt.elements();
                    let on = all.into_iter().find(|e| e.focused);
                    let name = on.and_then(|e| e.label).unwrap_or_default();
                    let was = card.pane.rt.state.stamp;
                    card.pane.key(key);
                    let s = &card.pane.rt.state;
                    let did = s.stamp != was;
                    (name, did, s.spot(), s.look.light(), s.context_open)
                };
                let (space, enter) = (does(" "), does("enter"));
                assert_eq!(space, enter, "{page:?}, target {nth}");
                tried += usize::from(enter.1);
            }
            assert!(tried > 2, "{page:?}: Enter did something {tried} times");
        }
    });
}

/// A click that came while the page was being sent was dropped unless a goal was under it.
#[test]
fn a_late_click_still_presses_the_same_button() {
    alone("a_late_click_still_presses_the_same_button", || {
        let mut card = Card::new(0, 40);
        // The bar's tab stands in both pictures: the click is for it.
        let (col, row) = card.over("Bridge");
        card.pane.key("l");
        card.rest();
        assert!(card.pane.late_click(col, row));
        assert_eq!(card.pane.rt.state.spot(), crate::nav::Spot::Tab(5));
        // What stood there before the page changed does not press what stands there now.
        card.pane.key("escape");
        card.rest();
        card.pane.key("escape");
        card.rest();
        let (col, row) = card.over("bridge-field");
        card.pane.key("?");
        card.rest();
        assert!(!card.pane.late_click(col, row));
        assert_eq!(card.pane.rt.state.spot(), crate::nav::Spot::Menu);
        // Nor does a dream's answer: another dream may stand under it.
        card.pane.key("escape");
        card.rest();
        let (col, row) = card.over("helpful");
        card.pane.key("b");
        card.rest();
        assert!(!card.pane.late_click(col, row));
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

/// A click on an answer's word did nothing where the middle of its cell fell under the target.
#[test]
fn a_click_on_the_word_or_the_icon_is_the_answer() {
    alone("a_click_on_the_word_or_the_icon_is_the_answer", || {
        // At the owner's height the answers are on the first screen, and each step of the wheel
        // sets them in another way to the terminal's rows.
        let (mut dead, mut tops) = (0, std::collections::BTreeSet::new());
        for steps in 0..4 {
            for key in ["helpful", "thought_of_it", "not_relevant"] {
                // The middle of the icon and of the word, over the target's own foot.
                for up in [30., 11.] {
                    let mut card = Card::sized(6, 35, 30);
                    card.wheel(steps, 15);
                    let [x, y, w, h] = card.rect(key).expect("an answer");
                    tops.insert(y.round() as i32);
                    let bar = card.pane.size.view().1 .1 - 80.;
                    assert!(y > 56. && y + h <= bar, "{steps} steps: {y}");
                    let (left, top) = card.pane.size.point(0, 0);
                    let (right, under) = card.pane.size.point(1, 1);
                    let cell = |at: f32, first: f32, next: f32| {
                        ((at - first) / (next - first)).round() as u16
                    };
                    let col = cell(x + w / 2., left, right);
                    let row = cell(y + h - up, top, under);
                    dead += usize::from(card.pane.size.point(col, row).1 > y + h);
                    card.pane.click(col, row);
                    let rated = card.pane.rt.state.deck.rating.as_ref();
                    let rated = rated.map(|r| r.choice.clone());
                    let (to, at) = (card.pane.rt.state.spot(), card.pane.size.point(col, row).1);
                    let why = format!("{steps} steps, {up} up, {} under its top", at - y);
                    assert_eq!(rated.as_deref(), Some(key), "{why}: it went to {to:?}");
                    // And once it is written, the next dream takes its answer too.
                    card.pane.rt.update(|s, _| {
                        s.settle_rating(true);
                    });
                    card.rest();
                    let (col, row) = card.over(key);
                    card.pane.click(col, row);
                    assert!(card.pane.rt.state.deck.rating.is_some(), "{key} is dead");
                }
            }
        }
        assert!(dead > 0, "no grid put a word's cell under its target");
        assert_eq!(tops.len(), 4, "each step moved the page: {tops:?}");
    });
}

/// The wheel moves Home wherever the pointer rests on it, and the next read leaves it there.
#[test]
fn the_wheel_moves_home_from_every_row_and_a_read_keeps_the_place() {
    let name = "the_wheel_moves_home_from_every_row_and_a_read_keeps_the_place";
    alone(name, || {
        let mut stuck = vec![];
        for row in 2..26 {
            let mut card = Card::sized(6, 35, 30);
            let top = |card: &Card| card.rect("open-1").unwrap()[1];
            let was = top(&card);
            card.wheel(1, row);
            let by = was - top(&card);
            card.rest();
            let after = was - top(&card);
            if (by - 40.).abs() > 1. || (after - by).abs() > 1. {
                stuck.push((row, by, after));
            }
        }
        assert!(stuck.is_empty(), "row, moved by, after a read: {stuck:?}");
    });
}

/// Every cell that shows a part of an answer's icon or word gives that answer, wherever the cells
/// fall. One that showed the upper half of the icons had its middle on the question, a button too,
/// and a press there opened the dream instead of rating it.
#[test]
fn every_cell_that_shows_a_part_of_an_answer_gives_it() {
    alone("every_cell_that_shows_a_part_of_an_answer_gives_it", || {
        let (mut tried, mut beside, mut wrong) = (0, 0, vec![]);
        let mut places = std::collections::BTreeSet::new();
        for (cols, rows) in [(35, 30), (38, 30), (30, 40), (38, 60)] {
            for goals in [0, 1, 6] {
                for steps in 0..5 {
                    let mut card = Card::sized(goals, cols, rows);
                    card.wheel(steps, rows as u16 / 2);
                    let top = card.rect("open-1").unwrap()[1].round() as i32;
                    places.insert((cols, rows, goals, top));
                    let all = card.pane.rt.elements();
                    let live = |key: &str| {
                        all.iter()
                            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                    };
                    let bar = live("pulse-dock").unwrap().rect[1];
                    // What is drawn of each: the icon, 16 points with a little air, and the word.
                    let mut drawn = vec![];
                    for key in ["helpful", "thought_of_it", "not_relevant", "ask_claude"] {
                        let target = live(key).unwrap_or_else(|| panic!("no {key}"));
                        let mut parts = 0;
                        for e in &all {
                            let own = e.path != target.path && e.path.starts_with(&target.path);
                            let icon = (e.rect[2] - 16.).abs() < 0.5 && e.rect[3] < 16.5;
                            if own && (icon || e.text.is_some()) {
                                let [x, y, w, h] = e.rect;
                                let w = e.text_size.map_or(w, |[wide, _]| wide);
                                drawn.push((&*target.path, key, [x + 1., y + 1., w - 2., h - 2.]));
                                parts += 1;
                            }
                        }
                        assert_eq!(parts, 2, "{key}: its icon and its word");
                    }
                    for row in 0..rows as u16 {
                        for col in 0..cols as u16 {
                            let [x, y, w, h] = card.pane.cell(col, row);
                            let here = [x - w / 2., y - h / 2., w, h];
                            let shows = |r: &[f32; 4]| {
                                let (across, along) = shared(r, &here);
                                across > 1. && along > 1.
                            };
                            let shown = drawn.iter().filter(|(_, _, r)| shows(r));
                            let shown: Vec<_> = shown.map(|(path, key, _)| (*path, *key)).collect();
                            // Under the bar's edge or over the page's, no answer is seen.
                            if shown.is_empty() || y >= bar || here[1] < 56. {
                                continue;
                            }
                            tried += 1;
                            let rect = live(shown[0].1).unwrap().rect;
                            beside += usize::from(y < rect[1] || y >= rect[1] + rect[3]);
                            let at = card.pane.aim(col, row);
                            if !shown.iter().any(|(path, _)| card.pane.lands_on(at, path)) {
                                let from = y - rect[1];
                                wrong.push(format!(
                                    "{cols}x{rows}, {goals} goals, +{steps}: {col},{row} shows {}, \
                                     its middle {from:.1} from the target's top",
                                    shown[0].1
                                ));
                            }
                        }
                    }
                }
            }
        }
        println!(
            "{tried} cells, {beside} of them with the middle beside the target, on {} pages",
            places.len()
        );
        let n = wrong.len();
        wrong.truncate(40);
        assert!(n == 0, "{n} of {tried} wrong:\n{}", wrong.join("\n"));
        assert!(beside > 100, "{beside} of {tried}");
        assert!(places.len() >= 14, "the wheel moved nothing: {places:?}");
        // And pressed for real, on the row over the icons.
        let mut card = Card::new(1, 28);
        let [x, y, w, _] = card.rect("helpful").unwrap();
        let cells = (0..28).flat_map(|row| (0..38).map(move |col| (col, row)));
        let over = cells.filter(|&(col, row)| {
            let [a, b, _, h] = card.pane.cell(col, row);
            (x..x + w).contains(&a) && b < y && b + h / 2. > y + 8.
        });
        let over: Vec<_> = over.collect();
        for (col, row) in over.iter().take(1) {
            card.pane.click(*col, *row);
            let rated = card.pane.rt.state.deck.rating.as_ref();
            assert_eq!(rated.map(|r| &*r.choice), Some("helpful"));
        }
    });
}

/// A dream's countdown, or a new dream, moves the cards under it down while a finger is on its way
/// to a goal: then the press is for the goal that stood there, or for nothing.
#[test]
fn a_press_right_after_the_page_moved_is_for_what_stood_there() {
    let name = "a_press_right_after_the_page_moved_is_for_what_stood_there";
    alone(name, || {
        // Three lines under the dream: as high as the countdown's row.
        const MORE: &str = "Three lines under the dream move every card below it down by about as \
            much as a countdown does, and nobody has pressed anything: the goals stand lower now \
            by about one of their rows";
        let (mut others, mut kept) = (0, 0);
        // The page can also have moved in the data and not on the screen yet.
        for sent in [true, false] {
            // Two of the six goals are on the page.
            for nth in 0..2 {
                let mut card = Card::new(6, 60);
                let draw = |card: &mut Card| drop(card.pane.draw(38, 60, true, false));
                card.arrive(38, 60);
                let yes = |id: i64| format!("goal-yes-{id}");
                let ids = card.goals().into_iter().map(|g| g.id);
                let shown: Vec<_> = ids.filter(|id| card.rect(&yes(*id)).is_some()).collect();
                let id = shown[nth];
                let key = yes(id);
                let (col, row) = card.over(&key);
                let was = card.rect(&key).unwrap();
                card.pane.rt.update(|s, _| {
                    s.deck.feedback = Some(MORE);
                    s.draw("due");
                });
                if sent {
                    draw(&mut card);
                } else {
                    card.pane.rt.frame(0.);
                }
                let now = card.rect(&key).unwrap();
                assert!(now[1] - was[1] > 30., "it moved by {}", now[1] - was[1]);
                // Without a care for the move this cell is another goal's, or a title's.
                let (x, y) = card.pane.size.point(col, row);
                others += usize::from(card.pane.goal_at(x, y).as_deref() != Some(&*key));
                card.pane.click(col, row);
                let spot = card.pane.rt.state.spot();
                assert_eq!(spot, crate::nav::Spot::Home, "a press on {id} opened it");
                card.written();
                let accepted = card.accepted();
                let its = accepted.is_empty() || accepted == [id];
                assert!(its, "{accepted:?} for a press on {id}");
                kept += accepted.len();
            }
        }
        assert_eq!(others, 4, "the move put something else under every press");
        assert_eq!(kept, 4, "and each press still reached its goal");
        // Once the page has stood for a moment, a press is for what stands there now.
        let mut card = Card::new(6, 60);
        card.arrive(38, 60);
        card.pane.rt.update(|s, _| {
            s.deck.feedback = Some(MORE);
            s.draw("due");
        });
        card.pane.draw(38, 60, true, false);
        std::thread::sleep(SETTLES + Duration::from_millis(50));
        let id = card.goals()[1].id;
        card.click(&format!("goal-yes-{id}"));
        card.written();
        assert_eq!(card.accepted(), [id]);
    });
}

/// A new dream takes the card while a finger is on its way to an answer: the answers stand where
/// they stood, but nobody has read this dream. The press is for nothing, on the page as it was
/// sent and on the next one, until that has stood for a moment.
#[test]
fn a_press_meant_for_one_dream_does_not_rate_the_next() {
    let name = "a_press_meant_for_one_dream_does_not_rate_the_next";
    alone(name, || {
        let mut card = Card::new(0, 40);
        let shown = |card: &Card| theme::bento::home_dream(&card.pane.rt.state).expect("a dream");
        let draw = |card: &mut Card| drop(card.pane.draw(38, 40, true, false));
        card.arrive(38, 40);
        let mut next = shown(&card);
        let (col, row) = card.over("helpful");
        next["id"] = "fedcba9876543210fedcba9876543210".into();
        next["at"] = (next["at"].as_f64().unwrap() + 1.).into();
        let log = card.keep.join("dreams.jsonl");
        let was = std::fs::read_to_string(&log).unwrap();
        std::fs::write(&log, format!("{}\n{next}\n", was.trim_end())).unwrap();
        card.pane.rt.update(|s, _| s.draw("due"));
        card.pane.rt.frame(0.);
        assert_eq!(shown(&card)["id"], next["id"], "the new dream has the card");
        assert_eq!(card.over("helpful"), (col, row), "its answers stand there");
        let rated = |card: &Card| {
            let rating = card.pane.rt.state.deck.rating.as_ref();
            rating.map(|r| r.choice.clone())
        };
        card.pane.click(col, row);
        assert_eq!(rated(&card), None, "before it was sent");
        draw(&mut card);
        card.pane.click(col, row);
        assert_eq!(rated(&card), None, "just sent");
        std::thread::sleep(SETTLES + Duration::from_millis(50));
        card.pane.click(col, row);
        assert_eq!(rated(&card).as_deref(), Some("helpful"), "it can be read");
    });
}

/// A page that was just opened comes in with a motion. That is no move under a finger: a press on
/// a row of it, as early as somebody can see the row, opens what the row says.
#[test]
fn an_early_press_on_a_page_that_comes_in_is_for_what_it_shows() {
    let name = "an_early_press_on_a_page_that_comes_in_is_for_what_it_shows";
    alone(name, || {
        let mut lost = vec![];
        for pictures in [1, 2, 4, 8, 14, 20, 26, 34] {
            let mut card = Card::new(6, 40);
            card.arrive(38, 40);
            card.pane.key("?");
            for _ in 0..pictures {
                card.pane.draw(38, 40, false, false);
                std::thread::sleep(FRAME);
            }
            let all = card.pane.rt.elements();
            let row = all.iter().find(|e| {
                let more = e.key.as_deref().is_some_and(|key| key.starts_with("more-"));
                more && !e.exiting && e.label.as_deref() == Some("Agents")
            });
            let key = row.and_then(|e| e.key.clone()).expect("the row");
            let (col, row) = card.over(&key);
            card.pane.click(col, row);
            let spot = card.pane.rt.state.spot();
            if spot != crate::nav::Spot::Agents {
                lost.push((pictures, spot));
            }
        }
        assert!(lost.is_empty(), "after so many pictures: {lost:?}");
        let mut card = Card::new(6, 40);
        card.arrive(38, 40);
        // Its motion is a fade: every target stands in its place from the first picture on.
        for key in ["?", "esc", "v", "g", "d"] {
            card.pane.key(key);
            let mut last = vec![];
            for picture in 0..20 {
                card.pane.draw(38, 40, false, false);
                let now = card.pane.standing();
                assert!(!moved(&last, &now), "{key}: picture {picture} moved it");
                last = now;
                std::thread::sleep(FRAME);
            }
        }
    });
}

/// The Duck's card says how far a dream is only while the dream's own card is off the screen.
#[test]
fn the_page_knows_whether_the_dream_s_card_is_on_the_screen() {
    let name = "the_page_knows_whether_the_dream_s_card_is_on_the_screen";
    alone(name, || {
        let mut met = [0, 0];
        for rows in [16, 20, 24, 30, 40] {
            let mut card = Card::sized(6, 35, rows);
            for step in 0..20 {
                card.wheel(step.min(1), rows as u16 / 2);
                card.pane.draw(35, rows, true, false);
                let [_, y, _, h] = card.rect("open-1").unwrap();
                let bar = card.rect("pulse-dock").unwrap()[1];
                // Its countdown stands in the last 50 points, between the title and the bar.
                let end = y + h;
                let there = end - 50. >= 56. && end <= bar;
                let why = format!("{rows} rows, step {step}: it ends at {end}, the bar at {bar}");
                assert_eq!(card.pane.rt.state.dream_seen, there, "{why}");
                met[usize::from(there)] += 1;
            }
        }
        assert!(met[0] > 5 && met[1] > 5, "off and on the screen: {met:?}");
    });
}

/// The place that was pressed stayed shaded on the next page, so another control looked chosen.
#[test]
fn a_press_leaves_no_shade_on_what_comes_after_it() {
    alone("a_press_leaves_no_shade_on_what_comes_after_it", || {
        for key in ["home-work", "Dreams", "Usage"] {
            let mut card = Card::new(0, 40);
            let home = card.pane.rt.state.spot();
            card.button(key);
            assert_ne!(card.pane.rt.state.spot(), home, "{key}");
            // The pointer has not moved, and nothing under it is lit.
            std::thread::sleep(Duration::from_millis(1500));
            card.rest();
            card.rest();
            let after = draw_list(&mut card.pane.rt);
            card.pane.rt.pointer_leave();
            card.rest();
            assert!(after == draw_list(&mut card.pane.rt), "{key} left a shade");
        }
    });
}

/// The answers under a dream light up too, on Home and on the Dreams page.
#[test]
fn the_pointer_marks_the_answer_it_is_over() {
    alone("the_pointer_marks_the_answer_it_is_over", || {
        for page in ["", "d"] {
            let mut card = Card::new(0, 40);
            if !page.is_empty() {
                card.pane.rt.update(|s, _| s.key(page));
                card.rest();
            }
            let mut seen = vec![];
            for key in ["helpful", "thought_of_it", "not_relevant", "ask_claude"] {
                let [x, y, w, h] = card.rect(key).unwrap_or_else(|| panic!("no {key}"));
                let (scale, _) = card.pane.size.view();
                let (w0, h0) = card.pane.size.cell.pixels(1, 1);
                let col = ((x + w / 2.) * scale / w0 as f32) as u16;
                let row = ((y + h / 2.) * scale / h0 as f32) as u16;
                card.pane.hover(Some((col, row)));
                card.rest();
                let lit = draw_list(&mut card.pane.rt);
                card.pane.hover(None);
                card.rest();
                assert!(lit != draw_list(&mut card.pane.rt), "{page}: {key} is dark");
                assert!(!seen.contains(&lit), "{page}: {key} lights another one");
                seen.push(lit);
            }
        }
    });
}

#[test]
fn what_only_a_draw_needs_goes_at_rest_and_the_next_draw_is_the_same_page() {
    let name = "what_only_a_draw_needs_goes_at_rest_and_the_next_draw_is_the_same_page";
    alone(name, || {
        let mut card = Card::new(6, 30);
        let pane = &mut card.pane;
        let size = pane.size;
        pane.moving_until = Instant::now();
        pane.painter.paint(&mut pane.rt, size, false);
        assert!(std::mem::take(&mut pane.painter.drew));
        let page = pane.painter.screen.last().to_vec();
        pane.quiet();
        assert_eq!(pane.painter.drawing.is_none(), LETS_GO);
        assert!(pane.painter.screen.held() >= page.len(), "kept for now");
        pane.painter.warm = Instant::now().checked_sub(WARM_FOR);
        pane.quiet();
        let target = |p: &Painter| p.drawing.as_ref().is_some_and(|d| d.target.is_some());
        assert!(!target(&pane.painter) && pane.painter.warm.is_none());
        let held = pane.painter.screen.held();
        assert!(held * 8 < page.len(), "{held} of {} bytes", page.len());
        // The same page needs no draw; when it is drawn all the same, no pixel differs.
        assert!(pane.painter.screen.holds(size));
        pane.painter.made_of.clear();
        pane.painter.paint(&mut pane.rt, size, false);
        assert!(!pane.painter.drew && pane.painter.warm.is_some());
        assert!(pane.painter.screen.last() == page);
    });
}

/// The GPU goes when a motion has stopped changing the page, though it is not over yet, and it
/// stays while each turn of the loop draws one.
#[test]
fn a_motion_keeps_the_gpu_only_while_it_draws() {
    alone("a_motion_keeps_the_gpu_only_while_it_draws", || {
        let mut card = Card::new(6, 30);
        let pane = &mut card.pane;
        let size = pane.size;
        pane.moving_until = Instant::now() + Duration::from_secs(60);
        for _ in 0..6 {
            pane.painter.made_of.clear();
            pane.painter.paint(&mut pane.rt, size, true);
            pane.quiet();
            assert!(pane.painter.drawing.is_some(), "the next page is near");
        }
        // Four turns within the time of one frame are the pointer's, not the motion's.
        for _ in 0..4 {
            pane.quiet();
        }
        assert!(pane.painter.drawing.is_some());
        std::thread::sleep(FRAME * 3);
        pane.quiet();
        assert_eq!(pane.painter.drawing.is_none(), LETS_GO);
        assert!(!pane.painter.screen.last().is_empty());
    });
}

/// In every step of a motion: what the GPU held of it is made again, and no pixel differs.
#[test]
fn a_gpu_let_go_in_the_middle_of_a_motion_draws_the_same_page_again() {
    let name = "a_gpu_let_go_in_the_middle_of_a_motion_draws_the_same_page_again";
    a_motion_without_its_gpu(name, Card::new);
}
/// The letters of a small page fill so little of what holds them that a new device takes it for
/// a page without letters, unless it is told: the panel once stood there without a word.
#[test]
fn a_small_page_keeps_its_letters_when_the_gpu_was_let_go() {
    let name = "a_small_page_keeps_its_letters_when_the_gpu_was_let_go";
    a_motion_without_its_gpu(name, Card::small);
}
fn a_motion_without_its_gpu(name: &str, card: fn(usize, usize) -> Card) {
    alone(name, || {
        // Every page of a motion, with one GPU for all of them, or with what `between` does.
        let motion = |mut card: Card, key: &str, between: &dyn Fn(&mut RunePane)| {
            card.answered();
            card.button(key);
            let pane = &mut card.pane;
            let size = pane.size;
            let pages = (0..12).map(|_| {
                pane.rt.frame(0.033);
                pane.painter.made_of.clear();
                pane.painter.paint(&mut pane.rt, size, true);
                let page = pane.painter.screen.last().to_vec();
                between(pane);
                page
            });
            pages.collect::<Vec<_>>()
        };
        let go = |pane: &mut RunePane| pane.painter.let_go(&mut pane.rt);
        let ready = |pane: &mut RunePane| {
            pane.painter.let_go(&mut pane.rt);
            pane.painter.get_ready(&mut pane.rt, pane.size);
            assert_eq!(pane.painter.drawing.is_some(), LETS_GO);
        };
        for key in ["Dreams", "Usage"] {
            let want = motion(card(0, 40), key, &|_| ());
            assert!(want.windows(2).filter(|w| w[0] != w[1]).count() > 3);
            let ways: [&dyn Fn(&mut RunePane); 2] = [&go, &ready];
            for (how, between) in ways.into_iter().enumerate() {
                let got = motion(card(0, 40), key, between);
                let wrong = (0..want.len()).filter(|i| got[*i] != want[*i]);
                let wrong = wrong.collect::<Vec<_>>();
                let Some(i) = wrong.first() else { continue };
                // The pictures say what it is.
                let (w, h) = card(0, 40).pane.size.pixels();
                let kept = env::temp_dir().join(format!("csr-two-panes-{}", std::process::id()));
                std::fs::create_dir_all(&kept).unwrap();
                for (who, page) in [("left-alone", &want[*i]), ("let-go", &got[*i])] {
                    let to = kept.join(format!("{key}-{how}-{i:02}-{who}.png"));
                    image::save_buffer(to, page, w, h, image::ExtendedColorType::Rgba8).unwrap();
                }
                panic!("{key} {how}: pages {wrong:?} differ, pictures in {kept:?}");
            }
        }
    });
}

/// What Apple's driver took for the page is gone when the turn is over, and not a second later.
#[cfg(target_os = "macos")]
#[test]
fn the_memory_of_a_draw_is_gone_with_it() {
    fn footprint() -> u64 {
        unsafe {
            let mut info: libc::rusage_info_v2 = std::mem::zeroed();
            let out = (&raw mut info).cast();
            libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V2, out);
            info.ri_phys_footprint >> 20
        }
    }
    alone("the_memory_of_a_draw_is_gone_with_it", || {
        let mut card = Card::new(6, 30);
        let pane = &mut card.pane;
        let size = pane.size;
        pane.moving_until = Instant::now();
        let mut seen = vec![];
        for _ in 0..4 {
            pane.painter.made_of.clear();
            pane.painter.paint(&mut pane.rt, size, true);
            let drawn = footprint();
            pane.quiet();
            std::thread::sleep(Duration::from_millis(150));
            seen.push((drawn, footprint()));
        }
        eprintln!("MB with the page just drawn, and 150 ms later: {seen:?}");
        // The first draw also makes what stays: fonts, shaders, the page itself.
        let after = seen[1..].iter().filter(|(_, after)| *after < 150).count();
        assert_eq!(after, 3, "{seen:?}");
    });
}

#[test]
fn the_pointer_marks_the_one_target_it_is_over() {
    alone("the_pointer_marks_the_one_target_it_is_over", || {
        let mut card = Card::new(2, 40);
        let id = card.goals()[1].id;
        let (yes, read) = (format!("goal-yes-{id}"), format!("goal-read-{id}"));
        // What the picture is made from: the mark is paint only.
        let point = |card: &mut Card, at: Option<(u16, u16)>| {
            card.pane.hover(at);
            card.rest();
            draw_list(&mut card.pane.rt)
        };
        let (on_yes, on_read) = (card.cell(&yes), card.cell(&read));
        let plain = point(&mut card, None);
        let circle = point(&mut card, Some(on_yes));
        let words = point(&mut card, Some(on_read));
        assert!(circle != plain && words != plain && circle != words);
        // Every cell of one target gives the same mark.
        for at in card.cells(&yes) {
            assert!(point(&mut card, Some(at)) == circle, "{at:?}");
        }
        // Off the goals, and off the pane.
        assert!(point(&mut card, Some((1, 0))) == plain);
        point(&mut card, Some(on_read));
        assert!(point(&mut card, None) == plain);
        assert!(card.accepted().is_empty());
    });
}
