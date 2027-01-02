//! The instrument states, through the real top frame and a rich private HOME.

#[path = "support/pane_home.rs"]
mod pane_home;
use csr_engine::companion::{pane::Pane, paths::Paths};
use pane_home::*;
use serde_json::Value;
use std::{fs, path::PathBuf, time::Duration};

use csr_engine::companion::render::{text, theme::Theme};
use serde_json::json;
use sha2::{Digest, Sha256};
const STATES: [&str; 15] = [
    "01-empty",
    "02-running",
    "03-agents",
    "04-band",
    "05-compacting",
    "06-after",
    "07-away",
    "08-offer",
    "08b-nothing",
    "09-api-cost",
    "10-unknown-cost",
    "11-last-time",
    "12-fresh",
    "13-flat",
    "14-soak",
];
/// The states pinned at the owner's real pane: 35x30 cells of 26x58 px. The new-session states
/// (no reading yet, prompt sent with no reply, two replies) are drawn only here and in
/// `pane_contract`.
const PINNED_35X30: [&str; 5] = [
    "01-empty",
    "11-last-time",
    "15-fresh-start",
    "16-fresh-replied",
    "17-fresh-prompted",
];
fn snapshot(state: &str, theme: Theme, cols: usize, rows: usize) -> (Value, Vec<u8>) {
    // The two themes share a text golden; serialize only explicit golden updates.
    static UPDATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _update = std::env::var_os("CSR_INSTRUMENT_UPDATE").map(|_| UPDATE.lock().unwrap());
    let (_home, paths) = state_home(state);
    let mut pane = Pane::new(paths.clone(), &args("main", "sess-now", cols, rows));
    pane.theme = theme;
    pane.pixels = false;
    let text = pane
        .frame(cols, rows, NOW)
        .iter()
        .map(|s| text::plain(s))
        .collect::<Vec<_>>();
    assert!(!text.join("\n").contains("Before:"));
    let mut dir = fixture().join("instrument/text");
    if (cols, rows) != (76, 67) {
        dir = dir.join(format!("{cols}x{rows}"));
    }
    let path = dir.join(format!("{state}.txt"));
    let plain = text
        .iter()
        .map(|line| line.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    if std::env::var_os("CSR_INSTRUMENT_UPDATE").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &plain).unwrap();
    }
    assert_eq!(fs::read_to_string(path).unwrap(), plain);
    assert!(!plain.contains("STS"));
    assert!(!plain.contains("Should be a …"));
    assert!(!plain.contains("d dream"));
    pane.pixels = true;
    pane.enable_cards();
    let lines = pane.frame(cols, rows, NOW);
    assert_eq!(
        pane.placed.len(),
        1,
        "{state} did not draw the actual main frame"
    );
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    if (cols, rows) != (35, 30) {
        check_clearance(&pane, state, cols, rows, theme);
    }
    assert!(
        metrics.font_fallbacks.is_empty(),
        "{state} {cols}x{rows}: font fallback {:?}",
        metrics.font_fallbacks
    );
    let cell_w = csr_engine::companion::render::kitty::cell_size().0 as f32;
    let expected_size = (24. + (cols as f32 * cell_w - 704.) / 256. * 6.).clamp(22., 30.);
    assert!((metrics.question_size - expected_size).abs() < 0.01);
    assert_eq!(metrics.question_line_height, (expected_size * 1.25).round());
    assert!(
        metrics.dream / metrics.height <= 0.30,
        "{state}: {}",
        metrics.dream / metrics.height
    );
    if !matches!(
        state,
        "01-empty"
            | "11-last-time"
            | "08-offer"
            | "08b-nothing"
            | "15-fresh-start"
            | "16-fresh-replied"
            | "17-fresh-prompted"
    ) {
        assert_eq!(
            metrics.question_lines.join(" "),
            QUESTION,
            "question was truncated"
        );
        assert!(metrics.question_lines.len() <= 3);
    }
    if state == "08-offer" {
        assert_eq!(metrics.question_lines.join(" "), "Turn dreams on.");
        assert!(text.iter().any(|l| l.contains("Ask about past work.")));
        let cta = "Press 1 to turn dreams on in all your sessions.";
        assert_eq!(
            text.iter()
                .flat_map(|l| l.split_whitespace())
                .collect::<Vec<_>>()
                .join(" ")
                .matches(cta)
                .count(),
            1,
            "{state}: CTA must appear once: {text:?}"
        );
        assert!(!text.iter().any(|l| l.contains("1 Turn dreams on")));
        assert!(!text
            .iter()
            .any(|l| l.contains("Press 1: dreams on in all your sessions.")));
    }
    let cell = csr_engine::companion::render::kitty::cell_size();
    assert_eq!(
        pane.placed[0].rows,
        rows.saturating_sub(1),
        "{state}: instrument must fill every row above the keys"
    );
    let frame = csr_engine::companion::png::compose(&lines, &pane.placed, cols, rows, cell, theme)
        .expect("cell-grid PNG");
    assert_eq!(frame.width(), cols as u32 * cell.0);
    assert_eq!(frame.height(), rows as u32 * cell.1);
    let png = pane.placed[0].png.to_vec();
    let hash = Sha256::digest(&png)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    println!(
        "{theme:?}/{state}: dream {:.2}%",
        100. * metrics.dream / metrics.height
    );
    (
        json!({"text":text,"png_sha256":hash,"key_gap_px":format!("{:.2}",metrics.last_card_gap_px),"acts":pane.acts,"dream_percent":format!("{:.2}",100.*metrics.dream/metrics.height),
            "fresh_plots":metrics.fresh_plots.iter().map(|p| json!({
                "region":[format!("{:.3}",p.region.0),format!("{:.3}",p.region.1),format!("{:.3}",p.region.2),format!("{:.3}",p.region.3)],
                "heights":p.heights.iter().map(|h|format!("{h:.3}")).collect::<Vec<_>>(),"compactions":p.compactions})).collect::<Vec<_>>(),
            "layout_height":format!("{:.3}",metrics.height),
            "history_rows":metrics.history_rows,
            "history_bottom":metrics.history_bottom.map(|n|format!("{n:.3}")),
            "figure_region":[format!("{:.3}",metrics.figure_region.0),format!("{:.3}",metrics.figure_region.1)],
            "help_region":metrics.help_region.map(|(y,h)|[format!("{y:.3}"),format!("{h:.3}")]),
            "dream_height":format!("{:.3}",metrics.dream),
            "csr_cost":{"share":metrics.csr_cost.share_label(),"usd":metrics.csr_cost.usd,"calls":metrics.csr_cost.calls}}),
        // Cell-grid export for contact sheets; placement hash stays in the golden JSON.
        {
            let mut out = Vec::new();
            let mut cursor = std::io::Cursor::new(&mut out);
            image::DynamicImage::ImageRgba8(frame)
                .write_to(&mut cursor, image::ImageFormat::Png)
                .unwrap();
            out
        },
    )
}
#[path = "support/instrument_matrix.rs"]
mod instrument_matrix;

fn all_nine_states_and_both_themes_have_honest_top_frame_goldens(
    cols: usize,
    rows: usize,
    theme: Theme,
) {
    let mut mismatched = Vec::new(); // every frame is checked, so one run names all that moved
                                     // 35x30 is the live pane: its cell is 26x58 px, not the headless 16x34.
    let owner = (cols, rows) == (35, 30);
    csr_engine::companion::render::kitty::set_cell_override(owner.then_some((26, 58)));
    let states: &[&str] = if owner { &PINNED_35X30 } else { &STATES };
    for &state in states {
        let (value, png) = snapshot(state, theme, cols, rows);
        let name = format!("{theme:?}").to_lowercase();
        let mut dir = fixture().join("instrument");
        if (cols, rows) != (76, 67) {
            dir = dir.join(format!("{cols}x{rows}"));
        }
        let golden = dir.join(&name).join(format!("{state}.json"));
        if std::env::var_os("CSR_INSTRUMENT_UPDATE").is_some() {
            write_json(&golden, &value);
        }
        if let Some(dir) = std::env::var_os("CSR_INSTRUMENT_PNG") {
            let dir = PathBuf::from(dir).join(format!("{cols}x{rows}/{name}"));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{state}.png")), png).unwrap();
        }
        let expected: Value = serde_json::from_slice(&fs::read(&golden).unwrap()).unwrap();
        if value != expected {
            mismatched.push(format!("{name}/{state} {cols}x{rows}"));
        }
    }
    csr_engine::companion::render::kitty::set_cell_override(None);
    assert!(mismatched.is_empty(), "goldens moved: {mismatched:?}");
}
/// The pane's text scale: the width fit, or the height fit when the layout is taller than the
/// pane. 605 is the layout width in pt. This is what `instrument::draw` resizes the picture by.
fn text_scale(cols: usize, rows: usize, cell: (u32, u32), layout_height: f32) -> f32 {
    let width = (cols as u32 * cell.0) as f32;
    let available = (rows.saturating_sub(1) as u32 * cell.1) as f32;
    (width / 605.).min(available / layout_height)
}
/// One state through the real top frame at `cols`x`rows` of `cell` pixels a cell:
/// (layout height in pt, the performance card's (top, height) when drawn, whether Bridge drew).
fn frame_layout(
    state: &str,
    theme: Theme,
    cols: usize,
    rows: usize,
    cell: (u32, u32),
) -> (f32, Option<(f32, f32)>, bool) {
    csr_engine::companion::render::kitty::set_cell_override(Some(cell));
    let (_home, paths) = state_home(state);
    let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
    pane.theme = theme;
    pane.pixels = true;
    pane.enable_cards();
    layout_frame(&mut pane, cols, rows);
    let m = pane
        .instrument_metrics
        .as_ref()
        .expect("the instrument drew");
    let out = (
        m.height,
        m.soak_region,
        m.cards.iter().any(|c| c.title == "Bridge overview"),
    );
    csr_engine::companion::render::kitty::set_cell_override(None);
    out
}
/// The layout height (pt) d6a4787f drew each state at, per pane size, read from its goldens. That
/// build had no performance card, no API credit row and no CSR rings; its text scale is the one
/// the owner is used to. Sizes are (cols, rows, cell px). The owner's real pane is 35x30 at 26x58
/// (herdr reports 455x870 px for it).
const D6_SIZES: [(usize, usize, (u32, u32)); 5] = [
    (35, 30, (16, 34)),
    (38, 30, (16, 34)),
    (44, 30, (16, 34)),
    (60, 40, (16, 34)),
    (35, 30, (26, 58)),
];
const D6_HEIGHTS: [(&str, [f32; 5]); 14] = [
    ("01-empty", [1065.232, 981.135, 847.344, 835.656, 1118.253]),
    (
        "02-running",
        [1065.232, 981.135, 867.559, 889.046, 1118.253],
    ),
    ("03-agents", [1065.232, 981.135, 930.322, 951.612, 1118.253]),
    ("04-band", [1065.232, 981.135, 867.559, 889.046, 1118.253]),
    (
        "05-compacting",
        [1065.232, 981.135, 867.559, 889.046, 1118.253],
    ),
    ("06-after", [1065.232, 981.135, 930.322, 951.612, 1118.253]),
    ("07-away", [1065.232, 981.135, 930.322, 951.612, 1118.253]),
    ("08-offer", [1065.232, 981.135, 847.344, 838.589, 1118.253]),
    (
        "08b-nothing",
        [1065.232, 981.135, 847.344, 835.656, 1118.253],
    ),
    (
        "09-api-cost",
        [1065.232, 981.135, 847.344, 852.717, 1118.253],
    ),
    (
        "10-unknown-cost",
        [1065.232, 981.135, 867.559, 889.046, 1118.253],
    ),
    (
        "11-last-time",
        [1065.232, 981.135, 847.344, 835.656, 1118.253],
    ),
    ("12-fresh", [1065.232, 981.135, 867.559, 889.046, 1118.253]),
    ("13-flat", [1065.232, 981.135, 867.559, 889.046, 1118.253]),
];
/// 13a4a6c4 made card titles 17 pt on a 23 pt line (13 on 18 before): 5 pt a titled card, four
/// cards on a running session, plus the 6 pt margin the measured 44x30 case shows.
const TITLE_GROWTH_ALLOWANCE: f32 = 27.;
fn no_pane_size_draws_text_smaller_than_d6a4787f_did(i: usize, theme: Theme) {
    let (cols, rows, cell) = D6_SIZES[i];
    for (state, d6) in D6_HEIGHTS {
        // The performance card adds to a running session; its d6 reference is that session.
        let mut names = vec![state];
        if state == "02-running" {
            names.push("14-soak");
        }
        // d6a4787f's layout, plus the title enlargement of 13a4a6c4.
        let allowance = TITLE_GROWTH_ALLOWANCE;
        let want = text_scale(cols, rows, cell, d6[i] + allowance);
        for name in &names {
            let (height, _, _) = frame_layout(name, theme, cols, rows, cell);
            let got = text_scale(cols, rows, cell, height);
            assert!(
                got >= want - 1e-4,
                "{theme:?} {name} {cols}x{rows}@{cell:?}: text scale {got:.4} is below \
                         d6a4787f's {want:.4} (layout {height:.1}pt vs {:.1}pt)",
                d6[i]
            );
        }
    }
}
fn pixel_number_keys_answer_their_own_dream_choice(sizes: impl Iterator<Item = (usize, usize)>) {
    for ((cols, rows), (key, word)) in sizes.flat_map(|size| {
        [
            ("1", "helpful"),
            ("2", "thought_of_it"),
            ("3", "not_relevant"),
            ("4", "ask_claude"),
        ]
        .map(|choice| (size, choice))
    }) {
        let (_home, paths) = state_home("02-running");
        let mut pane = Pane::new(paths.clone(), &args("main", "sess-now", cols, rows));
        pane.pixels = true;
        pane.enable_cards();
        layout_frame(&mut pane, cols, rows);
        let spans = pane
            .acts
            .values()
            .find(|a| a["dream"].is_string())
            .map(|a| a["spans"].as_array().unwrap().clone())
            .unwrap_or_else(|| panic!("{cols}x{rows}: no dream answers"));
        for pair in spans.windows(2) {
            assert!(pair[0][1].as_u64() <= pair[1][0].as_u64(), "{spans:?}");
        }
        pane.key(key);
        let text = fs::read_to_string(paths.keep.join("dreams.jsonl")).unwrap();
        let answer: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(answer["answer"], word, "{cols}x{rows} key {key}: {spans:?}");
    }
}

fn all_states_draw_the_whole_instrument_from_32_columns_in_short_panes(states: &[&str]) {
    for &state in states {
        let (_home, paths) = state_home(state);
        for cols in [32, 38, 40, 41, 42, 43, 44, 45, 60, 76, 100] {
            let mut pane = Pane::new(paths.clone(), &args("main", "sess-now", cols, 30));
            pane.pixels = true;
            pane.enable_cards();
            let lines = layout_frame(&mut pane, cols, 30);
            let metrics = pane
                .instrument_metrics
                .as_ref()
                .unwrap_or_else(|| panic!("{state} at {cols}"));
            assert!(metrics.dream / metrics.height <= 0.3, "{state} at {cols}");
            assert_eq!(pane.placed.len(), 1);
            assert_eq!(pane.placed[0].row, 0);
            assert!(pane.placed[0].rows <= 29);
            assert!(lines.iter().all(|r| text::len(&text::plain(r)) <= cols));
        }
    }
}

fn check_clearance(pane: &Pane, state: &str, cols: usize, rows: usize, theme: Theme) -> Value {
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    let placement = &pane.placed[0];
    let png = image::load_from_memory(&placement.png).unwrap();
    let card = metrics.cards.last().expect("last home card");
    // Convert the actual final card's logical bottom through the encoded PNG's
    // scale, then measure against the terminal key row's pixel origin.
    let card_bottom = placement.row as f32 * 34.
        + (card.top + card.height) * png.height() as f32 / metrics.height;
    let key_top = (rows - 1) as f32 * 34.;
    let gap = key_top - card_bottom;
    assert!(
        gap >= 10.,
        "{state} {cols}x{rows} {theme:?}: key gap {gap}px"
    );
    if metrics.help_region.is_some() {
        assert!((gap - 12.).abs() <= 2., "{state}: help fills the pane");
    }
    assert!((metrics.last_card_gap_px - gap).abs() <= 0.1);
    println!("key gap {state} {cols}x{rows} {theme:?}: {gap:.3}px");
    json!({"state":state,"cols":cols,"rows":rows,"theme":format!("{theme:?}"),"gap_px":gap})
}

fn fixture_week(paths: &Paths) -> Value {
    use csr_engine::companion::{db::Db, masthead, value};
    let fields = masthead::kept_status(paths, "sess-now", NOW);
    let plan = value::plan_of(
        &fields["fields"],
        &masthead::account_limits(paths, NOW),
        NOW,
    );
    let db = Db::open(paths).unwrap();
    let narrative = value::narrative_week(&db, plan["start"].as_f64().unwrap());
    let mut spent = Value::Null;
    if plan["mode"] == "plan" {
        let mut spend = value::Spend::new(paths, false);
        assert!(spend.step(
            plan["start"].as_f64().unwrap(),
            NOW,
            Duration::from_secs(30)
        ));
        spent = spend.total();
    }
    value::week_value(paths, &plan, &narrative, &spent)
}

#[test]
fn instrument_and_info_use_the_same_week_figure_from_one_fixture() {
    use csr_engine::companion::{
        render::instrument::{self, Composition},
        value,
    };
    for state in [
        "02-running",
        "03-agents",
        "09-api-cost",
        "10-unknown-cost",
        "01-empty",
    ] {
        let (_home, paths) = state_home(state);
        let week = fixture_week(&paths);
        let composition =
            Composition::build(&json!({"value":week}), &json!({"id":"sess-now"}), NOW);
        let mut pane = Pane::new(paths, &args("main", "sess-now", 44, 30));
        pane.pixels = true;
        pane.enable_cards();
        pane.frame(44, 30, NOW);
        let actual = &pane.instrument_metrics.as_ref().unwrap().csr_cost;
        assert_eq!(actual.usd, week["figure"]["usd"].as_f64(), "{state}");
        assert_eq!(actual.share, composition.csr_cost.share, "{state}");
        let info = value::fuel_text(&week);
        if week["mode"] == "plan" && actual.share.is_some_and(|n| n > 0.) {
            assert_eq!(format!("≈{}%", actual.share_label()), info);
            let q = json!({"code":"7D","used":52});
            assert!(instrument::quota_caption(&composition, &q)
                .ends_with(&format!("CSR {} of week", actual.week_label())));
            assert!(actual.segment(52.).is_some());
        } else if week["mode"] == "api" {
            assert_eq!(format!("{info} this week"), actual.money_line());
            assert_eq!(actual.api_line(), "$1.20 this week · 37 calls");
        }
        if state == "10-unknown-cost" {
            assert_eq!(actual.share_label(), "—");
        }
        if state == "01-empty" {
            assert_eq!(actual.share_label(), "0");
        }
    }
}

#[test]
fn csr_cost_distinguishes_unknown_zero_and_bounds_without_a_second_cost_path() {
    use csr_engine::companion::value::{self, InstrumentCost};
    for figure in [
        Value::Null,
        json!({"usd":null,"share":0}),
        json!({"usd":null,"unpriced":["future-model"]}),
    ] {
        let cost = InstrumentCost::from_week(&json!({"figure":figure}));
        assert_eq!(cost.share_label(), "—");
        assert_eq!(cost.money_line(), "CSR —");
        assert_eq!(cost.segment(56.), None);
    }
    let zero = InstrumentCost::from_week(&json!({"figure":{"usd":0,"share":null}}));
    assert_eq!(zero.share_label(), "0");
    assert_eq!(zero.money_line(), "$0 this week");
    assert_eq!(zero.api_line(), "CSR 0 · 0 calls");
    assert_eq!(zero.segment(56.), None);
    let cost = InstrumentCost::from_week(
        &json!({"figure":{"usd":1.2,"share":0.4,"bound":true},"calls":35,"looks":2}),
    );
    assert_eq!(
        cost.money_line(),
        format!("{} this week", value::money_text(Some(1.2), true))
    );
    assert_eq!(cost.share_label(), "≤0.4");
    assert_eq!(cost.api_line(), "≤$1.20 this week · 37 calls");
    let (_, end) = cost.segment(56.).unwrap();
    assert!((end - 0.004).abs() < 1e-7);
    assert!(end < 0.56);
    assert_eq!(cost.segment(0.), Some((0., 0.)));
    let (_, end) = cost.segment(0.1).unwrap();
    assert!((end - 0.001).abs() < 1e-7);
}

fn gauge_centres_are_even_and_positive_csr_arcs_have_a_visible_separator(
    cols: usize,
    rows: usize,
    theme: Theme,
) {
    let mut arcs = 0;
    let mut rows_checked = 0;
    for state in STATES {
        let (_home, paths) = state_home(state);
        let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
        pane.pixels = true;
        pane.rings = true;
        pane.enable_cards();
        pane.theme = theme;
        pane.key("v");
        if state == "03-agents" {
            pane.key("i");
        }
        pane.frame(cols, rows, NOW);
        let m = pane.instrument_metrics.as_ref().unwrap();
        let gauges = &m.quota_gauges;
        assert!(gauges.len() >= 2, "{state} {cols}: missing quota row");
        let scale = (rows - 1) as f32 * 34. / m.height;
        let steps: Vec<_> = gauges
            .windows(2)
            .map(|p| p[1].center.0 - p[0].center.0)
            .collect();
        for step in &steps {
            assert!((step - steps[0]).abs() < 0.01, "{state} {cols}: {steps:?}");
        }
        for gauge in gauges {
            assert!((gauge.center.1 - gauges[0].center.1).abs() < 0.01);
            if let Some((rest, from, to)) = gauge.csr_segment {
                assert!(
                    (to - from) * 360. >= 6. - 0.001,
                    "{state}: sweep {}",
                    (to - from) * 360.
                );
                assert!(from >= rest && to <= 1.);
                if rest > 0. {
                    let gap_px = (from - rest) * std::f32::consts::TAU * gauge.radius * scale;
                    assert!((gap_px - 1.).abs() < 0.01, "{state}: separator {gap_px}px");
                }
                arcs += 1;
            } else if gauge.code == "7D" {
                assert!(m.csr_cost.share.is_none_or(|v| v <= 0.));
            }
        }
        let token = theme.tokens();
        // Distinct hue: CSR is magenta (R>B>G), quota usage is blue (B>R).
        assert!(token.csr_share[0] > token.csr_share[2] && token.csr_share[2] > token.csr_share[1]);
        assert!(token.sky[2] > token.sky[0]);
        rows_checked += 1;
    }
    assert_eq!(rows_checked, STATES.len());
    // Each of the eight size/theme shards contributes at least seven of the 56 arcs.
    assert!(arcs >= 7, "only {arcs} arcs at {cols}x{rows} {theme:?}");
}

/// A session whose dreamer found nothing to ask but left observations: three places Claude went
/// wrong and two things that should be a skill or a hook. No what-if is open, so the number keys
/// are free of the dream answers.
fn observed_home() -> (tempfile::TempDir, Paths) {
    let (home, paths) = state_home("08b-nothing");
    let log = paths.keep.join("dreams.jsonl");
    let mut text = fs::read_to_string(&log).unwrap();
    text.push_str(
        &json!({"kind":"look","session":"sess-now","at":NOW - 20.,"outcome":"none",
            "confusing_claude":[
                {"line":"Misread which pane should change.","evidence":"Turn 4: 'the companion pane'"},
                {"line":"Repeated the rejected approach.","evidence":"Turns 12 and 15: 'keep it local'",
                    "explain":"Claude tried the local cache again after you ruled it out.",
                    "next":"Tell Claude once, in CLAUDE.md, that the local cache is out."},
                {"line":"Said the test passed without running it.","evidence":"'it should pass now'"}],
            "should_be":[
                {"kind":"hook","line":"Check the card height after each layout edit.","evidence":"Turns 4 and 8: 'at most 30%'"},
                {"kind":"skill","line":"Bump the version in both files.","evidence":"Turns 9 and 20: 'both files'"}]})
        .to_string(),
    );
    text.push('\n');
    fs::write(&log, text).unwrap();
    (home, paths)
}
fn plain_rows(pane: &mut Pane, cols: usize, rows: usize) -> Vec<String> {
    pane.frame(cols, rows, NOW)
        .iter()
        .map(|l| text::plain(l).trim_end().to_owned())
        .collect()
}
/// The first row with anything on it: text mode sits its content above the keys.
fn first_row(rows: &[String]) -> &str {
    rows.iter()
        .map(String::as_str)
        .find(|l| !l.is_empty())
        .unwrap_or("")
}

/// What the popup that is open puts on the clipboard: it names the item.
fn opened_item(pane: &mut Pane) -> Option<String> {
    // The popup is drawn before a key reaches it, as the watch loop does after every key.
    pane.frame(100, 60, NOW);
    let _ = pane.take_copy();
    pane.key("c");
    pane.take_copy()
}
/// `opened_item` for a pane of another size.
fn opened_at(pane: &mut Pane, cols: usize, rows: usize) -> Option<String> {
    pane.frame(cols, rows, NOW);
    let _ = pane.take_copy();
    pane.key("c");
    pane.take_copy()
}
const ITEMS: [&str; 6] = [
    "Misread which pane should change.",
    "Repeated the rejected approach.",
    "Said the test passed without running it.",
    "Check the card height after each layout edit.",
    "Bump the version in both files.",
    "Where the work stands\n",
];
fn which_item(copy: &str) -> Option<usize> {
    ITEMS.iter().position(|item| {
        if item.ends_with('\n') {
            copy.starts_with(item)
        } else {
            copy.contains(item)
        }
    })
}

#[test]
fn every_row_of_the_three_cards_opens_its_own_item_by_click_or_by_a_step() {
    use csr_engine::companion::render::{kitty, theme::ROW_BODY_LINE as BODY_LINE};
    let mut table = vec![];
    // The rows are a third larger, so the three cards need a taller pane than they did.
    for (cols, rows) in [(46, 60), (40, 72)] {
        let (_home, paths) = observed_home();
        let mut pane = Pane::new(paths, &args("main", "sess-now", cols, rows));
        pane.pixels = true;
        pane.enable_cards();
        pane.frame(cols, rows, NOW);
        let m = pane.instrument_metrics.clone().expect("a picture");
        let cell = kitty::cell_size();
        let tall = pane.placed[0].rows as f32 * cell.1 as f32;
        let at = |y: f32| y / m.height * tall;
        // The oracle: of the picture rows that touch a terminal row, the one with most of it.
        let half = BODY_LINE / 2. - 0.5;
        let mut spans: Vec<(usize, f32, f32)> = vec![];
        let mut order = vec![];
        for (card, index, y) in &m.observation_rows {
            let item = match card {
                csr_engine::companion::render::observation::ObsCard::Confusing => *index,
                _ => 3 + *index,
            };
            order.push(item);
            spans.push((item, at(y - half), at(y + half)));
        }
        for (card, top, bottom) in &m.observation_titles {
            let item = match card {
                csr_engine::companion::render::observation::ObsCard::Confusing => 0,
                _ => 3,
            };
            spans.push((item, at(*top), at(*bottom)));
        }
        let (top, bottom, _, _) = m.story_open.clone().expect("a story card");
        spans.push((5, at(top), at(bottom)));
        assert_eq!(
            order,
            [0, 1, 2, 3, 4],
            "{cols}x{rows}: the cards, in drawn order"
        );
        let mut clicked: Vec<Option<usize>> = vec![];
        for row in 0..rows - 1 {
            let mut best: Option<(f32, usize)> = None;
            for (item, from, to) in &spans {
                let overlap = to.min(((row + 1) as u32 * cell.1) as f32)
                    - from.max((row as u32 * cell.1) as f32);
                if overlap > 0. && best.is_none_or(|b| overlap > b.0) {
                    best = Some((overlap, *item));
                }
            }
            pane.frame(cols, rows, NOW);
            pane.click(row, 4, NOW);
            pane.frame(cols, rows, NOW);
            let got = opened_at(&mut pane, cols, rows).and_then(|c| which_item(&c));
            pane.key("escape");
            pane.frame(cols, rows, NOW);
            // A row the observation spans do not touch belongs to something else, and opens
            // none of the three cards' items unless the oracle says so.
            assert_eq!(got, best.map(|b| b.1), "{cols}x{rows} row {row}");
            clicked.push(got);
            if let Some(item) = got {
                table.push(format!(
                    "{cols}x{rows} click row {row}: {}",
                    ITEMS[item].trim()
                ));
            }
        }
        // Every item is one key away from the ones a click can single out: o opens the first,
        // and each down steps to the next, round the three cards.
        pane.key("o");
        pane.frame(cols, rows, NOW);
        let mut walked = vec![];
        for _ in 0..ITEMS.len() {
            walked.push(opened_at(&mut pane, cols, rows).and_then(|c| which_item(&c)));
            pane.key("down");
            pane.frame(cols, rows, NOW);
        }
        assert_eq!(
            walked,
            (0..ITEMS.len()).map(Some).collect::<Vec<_>>(),
            "{cols}x{rows}: down visits every item once"
        );
        // And back: up from the first goes round to the story, shift+tab likewise.
        pane.key("escape");
        pane.key("o");
        pane.key("up");
        assert_eq!(
            opened_at(&mut pane, cols, rows).and_then(|c| which_item(&c)),
            Some(5)
        );
        pane.key("shift+tab");
        assert_eq!(
            opened_at(&mut pane, cols, rows).and_then(|c| which_item(&c)),
            Some(4)
        );
        pane.key("tab");
        assert_eq!(
            opened_at(&mut pane, cols, rows).and_then(|c| which_item(&c)),
            Some(5)
        );
        pane.key("escape");
        // Every item is reached by a click or by those steps: none is out of reach.
        for (item, words) in ITEMS.iter().enumerate() {
            let direct = clicked.contains(&Some(item));
            table.push(format!(
                "{cols}x{rows} {}: {}",
                words.trim(),
                if direct { "a click" } else { "keys only" }
            ));
        }
        // The number keys open the first card's items, as before.
        pane.key("3");
        assert_eq!(
            opened_at(&mut pane, cols, rows).and_then(|c| which_item(&c)),
            Some(2)
        );
        pane.key("escape");
    }
    println!("{}", table.join("\n"));
}

#[test]
fn x_hides_the_item_on_the_next_frame_and_after_a_restart_and_records_a_no() {
    let (_home, paths) = observed_home();
    let mut pane = Pane::new(paths.clone(), &args("main", "sess-now", 100, 60));
    let rows = plain_rows(&mut pane, 100, 60);
    assert!(rows.iter().any(|l| l.starts_with("Repeated the rejected")));
    pane.key("2");
    assert!(opened_item(&mut pane).is_some_and(|c| c.contains("Repeated the rejected")));
    pane.key("x");
    let rows = plain_rows(&mut pane, 100, 60);
    assert!(
        !rows.iter().any(|l| l.contains("Repeated the rejected")),
        "{rows:#?}"
    );
    assert!(
        rows.iter().any(|l| l == "What confused the agent"),
        "the popup closed: {rows:#?}"
    );
    assert!(rows.iter().any(|l| l.starts_with("Misread which pane")));
    assert!(rows.iter().any(|l| l.starts_with("Said the test passed")));
    // The no is in the likes log, under this session's name.
    let likes = fs::read_to_string(paths.keep.join("likes.jsonl")).unwrap();
    let line: Value = serde_json::from_str(likes.lines().last().unwrap()).unwrap();
    assert!(
        string(&line["key"]).starts_with("observation:sess-now:confusing_claude:"),
        "{line}"
    );
    assert_eq!(
        (line["liked"].clone(), string(&line["source"])),
        (json!(false), "observation")
    );
    assert_eq!(string(&line["title"]), "Repeated the rejected approach.");
    // A pane started afterwards still hides it; another session's pane would not.
    let mut again = Pane::new(paths.clone(), &args("main", "sess-now", 100, 60));
    let rows = plain_rows(&mut again, 100, 60);
    assert!(
        !rows.iter().any(|l| l.contains("Repeated the rejected")),
        "{rows:#?}"
    );
    // It shows the other items in the same order, numbered again from 1.
    again.key("o");
    assert!(
        first_row(&plain_rows(&mut again, 100, 60)).starts_with("What confused the agent · 1 of 2")
    );
    again.key("escape");
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}
