//! The sheet as `instrument::draw` draws it: the words it holds, and that it fits the page.
use super::super::instrument::{draw, Composition, Metrics, Open};
use super::super::observation::{ObsCard, PopupAt};
use super::super::theme::Theme;
use crate::companion::paths::Paths;
use crate::companion::stands;
use serde_json::json;

const SID: &str = "4c1d2b7e-0000-4000-8000-00000000a1b2";
const NOW: f64 = 1_800_000_000.;

fn composition(paths: &Paths) -> Composition {
    std::fs::create_dir_all(&paths.keep).unwrap();
    std::fs::write(
        paths.keep.join("dreams.jsonl"),
        json!({"kind":"look","session":SID,"reader":"neon",
            "usage":{"input_tokens":990000,"output_tokens":270000,"cache_read_input_tokens":140000}})
        .to_string()
            + "\n",
    )
    .unwrap();
    let s = json!({"id": SID, "transcript": true});
    let mut c = Composition::build(&json!({}), &s, NOW);
    c.tally = json!({"by_csr": 13, "by_you": 0, "payback": 46_000_000,
        "gross": 48_200_000, "cost": 2_200_000});
    c.figure["asks"] = json!(15);
    c.shifts = vec![json!({"claim": "the API lane bills the key, not the plan"})];
    c.bridge.card.waiting_rows = vec![0];
    crate::companion::bridge_view::attach_team(&mut c, paths, SID, &s);
    c
}

fn sheet_at(c: &Composition) -> Open {
    let index = c
        .bridge_items
        .iter()
        .position(|i| i["id"] == stands::ID)
        .expect("the sheet's item is on the composition");
    Open {
        popup: Some(PopupAt {
            card: ObsCard::Bridge,
            index,
            copied: false,
            note: None,
            scroll: 0,
        }),
        ..Open::default()
    }
}

fn frame(c: &Composition, rows: u32) -> Metrics {
    frame_in(c, rows, Theme::Dark)
}

fn frame_in(c: &Composition, rows: u32, theme: Theme) -> Metrics {
    draw(c, 35 * 16, (rows - 1) * 34, theme, sheet_at(c), false)
        .expect("the instrument drew")
        .1
}

#[test]
fn codex_waterfall_keeps_the_unmeasured_words_inside_the_sheet() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let mut c = composition(&paths);
    c.codex_week = json!({"percent": 42.5});
    c.bridge.team.clear();
    crate::companion::bridge_view::attach_team(&mut c, &paths, "codex:session", &json!({}));
    for rows in [20, 30] {
        let m = frame(&c, rows);
        let runs = sheet_runs(&m);
        assert_eq!(
            runs.iter()
                .filter(|r| r.4 == "not measured for Codex")
                .count(),
            4
        );
        assert!(runs.iter().all(|r| !r.4.contains("Claude")));
        assert!(runs
            .iter()
            .all(|r| r.0 >= 0. && r.2 <= super::super::instrument::LAYOUT_WIDTH + 0.5));
    }
}

type Run = (f32, f32, f32, f32, String);

/// The sheet's own runs: from its title on (the page under it is drawn first).
fn sheet_runs(m: &Metrics) -> &[Run] {
    let at = m
        .text_runs
        .iter()
        .rposition(|r| r.4 == stands::TITLE)
        .unwrap_or(0);
    &m.text_runs[at..]
}

/// The top of the sheet's first run that reads `text`.
fn top_of(m: &Metrics, text: &str) -> Option<f32> {
    sheet_runs(m)
        .iter()
        .find(|r| r.4.starts_with(text))
        .map(|r| r.1)
}

fn bottom_of(m: &Metrics, text: &str) -> Option<f32> {
    sheet_runs(m)
        .iter()
        .find(|r| r.4.starts_with(text))
        .map(|r| r.3)
}

fn words(m: &Metrics) -> Vec<String> {
    m.text_runs.iter().map(|r| r.4.clone()).collect()
}

fn has(m: &Metrics, text: &str) -> bool {
    words(m).iter().any(|w| w == text)
}

#[test]
fn the_sheet_holds_the_four_lines_the_waterfall_and_one_footnote() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let c = composition(&paths);
    let m = frame(&c, 30);
    assert!(has(&m, stands::TITLE));
    for chip in ["DONE", "NOW", "NEXT", "BLOCKED"] {
        assert!(has(&m, chip), "a chip is missing");
    }
    assert!(has(&m, "The API lane bills the key, not the plan."));
    assert!(has(&m, "1 ask waits for you."));
    assert!(has(&m, stands::CHART));
    assert!(has(&m, stands::UNIT));
    let all = words(&m).join("\n");
    assert!(all.contains("after its known costs"));
    assert!(all.contains("2 costs are unknown."));
    for label in [
        "Saved by compaction",
        "\u{2212} Compaction cost",
        "= Net from compaction",
        "\u{2212} Claude looks",
        "\u{2212} Context injected at start",
        "\u{2212} Story, briefings, memory",
        "= Net, known costs only",
    ] {
        assert!(has(&m, label), "a waterfall row is missing");
    }
    assert!(has(&m, "48M*") && has(&m, "2.2M*"));
    // The 2 costs nobody measured say so: never a 0.
    assert_eq!(words(&m).iter().filter(|w| *w == "unknown").count(), 2);
    // Neon's tokens outside the sum, in their own unit.
    assert!(has(&m, "Neon looks"));
    assert!(has(&m, "1.4M Gemini tokens"));
    assert!(has(&m, "What the recalls replaced: unknown."));
    // The rings, as on the Usage card: the count, the saving with its mark, the recalls.
    assert!(has(&m, stands::RINGS));
    for ring in ["13", "46M*", "15"] {
        assert!(has(&m, ring), "a ring is missing");
    }
    assert!(has(&m, "compactions") && has(&m, "tokens saved") && has(&m, "recalls used"));
    assert_eq!(
        words(&m)
            .iter()
            .filter(|w| w.starts_with("* Estimate"))
            .count(),
        1
    );
    for mark in ["~", "est.", "(est.)"] {
        assert!(
            !words(&m).iter().any(|w| w.contains(mark)),
            "a second estimate mark is drawn"
        );
    }
}

#[test]
fn the_sheet_stays_inside_the_frame_at_35x30_and_35x20() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let c = composition(&paths);
    for (rows, theme) in [
        (30, Theme::Dark),
        (30, Theme::Light),
        (20, Theme::Dark),
        (20, Theme::Light),
    ] {
        let m = frame_in(&c, rows, theme);
        assert!(!m.text_runs.is_empty());
        for run in &m.text_runs {
            assert!(run.2 <= super::super::instrument::LAYOUT_WIDTH + 0.5);
            assert!(run.3 <= m.height + 0.5);
        }
        assert!(has(&m, "= Net, known costs only"));
        assert!(has(&m, "BLOCKED"));
        assert!(m.popup_keys.iter().any(|k| k.0 == "T"));
        assert!(m.popup_keys.iter().any(|k| k.0 == "esc"));
        // Top to bottom, nothing drawn over the next part: the four lines, the chart's last
        // row, the rings (as circles or as words), the footnote, then the keys.
        let net = bottom_of(&m, "= Net, known costs only").unwrap();
        assert!(bottom_of(&m, "BLOCKED").unwrap() <= top_of(&m, stands::CHART).unwrap());
        let rings = top_of(&m, stands::RINGS).unwrap();
        assert!(net <= rings);
        let foot = top_of(&m, "* Estimate").unwrap();
        let last_ring = sheet_runs(&m)
            .iter()
            .filter(|r| r.1 >= rings)
            .filter(|r| !r.4.starts_with("* Estimate"))
            .filter(|r| r.1 < foot)
            .map(|r| r.3)
            .fold(rings, f32::max);
        assert!(last_ring <= foot + 0.5);
        let keys_top = m.popup_keys.iter().map(|k| k.3).fold(f32::MAX, f32::min);
        assert!(bottom_of(&m, "* Estimate").unwrap() <= keys_top + 0.5);
    }
}

#[test]
fn a_short_page_folds_the_rings_into_words_before_the_rows_shrink_past_their_least() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let c = composition(&paths);
    let detail = c.detail(sheet_at(&c).popup.unwrap()).unwrap();
    let sheet = detail.stands.clone().unwrap();
    let f = super::super::instrument_gfx::Fonts::bundled();
    let t = &super::super::theme::DARK;
    let tall = super::plan(&f, &sheet, &detail, 1034., t);
    assert!(tall.rings && tall.recalls && tall.neon);
    assert_eq!(tall.row_h, super::ROW_MAX);
    let short = super::plan(&f, &sheet, &detail, 600., t);
    assert!(!short.rings);
    assert!(short.row_h >= super::ROW_MIN);
    assert!(short.h <= 600.);
    // Drawn on a page that short, the rings are one row of words.
    let mut canvas =
        super::super::instrument_gfx::Canvas::new(super::super::instrument::LAYOUT_WIDTH, 632.);
    super::overlay(&mut canvas, &f, &detail, &sheet, 632., t);
    assert!(canvas
        .runs
        .iter()
        .any(|r| r.4.starts_with("Self-Reflect this session: 13 compactions")));
    assert!(canvas.runs.iter().all(|r| r.3 <= 632.5));
}

#[test]
fn the_name_line_shows_the_held_work_name_its_address_and_its_age() {
    use crate::companion::work_name;
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().join("home"));
    std::fs::create_dir_all(&paths.keep).unwrap();
    let named_at = NOW - 2. * 86400.;
    let name = "10.1.4 release coordination";
    assert!(work_name::offer(&paths.keep, SID, name, named_at).unwrap());
    let c = composition(&paths);
    let detail = c.detail(sheet_at(&c).popup.unwrap()).unwrap();
    let sheet = detail.stands.clone().unwrap();
    assert_eq!(sheet.name, name);
    assert_eq!(sheet.address, "claude-4c1d");
    let when = work_name::when(named_at);
    assert_eq!(sheet.named, format!("named {when}"));
    let m = frame(&c, 30);
    assert!(has(&m, name));
    let rest = format!("\u{b7} claude-4c1d \u{b7} named {when}");
    assert!(words(&m).iter().any(|w| w.trim() == rest));
    // A space between the name and its first `·`.
    let runs = sheet_runs(&m);
    let name_end = runs.iter().find(|r| r.4 == name).unwrap().2;
    let rest_at = runs.iter().find(|r| r.4.trim() == rest).unwrap().0;
    assert!(rest_at >= name_end + 2.);
    // The masthead's call gives the same name and address.
    let me = c.bridge.team.iter().find(|m| m.you).unwrap();
    assert_eq!(
        work_name::display_name(me),
        (name.to_owned(), "claude-4c1d".to_owned())
    );
}

#[test]
fn the_text_pane_reads_the_same_sheet_with_each_source_in_the_copy() {
    let d = tempfile::tempdir().unwrap();
    let paths = Paths::new(d.path().into());
    let c = composition(&paths);
    let detail = c.detail(sheet_at(&c).popup.unwrap()).unwrap();
    assert_eq!(detail.heading, stands::TITLE);
    assert!(detail.stands.is_some());
    let rows = super::super::observation::rows(&detail, 35);
    assert!(rows.iter().all(|r| r.chars().count() <= 35));
    let text = rows.join("\n");
    assert!(text.contains("Done: The API lane bills the key"));
    assert!(text.contains("= Net, known costs only:"));
    assert!(detail.copy.contains("(source: "));
    assert!(super::super::observation::footer_keys(Some(&detail)).contains(&("T", "team")));
}
