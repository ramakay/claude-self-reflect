//! Rows of the click-through audit of 25 December, pressed as a terminal presses them: by the
//! cell, in the full scratch room. Each case runs in a process of its own, for the pane's settings
//! are read once.
use super::*;
use crate::nav::Spot;
use crate::theme::room_export::{room, Room};
use native_cases::pane_home::{args, repo, NOW};

fn alone(name: &str, case: impl FnOnce()) {
    if env::var_os("CSR_ROW_CASE").is_some() {
        csr_engine::companion::bridge_view::keep_room_reads(true);
        return case();
    }
    // Match the other picture-panel cases on Linux runners without a real GPU.
    if !cfg!(target_os = "macos") && Painter::new(Page::of(10, 6, None)).is_err() {
        eprintln!("{name}: skipped, no GPU here");
        return;
    }
    let out = std::process::Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            &format!("pane_mode::row_cases::{name}"),
            "--nocapture",
        ])
        .env("CSR_ROW_CASE", "1")
        .env("CSR_RUNE_LAYOUT", "journal")
        .env("CSR_RUNE_HOME", "edition")
        .env("CSR_RUNE_STUDY", "tide")
        .env("CSR_RUNE_IN_PANE", "1")
        .env("CSR_RUNE_THEME", "sage")
        .env("CSR_COMPANION_CELL_SCALE", "2.5,1,36")
        .env("CSR_NO_AGY", "1")
        .env("CSR_NO_DREAMING", "1")
        .env("CSR_NO_AI_NARRATIVES", "1")
        .env_remove("CSR_RUNE_FLOW")
        .env_remove("CSR_RUNE_SNAPSHOT")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && said.contains("1 passed"),
        "{said} {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// One element of the page: its key, its text, its name for a screen reader, its place.
type Seen = (Option<String>, Option<String>, Option<String>, [f32; 4]);

struct Panel {
    _room: Room,
    pane: RunePane,
}
impl Panel {
    fn new(cols: usize, rows: usize) -> Self {
        Self::of(room("crew"), cols, rows)
    }

    fn of(room: Room, cols: usize, rows: usize) -> Self {
        kitty::set_cell_override(Some((26, 58)));
        let mut a = args("main", "sess-now", cols, rows);
        a.repo = repo();
        a.frame = false;
        let size = Page::of(cols, rows, None);
        let pane = built(Pane::new(room.paths.clone(), &a), Some(NOW), None, size);
        let pane = pane.unwrap();
        let mut panel = Self { _room: room, pane };
        panel.pane.rt.update(|s, _| s.draw("due"));
        panel.rest();
        panel
    }
    fn rest(&mut self) {
        for _ in 0..90 {
            self.pane.rt.frame(0.03);
        }
    }
    fn key(&mut self, key: &str) {
        self.pane.key(key);
        self.rest();
    }
    fn go(&mut self, to: Spot) {
        self.pane.rt.update(move |s, _| s.go(to));
        self.rest();
    }
    fn spot(&self) -> Spot {
        self.pane.rt.state.spot()
    }

    fn all(&self) -> Vec<Seen> {
        let all = self.pane.rt.elements().into_iter().filter(|e| !e.exiting);
        all.map(|e| (e.key, e.text, e.label, e.rect)).collect()
    }
    fn rect(&self, key: &str) -> Option<[f32; 4]> {
        let all = self.all();
        let found = all.into_iter().find(|e| e.0.as_deref() == Some(key));
        found.map(|e| e.3)
    }

    /// Everything a person can read, and every name of a button.
    fn words(&self) -> String {
        let all = self.all().into_iter();
        let said: Vec<String> = all.flat_map(|e| [e.1, e.2]).flatten().collect();
        said.join("\n")
    }

    /// A press on the cell over a point of the page.
    fn press(&mut self, x: f32, y: f32) {
        let (scale, _) = self.pane.size.view();
        let (w, h) = self.pane.size.cell.pixels(1, 1);
        self.pane
            .click((x * scale / w as f32) as u16, (y * scale / h as f32) as u16);
        self.rest();
    }
    fn tap(&mut self, key: &str) {
        let [x, y, w, h] = self
            .rect(key)
            .unwrap_or_else(|| panic!("no {key} in\n{}", self.words()));
        // Near the top: an open card has its buttons further down.
        let at = y + (h / 2.).min(14.);
        // A row can be lower than a cell. Between two rows the middle of the cell decides, so the
        // press goes to the cell that has its middle on this one.
        let cell = self.pane.size.cell.pixels(1, 1).1 as f32 / self.pane.size.view().0;
        let middle = ((at / cell).floor() + 0.5) * cell;
        let step = match middle {
            m if m < y => cell,
            m if m >= y + h => -cell,
            _ => 0.,
        };
        self.press(x + w / 2., at + step);
    }
}

fn spots() -> Vec<Spot> {
    let mut all = vec![
        Spot::Home,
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

/// Row 37: a row came and went, so the ones under it moved between two openings.
#[test]
fn rows_of_the_menu_keep_their_places() {
    alone("rows_of_the_menu_keep_their_places", || {
        let mut panel = Panel::new(38, 30);
        let places = |panel: &mut Panel, from: Spot| -> Vec<(String, f32)> {
            panel.go(from);
            panel.go(Spot::Menu);
            let rows = panel.all().into_iter();
            let rows = rows.filter(|e| e.0.as_deref().is_some_and(|k| k.starts_with("more-")));
            // To the point: another screen rounds to other pixels.
            rows.map(|e| (e.2.unwrap_or_default(), e.3[1].round()))
                .collect()
        };
        let first = places(&mut panel, Spot::Home);
        assert!(first.len() > 14, "{first:?}");
        for from in spots() {
            let again = places(&mut panel, from.clone());
            assert_eq!(again, first, "opened from {from:?}");
        }
        // The question that waits is read, a note comes, the page gets another size: what the old
        // page shortens is not the same any more, and the menu's rows stay.
        panel.go(Spot::Home);
        panel.tap("home-ask");
        assert_eq!(panel.spot(), Spot::Detail);
        panel.key("escape");
        for (cols, rows) in [(30, 40), (60, 44), (38, 30)] {
            let size = Page::of(cols, rows, None);
            let (scale, logical) = size.view();
            panel.pane.rt.set_viewport(logical, scale);
            panel.pane.rt.update(|s, _| s.draw("due"));
            panel.rest();
            panel.go(Spot::Home);
            panel.pane.rt.update(|s, _| s.draw("due"));
            panel.rest();
            let now = places(&mut panel, Spot::Home);
            assert_eq!(now, first, "at {cols}x{rows}, after the question was read");
        }
        // The Bridge is turned off: its line on the old page goes, and no row of the menu.
        let keep = panel._room.paths.keep.clone();
        csr_engine::bridge::scope::set_enabled(&keep, false, "test", &[]).unwrap();
        csr_engine::companion::bridge_view::forget_room_reads();
        panel.go(Spot::Home);
        for _ in 0..3 {
            panel.pane.rt.update(|s, _| s.draw("due"));
            panel.rest();
        }
        assert!(!panel.pane.rt.state.pane.edition.bridge_enabled);
        let now = places(&mut panel, Spot::Home);
        assert_eq!(now, first, "after the Bridge was turned off");
    });
}
