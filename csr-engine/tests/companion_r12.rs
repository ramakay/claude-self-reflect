//! Round 12 companion pane & live bridge contract tests and AFTER shot exporter.
#[path = "support/pane_home.rs"]
mod pane_home;

use csr_engine::bridge::{
    item::{Origin, Provider},
    scope,
    store::{self, BridgeStore},
};
use csr_engine::companion::{
    pane::Pane,
    paths::Paths,
    render::{instrument::Metrics, kitty::set_cell_override},
};
use pane_home::{args, state_home, write_json, NOW};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

struct R12Room {
    _home: tempfile::TempDir,
    paths: Paths,
    repo: PathBuf,
    _store: BridgeStore,
}

impl R12Room {
    fn new(state: &str) -> Self {
        let (home, paths) = state_home(state);
        let repo = home.path().join("work");
        let mut git = Command::new("git");
        for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_"))
        {
            git.env_remove(key);
        }
        assert!(git
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());

        // Set 23% left Claude, 35% left Codex, 99% left Gemini for new-window realism.
        let usage_file = paths.keep.join("usage/sess-now.json");
        let mut reading: Value = if usage_file.exists() {
            serde_json::from_slice(&fs::read(&usage_file).unwrap()).unwrap()
        } else {
            json!({"session_id": "sess-now", "rateLimits": [{}, {"percentUsed": 77}]})
        };
        reading["rateLimits"] = json!([
            {"code": "5H", "percentUsed": 12},
            {"code": "7D", "percentUsed": 77, "resetsAt": NOW + 17. * 3600.}
        ]);
        write_json(&usage_file, &reading);
        write_json(
            &paths.keep.join("codex-usage.json"),
            &json!({
                "at": NOW - 60.,
                "week": {"percent": 65., "at": NOW - 60., "resets_at": NOW + (3. * 24. + 8.) * 3600.}
            }),
        );
        write_json(
            &paths.keep.join("agy-usage.json"),
            &json!({
                "at": NOW - 120.,
                "groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.99, "resets": NOW + (6. * 24. + 23.) * 3600.}]}]
            }),
        );
        write_json(&paths.keep.join("model-limits.json"), &json!({"on": true}));
        fs::write(paths.keep.join("reader"), "neon").unwrap();
        write_json(
            &paths.keep.join("neon/looks/sess-now.json"),
            &json!({"at": NOW - 60., "outcome": "neon-denied:rate limit"}),
        );

        scope::set_enabled(
            &paths.keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let store = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
        let host = Origin {
            provider: Provider::Claude,
            session: "sess-now".into(),
            worktree: worktree.clone(),
        };
        store::explicit_join(&store, &room, &host, None, NOW - 10.).unwrap();
        Self {
            _home: home,
            paths,
            repo,
            _store: store,
        }
    }

    fn seed_codex_week_and_resets(&self) {
        // Ensure pane sources read Codex week via codex/week or state DB if needed.
        // Pane also reads codex usage from `usage-limits` / `codex-usage.json`.
        write_json(
            &self.paths.keep.join("limits.json"),
            &json!({
                "claude": {"used": 77., "at": NOW - 60., "resets": NOW + 17. * 3600.},
                "codex": {"week": {"percent": 65., "at": NOW - 60., "resets_at": NOW + (3. * 24. + 8.) * 3600.}}
            }),
        );
    }

    fn pane(&self, sid: &str, rows: usize) -> Pane {
        let mut a = args("main", sid, 35, rows);
        a.repo = self.repo.clone();
        let mut pane = Pane::new(self.paths.clone(), &a);
        pane.pixels = true;
        pane.enable_cards();
        pane
    }
}

fn words(m: &Metrics) -> String {
    m.text_runs
        .iter()
        .map(|r| r.4.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fill_ratio(m: &Metrics) -> f32 {
    (m.height - m.last_card_bottom_pad) / m.height.max(1.)
}

#[test]
fn home_uses_three_sizes_stacked_word_meters_dreamer_sentence_and_fills_35x30() {
    set_cell_override(Some((26, 58)));
    let room = R12Room::new("02-running");
    room.seed_codex_week_and_resets();

    // Seed dreamer history: 139 looks, 10 nothing, 1 handed to Claude.
    let mut log = fs::File::create(room.paths.keep.join("dreams.jsonl")).unwrap();
    use std::io::Write;
    for i in 0..10 {
        writeln!(
            log,
            "{}",
            json!({"kind": "look", "session": "sess-now", "outcome": "none", "at": NOW - 300. + i as f64})
        )
        .unwrap();
    }
    for i in 10..139 {
        writeln!(
            log,
            "{}",
            json!({"kind": "look", "session": "sess-now", "outcome": "ok", "at": NOW - 200. + i as f64})
        )
        .unwrap();
    }

    let mut pane = room.pane("sess-now", 30);
    pane.frame(35, 30, NOW);
    let m = pane.instrument_metrics.as_ref().unwrap();
    assert!(m.clipped.is_none(), "clipped: {:?}", m.clipped);
    assert!(m.overdrawn.is_empty(), "overdrawn: {:?}", m.overdrawn);

    // Item 5: Fill >= 90% of height at 35x30.
    assert!(
        fill_ratio(m) >= 0.90,
        "expected >= 90% height fill at 35x30, got {:.3} (pad={})",
        fill_ratio(m),
        m.last_card_bottom_pad
    );

    // Item 1: At most 3 distinct text font sizes on Home, and % left is body size or larger.
    let mut size_samples: BTreeMap<i32, String> = BTreeMap::new();
    for r in &m.text_runs {
        if r.4.chars().all(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)) {
            continue;
        }
        size_samples
            .entry(((r.3 - r.1) * 2.).round() as i32)
            .or_insert_with(|| r.4.clone());
    }
    assert!(
        size_samples.len() <= 3,
        "expected <= 3 distinct sizes on Home, got {:?}",
        size_samples
    );
    let body_h = m
        .text_runs
        .iter()
        .find(|r| r.4.contains("of the week left"))
        .map(|r| r.3 - r.1)
        .expect("meter row missing");
    let min_h = m
        .text_runs
        .iter()
        .map(|r| r.3 - r.1)
        .fold(f32::INFINITY, f32::min);
    assert!(
        body_h >= min_h - 0.1,
        "meter run height {body_h} must be >= caption {min_h}"
    );

    // Item 2 & Item 4: Stacked weekly limits in words + explicit Bridge state line.
    let all = words(m);
    assert!(
        all.contains("Claude · 38% of the week left") && all.contains("resets in"),
        "{all}"
    );
    assert!(all.contains("Codex · 59% of the week left"), "{all}");
    assert!(all.contains("Gemini · 99% of the week left"), "{all}");
    assert!(
        all.contains("Bridge on · no other agents in this repo · g opens Bridge"),
        "{all}"
    );
    // Item 3: Plain dreamer sentence, no "0 of 20M" and no bare spinner glyph.
    assert!(!all.contains("0 of 20M"), "{all}");
    assert!(!all.contains('\u{25cc}'), "{all}");
    assert!(all.contains("looked 139 times"), "{all}");
    assert!(all.contains("10 found nothing new"), "{all}");

    // Ensure no two text runs on the same horizontal band overlap or overflow card right edge.
    for (i, a) in m.text_runs.iter().enumerate() {
        assert!(a.2 <= 574.5, "run {:?} overflows right edge {}", a.4, a.2);
        for b in &m.text_runs[i + 1..] {
            let y_overlap = (a.1.max(b.1) + 2.) < a.3.min(b.3);
            let x_overlap = a.0.max(b.0) < a.2.min(b.2);
            assert!(
                !(y_overlap && x_overlap),
                "overlapping runs: {a:?} vs {b:?}"
            );
        }
    }
    set_cell_override(None);
}
