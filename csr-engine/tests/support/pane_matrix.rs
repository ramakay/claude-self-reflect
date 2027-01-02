use super::*;

const FULL_MATRIX: &[&str] = &[
    "few",
    "many",
    "all-dreams",
    "proposals-open",
    "long-text",
    "empty",
    "no-breakdown",
    "window-300k",
    "window-20k",
    "native-warn",
    "every-kind",
    "perf-red",
    "perf-red-open",
    "perf-long-label",
    "bridge-main",
    "bridge-open",
];

// Exercise both themes and all sizes for high-risk layouts. Other fixtures
// retain a live, a wide, a text-only and a minimum picture layout.
pub(super) fn selected_frame(full: bool, size: (usize, usize, (u32, u32)), theme: Theme) -> bool {
    full || (theme == Theme::Dark && (size == SIZES[0] || size == SIZES[2]))
        || (theme == Theme::Light && (size == SIZES[4] || size == SIZES[6]))
}

/// Run Rules 1-6, 9, 10 and 12 on one real picture per fixture, size and theme.
/// The dark cases also supply the registry and session-mix coverage checks.
fn fixture_fits_selected_sizes(fixture: &Fixture, required: &[&str], shown: bool, hidden: bool) {
    let mut seen = Vec::new();
    let mut mix = Mix::default();
    let mut bad = Vec::new();
    let mut frames = 0;
    for size in SIZES {
        for theme in THEMES {
            if !selected_frame(FULL_MATRIX.contains(&fixture.name), size, theme) {
                continue;
            }
            let s = shot(fixture.home, fixture.keys, size, theme);
            bad.extend(violations(fixture, size, theme, &s));
            frames += 1;
            if theme == Theme::Dark {
                if let Some(m) = &s.metrics {
                    seen.extend(m.cards.iter().map(|c| c.title));
                }
                mix.check(fixture, size, &s);
            }
        }
    }
    let missing: Vec<_> = required
        .iter()
        .filter(|title| {
            !registered(title)
                .unwrap()
                .titles
                .iter()
                .any(|t| seen.contains(t))
        })
        .collect();
    assert!(
        missing.is_empty(),
        "PANE_RULES #10: {} draws {seen:?}, missing {missing:?}. REDO: the layout violates PANE_RULES #10", fixture.name
    );
    eprintln!(
        "pane contract: session mix shown {}, hidden {}",
        mix.shown, mix.hidden
    );
    assert!(!shown || mix.shown > 0, "no fixture drew the session mix");
    assert!(
        !hidden || mix.hidden > 0,
        "no fixture drew a Context card without a breakdown"
    );
    bad.extend(mix.bad);
    eprintln!("pane contract: {frames} frames, {} violations", bad.len());
    assert!(
        bad.is_empty(),
        "{} violations:\n{}",
        bad.len(),
        bad.join("\n")
    );
}

// One independently scheduled test per fixture. A fixture designated as a witness for a
// registered card must draw it at some dark size. The small inventory test ensures that every
// fixture and every registry entry has a witness, and that both mix alternatives are exercised.
macro_rules! fixture_tests {
    ($( $test:ident : $name:literal => [$($title:literal),*], $shown:literal, $hidden:literal; )*
     @goals $goal_test:ident : $goal_title:literal;) => {
        $(
            #[test]
            fn $test() {
                let fixture = FIXTURES.iter().find(|f| f.name == $name).unwrap();
                fixture_fits_selected_sizes(fixture, &[$($title),*], $shown, $hidden);
            }
        )*
        #[test]
        fn $goal_test() {
            let goals = shot(bridge_seeded, &["G"], SIZES[0], Theme::Dark);
            assert!(goals.metrics.is_some_and(|m| m.cards.iter().any(|card| card.title == $goal_title)));
        }
        #[test]
        fn fixtures_and_registry_are_covered() {
            let mut shards = vec![$($name),*];
            let mut fixtures: Vec<_> = FIXTURES.iter().map(|f| f.name).collect();
            shards.sort_unstable();
            fixtures.sort_unstable();
            assert_eq!(shards, fixtures);
            let mut witnesses = vec![$($($title,)*)* $goal_title];
            let mut registry: Vec<_> = CARD_REGISTRY.iter().map(|c| c.titles[0]).collect();
            witnesses.sort_unstable();
            registry.sort_unstable();
            assert_eq!(witnesses, registry);
            assert!([$($shown),*].contains(&true));
            assert!([$($hidden),*].contains(&true));
        }
    };
}

fixture_tests! {
    lost_threads: "lost-threads" => ["header", "Lost and found"], false, false;
    same_page: "same-page" => ["Where the work stands"], false, false;
    few: "few" => ["hero", "What confused the agent", "Should be a skill / memory / tool"], false, false;
    many: "many" => ["stack"], false, false;
    all_dreams: "all-dreams" => [], false, false;
    quiet: "quiet" => [], false, false;
    proposals_open: "proposals-open" => [], false, false;
    long_text: "long-text" => [], false, false;
    empty: "empty" => ["help", "Bridge overview"], false, false;
    offer: "offer" => [], false, false;
    compacting: "compacting" => [], false, false;
    compacted: "compacted" => [], false, false;
    away: "away" => [], false, false;
    no_breakdown: "no-breakdown" => [], false, true;
    window_300k: "window-300k" => ["Context"], true, false;
    native_warn: "native-warn" => ["notice"], false, false;
    figure_rings: "figure-rings" => ["figure facts"], false, false;
    section: "section" => ["Agents"], false, false;
    agents_bar: "agents-bar" => ["agents"], false, false;
    figure: "figure" => [], false, false;
    story_page: "story-page" => ["Monologue"], false, false;
    changes_page: "changes-page" => ["Changes"], false, false;
    stack_open: "stack-open" => [], false, false;
    stack_next: "stack-next" => [], false, false;
    perf_red: "perf-red" => [], false, false;
    perf_red_open: "perf-red-open" => ["CSR performance"], false, false;
    perf_long_label: "perf-long-label" => [], false, false;
    window_20k: "window-20k" => [], false, false;
    section_then_e: "section-then-e" => [], false, false;
    every_kind: "every-kind" => [], false, false;
    stack_esc: "stack-esc" => [], false, false;
    fresh: "fresh" => [], false, false;
    fresh_replied: "fresh-replied" => [], false, false;
    fresh_prompted: "fresh-prompted" => [], false, false;
    bridge_off: "bridge-off" => [], false, false;
    bridge_open: "bridge-open" => ["Bridge"], false, false;
    bridge_main: "bridge-main" => [], false, false;
    @goals goals_registry_witness: "Derived goals";
}

#[derive(Default)]
struct Mix {
    shown: usize,
    hidden: usize,
    bad: Vec<String>,
}

impl Mix {
    /// Rule 12: the session-mix donut and its verdict ride the parts bar's line.
    fn check(&mut self, fixture: &Fixture, size: (usize, usize, (u32, u32)), s: &Shot) {
        let Some(d) = s.metrics.as_ref().and_then(|m| m.dash.as_ref()) else {
            return;
        };
        let Some((_, bar_y, _, bar_h)) = d.context_bar else {
            return;
        };
        let what = format!("{} {}x{}", fixture.name, size.0, size.1);
        let breakdown = !d.segments.is_empty() && d.segments.iter().all(|s| s.name != "In use");
        match (&d.mix, breakdown) {
            (Some((verdict, shares, (_, cy, r))), true) => {
                self.shown += 1;
                // Tools or Context at half the session or more names it; else "mixed".
                let want = if shares[0] >= 0.5 {
                    "tool-heavy"
                } else if shares[1] >= 0.5 {
                    "context-heavy"
                } else {
                    "mixed"
                };
                if verdict != want {
                    self.bad.push(redo(
                        12,
                        &what,
                        0.,
                        0.,
                        &format!("verdict {verdict:?} for shares {shares:?}, want {want:?}"),
                    ));
                }
                let sum: f32 = shares.iter().sum();
                if (sum - 1.).abs() > 0.01 {
                    self.bad
                        .push(redo(12, &what, 0., 0., &format!("shares sum {sum}")));
                }
                // Inside the S1 gap above the bar and the S2 gap below it.
                if cy - r < bar_y - 4. - 0.01 || cy + r > bar_y + bar_h + 8. + 0.01 {
                    self.bad.push(redo(
                        12,
                        &what,
                        cy + r,
                        bar_y + bar_h + 8.,
                        "the donut leaves the bar's line",
                    ));
                }
            }
            (None, false) => self.hidden += 1,
            (Some(_), false) => {
                self.bad
                    .push(redo(12, &what, 0., 0., "a mix drawn with no breakdown"))
            }
            (None, true) => {
                self.bad
                    .push(redo(12, &what, 0., 0., "a breakdown with no mix verdict"))
            }
        }
    }
}
