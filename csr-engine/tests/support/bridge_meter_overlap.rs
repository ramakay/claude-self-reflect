//! Home's stacked weekly meters: each vendor label sits above its own bar with clear space and
//! never on it, with no reading, with readings and mixed. Label boxes come from
//! `Metrics.text_runs`; the bars are read back from the drawn picture, as the rows where the
//! band of the card differs from its gutter.
use super::*;

const VENDORS: [&str; 3] = ["Claude", "Codex", "Gemini"];
/// Least clear space between a label's text box (ascent to descent) and its bar, in layout pt.
/// The old layout read about 1 here (the box ends 0.7 pt above the bar), the new one 3.7.
const CLEAR: f32 = 2.5;

/// Each label as (top, bottom, words) and each bar as (top, bottom), in layout pt.
type Labels = Vec<(f32, f32, String)>;
type Bars = Vec<(f32, f32)>;

/// A pane at `rows` rows with the Home page drawn, the card's labels in order, and the bars
/// found in the picture.
fn labels_and_bars(pane: &mut Pane, rows: usize) -> (Labels, Bars) {
    pane.frame(35, rows, NOW);
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    let labels: Vec<(f32, f32, String)> = VENDORS
        .iter()
        .filter_map(|name| {
            metrics
                .text_runs
                .iter()
                .find(|r| r.4.starts_with(&format!("{name} · ")))
                .map(|r| (r.1, r.3, r.4.clone()))
        })
        .collect();
    let png = image::load_from_memory(&pane.placed[0].png)
        .unwrap()
        .to_rgba8();
    let (width, height) = (png.width() as f32, png.height() as f32);
    let scale = csr_engine::companion::render::instrument::LAYOUT_WIDTH;
    let x = |pt: f32| {
        (metrics.content_left * width + pt * metrics.content_width * width / scale) as u32
    };
    let (x0, x1, gutter) = (x(0.08 * scale), x(0.38 * scale), x(0.96 * scale));
    let y_to_pt = |py: u32| py as f32 * metrics.height / height;
    let first = labels.first().map_or(0., |l| l.0 - 6.);
    let last = labels.last().map_or(0., |l| l.1 + 24.);
    // A bar row: nearly the whole band differs from the card's gutter on the same row (text
    // covers far less of a row). Soft edge rows count, so the bar is read at its full size.
    let is_bar_row = |py: u32| {
        let bg = png.get_pixel(gutter, py).0;
        let hits = (x0..x1)
            .filter(|&px| {
                let p = png.get_pixel(px, py).0;
                p.iter().zip(bg).take(3).any(|(a, b)| a.abs_diff(b) > 20)
            })
            .count();
        hits * 10 >= ((x1 - x0) as usize) * 9
    };
    let mut bars: Vec<(f32, f32)> = Vec::new();
    let mut open: Option<u32> = None;
    let (py0, py1) = (
        (first.max(0.) * height / metrics.height) as u32,
        ((last * height / metrics.height) as u32).min(png.height()),
    );
    for py in py0..=py1 {
        let on = py < png.height() && is_bar_row(py);
        match (on, open) {
            (true, None) => open = Some(py),
            (false, Some(start)) => {
                // The compact card's divider is a rule 1 pt thick; a bar is at least 3 px.
                if py - start >= 3 {
                    bars.push((y_to_pt(start), y_to_pt(py)));
                }
                open = None;
            }
            _ => {}
        }
    }
    (labels, bars)
}

/// The compact card's divider and state line: no rule crosses a label, and the state words start
/// below the last bar with room for the rule between them. A rule row is a row of the strip to
/// the right of the labels that differs from the card's gutter, which the rule never reaches.
fn assert_rule_below_labels(state: &str, theme: Theme, pane: &Pane, bar_bottom: f32) {
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    let labels: Vec<_> = VENDORS
        .iter()
        .filter_map(|name| {
            let key = format!("{name} · ");
            metrics.text_runs.iter().find(|r| r.4.starts_with(&key))
        })
        .collect();
    let png = image::load_from_memory(&pane.placed[0].png)
        .unwrap()
        .to_rgba8();
    let (width, height) = (png.width() as f32, png.height() as f32);
    let scale = csr_engine::companion::render::instrument::LAYOUT_WIDTH;
    let x = |pt: f32| {
        (metrics.content_left * width + pt * metrics.content_width * width / scale) as u32
    };
    let from = labels.iter().map(|r| r.2).fold(0., f32::max) + 4.;
    let (x0, x1, gutter) = (x(from), x(0.94 * scale), x(0.96 * scale));
    let ctx = format!("{state}, {theme:?}");
    // Long labels (readings with their reset words) leave no strip to see a rule in; the short
    // "no reading" labels must.
    let room = x1 > x0 + 10;
    assert!(room || state != "no reading", "room to see a rule: {ctx}");
    for label in labels.iter().filter(|_| room) {
        let (py0, py1) = (
            (label.1 * height / metrics.height) as u32,
            (label.3 * height / metrics.height) as u32,
        );
        for py in py0..=py1 {
            let bg = png.get_pixel(gutter, py).0;
            let differs = (x0..x1)
                .filter(|&px| {
                    let p = png.get_pixel(px, py).0;
                    p.iter().zip(bg).take(3).any(|(a, b)| a.abs_diff(b) > 8)
                })
                .count();
            assert!(
                differs * 100 < ((x1 - x0) as usize) * 85,
                "a rule crosses {} at row {py}: {ctx}",
                label.4
            );
        }
    }
    let state_line = metrics
        .text_runs
        .iter()
        .find(|r| r.1 > labels[2].3 && r.1 < labels[2].3 + 40.)
        .expect("the state words under the meters");
    assert!(
        state_line.1 >= bar_bottom + 8.,
        "{} must start 8 pt below the last bar (bar ends {bar_bottom}, text starts {}): {ctx}",
        state_line.4,
        state_line.1
    );
}

/// Returns where the last bar ends, in layout pt.
fn assert_clear(state: &str, rows: usize, theme: Theme, pane: &mut Pane) -> f32 {
    let (labels, bars) = labels_and_bars(pane, rows);
    let ctx = format!("{state}, {rows} rows, {theme:?}: labels {labels:?}, bars {bars:?}");
    assert_eq!(labels.len(), 3, "three vendor labels: {ctx}");
    assert_eq!(bars.len(), 3, "three bars found in the picture: {ctx}");
    for (i, (label, bar)) in labels.iter().zip(&bars).enumerate() {
        assert!(
            label.1 + CLEAR <= bar.0,
            "{} must end {CLEAR} pt above its bar (text ends {}, bar starts {}): {ctx}",
            label.2,
            label.1,
            bar.0
        );
        if let Some(next) = labels.get(i + 1) {
            assert!(
                bar.1 + 1. <= next.0,
                "the bar under {} must end before {} starts (bar ends {}, text starts {}): {ctx}",
                label.2,
                next.2,
                bar.1,
                next.0
            );
        }
    }
    bars[2].1
}

#[test]
fn home_meter_labels_sit_clear_above_their_bars_in_the_compact_card() {
    set_cell_override(Some((26, 58)));
    // Bridge off, the card at its least height: a fresh install has no reading at all; the
    // fixture has Claude's and Codex's weeks and no Gemini; `all` adds Gemini's.
    for state in ["no reading", "mixed", "all"] {
        for theme in THEMES {
            let (_home, paths) = state_home("15-fresh-start");
            if state == "no reading" {
                let _ = fs::remove_dir_all(paths.home.join(".codex"));
                let _ = fs::remove_dir_all(paths.keep.join("usage"));
                let _ = fs::remove_file(paths.keep.join("claude-usage.json"));
            }
            if state == "all" {
                write_json(
                    &paths.keep.join("agy-usage.json"),
                    &json!({"at":NOW-840.,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":0.39,"resets":NOW+86400.}]}]}),
                );
            }
            let a = args("main", "sess-now", 35, 30);
            let mut pane = Pane::new(paths, &a);
            pane.theme = theme;
            pane.pixels = true;
            pane.enable_cards();
            pane.frame(35, 30, NOW);
            let words = words(&pane);
            let missing = [
                "Claude · no reading",
                "Codex · no reading",
                "Gemini · no reading",
            ]
            .iter()
            .filter(|w| words.contains(**w))
            .count();
            let want = match state {
                "no reading" => 3,
                "mixed" => 1,
                _ => 0,
            };
            assert_eq!(missing, want, "{state}: {words}");
            let bar_bottom = assert_clear(state, 30, theme, &mut pane);
            assert_rule_below_labels(state, theme, &pane, bar_bottom);
        }
    }
    set_cell_override(None);
}

#[test]
fn home_meter_labels_sit_clear_above_their_bars_with_readings_and_mixed() {
    set_cell_override(Some((26, 58)));
    for theme in THEMES {
        for rows in [24, 30, 60] {
            let room = Room::new(false);
            let mut pane = room.pane(rows, theme);
            assert_clear("readings", rows, theme, &mut pane);
            write_json(&room.paths.keep.join("agy-usage.json"), &json!({}));
            let mut pane = room.pane(rows, theme);
            assert_clear("mixed", rows, theme, &mut pane);
            let words = words(&pane);
            assert!(
                words.contains("Gemini · no reading") && words.contains("week left"),
                "mixed state: {words}"
            );
        }
    }
    set_cell_override(None);
}
