//! Rows of the click-through audit of 25 December, pressed as a terminal presses them: by the
//! cell, in the full scratch room. Each case runs in a process of its own, for the pane's settings
//! are read once.
use super::*;
use crate::nav::Spot;
use crate::theme::room_export::{room, Room};
use native_cases::pane_home::{args, repo, NOW};

const REVIEW: &str = "01a29eb7-e2fa-7e81-8736-9532fddae9c9";
const RANKING: &str = "01a2a000-1111-7e00-8000-00000000501a";
const ALIAS: &str = "9c1f0000-2222-4e00-8000-00000000b01c";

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
    /// Without the handoff offer, whose line takes the room on Home.
    fn calm(cols: usize, rows: usize) -> Self {
        let room = room("crew");
        std::fs::remove_file(room.paths.keep.join("claude-usage.json")).unwrap();
        Self::of(room, cols, rows)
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
    fn wheel(&mut self, by: f32) {
        let (_, (w, h)) = self.pane.size.view();
        self.pane.rt.wheel_xy(w / 2., h / 2., 0., by);
        self.rest();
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
    fn has(&self, key: &str) -> bool {
        self.rect(key).is_some()
    }
    /// Everything a person can read, and every name of a button.
    fn words(&self) -> String {
        let all = self.all().into_iter();
        let said: Vec<String> = all.flat_map(|e| [e.1, e.2]).flatten().collect();
        said.join("\n")
    }
    fn at_words(&self, words: &str) -> [f32; 4] {
        let all = self.all().into_iter();
        let mut found = all.filter(|e| e.1.as_deref().is_some_and(|t| t.contains(words)));
        let Some(hit) = found.next() else {
            panic!("no {words:?} in\n{}", self.words());
        };
        hit.3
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
    /// Scroll until the top of an element is well inside the page.
    fn reach(&mut self, key: &str) {
        let (top, foot) = self.band();
        let [_, y, ..] = self.rect(key).unwrap_or_else(|| panic!("no {key}"));
        if y < top + 10. || y > foot - 60. {
            self.wheel((top + foot) / 2. - y);
        }
    }
    /// The page between the title bar and the bar at the foot.
    fn band(&self) -> (f32, f32) {
        let (_, (_, h)) = self.pane.size.view();
        (64., h - 75.)
    }
    fn on_screen(&self, [_, y, _, h]: [f32; 4]) -> bool {
        let (top, foot) = self.band();
        y >= top - 1. && y + h <= foot + 1.
    }
}

/// An address as the store writes it: a whole session id, or a kind and a long number.
fn ids(text: &str) -> Vec<String> {
    let hex = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_hexdigit());
    let words = text.split(|c: char| c.is_whitespace() || "()\"'`,;/".contains(c));
    words
        .filter(|word| {
            let sid = (0..word.len()).any(|at| {
                let part = word.get(at..at + 36).unwrap_or_default();
                let sizes: Vec<usize> = part.split('-').map(str::len).collect();
                sizes == [8, 4, 4, 4, 12] && part.split('-').all(hex)
            });
            let kind = word.split_once('_').is_some_and(|(kind, number)| {
                kind.len() <= 9 && number.len() >= 6 && hex(number.trim_end_matches('.'))
            });
            sid || kind || word.starts_with("bridge:") || word.starts_with("dream:")
        })
        .map(str::to_owned)
        .collect()
}
/// A sentence that sends a person to a key: "Press c to", "s types this", "c copies".
fn keys(text: &str) -> Vec<String> {
    let verbs = [
        "types", "copies", "opens", "sends", "turns", "mutes", "closes",
    ];
    let letter = |w: &str| w.len() == 1 && w.chars().all(char::is_alphabetic) && w != "I";
    text.lines()
        .filter(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            words.windows(2).any(|w| {
                (letter(w[0]) && w[0] != "a" && verbs.contains(&w[1]))
                    || (w[0].eq_ignore_ascii_case("press") && letter(w[1].trim_end_matches('.')))
            })
        })
        .map(str::to_owned)
        .collect()
}

fn sheets(panel: &mut Panel, mut look: impl FnMut(&Panel, &str)) {
    for thread in ["Verify the worker", "Install the queue"] {
        panel.go(Spot::Menu);
        let [x, y, _, h] = panel.at_words(thread);
        // The last row may stand under the edge.
        let (_, foot) = panel.band();
        let over = (y + h + 40. - foot).max(0.);
        panel.wheel(-over);
        let [_, y2, ..] = panel.at_words(thread);
        assert!(y2 <= y);
        panel.press(x + 20., y2 + 8.);
        assert_eq!(panel.spot(), Spot::Detail, "{thread} did not open");
        look(panel, thread);
        panel.go(Spot::Home);
    }
    for (card, name) in [(6, "Same page?"), (7, "Skills")] {
        let open = panel.pane.rt.state.pane.native_open_home_review(card == 7);
        assert!(open, "{name} did not open");
        panel.pane.rt.update(|s, _| s.finish("open row"));
        panel.rest();
        look(panel, name);
        panel.go(Spot::Home);
    }
    panel.key("N");
    assert_eq!(panel.spot(), Spot::Detail, "the sheet did not open");
    look(panel, "Where the work stands");
    panel.go(Spot::Home);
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

/// Row 22: "Enter" typed a thread into the agent, and the text sent the reader to an `s`.
#[test]
fn a_button_has_the_name_of_what_it_does() {
    alone("a_button_has_the_name_of_what_it_does", || {
        for (cols, rows) in [(38, 30), (30, 40)] {
            let mut panel = Panel::new(cols, rows);
            sheets(&mut panel, |panel, at| {
                let said = panel.words();
                assert_eq!(keys(&said), [""; 0], "{at} names a key");
                assert!(!said.lines().any(|l| l == "Enter"), "{at}: {said}");
                if at != "Where the work stands" {
                    let send = panel.all().into_iter();
                    let mut send = send.filter(|e| e.0.as_deref() == Some("detail-s"));
                    let send = send.next().unwrap_or_else(|| panic!("{at}: no button"));
                    assert_eq!(send.2.as_deref(), Some("Send to the agent"), "{at}");
                }
            });
            for spot in spots() {
                panel.go(spot.clone());
                assert_eq!(keys(&panel.words()), [""; 0], "{spot:?} names a key");
            }
        }
    });
}

/// `b` was forgotten at the next start, and the switch the classic panel reads did nothing.
#[test]
fn a_new_panel_starts_with_the_last_look() {
    alone("a_new_panel_starts_with_the_last_look", || {
        env::remove_var("CSR_RUNE_THEME");
        env::remove_var("CSR_COMPANION_THEME");
        let again = |panel: Panel| {
            // Another process: what this one shows is not known to it.
            let _ = std::fs::remove_dir_all(panel._room.paths.keep.join("panel/open"));
            Panel::of(panel._room, 38, 30)
        };
        let light = |panel: &Panel| panel.pane.rt.state.look.light();
        let mut panel = Panel::new(38, 30);
        assert!(light(&panel), "light, as before");
        panel.key("b");
        assert!(!light(&panel));
        let mut panel = again(panel);
        assert!(!light(&panel), "the last choice was dark");
        // The button in the title bar is the same choice.
        panel.tap("appearance");
        assert!(light(&panel));
        let mut panel = again(panel);
        assert!(light(&panel));
        panel.key("b");
        env::set_var("CSR_COMPANION_THEME", "light");
        let panel = again(panel);
        assert!(light(&panel), "the switch wins");
        env::set_var("CSR_COMPANION_THEME", "auto");
        assert!(!light(&again(panel)), "auto leaves it to the last choice");
    });
}

/// Row 28: with two Codex sessions in the room, "Mute Codex" did not say which.
#[test]
fn mute_names_the_session_it_mutes() {
    alone("mute_names_the_session_it_mutes", || {
        let mut panel = Panel::new(38, 30);
        for (node, name) in [
            (RANKING, "Quick ranking"),
            (REVIEW, "Review the search order"),
        ] {
            panel.go(Spot::Tab(5));
            panel.tap(&format!("node-{node}"));
            let said = panel.words();
            assert!(said.contains(&format!("Mute {name} for 1 hour")), "{said}");
            panel.go(Spot::Home);
        }
        // What the button did is said with the same name.
        panel.go(Spot::Tab(5));
        panel.tap(&format!("node-{RANKING}"));
        let all = panel.all().into_iter();
        let mut acts = all.filter(|e| e.0.as_deref().is_some_and(|k| k.starts_with("map-act-")));
        let [x, y, w, h] = acts
            .find(|e| e.2.as_deref().is_some_and(|l| l.starts_with("Mute ")))
            .expect("the button")
            .3;
        panel.press(x + w / 2., y + h / 2.);
        let said = panel.words();
        assert!(said.contains("Muted Quick ranking for 1 hour."), "{said}");
        assert!(said.contains("Unmute Quick ranking"), "{said}");
    });
}

/// Row 28: closing a turn threw the reader back to the top of the page.
#[test]
fn a_closed_turn_leaves_the_page_where_it_was() {
    alone("a_closed_turn_leaves_the_page_where_it_was", || {
        for close in ["escape", "detail-esc", "back"] {
            let mut panel = Panel::new(38, 30);
            panel.go(Spot::Tab(5));
            // The last turn on the page, scrolled into view.
            panel.wheel(-5000.);
            let turns = panel.all().into_iter();
            let turns = turns.filter(|e| e.0.as_deref().is_some_and(|k| k.starts_with("turn-")));
            let last = turns
                .filter(|e| e.0.as_deref() != Some("turn-last") && panel.on_screen(e.3))
                .last()
                .expect("a turn");
            let (name, before) = (last.2.expect("its name"), last.3);
            panel.press(before[0] + 60., before[1] + 14.);
            assert_eq!(panel.spot(), Spot::Detail, "{name} did not open");
            if close == "escape" {
                panel.key(close);
            } else {
                panel.tap(close);
            }
            assert_eq!(panel.spot(), Spot::Tab(5));
            let after = panel.all().into_iter();
            let mut after = after.filter(|e| e.2.as_ref() == Some(&name));
            let after = after.next().expect("the turn is on the page").3;
            assert!(
                panel.on_screen(after),
                "{close}: the turn is at {after:?}, it was at {before:?}"
            );
        }
        // A list that was scrolled and left by a page of its own comes back too.
        let mut panel = Panel::new(38, 30);
        panel.go(Spot::Tab(5));
        panel.wheel(-300.);
        let before = panel.at_words("Load balancer");
        panel.go(Spot::Figure);
        panel.key("escape");
        let after = panel.at_words("Load balancer");
        assert!((after[1] - before[1]).abs() < 1., "{after:?} {before:?}");
        // The tab itself opens a page at its top.
        panel.go(Spot::Home);
        panel.go(Spot::Tab(5));
        assert!(panel.at_words("Load balancer")[1] > before[1] + 200.);
    });
}

/// Row 36: the first Escape closed details that were under the edge of the page.
#[test]
fn escape_closes_only_what_is_on_the_screen() {
    alone("escape_closes_only_what_is_on_the_screen", || {
        for (cols, rows) in [(38, 30), (35, 30), (30, 40)] {
            let mut panel = Panel::new(cols, rows);
            // Every card of the map: what opens is brought into view.
            for node in [ALIAS, RANKING, REVIEW] {
                panel.go(Spot::Tab(5));
                let key = format!("node-{node}");
                panel.reach(&key);
                panel.tap(&key);
                let open = panel.rect("map-detail").expect("details");
                assert!(
                    panel.on_screen(open),
                    "{cols}x{rows} {node}: details at {open:?}"
                );
                panel.key("escape");
                assert!(!panel.has("map-detail"), "Escape closes them");
                assert_eq!(panel.spot(), Spot::Tab(5), "and nothing else");
                panel.go(Spot::Home);
            }
            // Out of sight they are no step: Escape goes back at once.
            panel.go(Spot::Tab(5));
            panel.tap(&format!("node-{ALIAS}"));
            panel.wheel(-5000.);
            let [_, y, _, h] = panel.rect("map-detail").expect("details");
            if y + h < 64. {
                panel.key("escape");
                assert_eq!(panel.spot(), Spot::Home, "Escape seemed dead");
            } else {
                assert_ne!((cols, rows), (38, 30), "nothing was scrolled away");
            }
        }
    });
}

/// Row 31: half a line of text stood over the bar, at every size.
#[test]
fn no_line_is_cut_by_the_bar() {
    alone("no_line_is_cut_by_the_bar", || {
        for (cols, rows) in [(38, 30), (35, 30), (30, 40)] {
            let mut panel = Panel::new(cols, rows);
            let (_, foot) = panel.band();
            for spot in [Spot::Tab(5), Spot::Tab(2), Spot::Menu, Spot::Work] {
                panel.go(spot.clone());
                for step in 0..14 {
                    // As the pane's loop does before each picture.
                    panel.pane.trim_foot();
                    panel.pane.rt.frame(0.);
                    let end = panel.rect("page-end").expect("the page's end");
                    // From here on nothing is seen.
                    let ground = end[1] + end[3];
                    let at = format!("{cols}x{rows} {spot:?} step {step}, ground {ground}");
                    assert!(ground <= foot + 0.1 && ground > foot - 60., "{at}");
                    for e in panel.pane.rt.elements() {
                        let Some(text) = e.text.filter(|_| !e.exiting) else {
                            continue;
                        };
                        let [_, y, _, tall] = e.rect;
                        let line = e.text_style.map_or(tall, |s| s.line_height);
                        let count = (tall / line).round().max(1.);
                        for n in 0..count as usize {
                            let top = y + tall / count * n as f32;
                            let low = top + tall / count;
                            let whole = low <= ground + 0.6 || top >= ground - 0.6;
                            assert!(whole, "{at}: {text:?} from {top} to {low}");
                            // Whole, and not under the fade.
                            let clear = low <= foot - 9. || top >= ground - 0.6;
                            assert!(clear, "{at}: {text:?} ends at {low}");
                        }
                    }
                    panel.wheel(-37.);
                }
                panel.go(Spot::Home);
            }
        }
    });
}

/// Row 32: names cut to "Quick…" over an empty fifth of the page.
#[test]
fn home_with_room_to_spare_cuts_no_name() {
    alone("home_with_room_to_spare_cuts_no_name", || {
        for (cols, rows) in [(30, 40), (35, 30)] {
            let panel = Panel::calm(cols, rows);
            let said = panel.words();
            let all = panel.all();
            // Taller names push nothing under the bar.
            let end = panel.rect("open-3").map_or(0., |[_, y, _, h]| y + h);
            let bar = panel.rect("pulse-dock").expect("the bar");
            let keyed = all.iter().filter(|e| e.0.is_some());
            let cards: Vec<_> = keyed.map(|e| (&e.0, e.3)).collect();
            assert!(end <= bar[1], "{cols}x{rows}: {end}, {bar:?}, {cards:?}");
            let [_, top, _, tall] = panel.rect("bridge-field").expect("the card");
            let names = all.iter().filter(|e| {
                let [_, y, ..] = e.3;
                e.1.is_some() && y > top + 60. && y < top + tall - 60.
            });
            let names: Vec<_> = names.collect();
            for (_, text, _, _) in &names {
                let text = text.as_deref().unwrap();
                assert!(!text.ends_with('…'), "{cols}x{rows}: {text:?} in\n{said}");
            }
            for want in ["Quick ranking", "Review the search order"] {
                assert!(said.lines().any(|l| l == want), "{cols}x{rows}: {said}");
            }
            // Side by side, none touches the next.
            let drawn = panel.pane.rt.elements().into_iter();
            let mut drawn = drawn.filter(|e| e.text.as_deref() == Some("Quick ranking"));
            let style = drawn.next().and_then(|e| e.text_style).expect("a name");
            let set = letters::style(style.size, style.weight);
            let boxes = names.iter().filter(|e| e.3[2] > 24.);
            let mut boxes: Vec<(f32, f32, String)> = boxes
                .map(|e| {
                    // The words in their box: the first name starts in it, the last ends in it.
                    let (text, [x, _, w, _]) = (e.1.clone().unwrap(), e.3);
                    let wide = rune::text::measure(&text, &[], set, Some(w)).0.min(w);
                    let from = match text.as_str() {
                        t if t.starts_with("You") => x,
                        t if t.starts_with("neon") => x + w - wide,
                        _ => x + (w - wide) / 2.,
                    };
                    (from, from + wide, text)
                })
                .collect();
            boxes.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(boxes.len(), 5, "{boxes:?}");
            for pair in boxes.windows(2) {
                let gap = pair[1].0 - pair[0].1;
                assert!(gap >= 7., "{cols}x{rows}: {gap} between {pair:?}");
            }
        }
    });
}

/// Row 32: in a slim panel "Claude" ran into "48% left", and the quiet threads were cut.
#[test]
fn a_slim_panel_cuts_and_joins_no_words() {
    alone("a_slim_panel_cuts_and_joins_no_words", || {
        for (cols, rows) in [(30, 40), (35, 30), (38, 30)] {
            let mut panel = Panel::new(cols, rows);
            panel.go(Spot::Menu);
            for thread in ["Cut off before", "Verify the worker", "Install the queue"] {
                let all = panel.pane.rt.elements().into_iter();
                let mut found = all.filter(|e| {
                    let said = e.text.as_deref().unwrap_or_default();
                    said.starts_with(thread) && !e.exiting
                });
                let e = found.next().expect("its row");
                let (text, [_, _, w, h]) = (e.text.unwrap(), e.rect);
                let set = letters::style(e.text_style.as_ref().unwrap().size, 650.);
                let needs = letters::lines(&text, set, w);
                let has = (h / e.text_style.unwrap().line_height).floor() as usize;
                assert!(needs <= has, "{cols}x{rows}: {text:?} {needs} of {has}");
            }
            panel.go(Spot::Tab(5));
            let [_, top, ..] = panel.rect("load-balancer").expect("the card");
            panel.wheel(120. - top);
            let [_, top, _, tall] = panel.rect("load-balancer").expect("the card");
            assert!(top + tall < panel.band().1, "the whole card is in sight");
            let all = panel.all().into_iter();
            let words = all.filter(|e| e.1.is_some() && e.3[1] > top && e.3[1] < top + tall);
            let words: Vec<_> = words.map(|e| (e.1.unwrap(), e.3)).collect();
            for e in panel.pane.rt.elements() {
                let Some(who) = e.text.filter(|t| t.starts_with("→ ") && !e.exiting) else {
                    continue;
                };
                let style = e.text_style.unwrap();
                let needs = letters::width(&who, letters::style(style.size, style.weight));
                assert!(needs <= e.rect[2] + 1., "{cols}x{rows}: {who:?} is cut");
            }
            for (i, (a, one)) in words.iter().enumerate() {
                for (b, two) in &words[i + 1..] {
                    let level = (one[1] - two[1]).abs() < 8.;
                    let apart = one[0] + one[2] <= two[0] + 0.5 || two[0] + two[2] <= one[0] + 0.5;
                    assert!(!level || apart, "{cols}x{rows}: {a:?} runs into {b:?}");
                }
            }
        }
    });
}

/// Row 34: `bridge:b1_…`, whole session ids, and "Goal 1 · revision 1" beside "2 of 6".
#[test]
fn no_page_shows_an_address() {
    alone("no_page_shows_an_address", || {
        let mut panel = Panel::new(38, 30);
        let clean = |panel: &Panel, at: &str| {
            let found = ids(&panel.words());
            assert_eq!(found, [""; 0], "{at} shows an address");
        };
        for spot in spots() {
            panel.go(spot.clone());
            clean(&panel, &format!("{spot:?}"));
        }
        sheets(&mut panel, |panel, at| clean(panel, at));
        // Every card of the map, open.
        panel.go(Spot::Tab(5));
        let nodes = panel.all().into_iter().filter_map(|e| e.0);
        let nodes: Vec<String> = nodes.filter(|k| k.starts_with("node-")).collect();
        assert!(nodes.len() > 8, "{nodes:?}");
        for node in nodes {
            panel.reach(&node);
            panel.tap(&node);
            clean(&panel, &node);
        }
        // The old key for the team, and each turn of the room.
        panel.go(Spot::Home);
        panel.key("T");
        clean(&panel, "T");
        for n in 0.. {
            panel.go(Spot::Home);
            panel.go(Spot::Tab(5));
            if !panel.has(&format!("turn-{n}")) {
                assert!(n > 0, "no turns");
                break;
            }
            panel.reach(&format!("turn-{n}"));
            panel.tap(&format!("turn-{n}"));
            clean(&panel, &format!("turn {n}"));
        }
        // A goal made from a note: the list of sources, the editor, and the goal's own page.
        panel.go(Spot::Goals(None));
        panel.tap("goal-source");
        clean(&panel, "the sources");
        panel.tap("detail-enter");
        clean(&panel, "the goal's words");
        panel.key("enter");
        panel.rest();
        let said = panel.words();
        assert!(!said.contains("Saved goal"), "{said}");
        panel.go(Spot::Goals(None));
        let read = panel.all().into_iter().filter_map(|e| e.0);
        let mut read = read.filter(|k| k.starts_with("goal-read-"));
        let read = read.next().unwrap_or_else(|| panic!("no goal in\n{said}"));
        panel.tap(&read);
        clean(&panel, "the goal's page");
        let said = panel.words();
        assert!(said.contains("Where it came from"), "{said}");
        assert!(said.contains("note"), "{said}");
        assert!(!said.contains("revision"), "{said}");
    });
}

/// "Drop it" and "Later" wrote the answer, and the thread stayed in the menu.
#[test]
fn a_dropped_thread_is_closed_and_no_row_moves() {
    alone("a_dropped_thread_is_closed_and_no_row_moves", || {
        for (button, thread) in [
            ("lost-drop", "Verify the worker"),
            ("lost-later", "Install"),
        ] {
            let mut panel = Panel::new(38, 30);
            panel.go(Spot::Menu);
            let place = panel.at_words(thread);
            assert!(!panel.words().contains("Closed"));
            panel.press(place[0] + 20., place[1] + 8.);
            panel.tap(button);
            panel.go(Spot::Home);
            panel.pane.rt.update(|s, _| s.draw("due"));
            panel.rest();
            panel.go(Spot::Menu);
            assert_eq!(panel.at_words("Dark mode")[1].round(), {
                let fresh = &mut Panel::new(38, 30);
                fresh.go(Spot::Menu);
                fresh.at_words("Dark mode")[1].round()
            });
            assert!(panel.words().contains("Closed"), "{}", panel.words());
        }
    });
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

/// Every small row on Home has a cell of the terminal that opens it. Rows of 24 points under each
/// other left one of them between the middles of two cells of 33, and which one hung on the line
/// about a handoff over them.
#[test]
fn every_small_row_on_home_has_a_cell_that_opens_it() {
    alone("every_small_row_on_home_has_a_cell_that_opens_it", || {
        let mut dead = vec![];
        for (cols, rows) in [(35, 30), (38, 30), (30, 40)] {
            for handoff in [true, false] {
                let make = || match handoff {
                    true => Panel::new(cols, rows),
                    false => Panel::calm(cols, rows),
                };
                let asks = [
                    ("home-ask", Spot::Detail),
                    ("home-work", Spot::Work),
                    ("home-notice", Spot::Tab(5)),
                ];
                for (key, opens) in asks {
                    let panel = make();
                    let all = panel.pane.standing().into_iter();
                    let mut its = all.filter(|t| t.path.contains(key));
                    let Some(target) = its.next() else {
                        assert!(key == "home-notice" && !handoff, "no {key}");
                        continue;
                    };
                    let col = cols as u16 / 2;
                    let cells = (0..rows as u16).filter(|row| {
                        let at = panel.pane.aim(col, *row);
                        panel.pane.lands_on(at, &target.path)
                    });
                    let cells: Vec<_> = cells.collect();
                    let middles = (0..rows as u16).map(|row| panel.pane.size.point(col, row).1);
                    let near = middles.filter(|y| (y - target.rect[1]).abs() < 70.);
                    let near: Vec<_> = near.map(|y| y.round()).collect();
                    let at = format!("{key} {:?}", target.rect);
                    let place = format!("{cols}x{rows}, handoff {handoff}: {at}");
                    println!("{place}, middles {near:?}, cells {cells:?}");
                    if cells.is_empty() {
                        dead.push(place);
                        continue;
                    }
                    for row in cells {
                        let mut panel = make();
                        panel.pane.click(col, row);
                        panel.rest();
                        assert_eq!(panel.spot(), opens, "{place}, row {row}");
                    }
                }
            }
        }
        assert!(dead.is_empty(), "no cell opens\n{}", dead.join("\n"));
    });
}
