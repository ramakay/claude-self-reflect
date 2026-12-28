//! The title bar as a terminal shows it and presses it, by the cell: whose session this is, on
//! every page, and the icon that copies it. Each case runs in a process of its own, for the pane's
//! settings are read once, on a scratch home. Nothing here reaches a clipboard.
use super::*;
use native_cases::pane_home::{args, state_home, NOW};

pub(super) const TITLE: &str = "Tidy the harbour map before spring 2";
pub(super) const WORK: &str = "Lantern Route Survey";
const LONG: &str = "Tidy the harbour map before the spring tides and file every chart of it";
/// The owner's two panels, 35x30 and 30x40, and a wide one.
pub(super) const SIZES: [(usize, usize); 3] = [(35, 30), (30, 40), (100, 40)];
/// Home, Usage, Dreams, Bridge, Threads, Changes, the agents and the menu.
const PAGES: [&str; 8] = ["", "v", "d", "g", "t", "l", "a", "?"];

pub(super) fn alone(module: &str, name: &str, case: impl FnOnce()) {
    if env::var_os("CSR_TITLE_CASE").is_some() {
        csr_engine::companion::bridge_view::keep_room_reads(true);
        return case();
    }
    if !cfg!(target_os = "macos") && Painter::new(Page::of(10, 6, None)).is_err() {
        eprintln!("{name}: skipped, no GPU here");
        return;
    }
    let (setting, on) = csr_engine::companion::panel::SETTINGS[0];
    // Light at the owner's zoom (35 columns are 512 points of the view), dark with none (455).
    for (look, zoom) in [("sage", "2.5,1,36"), ("moss", "")] {
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &format!("pane_mode::{module}::{name}")])
            .arg("--nocapture")
            .env(setting, on)
            .env("CSR_TITLE_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_COPY", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_CELL_SCALE", zoom)
            .env("CSR_NO_AGY", "1")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env_remove("CLAUDE_CONFIG_DIR")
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

fn write(path: std::path::PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}
/// What Claude Code writes of a running session.
fn registry(paths: &Paths, name: &str, source: &str) {
    let said = json!({"sessionId": "sess-now", "name": name, "nameSource": source, "nameSince": 7});
    let path = paths.home.join(".claude/sessions/9.json");
    write(path, &said.to_string());
}
/// The dreamer's guess at the work of session `sid`.
fn guess(paths: &Paths, sid: &str, name: &str) {
    let held = json!({"name": name, "at": NOW - 600., "seen": NOW - 60.});
    let path = paths.keep.join(format!("session-names/{sid}.json"));
    write(path, &held.to_string());
}
/// The room of the repo, with this session in it and two things that wait for it.
fn joined(paths: &Paths) {
    native_cases::isolate_room(paths);
}
const WAITS: &str = "2 wait for you";

pub(super) struct Bar {
    _home: tempfile::TempDir,
    pub pane: RunePane,
}
impl Bar {
    pub fn new(sid: &str, (cols, rows): (usize, usize), prepare: impl FnOnce(&Paths)) -> Self {
        let (home, paths) = state_home("02-running");
        prepare(&paths);
        kitty::set_cell_override(Some((26, 58)));
        let size = Page::of(cols, rows, None);
        let mut a = args("main", sid, cols, rows);
        a.frame = false;
        let mut bar = Self {
            _home: home,
            pane: built(Pane::new(paths, &a), Some(NOW), None, size).unwrap(),
        };
        bar.rest();
        bar
    }
    /// A titled session with another work name, in a room where a question waits for it.
    pub fn titled(size: (usize, usize)) -> Self {
        Self::new("sess-now", size, |paths| {
            registry(paths, TITLE, "auto");
            guess(paths, "sess-now", WORK);
            joined(paths);
        })
    }
    pub fn rest(&mut self) {
        self.pane.rt.update(|s, _| s.draw("due"));
        self.settle();
    }
    pub fn settle(&mut self) {
        for _ in 0..80 {
            if !self.pane.rt.frame(0.05) {
                break;
            }
        }
    }
    fn open(&mut self, page: &str) {
        if !page.is_empty() {
            self.pane.key(page);
        }
        self.settle();
    }
    pub fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let all = self.pane.rt.elements();
        let mut found = all.iter().filter(|e| !e.exiting);
        let found = found.find(|e| e.key.as_deref() == Some(key));
        found.map(|e| e.rect)
    }
    /// The words that stand in an element.
    pub fn words(&self, key: &str) -> Option<String> {
        let [x, y, w, h] = self.rect(key)?;
        let all = self.pane.rt.elements();
        let inside = |r: [f32; 4]| {
            r[0] >= x - 0.5 && r[0] + r[2] <= x + w + 1.5 && r[1] >= y - 0.5 && r[1] < y + h
        };
        let mut here = all.iter().filter(|e| !e.exiting && inside(e.rect));
        here.find_map(|e| e.text.clone())
    }
    fn label(&self, key: &str) -> Option<String> {
        let all = self.pane.rt.elements();
        let mut found = all.iter().filter(|e| !e.exiting);
        found
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label.clone())
    }
    /// All the words in the bar, a line each.
    pub fn bar(&self) -> String {
        let all = self.pane.rt.elements();
        let bar = all.iter().filter(|e| !e.exiting && e.rect[1] < 50.);
        let words: Vec<String> = bar.filter_map(|e| e.text.clone()).collect();
        words.join("\n")
    }
    /// What a press on this cell copies.
    pub fn press(&mut self, (col, row): (u16, u16)) -> Option<String> {
        self.pane.click(col, row);
        self.pane.pane().take_copy()
    }
    /// Every cell that has at least half of itself on this element.
    pub fn cells(&self, key: &str) -> Vec<(u16, u16)> {
        let [x, y, w, h] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        let size = self.pane.size;
        let (cols, rows) = (size.cols as u16, size.rows as u16);
        let all = (0..rows).flat_map(|row| (0..cols).map(move |col| (col, row)));
        all.filter(|&(col, row)| {
            let (a, b) = size.point(col, row);
            let (c, d) = size.point(col + 1, row + 1);
            let (cw, ch) = (c - a, d - b);
            let across = (x + w).min(a + cw / 2.) - x.max(a - cw / 2.);
            let along = (y + h).min(b + ch / 2.) - y.max(b - ch / 2.);
            across.max(0.) * along.max(0.) >= cw * ch / 2.
        })
        .collect()
    }
    /// The cell whose middle is nearest to the middle of this element.
    fn over(&self, key: &str) -> (u16, u16) {
        let [x, y, w, h] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        let size = self.pane.size;
        let far = |&(col, row): &(u16, u16)| {
            let (a, b) = size.point(col, row);
            (a - x - w / 2.).abs() + (b - y - h / 2.).abs()
        };
        let cols = size.cols as u16;
        let all = (0..6).flat_map(|row| (0..cols).map(move |col| (col, row)));
        all.min_by(|a, b| far(a).total_cmp(&far(b))).unwrap()
    }
    /// Nothing in the bar lies on its neighbour or past the edge, words or press areas.
    fn is_tidy(&self, at: &str) {
        let wide = self.pane.size.view().1 .0;
        let keys = [
            "back",
            "title-name",
            "title-copy",
            "title-work",
            "title-told",
            "title-context",
            "title-waits",
            "title-vendors",
            "title-people",
            "appearance",
            "menu",
        ];
        let there: Vec<_> = keys
            .iter()
            .filter_map(|key| Some((*key, self.rect(key)?)))
            .collect();
        for (i, (name, a)) in there.iter().enumerate() {
            assert!(a[0] >= 0. && a[0] + a[2] <= wide, "{at}: {name} {a:?}");
            assert!(a[1] >= 0. && a[1] + a[3] <= 56., "{at}: {name} {a:?}");
            for (other, b) in &there[i + 1..] {
                let apart = a[0] + a[2] <= b[0] + 0.01
                    || b[0] + b[2] <= a[0] + 0.01
                    || a[1] + a[3] <= b[1] + 0.01
                    || b[1] + b[3] <= a[1] + 0.01;
                assert!(apart, "{at}: {name} {a:?} lies on {other} {b:?}");
            }
        }
        // The words themselves, by what they take on the screen.
        let all = self.pane.rt.elements();
        let words = all
            .iter()
            .filter(|e| !e.exiting && e.rect[1] < 50. && e.text.is_some());
        let words: Vec<_> = words.map(|e| (e.text.clone().unwrap(), e.rect)).collect();
        for (i, (text, a)) in words.iter().enumerate() {
            assert!(a[0] + a[2] <= wide, "{at}: {text:?} runs off");
            for (other, b) in &words[i + 1..] {
                let apart = a[0] + a[2] <= b[0] + 1.
                    || b[0] + b[2] <= a[0] + 1.
                    || a[1] + a[3] <= b[1] + 1.
                    || b[1] + b[3] <= a[1] + 1.;
                assert!(apart, "{at}: {text:?} {a:?} on {other:?} {b:?}");
            }
        }
    }
}

/// Only the dreamer's guess at the work was there: nobody could tell by it which session this is.
#[test]
fn every_page_says_the_title_and_the_work() {
    let name = "every_page_says_the_title_and_the_work";
    alone("title_cases", name, || {
        for size in SIZES {
            let mut bar = Bar::titled(size);
            for page in PAGES {
                bar.open(page);
                let at = format!("{size:?} {page:?}");
                let all = bar.bar();
                let title = bar.words("title-name").unwrap_or_default();
                let kept = title.trim_end_matches('…');
                assert!(TITLE.starts_with(kept), "{at}: {title:?} in\n{all}");
                assert!(kept.len() >= 20, "{at}: {title:?} in\n{all}");
                assert_eq!(title == kept, title == TITLE, "{at}: cut without a mark");
                let label = bar.label("title-name").unwrap();
                assert!(label.starts_with(TITLE), "{at}: {label}");
                // The words that must stay, at every width.
                assert!(all.contains("19%"), "{at}:\n{all}");
                assert!(all.contains(WAITS), "{at}:\n{all}");
                assert!(!all.contains("Self-Reflect"), "{at}:\n{all}");
                // The work's name gives way first.
                match bar.words("title-work") {
                    Some(work) => {
                        assert!(WORK.starts_with(work.trim_end_matches('…')), "{at}: {work}")
                    }
                    None => assert_eq!(size.0, 30, "{at}:\n{all}"),
                }
                bar.is_tidy(&at);
            }
        }
        // Whole where there is the room.
        let bar = Bar::titled(SIZES[2]);
        assert_eq!(bar.words("title-name").as_deref(), Some(TITLE));
        assert_eq!(bar.words("title-work").as_deref(), Some(WORK));
    });
}

#[test]
fn every_cell_of_the_copy_icon_copies_and_none_beside_it_does() {
    let name = "every_cell_of_the_copy_icon_copies_and_none_beside_it_does";
    alone("title_cases", name, || {
        let whole = format!("{TITLE}\nsess-now\nBridge address: {TITLE} (SendMessage)");
        for size in SIZES {
            for page in ["", "v"] {
                let mut bar = Bar::titled(size);
                bar.open(page);
                let at = format!("{size:?} {page:?}");
                let [x, y, w, h] = bar.rect("title-copy").expect("the copy icon");
                assert!(w >= 28. && h >= 28., "{at}: {w} by {h}");
                let title = bar.rect("title-name").unwrap();
                let gap = x - (title[0] + title[2]);
                assert!((-0.01..=2.).contains(&gap), "{at}: {gap} after the title");
                assert!(y < 28., "{at}");
                let cells = bar.cells("title-copy");
                assert!(cells.len() >= 2, "{at}: {cells:?}");
                for &cell in &cells {
                    let copied = bar.press(cell).unwrap_or_default();
                    assert_eq!(copied, whole, "{at}: {cell:?} of {cells:?}");
                    bar.settle();
                    let still = bar.rect("title-copy").unwrap();
                    assert_eq!(still, [x, y, w, h], "{at}: it moved under the pointer");
                }
                // The cells around it do their own work, or none. (On its right is no target: a
                // cell that has a part of it there is still taken for it, `aim`.)
                let (first, last) = (cells[0], cells[cells.len() - 1]);
                let left = (first.0 - 1, first.1);
                let right = (last.0 + 2, first.1);
                let below = (first.0, last.1 + 1);
                for cell in [right, below, left] {
                    let mut bar = Bar::titled(size);
                    bar.open(page);
                    assert_eq!(bar.press(cell), None, "{at}: {cell:?} beside {cells:?}");
                }
            }
        }
    });
}

#[test]
fn a_press_on_the_title_opens_where_the_work_stands() {
    let name = "a_press_on_the_title_opens_where_the_work_stands";
    alone("title_cases", name, || {
        for size in SIZES {
            for key in ["title-name", "title-work"] {
                let mut bar = Bar::titled(size);
                if bar.rect(key).is_none() && size.0 == 30 {
                    continue;
                }
                let cell = bar.over(key);
                assert_eq!(bar.press(cell), None);
                bar.settle();
                let open = bar.pane.rt.state.spot() == crate::nav::Spot::Work;
                assert!(open, "{size:?} {key} {cell:?}");
            }
        }
    });
}

const UUID: &str = "0199c2d4-5a6b-7c8d-9e0f-1a2b3c4d5e6f";
/// (what it is, the pane's session, what its host says, the headline, the line under it, copied)
type Case = (
    &'static str,
    &'static str,
    fn(&Paths),
    &'static str,
    Option<&'static str>,
    &'static str,
);
fn thread(paths: &Paths, name: &str) {
    let line = json!({"id": UUID, "thread_name": name, "updated_at": "2026-10-18T10:00:00Z"});
    let path = paths.home.join(".codex/session_index.jsonl");
    write(path, &format!("{line}\n"));
}
fn agy(paths: &Paths, title: &str) {
    let folder = paths.home.join(".gemini/antigravity-cli");
    std::fs::create_dir_all(&folder).unwrap();
    let db = rusqlite::Connection::open(folder.join("conversation_summaries.db")).unwrap();
    db.execute_batch("CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, title TEXT, agent_name TEXT)")
        .unwrap();
    let add = "INSERT INTO conversation_summaries VALUES (?1, ?2, '')";
    db.execute(add, [UUID, title]).unwrap();
}
/// All with the Bridge off, but for the last two.
const CASES: [Case; 10] = [
    // Here the bar had the guess alone, and nothing of the title.
    (
        "a title in the transcript only",
        "sess-now",
        |p| {
            let line = r#"{"type":"ai-title","aiTitle":"Harbour map","sessionId":"sess-now"}"#;
            let path = p.projects.join("fixture/sess-now.jsonl");
            let all = std::fs::read_to_string(&path).unwrap();
            write(path, &format!("{}\n{line}\n", all.trim_end()));
            guess(p, "sess-now", WORK);
        },
        "Harbour map",
        Some(WORK),
        "Harbour map\nsess-now",
    ),
    (
        "a title Claude Code gave",
        "sess-now",
        |p| {
            registry(p, "Harbour map", "auto");
            guess(p, "sess-now", WORK);
        },
        "Harbour map",
        Some(WORK),
        "Harbour map\nsess-now",
    ),
    (
        "renamed by a person",
        "sess-now",
        |p| {
            registry(p, "My own words", "user");
            guess(p, "sess-now", WORK);
        },
        "My own words",
        Some(WORK),
        "My own words\nsess-now",
    ),
    (
        "a short name from the folder",
        "sess-now",
        |p| {
            registry(p, "harbour-50", "derived");
            guess(p, "sess-now", WORK);
        },
        "harbour-50",
        Some(WORK),
        "harbour-50\nsess-now",
    ),
    (
        "no title, a guess",
        "sess-now",
        |p| guess(p, "sess-now", WORK),
        "Self-Reflect",
        Some(WORK),
        "Lantern Route Survey\nsess-now",
    ),
    (
        "no name at all",
        "sess-now",
        |_| {},
        "Self-Reflect",
        Some("claude-sess"),
        "claude-sess\nsess-now",
    ),
    (
        "a Codex thread",
        "codex:0199c2d4-5a6b-7c8d-9e0f-1a2b3c4d5e6f",
        |p| {
            thread(p, "Harbour map");
            guess(p, UUID, WORK);
        },
        "Harbour map",
        Some(WORK),
        "Harbour map\n0199c2d4-5a6b-7c8d-9e0f-1a2b3c4d5e6f",
    ),
    (
        "an Antigravity conversation, whose guess is its title",
        "agy:0199c2d4-5a6b-7c8d-9e0f-1a2b3c4d5e6f",
        |p| {
            agy(p, "Harbour map");
            guess(p, UUID, "Harbour Map");
        },
        "Harbour map",
        None,
        "Harbour map\n0199c2d4-5a6b-7c8d-9e0f-1a2b3c4d5e6f",
    ),
    (
        "in a room, reached by its name",
        "sess-now",
        |p| {
            registry(p, "Harbour map", "auto");
            joined(p);
        },
        "Harbour map",
        None,
        "Harbour map\nsess-now\nBridge address: Harbour map (SendMessage)",
    ),
    (
        "in a room, reached by its id",
        "sess-now",
        |p| {
            guess(p, "sess-now", WORK);
            joined(p);
        },
        "Self-Reflect",
        Some(WORK),
        "Lantern Route Survey\nsess-now\nBridge address: sess-now (csr_bridge_publish)",
    ),
];

#[test]
fn every_kind_of_session_says_what_it_is_called() {
    let name = "every_kind_of_session_says_what_it_is_called";
    alone("title_cases", name, || {
        for (what, sid, prepare, title, under, copied) in CASES {
            let mut bar = Bar::new(sid, SIZES[0], prepare);
            let all = bar.bar();
            assert_eq!(all.lines().next(), Some(title), "{what}:\n{all}");
            let said = bar.words("title-work");
            assert_eq!(said.is_some(), under.is_some(), "{what}:\n{all}");
            let said = said.unwrap_or_default();
            // In a room it can be cut: what waits there goes before it.
            let (kept, whole) = (said.trim_end_matches('…'), under.unwrap_or_default());
            assert!(whole.starts_with(kept), "{what}: {said}");
            assert!(said.is_empty() || kept.len() >= 7, "{what}: {said}");
            let cell = bar.cells("title-copy")[0];
            assert_eq!(bar.press(cell).as_deref(), Some(copied), "{what}");
            bar.is_tidy(what);
        }
    });
}

#[test]
fn a_title_too_long_for_the_bar_is_cut_at_its_end_and_copied_whole() {
    let name = "a_title_too_long_for_the_bar_is_cut_at_its_end_and_copied_whole";
    alone("title_cases", name, || {
        for size in SIZES {
            let mut bar = Bar::new("sess-now", size, |paths| {
                registry(paths, LONG, "auto");
                guess(paths, "sess-now", WORK);
                joined(paths);
            });
            for page in ["", "v"] {
                bar.open(page);
                let title = bar.words("title-name").unwrap();
                let kept = title.trim_end_matches('…');
                assert!(LONG.starts_with(kept), "{size:?} {title}");
                assert_eq!(title.ends_with('…'), kept != LONG, "{size:?} {title}");
                assert!(size.0 == 100 || title.ends_with('…'), "{size:?} {title}");
                assert!(bar.label("title-name").unwrap().starts_with(LONG));
                bar.is_tidy(&format!("{size:?} {page:?}"));
                let cell = bar.cells("title-copy")[0];
                let copied = bar.press(cell).unwrap();
                assert_eq!(copied.lines().next(), Some(LONG));
                bar.settle();
            }
        }
    });
}
