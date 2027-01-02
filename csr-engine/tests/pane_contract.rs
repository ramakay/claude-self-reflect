//! The pane contract: every scenario fixture, at every pane size and in both themes, through the
//! real `Pane::frame`, held to the rules in `src/companion/render/PANE_RULES.md`. A failure names
//! the rule, the fixture, the size, the need and the limit, and asks for a redo.
#[path = "support/bridge_card_cases.rs"]
mod bridge_card_cases;
#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{
    pane::Pane,
    paths::Paths,
    render::{
        instrument::{Metrics, CARD_REGISTRY, LAYOUT_WIDTH, SHOULD_BE_KINDS, STACKABLE},
        kitty::{set_cell_override, Placement},
        theme::Theme,
    },
};
use pane_home::*;
use serde_json::{json, Value};
use std::fs;

/// The pane sizes: cols x rows at the cell the terminal reports. 35x30 and 35x20 are the owner's
/// pane at its real 26x58 cell; 30x16 is the smallest supported (text rows); 32x16 the smallest
/// that draws the picture.
const SIZES: [(usize, usize, (u32, u32)); 7] = [
    (35, 30, (26, 58)),
    (44, 30, (16, 34)),
    (26, 58, (16, 34)),
    (35, 20, (26, 58)),
    (60, 24, (16, 34)),
    (30, 16, (16, 34)),
    (32, 16, (16, 34)),
];
const THEMES: [Theme; 2] = [Theme::Dark, Theme::Light];

/// A scenario: its name, how its HOME is built, and the keys pressed before the frame.
struct Fixture {
    name: &'static str,
    home: fn() -> (tempfile::TempDir, Paths),
    keys: &'static [&'static str],
}
/// Answer the three open what-ifs of a HOME, so the dreamer has no question up.
fn answer_all(paths: &Paths) {
    let log = paths.keep.join("dreams.jsonl");
    let mut text = fs::read_to_string(&log).unwrap_or_default();
    for (i, id) in ["b-top", "b-next", "b-third"].iter().enumerate() {
        text.push_str(
            &json!({"kind":"answer","id":id,"answer":"helpful","at":NOW - 100. + i as f64})
                .to_string(),
        );
        text.push('\n');
    }
    fs::write(&log, text).unwrap();
}
fn append_dream_log(paths: &Paths, row: Value) {
    let log = paths.keep.join("dreams.jsonl");
    let mut text = fs::read_to_string(&log).unwrap_or_default();
    text.push_str(&row.to_string());
    text.push('\n');
    fs::write(&log, text).unwrap();
}
/// The owner's session with the dreamer at work: no question up, a look in flight.
fn dreaming() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    answer_all(&paths);
    append_dream_log(
        &paths,
        json!({"kind":"looking","session":"sess-now","at":NOW - 120.,"outcome":"dreaming",
            "budget":{"spent":247000,"cap":2200000}}),
    );
    (home, paths)
}
/// The owner's session with the dreamer idle: it looks as you work.
fn quiet() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    answer_all(&paths);
    (home, paths)
}
/// The owner's session with every line three times as long.
fn long_text() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let log = paths.keep.join("dreams.jsonl");
    let long = |s: &str| format!("{s} {s} {s}");
    let text = fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|line| {
            let mut v: Value = serde_json::from_str(line).unwrap();
            for key in ["confusing_claude", "should_be"] {
                if let Some(items) = v[key].as_array_mut() {
                    for item in items {
                        let l = long(item["line"].as_str().unwrap_or(""));
                        item["line"] = json!(l);
                    }
                }
            }
            if let Some(dreams) = v["dreams"].as_array_mut() {
                for d in dreams {
                    let l = long(d["line"].as_str().unwrap_or(""));
                    d["line"] = json!(l);
                }
            }
            v.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    fs::write(&log, text).unwrap();
    (home, paths)
}
/// The owner's pane once the dreamer has read the session: the "Same page?" card.
fn same_page() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let log = paths.keep.join("dreams.jsonl");
    let mut text = fs::read_to_string(&log).unwrap_or_default();
    text.push_str(
        &serde_json::json!({
            "kind": "look",
            "session": "sess-now",
            "at": 1_900_000_000.0,
            "outcome": "none",
            "confusing_claude": [],
            "should_be": [],
            "same_page": {
                "asks": 28, "missed": 6, "unclear": 2,
                "line": "Claude builds big and verifies hard, but you keep hitting slow gates and fixes that only half do what you asked.",
                "intents": ["Get installs live on all panes fast"],
                "misses": [{"turn": 1065, "ask": "i dont see new installs", "miss": "Kept building while nothing reached the panes."}],
                "next": "Install what passed, then report the pid."
            }
        })
        .to_string(),
    );
    text.push('\n');
    fs::write(&log, text).unwrap();
    (home, paths)
}
fn few() -> (tempfile::TempDir, Paths) {
    state_home("02-running")
}
fn empty() -> (tempfile::TempDir, Paths) {
    state_home("01-empty")
}
fn compacting() -> (tempfile::TempDir, Paths) {
    state_home("05-compacting")
}
fn agents() -> (tempfile::TempDir, Paths) {
    state_home("03-agents")
}
fn offer() -> (tempfile::TempDir, Paths) {
    state_home("08-offer")
}
/// The owner's pane right after a compaction: the transcript ends at a compact boundary, so the
/// breakdown is gone while the context reading stays (no session-mix donut).
fn no_breakdown() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let path = paths.projects.join("fixture/sess-now.jsonl");
    let mut text = fs::read_to_string(&path).unwrap();
    let at = chrono::DateTime::from_timestamp(NOW as i64 - 30, 0)
        .unwrap()
        .to_rfc3339();
    text.push_str(
        &json!({"type":"system","subtype":"compact_boundary","timestamp":at,
            "compactMetadata":{"preTokens":190000,"durationMs":40000}})
        .to_string(),
    );
    text.push('\n');
    fs::write(&path, text).unwrap();
    (home, paths)
}
/// The owner's pane with Claude Code's auto-compact window set in settings.json, as the owner
/// runs it: the Context bar spans 300k, its last 33k the auto-compact buffer.
fn window_300k() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let path = paths.home.join(".claude/settings.json");
    let mut settings: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    settings["autoCompactWindow"] = json!(300000);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, settings.to_string()).unwrap();
    (home, paths)
}
/// The owner's session with a performance trial failing 40 checks: the card's leanest level
/// still has 40 rows, so the accordion must cut them.
fn perf_red() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let path = paths
        .home
        .join(".claude-self-reflect/trials/combo-soak.json");
    let mut trial: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    trial["checks"] = Value::Array(
        (0..40)
            .map(|i| {
                json!({"id":format!("rss{i}"),"label":format!("Memory under 1 MB, probe {i}"),
                    "metric":"rss_mb","op":"<=","threshold":1,"kind":"latest","unit":"MB",
                    "warmup_hours":0.})
            })
            .collect(),
    );
    fs::write(&path, trial.to_string()).unwrap();
    (home, paths)
}
/// The owner's session with the live trial: a 94-character candidate label and its short sha,
/// longer than the room right of the card's title.
const LIVE_LABEL: &str =
    "combo + pane + native-warn + herdr-events + flake-hunt + memtrend (bands rolled back)";
fn perf_long_label() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let path = paths
        .home
        .join(".claude-self-reflect/trials/combo-soak.json");
    let mut trial: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    trial["candidate"] = json!({"label": LIVE_LABEL, "sha": "a3744ba4c0de1f2a"});
    fs::write(&path, trial.to_string()).unwrap();
    (home, paths)
}
/// The owner's pane with a configured window under the 33k buffer: all of it is buffer.
fn window_20k() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    let path = paths.home.join(".claude/settings.json");
    let mut settings: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    settings["autoCompactWindow"] = json!(20000);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, settings.to_string()).unwrap();
    (home, paths)
}
/// The owner's pane with Claude Code's 300k auto-compact window in settings.json and two native
/// auto-compactions this week that came while CSR's compactor was on: the notice says the window
/// beat CSR, and how to let CSR lead.
fn native_warn() -> (tempfile::TempDir, Paths) {
    let (home, paths) = window_300k();
    let wins: String = [(3600., "auto"), (2. * 86400., "suggest")]
        .iter()
        .map(|(ago, compactor)| {
            json!({"at": NOW - ago, "sid": "sess-old", "compactor": compactor}).to_string() + "\n"
        })
        .collect();
    fs::write(paths.keep.join("native-wins.jsonl"), wins).unwrap();
    (home, paths)
}

/// A running session whose newest look suggests one should-be item of each `kinds`, with a long
/// line, so the row's text runs to its kind label.
fn should_be_home(kinds: &[&str]) -> (tempfile::TempDir, Paths) {
    let (home, paths) = few();
    let should_be: Vec<Value> = kinds
        .iter()
        .map(|kind| {
            json!({"kind":kind,"line":"Briefs for long workers repeat the same gate, resolver and flags.",
                "evidence":"Turns 2, 3"})
        })
        .collect();
    append_dream_log(
        &paths,
        json!({"kind":"look","session":"sess-now","at":NOW - 20.,"outcome":"none",
            "confusing_claude":[],"should_be":should_be}),
    );
    (home, paths)
}
/// Every label a should-be row can carry, the longest first.
fn every_kind() -> (tempfile::TempDir, Paths) {
    should_be_home(&["CLAUDE.md", "memory", "skill", "hook", "tool"])
}
fn after() -> (tempfile::TempDir, Paths) {
    state_home("06-after")
}
fn away() -> (tempfile::TempDir, Paths) {
    state_home("07-away")
}

fn fresh() -> (tempfile::TempDir, Paths) {
    state_home("15-fresh-start")
}
fn fresh_replied() -> (tempfile::TempDir, Paths) {
    state_home("16-fresh-replied")
}
fn fresh_prompted() -> (tempfile::TempDir, Paths) {
    state_home("17-fresh-prompted")
}

fn seed_bridge_in_home(paths: &Paths, repo_dir: &std::path::Path) -> bool {
    use csr_engine::bridge::item::{BodyKind, ItemKind, Origin, Provider, Trust};
    use csr_engine::bridge::scope;
    use csr_engine::bridge::store::{self, BridgeStore, PublishRequest};
    use std::time::{Duration, Instant};

    scope::set_enabled(
        &paths.keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex, Provider::Agy],
    )
    .unwrap();
    let Some((room, worktree)) =
        scope::resolve_room(repo_dir, Instant::now() + Duration::from_secs(5))
    else {
        return false;
    };
    let store = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    let claude = Origin {
        provider: Provider::Claude,
        session: "sess-now".into(),
        worktree: worktree.clone(),
    };
    let codex = Origin {
        provider: Provider::Codex,
        session: "codex-peer".into(),
        worktree: worktree.clone(),
    };
    let agy = Origin {
        provider: Provider::Agy,
        session: "agy-peer".into(),
        worktree,
    };
    store::explicit_join(&store, &room, &claude, None, NOW - 120.).unwrap();
    store::explicit_join(&store, &room, &codex, None, NOW - 110.).unwrap();
    store::explicit_join(&store, &room, &agy, None, NOW - 100.).unwrap();

    for (origin, prompt) in [
        (&codex, "Update shared.rs"),
        (&claude, "Choose transaction mode"),
        (&agy, "Answer the transaction question"),
    ] {
        store
            .begin_turn(&room, origin, "work", Some(prompt), NOW - 95.)
            .unwrap();
    }

    // 1. Codex file_changed with diff body.
    store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: codex.clone(),
                kind: ItemKind::FileChanged,
                summary: "Edited src/shared.rs".into(),
                data: json!({"path": "src/shared.rs"}),
                to: None,
                body: Some((
                    BodyKind::Diff,
                    "--- src/shared.rs\n+++ src/shared.rs\n-fn a() {}\n+fn a() { /* fixed */ }\n"
                        .into(),
                )),
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "pane-bridge-1".into(),
                caused_by: None,
                observed_at: NOW - 90.,
                ttl_secs: None,
            },
            Some(&paths.keep),
        )
        .unwrap();

    // 2. Threaded ask + answer via `caused_by`.
    let ask = store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: claude,
                kind: ItemKind::Ask,
                summary: "Should we use IMMEDIATE transactions?".into(),
                data: json!({}),
                to: Some("agy-peer".into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "pane-bridge-2".into(),
                caused_by: None,
                observed_at: NOW - 70.,
                ttl_secs: None,
            },
            Some(&paths.keep),
        )
        .unwrap();
    store
        .publish(
            PublishRequest {
                room: room.clone(),
                origin: agy.clone(),
                kind: ItemKind::Answer,
                summary: "Yes, IMMEDIATE avoids SQLITE_BUSY upgrades.".into(),
                data: json!({}),
                to: Some("sess-now".into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "pane-bridge-3".into(),
                caused_by: Some(ask.item.id),
                observed_at: NOW - 50.,
                ttl_secs: None,
            },
            Some(&paths.keep),
        )
        .unwrap();

    store
        .finish_turn(
            &room,
            &agy,
            "work",
            Some("IMMEDIATE avoids lock upgrades. The transaction is safe to replay."),
            NOW - 40.,
        )
        .unwrap();
    // 3. Blocker from Codex.
    store
        .publish(
            PublishRequest {
                room,
                origin: codex,
                kind: ItemKind::Blocker,
                summary: "Waiting on Studio slot for release build".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::AgentReported,
                event_key: "pane-bridge-4".into(),
                caused_by: None,
                observed_at: NOW - 20.,
                ttl_secs: None,
            },
            Some(&paths.keep),
        )
        .unwrap();
    true
}

fn bridge_seeded() -> (tempfile::TempDir, Paths) {
    let (home, paths) = owner_home();
    seed_bridge_in_home(&paths, &repo());
    (home, paths)
}

const FIXTURES: [Fixture; 37] = [
    // A session with open Lost and found threads: the card of rule 10.
    Fixture {
        name: "lost-threads",
        home: rich_home,
        keys: &[],
    },
    Fixture {
        name: "same-page",
        home: same_page,
        keys: &[],
    },
    Fixture {
        name: "few",
        home: few,
        keys: &[],
    },
    Fixture {
        name: "many",
        home: owner_home,
        keys: &[],
    },
    Fixture {
        name: "all-dreams",
        home: dreaming,
        keys: &[],
    },
    Fixture {
        name: "quiet",
        home: quiet,
        keys: &[],
    },
    Fixture {
        name: "proposals-open",
        home: owner_home,
        keys: &["d"],
    },
    Fixture {
        name: "long-text",
        home: long_text,
        keys: &[],
    },
    Fixture {
        name: "empty",
        home: empty,
        keys: &[],
    },
    Fixture {
        name: "offer",
        home: offer,
        keys: &[],
    },
    Fixture {
        name: "compacting",
        home: compacting,
        keys: &[],
    },
    Fixture {
        name: "compacted",
        home: after,
        keys: &[],
    },
    Fixture {
        name: "away",
        home: away,
        keys: &[],
    },
    Fixture {
        name: "no-breakdown",
        home: no_breakdown,
        keys: &["v"],
    },
    Fixture {
        name: "window-300k",
        home: window_300k,
        keys: &["v"],
    },
    Fixture {
        name: "native-warn",
        home: native_warn,
        keys: &[],
    },
    Fixture {
        name: "figure-rings",
        home: few,
        keys: &["@rings", "i"],
    },
    Fixture {
        name: "section",
        home: agents,
        keys: &["a"],
    },
    Fixture {
        name: "agents-bar",
        home: agents,
        keys: &[],
    },
    Fixture {
        name: "figure",
        home: dreaming,
        keys: &["i"],
    },
    Fixture {
        name: "story-page",
        home: dreaming,
        keys: &["t"],
    },
    Fixture {
        name: "changes-page",
        home: dreaming,
        keys: &["l"],
    },
    Fixture {
        name: "stack-open",
        home: dreaming,
        keys: &["e"],
    },
    Fixture {
        name: "stack-next",
        home: dreaming,
        keys: &["e", "n"],
    },
    Fixture {
        name: "perf-red",
        home: perf_red,
        keys: &[],
    },
    Fixture {
        name: "perf-red-open",
        home: perf_red,
        keys: &["stack:3"],
    },
    Fixture {
        name: "perf-long-label",
        home: perf_long_label,
        keys: &[],
    },
    Fixture {
        name: "window-20k",
        home: window_20k,
        keys: &["v"],
    },
    Fixture {
        name: "section-then-e",
        home: agents,
        keys: &["a", "e"],
    },
    Fixture {
        name: "every-kind",
        home: every_kind,
        keys: &[],
    },
    Fixture {
        name: "stack-esc",
        home: dreaming,
        keys: &["e", "escape"],
    },
    Fixture {
        name: "fresh",
        home: fresh,
        keys: &["v"],
    },
    Fixture {
        name: "fresh-replied",
        home: fresh_replied,
        keys: &["v"],
    },
    Fixture {
        name: "fresh-prompted",
        home: fresh_prompted,
        keys: &["v"],
    },
    Fixture {
        name: "bridge-off",
        home: owner_home,
        keys: &["g"],
    },
    Fixture {
        name: "bridge-open",
        home: bridge_seeded,
        keys: &["g"],
    },
    Fixture {
        name: "bridge-main",
        home: bridge_seeded,
        keys: &[],
    },
];

struct Shot {
    out: Vec<String>,
    placed: Vec<Placement>,
    metrics: Option<Metrics>,
}
fn shot(
    home: fn() -> (tempfile::TempDir, Paths),
    keys: &[&str],
    (cols, rows, cell): (usize, usize, (u32, u32)),
    theme: Theme,
) -> Shot {
    set_cell_override(Some(cell));
    let (_home, paths) = home();
    let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
    pane.theme = theme;
    pane.pixels = true;
    pane.enable_cards();
    // `@rings` is not a key: it asks for the older ring layout (`--rings`), which keeps the
    // figure-facts card under `i`.
    pane.rings = keys.contains(&"@rings");
    let keys: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|k| !k.starts_with('@'))
        .collect();
    // Keys meet the frame before them, as in the running pane.
    pane.frame(cols, rows, NOW);
    for key in &keys {
        pane.key(key);
        pane.frame(cols, rows, NOW);
    }
    let out = pane.frame(cols, rows, NOW);
    set_cell_override(None);
    Shot {
        out,
        placed: pane.placed.clone(),
        metrics: pane.instrument_metrics.clone(),
    }
}
/// A live pane after `keys`, for taps and resizes; the cell override stays set until `done`.
fn live(
    home: fn() -> (tempfile::TempDir, Paths),
    keys: &[&str],
    (cols, rows, cell): (usize, usize, (u32, u32)),
) -> (tempfile::TempDir, Pane) {
    set_cell_override(Some(cell));
    let (dir, paths) = home();
    let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
    pane.theme = Theme::Dark;
    pane.pixels = true;
    pane.enable_cards();
    pane.frame(cols, rows, NOW);
    for key in keys {
        pane.key(key);
        pane.frame(cols, rows, NOW);
    }
    (dir, pane)
}
fn shot_of(pane: &mut Pane, cols: usize, rows: usize) -> Shot {
    let out = pane.frame(cols, rows, NOW);
    Shot {
        out,
        placed: pane.placed.clone(),
        metrics: pane.instrument_metrics.clone(),
    }
}
fn redo(rule: usize, what: &str, need: f32, limit: f32, detail: &str) -> String {
    format!(
        "PANE_RULES #{rule}: {what}: need {need:.1} pt, limit {limit:.1} pt: {detail}. \
         REDO: the layout violates PANE_RULES #{rule}"
    )
}
fn registered(title: &str) -> Option<&'static csr_engine::companion::render::instrument::CardSpec> {
    CARD_REGISTRY.iter().find(|c| c.titles.contains(&title))
}

/// Rule 9: no two text runs share any area. A run's extent is the drawn advance of its text, from
/// where the canvas placed it, so a label longer than its column overlaps the text after it.
fn overlaps(runs: &[(f32, f32, f32, f32, String)], what: &str) -> Vec<String> {
    let mut bad = vec![];
    for i in 0..runs.len() {
        for j in i + 1..runs.len() {
            let (a, b) = (&runs[i], &runs[j]);
            let w = a.2.min(b.2) - a.0.max(b.0);
            let h = a.3.min(b.3) - a.1.max(b.1);
            if w > 0.5 && h > 0.5 {
                bad.push(redo(
                    9,
                    what,
                    h,
                    0.,
                    &format!(
                        "{:?} at {:.1},{:.1} overlaps {:?} at {:.1},{:.1}",
                        a.4, a.0, a.1, b.4, b.0, b.1
                    ),
                ));
            }
        }
    }
    bad
}
/// Every rule a single frame can break, as redo messages.
fn violations(
    fixture: &Fixture,
    size: (usize, usize, (u32, u32)),
    theme: Theme,
    s: &Shot,
) -> Vec<String> {
    let (cols, rows, cell) = size;
    let what = format!("{} {cols}x{rows} {theme:?}", fixture.name);
    let mut bad = vec![];
    // #1 the frame: text rows and pictures stay above and on the key row.
    if s.out.len() > rows {
        bad.push(redo(
            1,
            &what,
            s.out.len() as f32,
            rows as f32,
            "text rows past the pane",
        ));
    }
    for p in &s.placed {
        if p.row + p.rows > rows.saturating_sub(1) {
            bad.push(redo(
                1,
                &what,
                (p.row + p.rows) as f32,
                rows.saturating_sub(1) as f32,
                "picture rows over the key row",
            ));
        }
        if let Ok(img) = image::load_from_memory(&p.png) {
            let limit = (rows.saturating_sub(1) as u32 * cell.1) as f32;
            if p.rows > 1 && img.height() as f32 > limit {
                bad.push(redo(1, &what, img.height() as f32, limit, "picture px"));
            }
        }
    }
    let Some(m) = &s.metrics else {
        return bad;
    };
    for card in &m.cards {
        if card.top + card.height > m.height + 0.5 {
            bad.push(redo(1, &what, card.top + card.height, m.height, card.title));
        }
    }
    for run in &m.text_runs {
        if run.3 > m.height + 0.5 {
            bad.push(redo(
                1,
                &what,
                run.3,
                m.height,
                &format!("text {:?}", run.4),
            ));
        }
    }
    // #2 the canvas is the pane's: nothing grew it, nothing was cut. The limit comes from the
    // pane alone (a page keeps its own floor of rows).
    let page = fixture.keys.iter().any(|k| matches!(*k, "t" | "l"));
    let pane_limit = ((rows - 1) as f32 * cell.1 as f32 * LAYOUT_WIDTH
        / (cols as f32 * cell.0 as f32))
        .max(800.);
    if !page && m.limit > pane_limit + 0.5 {
        bad.push(redo(
            2,
            &what,
            m.limit,
            pane_limit,
            "the limit grew past the pane's own",
        ));
    }
    if m.height > m.limit + 0.5 {
        bad.push(redo(2, &what, m.height, m.limit, "the canvas grew"));
    }
    if let Some(need) = m.clipped {
        bad.push(redo(
            2,
            &what,
            need,
            m.limit,
            "the last step still overflowed: clipped",
        ));
    }
    // #4 tier order: a stackable card drawn while a card that folds before it is folded.
    if let Some(stack) = &m.stack {
        for card in &m.cards {
            let Some(kind) = registered(card.title).and_then(|c| c.stack) else {
                continue;
            };
            if stack.open == Some(kind) {
                continue;
            }
            if let Some(earlier) = stack.kinds.iter().find(|k| **k > kind) {
                bad.push(redo(
                    4,
                    &what,
                    0.,
                    m.limit,
                    &format!(
                        "{} drawn while {} is folded",
                        card.title, STACKABLE[*earlier].1
                    ),
                ));
            }
        }
        // #3 the stack never holds a T0 or T1 card.
        for kind in &stack.kinds {
            let spec = CARD_REGISTRY.iter().find(|c| c.stack == Some(*kind));
            if spec.is_none_or(|c| c.tier != 2) {
                bad.push(redo(3, &what, 0., m.limit, "a pinned card in the stack"));
            }
        }
    }
    // #5 content inside its card: what the drawing code reports, and every text run inside
    // some card's band, so a run in the gap between cards is caught whoever drew it.
    for (title, need, room) in &m.overdrawn {
        bad.push(redo(5, &what, *need, *room, title));
    }
    for run in &m.text_runs {
        let inside = m
            .cards
            .iter()
            .any(|c| run.1 >= c.top - 0.5 && run.3 <= c.top + c.height + 0.5);
        if !inside {
            bad.push(redo(
                5,
                &what,
                run.3,
                0.,
                &format!(
                    "text {:?} at {:.1}-{:.1} is in no card",
                    run.4, run.1, run.3
                ),
            ));
        }
    }
    // #6 no title-only card.
    for card in &m.cards {
        if card.body_rows == 0 {
            bad.push(redo(
                6,
                &what,
                card.height,
                m.limit,
                &format!("{} has only its title", card.title),
            ));
        }
    }
    // #9 no overlapping text runs.
    bad.extend(overlaps(&m.text_runs, &what));
    // #10 every panel drawn is a registered card region.
    for (y, h) in &m.panels {
        let owned = m.cards.iter().any(|c| {
            (c.top - y).abs() < 0.5 && (c.height - h).abs() < 0.5 && registered(c.title).is_some()
        });
        if !owned {
            bad.push(redo(
                10,
                &what,
                *h,
                0.,
                &format!("a panel at {y:.1} ({h:.1} pt) belongs to no registered card"),
            ));
        }
    }
    // #10 every drawn card is registered.
    for card in &m.cards {
        if registered(card.title).is_none() {
            bad.push(redo(
                10,
                &what,
                0.,
                m.limit,
                &format!("{} is not in CARD_REGISTRY", card.title),
            ));
        }
    }
    bad
}

#[path = "support/pane_matrix.rs"]
mod pane_matrix;

/// Rule 7: every card folded into a stack opens from it, by `e` then `n`, and by a tap on its
/// title; `e` again closes it.
fn every_folded_card_opens_from_the_stack(fixture: &Fixture, witness: bool) {
    let results: Vec<_> = SIZES
        .into_iter()
        .map(|size| {
            let mut bad = vec![];
            let mut opened = 0;
            let (_dir, mut keyboard) = live(fixture.home, &[], size);
            let closed = shot_of(&mut keyboard, size.0, size.1);
            let Some(stack) = closed.metrics.as_ref().and_then(|m| m.stack.clone()) else {
                set_cell_override(None);
                return (bad, opened);
            };
            let what = format!("{} {}x{}", fixture.name, size.0, size.1);
            if !closed.out.last().is_some_and(|l| l.contains("e more")) {
                bad.push(redo(7, &what, 0., 0., "the key row has no `e more`"));
            }
            // Every target comes from the same initial closed frame. Clicks still use fresh panes.
            let stack_rows: Vec<(usize, Value)> = keyboard
                .acts
                .iter()
                .filter(|(_, a)| a["key"] == "instrument:stack")
                .map(|(r, a)| (*r, a["stack"].clone()))
                .collect();
            for (i, kind) in stack.kinds.iter().enumerate() {
                let mut keys = vec!["e"];
                keys.extend(std::iter::repeat_n("n", i));
                set_cell_override(Some(size.2));
                // Walk the exact e, e+n, e+n+n... prefixes once, retaining every checked frame.
                keyboard.key(if i == 0 { "e" } else { "n" });
                let open = shot_of(&mut keyboard, size.0, size.1);
                // An open card keeps every frame rule.
                bad.extend(violations(fixture, size, Theme::Dark, &open));
                let m = open.metrics.as_ref().expect("the instrument drew");
                let titles = CARD_REGISTRY
                    .iter()
                    .find(|c| c.stack == Some(*kind))
                    .map(|c| c.titles)
                    .unwrap_or(&[]);
                let drawn = m.cards.iter().any(|c| titles.contains(&c.title));
                if !drawn || m.stack.as_ref().and_then(|s| s.open) != Some(*kind) {
                    bad.push(redo(
                        7,
                        &what,
                        0.,
                        m.limit,
                        &format!(
                            "{} did not open with {keys:?}; stack {:?}; cards {:?}",
                            STACKABLE[*kind].1,
                            m.stack.as_ref().map(|s| (s.kinds.clone(), s.open)),
                            m.cards.iter().map(|c| c.title).collect::<Vec<_>>()
                        ),
                    ));
                } else {
                    opened += 1;
                }
                // A tap on the title, at its cells in the stack's terminal row, opens it too.
                let span = stack_rows.first().and_then(|(r, spans)| {
                    spans
                        .as_array()?
                        .iter()
                        .find(|s| s[2].as_u64() == Some(*kind as u64))
                        .and_then(|s| Some((*r, s[0].as_u64()? as usize, s[1].as_u64()? as usize)))
                });
                match span {
                    Some((row, c0, c1)) if c1 > c0 => {
                        let mut wrong = None;
                        // Both edge cells (where rounding could hand a cell to a neighbour)
                        // and the middle.
                        let mut cols = vec![c0, (c0 + c1) / 2, c1 - 1];
                        cols.dedup();
                        for col in cols {
                            let (_d, mut p) = layout_only(|| live(fixture.home, &[], size));
                            p.click(row, col, NOW);
                            layout_frame(&mut p, size.0, size.1);
                            let got = p
                                .instrument_metrics
                                .as_ref()
                                .and_then(|m| m.stack.as_ref())
                                .and_then(|s| s.open);
                            if got != Some(*kind) {
                                wrong = Some((col, got));
                                break;
                            }
                        }
                        if let Some((col, got)) = wrong {
                            bad.push(redo(
                                7,
                                &what,
                                0.,
                                0.,
                                &format!(
                                    "a tap at row {row} col {col} on {} opened {got:?}",
                                    STACKABLE[*kind].1
                                ),
                            ));
                        }
                    }
                    _ => bad.push(redo(
                        7,
                        &what,
                        0.,
                        0.,
                        &format!("{} has no tap target in the stack row", STACKABLE[*kind].1),
                    )),
                }
            }
            // Each original iteration resized a new pane with the first card open, regardless of
            // the card under test. Draw that identical resize once and retain its frame-rule check.
            if !stack.kinds.is_empty() {
                let (_dir, mut pane) = live(fixture.home, &["e"], size);
                let smaller = (size.0, (size.1 * 2 / 3).max(16), size.2);
                let resized = shot_of(&mut pane, smaller.0, smaller.1);
                bad.extend(violations(fixture, smaller, Theme::Dark, &resized));
            }
            set_cell_override(None);
            for close in [["e", "e"], ["e", "escape"]] {
                let closed_again = shot(fixture.home, &close, size, Theme::Dark);
                if closed_again
                    .metrics
                    .as_ref()
                    .and_then(|m| m.stack.as_ref())
                    .and_then(|s| s.open)
                    .is_some()
                {
                    bad.push(redo(
                        7,
                        &what,
                        0.,
                        0.,
                        &format!("{close:?} did not close the open card"),
                    ));
                }
            }
            (bad, opened)
        })
        .collect();
    let opened: usize = results.iter().map(|r| r.1).sum();
    let bad: Vec<String> = results.into_iter().flat_map(|r| r.0).collect();
    eprintln!("pane contract: {opened} folded cards opened from the stack");
    assert!(
        !witness || opened > 0,
        "no fixture folded a card: the stack is untested"
    );
    assert!(
        bad.is_empty(),
        "{} violations:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[path = "support/pane_stack_cases.rs"]
mod pane_stack_cases;

#[path = "support/goal_pane_contract.rs"]
mod goal_pane_contract;

/// Rule 9 for every registered label, including aliases and the fallback.
fn every_should_be_kind_is_drawn_whole_and_overlaps_nothing(raw: &str) {
    let full = matches!(raw, "skill" | "CLAUDE.md" | "" | "an-unknown-kind");
    let mut bad = vec![];
    let mut checked = 0;
    let mut skipped = vec![];
    let label = SHOULD_BE_KINDS
        .iter()
        .find(|(r, _)| *r == raw)
        .map_or("tool", |(_, l)| *l);
    for (cols, rows, cell) in SIZES {
        for theme in THEMES {
            if !pane_matrix::selected_frame(full, (cols, rows, cell), theme) {
                continue;
            }
            set_cell_override(Some(cell));
            let (_home, paths) = should_be_home(&[raw]);
            let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
            pane.theme = theme;
            pane.pixels = true;
            pane.enable_cards();
            let what = format!("kind {raw:?} {cols}x{rows} {theme:?}");
            let drawn = |pane: &Pane| {
                pane.instrument_metrics
                    .as_ref()
                    .map(|m| m.text_runs.clone())
                    .unwrap_or_default()
            };
            layout_frame(&mut pane, cols, rows);
            if pane.placed.is_empty() {
                // A text-only size: the row is plain text, `kind: line`.
                set_cell_override(None);
                skipped.push(what);
                continue;
            }
            let mut runs = drawn(&pane);
            bad.extend(overlaps(&runs, &what));
            // Folded into the stack: open its cards in turn until the label shows.
            let mut keys = ["e"].into_iter().chain(std::iter::repeat_n("n", 8));
            while !runs.iter().any(|r| r.4 == label) {
                let Some(key) = keys.next() else { break };
                pane.key(key);
                layout_frame(&mut pane, cols, rows);
                runs = drawn(&pane);
                bad.extend(overlaps(&runs, &what));
            }
            set_cell_override(None);
            // A size with no room for the card at all, open or folded, has no row to check.
            if !runs.iter().any(|r| r.4.contains("Should be a skill")) {
                skipped.push(what);
                continue;
            }
            checked += 1;
            if !runs.iter().any(|r| r.4 == label) {
                bad.push(format!(
                    "PANE_RULES #9: {what}: the label {label:?} is never drawn whole"
                ));
            }
        }
    }
    eprintln!(
        "should-be kinds: {checked} frames checked, {} with no room for the card, {} violations",
        skipped.len(),
        bad.len()
    );
    // Only a text-only or collapsed pane may omit the label.
    assert!(
        skipped
            .iter()
            .all(|w| w.contains(" 26x58 ") || w.contains(" 30x16 ")),
        "{skipped:?}"
    );
    assert!(
        checked
            >= if full {
                (SIZES.len() - 2) * THEMES.len()
            } else {
                3
            },
        "only {checked} frames checked"
    );
    assert!(
        bad.is_empty(),
        "{} violations:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

#[test]
fn bridge_page_keeps_edits_asks_replies_and_their_details_in_turns_at_35x30() {
    let git_dir = tempfile::tempdir().unwrap();
    let mut git = std::process::Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            git.env_remove(&k);
        }
    }
    assert!(git
        .args(["init", "-q"])
        .arg(git_dir.path())
        .status()
        .unwrap()
        .success());

    let (_home, paths) = owner_home();
    // Git returns the physical top level; seed the same cache key the first frame will read.
    let repo = git_dir.path().canonicalize().unwrap();
    assert!(seed_bridge_in_home(&paths, &repo), "fixture room missing");
    // Seed fresh Fable 100% + agy Gemini 15% used for meter handoff offer.
    fs::write(paths.keep.join("model-limits.json"), r#"{"on": true}"#).unwrap();
    fs::write(
        paths.keep.join("claude-usage.json"),
        json!({
            "at": NOW - 60.,
            "scoped": [{
                "model": "Fable",
                "used": 100.0,
                "resets": NOW + 86400.,
                "of_week": 50.0,
                "allowance": 50.0
            }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        paths.keep.join("agy-usage.json"),
        json!({
            "at": NOW - 60.,
            "groups": [{
                "name": "Gemini Models",
                "models": ["Gemini 4 Neon"],
                "buckets": [{"window": "weekly", "left": 0.85, "resets": NOW + 86400.}]
            }]
        })
        .to_string(),
    )
    .unwrap();

    let size = (35, 30, (26, 58));
    set_cell_override(Some(size.2));
    for theme in THEMES {
        let mut a = args("main", "sess-now", size.0, size.1);
        a.repo = repo.clone();
        let mut pane = Pane::new(paths.clone(), &a);
        pane.theme = theme;
        pane.pixels = true;
        pane.enable_cards();

        // The home card counts addressed items; the notice still carries the handoff offer.
        let main_out = pane.frame(size.0, size.1, NOW);
        let main_m = pane.instrument_metrics.as_ref().expect("main metrics");
        assert!(
            main_m
                .text_runs
                .iter()
                .any(|r| r.4.starts_with("Claude 0 · Codex 0") && r.4.contains("for Claude")),
            "{theme:?}: home Bridge card must show the counts and addressed unread: {:?}",
            main_m.text_runs
        );
        assert!(
            main_m.text_runs.iter().any(|r| {
                r.4.contains("Fable weekly at 100%")
                    || (r.4.contains("Send ") && r.4.contains(" to agy"))
            }),
            "{theme:?}: main T1 notice must show fresh meter handoff offer: {:?}",
            main_m.text_runs
        );
        assert!(main_m
            .text_runs
            .iter()
            .any(|r| r.4.contains("Handoff needs you")));
        let foot = main_out.last().unwrap();
        assert!(
            foot.contains("g bridge"),
            "{theme:?}: footer must include g bridge hint: {foot:?}"
        );

        // The same conversation appears as turns, with delivery and full detail.
        pane.key("g");
        pane.frame(size.0, size.1, NOW);
        let m = pane.instrument_metrics.as_ref().expect("bridge metrics");
        let bridge_card = m
            .cards
            .iter()
            .find(|c| c.title == "Bridge")
            .expect("Bridge card drawn");
        assert!(
            bridge_card.body_rows >= 3,
            "{theme:?}: expected >= 3 bridge rows at 35x30, got {}",
            bridge_card.body_rows
        );
        let shown: Vec<_> = m.text_runs.iter().map(|r| r.4.as_str()).collect();
        for word in [
            "Edited shared.rs",
            "asked",
            "answered",
            "not read yet",
            "IMMEDIATE avoids lock upgrades.",
            "Earlier",
        ] {
            assert!(shown.iter().any(|s| s.contains(word)), "{word}: {shown:?}");
        }
        let key = shown
            .iter()
            .find(|s| s.contains("Update shared.rs"))
            .and_then(|s| s.split('.').next())
            .unwrap()
            .to_string();
        assert!(
            overlaps(&m.text_runs, "bridge-35x30").is_empty(),
            "{theme:?}: unexpected overlaps"
        );

        // The owning turn opens its diff on demand.
        pane.key(&key);
        pane.frame(size.0, size.1, NOW);
        let pm = pane.instrument_metrics.as_ref().expect("popup metrics");
        assert!(
            pm.text_runs.iter().any(|r| r.4.contains("/* fixed */")),
            "{theme:?}: Bridge popup must pull full diff body on demand: {:?}",
            pm.text_runs
        );
        pane.key("escape");
    }
    set_cell_override(None);
}
