//! Every target of every page, pressed by the cell: the terminal tells the panel which cell
//! was clicked and no more. Each page is tried at the panel's sizes and at several places of its
//! scroll, so that a target meets the cells' rows in every way. The framework's own test of what a
//! press lands on is asked, so a target under another one does not count as reached.
use super::*;
use crate::nav::Spot;
use csr_engine::bridge::{
    goals::store::Proposal,
    scope,
    store::{default_path, BridgeStore},
};
use csr_engine::companion::paths::Paths;
use native_cases::pane_home::{args, repo, state_home, NOW};

const SIZES: [(usize, usize); 4] = [(35, 30), (38, 30), (30, 40), (38, 60)];
/// Wheel steps from the top. A step is 40 points and a row about 33, so each is another phase.
const SCROLLS: [usize; 9] = [0, 1, 2, 3, 4, 6, 9, 13, 18];

fn alone(name: &str, case: impl FnOnce()) {
    if env::var_os("CSR_TARGET_CASE").is_some() {
        csr_engine::companion::bridge_view::keep_room_reads(true);
        return case();
    }
    // A Linux runner has no GPU: the panel is the classic one there (`companion::panel`).
    if !cfg!(target_os = "macos") && Painter::new(Page::of(10, 6, None)).is_err() {
        eprintln!("{name}: skipped, no GPU here");
        return;
    }
    let (setting, on) = csr_engine::companion::panel::SETTINGS[0];
    for look in ["sage", "night"] {
        let test = format!("pane_mode::target_cases::{name}");
        let out = std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env(setting, on)
            .env("CSR_TARGET_CASE", "1")
            .env("CSR_RUNE_LAYOUT", "journal")
            .env("CSR_RUNE_HOME", "edition")
            .env("CSR_RUNE_STUDY", "tide")
            .env("CSR_RUNE_IN_PANE", "1")
            .env("CSR_RUNE_THEME", look)
            .env("CSR_COMPANION_CELL_SCALE", "2.5,1,36")
            .env("CSR_NO_DREAMING", "1")
            .env("CSR_NO_AI_NARRATIVES", "1")
            .env("CSR_ROOM_LIVES", "600")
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

fn pages() -> Vec<(Spot, Option<&'static str>)> {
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
        Spot::Folded(0),
        Spot::Folded(1),
        Spot::Folded(2),
        Spot::Card(5),
        Spot::Card(6),
    ];
    all.extend((1..NAV.len()).map(Spot::Tab));
    let mut all: Vec<_> = all.into_iter().map(|page| (page, None)).collect();
    // What a press on the first of these opens: one goal, one member of the room, one turn.
    all.push((Spot::Goals(None), Some("goal-read-")));
    all.push((Spot::Tab(5), Some("node-")));
    all.push((Spot::Tab(5), Some("turn-")));
    all
}

/// One target as a person sees it: its place in the tree, its name, and what is visible of it.
struct Target {
    path: String,
    name: String,
    seen: [f32; 4],
    /// How high it is, with what is scrolled away.
    tall: f32,
}
/// How far two rectangles share each other, along `at`: 0 across, 1 down.
fn shared(a: [f32; 4], b: [f32; 4], at: usize) -> f32 {
    ((a[at] + a[at + 2]).min(b[at] + b[at + 2]) - a[at].max(b[at])).max(0.)
}
fn has(r: [f32; 4], (x, y): (f32, f32)) -> bool {
    (r[0]..r[0] + r[2]).contains(&x) && (r[1]..r[1] + r[3]).contains(&y)
}
fn of_bar(path: &str) -> bool {
    path.contains("pulse-dock")
}

fn settle(pane: &mut RunePane) {
    pane.rt.update(|_, _| {});
    for _ in 0..80 {
        if !pane.rt.frame(0.05) {
            break;
        }
    }
}
fn cell(pane: &RunePane, col: u16, row: u16) -> [f32; 4] {
    let (x, y) = pane.size.point(col, row);
    let (right, down) = pane.size.point(col + 1, row + 1);
    let (w, h) = (right - x, down - y);
    [x - w / 2., y - h / 2., w, h]
}
/// What a press on this cell lands on.
fn pressed(pane: &RunePane, col: u16, row: u16) -> Option<String> {
    let (x, y) = pane.aim(col, row);
    let hit = pane
        .rt
        .element_at_with(x, y, rune::Pick::new().interactive(true));
    hit.map(|p| p.path().to_owned())
}
/// The page's targets, and the bar. The bar lies over the page: what is under it is not seen.
fn targets(pane: &RunePane) -> (Vec<Target>, [f32; 4]) {
    let all = pane.rt.elements();
    let bar = all
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("pulse-dock"))
        .map_or([0.; 4], |e| e.rect);
    let live = all.iter().filter(|e| {
        let pressed = e.focusable || matches!(e.role, "button" | "link" | "switch" | "checkbox");
        pressed && !e.exiting && !e.inert && !e.disabled && e.opacity > 0.
    });
    let seen = live.filter_map(|e| {
        let mut seen = e.visible;
        if !of_bar(&e.path) && shared(seen, bar, 0) > 0. && shared(seen, bar, 1) > 0. {
            // The part over the bar is what a person can aim at.
            seen[3] = (bar[1] - seen[1]).max(0.);
        }
        let label = e.label.as_deref().unwrap_or_default();
        let name = format!("{} ({label})", e.key.as_deref().unwrap_or_default());
        (seen[2] > 1. && seen[3] > 1.).then(|| Target {
            path: e.path.clone(),
            name,
            seen,
            tall: e.rect[3],
        })
    });
    (seen.collect(), bar)
}

/// How many targets the page shows as it stands, and everything wrong with its presses.
fn faults(pane: &RunePane) -> (usize, Vec<String>) {
    let (all, bar) = targets(pane);
    let (cols, rows) = (pane.size.cols as u16, pane.size.rows as u16);
    let cells = (0..rows).flat_map(|row| (0..cols).map(move |col| (col, row)));
    let lands: Vec<_> = cells
        .map(|(col, row)| (col, row, pressed(pane, col, row)))
        .collect();
    let find = |path: &str| all.iter().find(|t| t.path == path);
    let named = |path: &str| find(path).map_or_else(|| path.to_owned(), |t| t.name.clone());
    let mut wrong = vec![];
    for (col, row, hit) in &lands {
        let Some(path) = hit.as_deref().filter(|path| !of_bar(path)) else {
            continue;
        };
        let here = cell(pane, *col, *row);
        if has(bar, pane.size.point(*col, *row)) {
            wrong.push(format!("{col},{row} on the bar presses {}", named(path)));
        } else if let Some(t) = find(path) {
            if shared(t.seen, here, 0) * shared(t.seen, here, 1) <= 0. {
                wrong.push(format!("{col},{row} presses {} from outside", t.name));
            }
        }
    }
    let tall = cell(pane, 0, 0)[3];
    // A card is reached around the targets on it. The ones with none on them can be missed.
    let on = |a: &Target, b: &Target| b.path.starts_with(&format!("{}/", a.path));
    let mut tried = 0;
    for t in &all {
        // One that is mostly scrolled away is not aimed at.
        if t.seen[3] < 0.5 * t.tall || all.iter().any(|o| on(t, o)) {
            continue;
        }
        tried += 1;
        let its = |hit: &Option<String>| hit.as_deref() == Some(&*t.path);
        let hit_on = |row: u16| lands.iter().any(|(_, at, hit)| *at == row && its(hit));
        let say = |row: u16| {
            let line = lands.iter().filter(|(_, at, _)| *at == row);
            let mut got: Vec<_> = line.filter_map(|(_, _, hit)| hit.as_deref()).collect();
            got.dedup();
            got.iter().map(|path| named(path)).collect::<Vec<_>>()
        };
        // Each row that shows at least half a row of it takes a press for it.
        let part = |row: u16| shared(t.seen, cell(pane, 0, row), 1) / tall;
        for row in (0..rows).filter(|row| part(*row) >= 0.5 && !hit_on(*row)) {
            let (name, on, got) = (&t.name, part(row), say(row));
            wrong.push(format!("{name} is dead on row {row} ({on:.2}): {got:?}"));
        }
        // A low one can lie across two rows with less than half in each: one of them is its own.
        if !(0..rows).any(hit_on) {
            wrong.push(format!("{} is dead at {:?}", t.name, t.seen));
        }
        // A cell whose middle is on it is its own, but for a smaller target that lies over it, and
        // for a cell that shows a part of a dream's answer: that is the answer's, also where the
        // middle is on the question or on the empty end of another answer (`goal_cases`).
        let own = t.name.split(' ').next().unwrap_or_default();
        let gives = own == "dream-home-open" || theme::bento::is_dream_answer(own);
        let area = |t: &Target| t.seen[2] * t.seen[3];
        for (col, row, hit) in &lands {
            let middle = pane.size.point(*col, *row);
            let over = |o: &Target| o.path != t.path && has(o.seen, middle) && area(o) < area(t);
            if has(t.seen, middle) && !its(hit) && !all.iter().any(over) {
                let got = hit.as_deref().map_or("nothing".into(), named);
                let key = got.split(' ').next().unwrap_or_default();
                if gives && theme::bento::is_dream_answer(key) {
                    continue;
                }
                // A count on a card's edge is lower than a cell: a cell that shows a fifth of its
                // own size of it is the count's. The card has all the others.
                let small = hit.as_deref().and_then(find).is_some_and(|o| {
                    let part = |r: [f32; 4]| shared(o.seen, r, 0) * shared(o.seen, r, 1);
                    let here = cell(pane, *col, *row);
                    let lies_on = part(t.seen) > 0.3 * area(o) && 4. * area(o) < area(t);
                    lies_on && part(here) > 0.2 * here[2] * here[3]
                });
                if small {
                    continue;
                }
                wrong.push(format!("{col},{row} is on {} and presses {got}", t.name));
            }
        }
    }
    (tried, wrong)
}

fn panel(paths: &Paths, cols: usize, rows: usize) -> RunePane {
    kitty::set_cell_override(Some((26, 58)));
    let mut a = args("main", "sess-now", cols, rows);
    a.repo = repo();
    a.frame = false;
    let size = Page::of(cols, rows, None);
    let mut pane = built(Pane::new(paths.clone(), &a), Some(NOW), None, size).unwrap();
    pane.rt.update(|s, _| s.draw("due"));
    settle(&mut pane);
    pane
}

/// A press on the name of a member of the room opens that member: each cell that shows half the
/// height of the name or more, also where the middle of that cell lies in the gap over the card.
#[test]
fn a_press_on_a_member_s_name_opens_that_member() {
    let name = "a_press_on_a_member_s_name_opens_that_member";
    alone(name, || {
        let room = theme::pages_tests::asked();
        let (mut tried, mut in_gap, mut wrong) = (0, 0, vec![]);
        for (cols, rows) in SIZES {
            let mut pane = panel(&room.paths, cols, rows);
            pane.rt.update(|s, _| s.go(Spot::Tab(5)));
            settle(&mut pane);
            for steps in 0..12 {
                if steps > 0 {
                    pane.scroll(cols as u16 / 2, rows as u16 / 2, false);
                    settle(&mut pane);
                }
                let all = pane.rt.elements();
                let (targets, bar) = targets(&pane);
                let members = targets.iter().filter(|t| t.name.starts_with("node-"));
                for t in members {
                    let live = all.iter().filter(|e| !e.exiting && e.text.is_some());
                    let own = format!("{}/", t.path);
                    let words = live.filter(|e| e.path.starts_with(&own));
                    let first = words.min_by(|a, b| a.rect[1].total_cmp(&b.rect[1]));
                    let Some([x, y, _, h]) = first.map(|e| e.rect) else {
                        continue;
                    };
                    let wide = first.and_then(|e| e.text_size).map_or(0., |[w, _]| w);
                    for row in 0..rows as u16 {
                        for col in 0..cols as u16 {
                            let here = cell(&pane, col, row);
                            let middle = pane.size.point(col, row);
                            let shows = shared([x, y, wide, h], here, 0) > 1.
                                && shared([x, y, wide, h], here, 1) >= 0.5 * h;
                            let hidden = here[1] < 56. || middle.1 >= bar[1];
                            // A count or a handle that lies over the card is a target of its own.
                            let over = |o: &Target| o.path != t.path && has(o.seen, middle);
                            if !shows || hidden || targets.iter().any(over) {
                                continue;
                            }
                            tried += 1;
                            in_gap += usize::from(!has(t.seen, middle));
                            let got = pressed(&pane, col, row);
                            if got.as_deref() != Some(&*t.path) {
                                let at = format!("{cols}x{rows} +{steps}: {col},{row}");
                                wrong.push(format!("{at} {} got {got:?}", t.name));
                            }
                        }
                    }
                }
            }
        }
        println!("{tried} cells, {in_gap} of them with the middle in a gap");
        assert!(tried > 500 && in_gap > 20);
        let n = wrong.len();
        wrong.truncate(40);
        assert!(n == 0, "{n} of {tried} wrong:\n{}", wrong.join("\n"));
    });
}

/// The project's goals, and the pages that a press opens: at least `opens` at each size.
fn walk(paths: &Paths, opens_at_least: usize) {
    let until = Instant::now() + Duration::from_secs(5);
    let (room, _) = scope::resolve_room(&repo(), until).unwrap();
    let db = BridgeStore::open(&default_path(&paths.keep)).unwrap();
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
        db.propose_goal(&room, &goal).unwrap();
    }
    let (mut tried, mut wrong, mut opened) = (0, vec![], 0);
    for (cols, rows) in SIZES {
        let mut pane = panel(paths, cols, rows);
        for (page, opens) in pages() {
            let to = page.clone();
            pane.rt.update(move |s, _| s.go(to));
            settle(&mut pane);
            if let Some(opens) = opens {
                let all = pane.rt.elements();
                let first = |key: &str| key.starts_with(opens);
                let Some(e) = all
                    .iter()
                    .find(|e| !e.exiting && e.key.as_deref().is_some_and(first))
                else {
                    continue;
                };
                let (x, y) = (e.rect[0] + e.rect[2] / 2., e.rect[1] + e.rect[3] / 2.);
                pane.rt.pointer_down(x, y);
                pane.rt.frame(0.016);
                pane.rt.pointer_up(x, y);
                settle(&mut pane);
                opened += 1;
            }
            let (mut at, mut last) = (0, vec![]);
            for steps in SCROLLS {
                for _ in at..steps {
                    pane.scroll(cols as u16 / 2, rows as u16 / 2, false);
                }
                at = steps;
                settle(&mut pane);
                let list: Vec<_> = targets(&pane).0.iter().map(|t| t.seen).collect();
                if steps > 0 && list == last {
                    break;
                }
                last = list;
                let (n, bad) = faults(&pane);
                tried += n;
                let place = format!("{cols}x{rows} {page:?}{opens:?} +{steps}: ");
                wrong.extend(bad.into_iter().map(|bad| place.clone() + &bad));
            }
        }
    }
    println!("{tried} targets tried, {opened} pages opened by a press");
    assert!(tried > 1000, "only {tried} targets");
    assert!(opened >= opens_at_least * SIZES.len(), "{opened} opened");
    let n = wrong.len();
    wrong.truncate(150);
    assert!(n == 0, "{n} wrong:\n{}", wrong.join("\n"));
}

#[test]
fn every_target_takes_its_own_press_with_a_full_room() {
    let name = "every_target_takes_its_own_press_with_a_full_room";
    alone(name, || walk(&theme::pages_tests::asked().paths, 3));
}

#[test]
fn every_target_takes_its_own_press_without_a_room() {
    let name = "every_target_takes_its_own_press_without_a_room";
    alone(name, || {
        let (_home, paths) = state_home("02-running");
        native_cases::isolate_room(&paths);
        walk(&paths, 1);
    });
}
