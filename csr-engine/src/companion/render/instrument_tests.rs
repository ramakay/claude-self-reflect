use super::*;

fn quota_composition() -> Composition {
    let mut c = drill_composition(0, 0, true);
    c.figure["quotas"] = json!([
        {"code":"5H","used":18.,"pace":0.1,"text":"5H 18% · 3h left ↻ 11:20"},
        {"code":"7D","used":45.,"pace":0.4,"text":"7D 45% · 4d left ↻ Sun 07:00"},
    ]);
    c.figure["cache"] = json!({"left": 1800., "ttl": 3600., "text": "CACHE 30m left"});
    c.codex_week = json!({"percent": 41.});
    c.csr_cost.share = Some(4.7);
    // The checks that use this draw the circles; the dashboard has its own.
    c.figure["layout"] = json!("rings");
    c
}

/// Pixels within `tol` of `ink` in a band of rows (layout pt) across the card.
fn ink_px(
    pm: &tiny_skia::Pixmap,
    rows: (f32, f32),
    scale: f32,
    left: u32,
    w: u32,
    ink: Rgba,
) -> usize {
    let near =
        |p: &[u8], c: [u8; 4]| (0..3).all(|i| (i32::from(p[i]) - i32::from(c[i])).abs() <= 6);
    let mut n = 0;
    for y in (rows.0 * scale) as u32..(rows.1 * scale) as u32 {
        for x in left..(left + w).min(pm.width()) {
            let px = pm.pixel(x, y).expect("in the picture");
            n += usize::from(near(&[px.red(), px.green(), px.blue()], ink));
        }
    }
    n
}

fn usage(expanded: bool) -> Open {
    Open {
        usage: true,
        figure: expanded,
        ..Open::default()
    }
}

fn fresh_with_history(prior: usize) -> Composition {
    let mut c = Composition::build(&json!({}), &json!({"id":"fresh"}), 1_800_000_000.);
    assert!(c.empty_session);
    c.repo_recap = Some(crate::companion::repo_recap::RepoRecap {
        session: "64f9b5b9aaaa".into(),
        at: 1_799_900_000.,
        age: "1d ago".into(),
        text: "you asked: Fix the footer".into(),
        history: (0..prior)
            .map(|i| crate::companion::repo_recap::RepoSessionSummary {
                session: format!("s{i}"),
                at: 1_799_000_000. - i as f64,
                age: format!("{}d ago", i + 2),
                intent: format!("you asked: Question number {i}"),
                outcome: if i == 1 { "done" } else { "unknown" }.into(),
            })
            .collect(),
    });
    c
}

fn start_on(mut c: Composition, reading: Option<f64>) -> Composition {
    let thread = |key: &str, text: &str, seen: f64| {
        json!({"key": key, "text": text, "line": text, "state": "lost", "waiting": false,
            "last_seen": seen, "origin_sid": "abc-123"})
    };
    c.figure["start"] = json!({
        "replies": 0,
        "reading": reading,
        "parts": [
            {"key": "csr", "name": "CSR injected", "tokens": 700.},
            {"key": "memory", "name": "Memory", "tokens": 3000.},
            {"key": "skills", "name": "Skills", "tokens": null},
            {"key": "system", "name": "System prompt", "tokens": null}],
        "rest": null,
        "recap": "fix the pane",
        "episodes": 2,
        "threads": [thread("k1", "Retry the upload", 9.), thread("k2", "Check the hub", 5.)],
    });
    c
}

// ---- l, t and i each change the pane, and every "…" row opens its words ----

const LONG_STORY: &str = "The Maestro memory-screen flows pass on the controls code once the Mac's low disk is bypassed with a storage override, and the remaining flaky flow, number eight, still fails about one run in three, which the person has not yet decided to chase, so the release waits on that call, while the feed caption writer keeps its landmark context and the colour mix keeps its per-group controls, neither of which has been verified against a real device yet, and the privacy line and landmark toggle agents have both reported back with their own notes about what they changed, which still need reading before anything is merged. A second sentence follows.";

/// A session with `shifts` changes (each with a "Was:" line), `dreams` river rows, a long story and
/// two observations, plus a figure with data when `figure` is set.
fn drill_composition(shifts: usize, dreams: usize, figure: bool) -> Composition {
    let now = 1_800_000_000.;
    let entries: Vec<Value> = (0..shifts)
        .map(|i| {
            json!({"sig":format!("s{i}"),"kind":"shift",
                "claim":format!("Change number {i} says something long enough that the narrow pane has to cut it somewhere before the end"),
                "now":format!("Change number {i} says something long enough that the narrow pane has to cut it somewhere before the end"),
                "was":format!("The old behaviour number {i}"),
                "before":[],"after":[{"scope":format!("file{i}.rs"),"sym":"f","mark":"~"}],
                "receipts":["edit:x"],"grounded":false,"moved":true})
        })
        .collect();
    let dream_rows: Vec<Value> = (0..dreams)
        .map(|i| json!({"session":"dr","at": now - 100. * (i + 1) as f64,
            "line":format!("What if thread number {i} asked a question long enough to be cut by a narrow pane, as most of them are?")}))
        .collect();
    let mut data = json!({
        "story": {"now": LONG_STORY, "at": now - 3600.},
        "story_map": {"at": now - 60., "entries": entries},
        "dreams": dream_rows,
        "dream_records": [{"kind":"look","session":"dr","at":now - 10.,"outcome":"none",
            "confusing_claude":[{"line":"Claude told the person the other 15 test flows had already run, then had to take it back, which cost a day.","evidence":"Turn 15"}],
            "should_be":[{"kind":"skill","line":"Every Codex review repeats the same usage gate, model resolver and worker flags by hand.","evidence":"Turns 2, 3"}]}],
    });
    data["limits"] = json!({});
    let mut c = Composition::build(
        &data,
        &json!({"id":"dr","compacts":[],"main":[],"prompts":[]}),
        now,
    );
    if figure {
        c.figure = json!({"ctx":{"tokens":120_000.,"size":1_000_000.},"trend":1800.,
            "quotas":[{"code":"5H","used":20.,"pace":0.5},{"code":"7D","used":45.,"pace":0.4}]});
        c.requests = (0..12)
            .map(|i| (i as f64, 200. + 150. * ((i * 5) % 7) as f64))
            .collect();
    }
    c
}

#[test]
fn classic_dream_card_shows_only_its_own_look_tokens() {
    let mut c = drill_composition(0, 1, false);
    c.dream.top["usage"] = json!({"input_tokens":2000,"cache_creation_input_tokens":1800,
        "output_tokens":300,"cache_read_input_tokens":38000});
    c.dream.look["usage"] = json!({"input_tokens":9999});
    assert!(meta(&c).contains("This look: 4.1k new, 38k from cache"));
    c.dream.top["usage"] = Value::Null;
    assert!(!meta(&c).contains("This look:"));
}

#[path = "instrument_tests/mixed_tests.rs"]
mod mixed_tests;

#[path = "instrument_tests/card_pane_tests.rs"]
mod card_pane_tests;
