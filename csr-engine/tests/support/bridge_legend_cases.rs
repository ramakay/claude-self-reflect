use super::*;

const COLS: usize = 35;
const VIEWS: &[(&str, &str, &[&str])] = &[
    ("home", "main", &[]),
    ("usage", "usage", &[]),
    ("usage figure", "usage", &["i"]),
    ("bridge", "bridge", &[]),
    ("bridge popup", "bridge", &["1"]),
    ("changes", "main", &["l"]),
    ("monologue", "main", &["t"]),
    ("agents", "main", &["a"]),
    ("dreams", "main", &["d"]),
    ("stack", "main", &["e"]),
    ("summary", "summary", &[]),
    ("threads", "threads", &[]),
    ("log", "log", &[]),
];

fn draw(room: &Room, page: &str, setup: &[&str], rows: usize, pixels: bool) -> Pane {
    scope::set_enabled(
        &room.paths.keep,
        true,
        "test",
        &[Provider::Claude, Provider::Codex],
    )
    .unwrap();
    let mut args = args(page, "sess-now", COLS, rows);
    args.repo = room.repo.clone();
    let mut pane = Pane::new(room.paths.clone(), &args);
    pane.pixels = pixels;
    pane.enable_cards();
    pane.frame(COLS, rows, NOW);
    for key in setup {
        assert!(pane.key(key));
        pane.frame(COLS, rows, NOW);
    }
    pane
}

fn spans(pane: &Pane) -> Vec<(usize, usize, String)> {
    pane.acts
        .iter()
        .filter(|(_, act)| act["key"] == "legend")
        .flat_map(|(&row, act)| {
            act["keys"].as_array().unwrap().iter().map(move |span| {
                let left = span[0].as_u64().unwrap() as usize;
                let right = span[1].as_u64().unwrap() as usize;
                (
                    row,
                    (left + right - 1) / 2,
                    span[2].as_str().unwrap().into(),
                )
            })
        })
        .collect()
}

fn view_state(pane: &Pane) -> String {
    format!(
        "{:?}",
        (
            &pane.view,
            pane.instrument_open,
            pane.theme,
            pane.top,
            pane.summary_top,
            pane.threads_top,
            &pane.open,
            &pane.click_target(0, 0)["popup"],
        )
    )
}

fn every_drawn_legend_span_has_the_keyboard_action_at_both_narrow_sizes(rows: usize, pixels: bool) {
    set_cell_override(Some((26, 58)));
    let mouse_room = Room::new(true);
    let keyboard_room = Room::new(true);
    let mut pane = draw(&mouse_room, "main", &[], rows, pixels);
    for usage in [true, false] {
        let (row, col, _) = spans(&pane)
            .into_iter()
            .find(|(_, _, key)| key == "v")
            .expect("v is visible on Home and Usage");
        assert!(pane.click(row, col, NOW));
        assert_eq!(
            pane.instrument_open.usage, usage,
            "35x{rows}, pixels={pixels}"
        );
        pane.frame(COLS, rows, NOW);
    }

    for &(name, page, setup) in VIEWS {
        let pane = draw(&mouse_room, page, setup, rows, pixels);
        let drawn = spans(&pane);
        assert!(!drawn.is_empty(), "{name} 35x{rows}, pixels={pixels}");
        assert_eq!(pane.click_target(0, 0)["popup"], name == "bridge popup");
        for (row, col, key) in drawn {
            let mut mouse = draw(&mouse_room, page, setup, rows, pixels);
            let mut keyboard = draw(&keyboard_room, page, setup, rows, pixels);
            let context = format!("{name} 35x{rows}, pixels={pixels}, {key} at {row}:{col}");
            let before = view_state(&mouse);
            assert_eq!(before, view_state(&keyboard), "{context}");
            let clicked = mouse.click(row, col, NOW);
            let typed = keyboard.key(if key == "j/k" { "j" } else { &key });
            if key == "q" {
                assert!(
                    clicked && !typed,
                    "{context}: only keyboard q closes the pane"
                );
                assert_eq!(view_state(&mouse), before, "{context}: q click is inert");
            } else {
                assert_eq!(clicked, typed, "{context}");
                assert_eq!(view_state(&mouse), view_state(&keyboard), "{context}");
                assert_eq!(mouse.take_copy(), keyboard.take_copy(), "{context}");
                assert_eq!(
                    scope::is_enabled(&mouse_room.paths.keep),
                    scope::is_enabled(&keyboard_room.paths.keep),
                    "{context}"
                );
            }
        }
    }
    set_cell_override(None);
}

macro_rules! legend_cases {
    ($($test:ident: $rows:literal, $pixels:literal;)*) => {
        $(#[test]
        fn $test() {
            every_drawn_legend_span_has_the_keyboard_action_at_both_narrow_sizes($rows, $pixels);
        })*
        #[test]
        fn complete_legend_matrix() {
            let expected: Vec<_> = [24,30].into_iter().flat_map(|r| [false,true].map(|p| (r,p))).collect();
            assert_eq!([$(($rows,$pixels)),*].as_slice(), expected);
        }
    }
}

legend_cases! {
    legend_24_text: 24, false;
    legend_24_pixels: 24, true;
    legend_30_text: 30, false;
    legend_30_pixels: 30, true;
}
