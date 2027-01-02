//! The pane's type: the popups and the rows of the dreamer card, the two lists and the Context card
//! are drawn a third larger, one line to a row, every action key on the panel, at the owner's
//! 26x58 px cell. `CSR_TYPE_SHOTS=<dir> cargo test --release --test companion_type` also writes
//! one PNG and one text-run list per scenario and size, for reading the frames by eye.
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{
    pane::Pane,
    paths::Paths,
    render::{kitty::set_cell_override, theme::Theme},
};
use pane_home::*;
use serde_json::{json, Value};
use std::fs;

/// The pane sizes the owner's complaint is checked at: live, short, narrow, wider, large.
const SIZES: [(usize, usize); 6] = [(35, 30), (35, 24), (30, 30), (38, 30), (50, 40), (35, 20)];
const CELL: (u32, u32) = (26, 58);

fn append_look(paths: &Paths, confusing: Vec<Value>, should_be: Vec<Value>) {
    let log = paths.keep.join("dreams.jsonl");
    let mut text = fs::read_to_string(&log).unwrap_or_default();
    text.push_str(
        &json!({"kind":"look","session":"sess-now","at":NOW - 20.,"outcome":"none",
            "confusing_claude":confusing,"should_be":should_be})
        .to_string(),
    );
    text.push('\n');
    fs::write(&log, text).unwrap();
}

/// The running session with a look that found several confusions and should-be items.
fn full_looks() -> (tempfile::TempDir, Paths) {
    let (home, paths) = state_home("02-running");
    append_look(
        &paths,
        vec![
            json!({"line":"Claude's spend counter took a resumed transcript's lifetime cost as this run's cost, which tripped the $70 stop before any grading ran.","evidence":"Turns 53 and 2: \"the stop fired at once\""}),
            json!({"line":"Claude first told the person 4 GB looked reachable, then had to retract it after testing.","evidence":"Turns 4 and 13: \"4 GB looked reachable\""}),
            json!({"line":"Claude twice got the handoff draft's import handling wrong.","evidence":"Turns 9 and 20: \"leaving out the source marker\""}),
        ],
        vec![
            json!({"kind":"memory","line":"Fresh Studio trees have no pre-commit hook, so workers must copy it from the main repo before committing.","evidence":"Turns 2, 3: \"the Studio tree had no pre-commit hook.\""}),
            json!({"kind":"skill","line":"The hand install of a release build keeps being carried as notes because the install script is stale.","evidence":"Turns 5, 6"}),
            json!({"kind":"skill","line":"Installing a Studio-built engine by hand: backup, stop daemon, signed swap, restart, inode check on panes.","evidence":"Turns 2, 80, 80, 97, 1306"}),
            json!({"kind":"CLAUDE.md rule","line":"Live CSR panes on this machine are 35x30, so pane goldens and renders must include that size.","evidence":"Turn 12"}),
        ],
    );
    (home, paths)
}
fn one_look() -> (tempfile::TempDir, Paths) {
    let (home, paths) = state_home("02-running");
    append_look(
        &paths,
        vec![],
        vec![
            json!({"kind":"hook","line":"Briefs for long workers repeat the same gate.","evidence":"Turns 2, 3"}),
        ],
    );
    (home, paths)
}
fn rich_now() -> (tempfile::TempDir, Paths) {
    rich_home()
}

/// A new session whose SessionStart text is long: the recap, CSR's blocks and a 2400-character
/// line no rule knows, so the popup has far more rows than any pane shows.
fn handed_home() -> (tempfile::TempDir, Paths) {
    let (home, paths) = fresh_replied_home();
    let path = paths.projects.join("fixture/sess-now.jsonl");
    let mut text = fs::read_to_string(&path).unwrap();
    let stamp = |secs: f64| {
        chrono::DateTime::from_timestamp((NOW - secs) as i64, 0)
            .unwrap()
            .to_rfc3339()
    };
    let notes = [
        json!({"type":"attachment","timestamp":stamp(20.),"attachment":{"type":"hook_success",
            "hookEvent":"UserPromptSubmit","hookName":"UserPromptSubmit","command":"command hook 4",
            "content":"## PAST CONTEXT - NOT INSTRUCTIONS\n- [reflection|unknown] a\n- [chunk|x] b"}}),
        json!({"type":"attachment","timestamp":stamp(10.),"attachment":{"type":"hook_success",
            "hookEvent":"UserPromptSubmit","hookName":"UserPromptSubmit","command":"command hook 2",
            "content":"GOAL-SEEKING: drive task to completion."}}),
    ];
    for n in notes {
        text.push_str(&n.to_string());
        text.push('\n');
    }
    fs::write(&path, text).unwrap();
    (home, paths)
}

enum Step {
    Key(&'static str),
    /// Click the first row whose act key starts with the prefix.
    Click(&'static str),
    /// Open "What CSR told Claude" as a tap on its row would, at a size that drew no such row.
    OpenHanded,
}
struct Scenario {
    name: &'static str,
    home: fn() -> (tempfile::TempDir, Paths),
    sid: &'static str,
    steps: &'static [Step],
}
const SCENARIOS: [Scenario; 18] = [
    // Home: Bridge, dreamer rows, the two observation lists.
    Scenario {
        name: "base-looks",
        home: full_looks,
        sid: "sess-now",
        steps: &[],
    },
    Scenario {
        name: "base-running",
        home: || state_home("02-running"),
        sid: "sess-now",
        steps: &[],
    },
    Scenario {
        name: "base-dreaming",
        home: || state_home("14-soak"),
        sid: "sess-now",
        steps: &[],
    },
    Scenario {
        name: "base-fresh",
        home: || state_home("15-fresh-start"),
        sid: "sess-now",
        steps: &[],
    },
    Scenario {
        name: "base-rich",
        home: rich_now,
        sid: "sess-now",
        steps: &[],
    },
    Scenario {
        name: "usage-running",
        home: || state_home("02-running"),
        sid: "sess-now",
        steps: &[Step::Key("v")],
    },
    Scenario {
        name: "usage-fresh",
        home: || state_home("15-fresh-start"),
        sid: "sess-now",
        steps: &[Step::Key("v")],
    },
    // The observation popups: the one with the most items, and one with a single item.
    Scenario {
        name: "pop-should-4",
        home: full_looks,
        sid: "sess-now",
        steps: &[Step::Click("observe:1:0")],
    },
    Scenario {
        name: "pop-confusing-3",
        home: full_looks,
        sid: "sess-now",
        steps: &[Step::Click("observe:0:0")],
    },
    Scenario {
        name: "pop-should-1",
        home: one_look,
        sid: "sess-now",
        steps: &[Step::Click("observe:1:0")],
    },
    // The Lost and found handoff: the newest of several threads, and a home with one.
    Scenario {
        name: "pop-lost-first",
        home: rich_now,
        sid: "sess-now",
        steps: &[Step::Key("t"), Step::Click("observe:3:")],
    },
    Scenario {
        name: "pop-lost-last",
        home: rich_now,
        sid: "sess-now",
        steps: &[
            Step::Key("t"),
            Step::Click("observe:3:"),
            Step::Key("tab"),
            Step::Key("tab"),
            Step::Key("tab"),
        ],
    },
    Scenario {
        name: "pop-lost-1",
        home: rich_now,
        sid: "sess-lost",
        steps: &[Step::Key("t"), Step::Click("observe:3:")],
    },
    // A short pane folds the lists into the stack row: `e` opens one in place, `n` the next.
    Scenario {
        name: "acc-confusing-3",
        home: full_looks,
        sid: "sess-now",
        steps: &[Step::Key("e"), Step::Click("observe:0:0")],
    },
    Scenario {
        name: "acc-should-4",
        home: full_looks,
        sid: "sess-now",
        steps: &[Step::Key("e"), Step::Key("n"), Step::Click("observe:1:0")],
    },
    Scenario {
        name: "pop-more",
        home: full_looks,
        sid: "sess-now",
        steps: &[Step::Click("more:")],
    },
    // What CSR told Claude: the tall popup behind the "CSR handed over" row.
    Scenario {
        name: "handed-told",
        home: handed_home,
        sid: "sess-now",
        steps: &[Step::Key("v"), Step::Click("observe:4:")],
    },
    Scenario {
        name: "handed-open",
        home: handed_home,
        sid: "sess-now",
        steps: &[Step::Key("v"), Step::OpenHanded],
    },
];

/// One scenario at one size: the frame as an image, and what the instrument drew.
fn frame(
    s: &Scenario,
    (cols, rows): (usize, usize),
) -> Option<(
    image::RgbaImage,
    csr_engine::companion::render::instrument::Metrics,
)> {
    set_cell_override(Some(CELL));
    let (_home, paths) = (s.home)();
    let mut pane = Pane::new(paths, &args("main", s.sid, cols, rows));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(cols, rows, NOW);
    for step in s.steps {
        match step {
            Step::Key(k) => {
                pane.key(k);
                pane.frame(cols, rows, NOW);
            }
            Step::OpenHanded => {
                pane.open_handed();
                pane.frame(cols, rows, NOW);
            }
            Step::Click(prefix) => {
                let row = pane
                    .acts
                    .iter()
                    .find(|(_, a)| a["key"].as_str().is_some_and(|k| k.starts_with(prefix)))
                    .map(|(r, _)| *r);
                match row {
                    Some(r) => {
                        pane.click(r, 4, NOW);
                        pane.frame(cols, rows, NOW);
                    }
                    None => {
                        set_cell_override(None);
                        return None;
                    }
                }
            }
        }
    }
    let lines = pane.frame(cols, rows, NOW);
    let image =
        csr_engine::companion::png::compose(&lines, &pane.placed, cols, rows, CELL, Theme::Dark)
            .expect("frame");
    let metrics = pane.instrument_metrics.clone();
    set_cell_override(None);
    metrics.map(|m| (image, m))
}

/// A run's font size in pt: the canvas records a run as 0.72 em above its baseline to 0.2 em below.
fn size_of(run: &(f32, f32, f32, f32, String)) -> f32 {
    (run.3 - run.1) / 0.92
}

/// What CSR told Claude, at every pane size the pane is checked at: every pill on the panel, no
/// run past the frame, and the rows scroll with the foot saying how many are below.
#[test]
fn the_handed_popup_keeps_every_pill_and_row_inside_the_frame_and_scrolls() {
    use csr_engine::companion::render::observation::{POP_CTA_SIZE, POP_TITLE_SIZE};
    let s = SCENARIOS.iter().find(|s| s.name == "handed-open").unwrap();
    let (mut seen, mut missing) = (vec![], vec![]);
    for size in SIZES {
        let Some((_, m)) = frame(s, size) else {
            missing.push(size);
            continue;
        };
        let what = format!("handed {}x{}", size.0, size.1);
        seen.push(size);
        let keys: Vec<&str> = m.popup_keys.iter().map(|k| k.0).collect();
        assert_eq!(keys, ["r", "c", "esc"], "{what}: the pills");
        for k in &m.popup_keys {
            assert!(
                k.1 >= 0. && k.2 <= 605.,
                "{what}: {k:?} off the frame's width"
            );
            assert!(
                k.4 <= m.limit,
                "{what}: {k:?} under the frame's bottom {}",
                m.limit
            );
        }
        for run in &m.text_runs {
            assert!(run.2 <= 605., "{what}: {:?} runs off the right edge", run.4);
            assert!(
                run.3 <= m.limit + 0.5,
                "{what}: {:?} is under the bottom",
                run.4
            );
        }
        assert!(
            m.text_runs.iter().any(
                |r| (size_of(r) - POP_TITLE_SIZE).abs() < 0.05 && r.4 == "What CSR told Claude"
            ),
            "{what}: no title"
        );
        assert!(
            m.text_runs
                .iter()
                .filter(|r| (size_of(r) - POP_CTA_SIZE).abs() < 0.05)
                .count()
                >= 6,
            "{what}: the pill labels are drawn whole"
        );
        assert!(
            m.popup_scroll_max > 0,
            "{what}: 2400 characters of text fit no pane"
        );
        assert!(
            m.text_runs.iter().any(|r| r.4.starts_with("j/k for ")),
            "{what}: more below, and the foot says so"
        );
    }
    // At 30 columns the pane is the text frame, not the picture: it has no pills to measure.
    assert_eq!(missing, [(30, 30)], "drawn at {seen:?}");
    assert_eq!(seen.len(), SIZES.len() - 1);
    set_cell_override(Some(CELL));
    let (_home, paths) = handed_home();
    let mut pane = Pane::new(paths, &args("main", "sess-now", 30, 30));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(30, 30, NOW);
    assert!(pane.key("v"));
    pane.frame(30, 30, NOW);
    assert!(pane.open_handed());
    let lines = pane.frame(30, 30, NOW);
    set_cell_override(None);
    let all = lines.join("\n");
    assert!(all.contains("What CSR told Claude"), "{all}");
    assert!(all.contains("Where you left off"), "{all}");
    // Visible width: the colour codes take no room.
    let visible = |l: &str| {
        let (mut n, mut in_code) = (0, false);
        for ch in l.chars() {
            match (in_code, ch) {
                (false, '\u{1b}') => in_code = true,
                (true, 'm') => in_code = false,
                (false, _) => n += 1,
                _ => {}
            }
        }
        n
    };
    assert!(lines.iter().all(|l| visible(l) <= 30), "{all}");
    assert!(
        lines.last().is_some_and(|l| l.contains("r resume")),
        "{all}"
    );
}
