use super::*;

const STANDARD_SIZES: [(usize, usize); 4] = [(76, 67), (38, 30), (44, 30), (60, 40)];
const THEMES: [Theme; 2] = [Theme::Dark, Theme::Light];

// The same size/theme matrix drives the independently scheduled visible-picture checks.
macro_rules! visible_cases {
    ($($case:ident: $cols:literal, $rows:literal, $theme:ident;)*
     @owner { $($owner_case:ident: $owner_theme:ident;)* }) => {
        $(mod $case {
            use super::*;
            #[test]
            fn goldens_and_clearance() {
                all_nine_states_and_both_themes_have_honest_top_frame_goldens($cols, $rows, Theme::$theme);
            }
            #[test]
            fn gauges() {
                gauge_centres_are_even_and_positive_csr_arcs_have_a_visible_separator($cols, $rows, Theme::$theme);
            }
        })*
        $(#[test]
        fn $owner_case() {
            all_nine_states_and_both_themes_have_honest_top_frame_goldens(35, 30, Theme::$owner_theme);
        })*
        #[test]
        fn complete_standard_matrix() {
            let cases = [$(($cols, $rows, Theme::$theme)),*];
            let expected: Vec<_> = STANDARD_SIZES.into_iter().flat_map(|(c, r)| THEMES.map(|t| (c, r, t))).collect();
            assert_eq!(cases.as_slice(), expected);
            assert_eq!([$(Theme::$owner_theme),*], THEMES);
        }
    }
}

visible_cases! {
    wide_dark: 76, 67, Dark;
    wide_light: 76, 67, Light;
    narrow_dark: 38, 30, Dark;
    narrow_light: 38, 30, Light;
    medium_dark: 44, 30, Dark;
    medium_light: 44, 30, Light;
    tall_dark: 60, 40, Dark;
    tall_light: 60, 40, Light;
    @owner {
        owner_goldens_dark: Dark;
        owner_goldens_light: Light;
    }
}

// Retain the original aggregate export and order when review pictures are requested.
#[test]
fn export_key_gaps() {
    let Some(dir) = std::env::var_os("CSR_INSTRUMENT_PNG") else {
        return;
    };
    let mut measurements = Vec::new();
    for state in STATES {
        for (cols, rows) in STANDARD_SIZES {
            for theme in THEMES {
                measurements.push(every_home_fixture_keeps_clearance_above_the_key_row(
                    state, cols, rows, theme,
                ));
            }
        }
    }
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir).unwrap();
    write_json(&dir.join("key-gaps.json"), &json!(measurements));
}

macro_rules! text_scale_cases {
    ($($case:ident: $i:literal, $theme:ident;)*) => {
        $(#[test]
        fn $case() {
            no_pane_size_draws_text_smaller_than_d6a4787f_did($i, Theme::$theme);
        })*
        #[test]
        fn complete_text_scale_matrix() {
            let expected: Vec<_> = (0..D6_SIZES.len()).flat_map(|i| THEMES.map(|t| (i, t))).collect();
            assert_eq!([$(($i, Theme::$theme)),*].as_slice(), expected);
        }
    }
}

text_scale_cases! {
    text_35_dark: 0, Dark;
    text_35_light: 0, Light;
    text_38_dark: 1, Dark;
    text_38_light: 1, Light;
    text_44_dark: 2, Dark;
    text_44_light: 2, Light;
    text_60_dark: 3, Dark;
    text_60_light: 3, Light;
    text_owner_dark: 4, Dark;
    text_owner_light: 4, Light;
}

macro_rules! key_cases {
    ($($case:ident: $start:literal ..= $end:literal;)*
     @tall { $tall_case:ident: $tall_cols:literal, $tall_rows:literal; }) => {
        $(#[test]
        fn $case() {
            pixel_number_keys_answer_their_own_dream_choice(($start..=$end).map(|c| (c, 30)));
        })*
        #[test]
        fn $tall_case() {
            pixel_number_keys_answer_their_own_dream_choice([($tall_cols, $tall_rows)].into_iter());
        }
        #[test]
        fn complete_key_widths() {
            let scheduled: Vec<_> = [$($start..=$end),*].into_iter().flatten()
                .map(|c| (c,30)).chain([($tall_cols, $tall_rows)]).collect();
            let expected: Vec<_> = (34..=80).map(|c| (c,30)).chain([(76,67)]).collect();
            assert_eq!(scheduled, expected);
        }
    }
}

key_cases! {
    number_keys_34_through_40: 34..=40;
    number_keys_41_through_47: 41..=47;
    number_keys_48_through_54: 48..=54;
    number_keys_55_through_61: 55..=61;
    number_keys_62_through_68: 62..=68;
    number_keys_69_through_75: 69..=75;
    number_keys_76_through_80: 76..=80;
    @tall { number_keys_wide_tall: 76, 67; }
}

macro_rules! short_panes {
    ($($case:ident: $start:literal .. $end:literal;)*) => {
        $(#[test]
        fn $case() {
            all_states_draw_the_whole_instrument_from_32_columns_in_short_panes(&STATES[$start..$end]);
        })*
        #[test]
        fn complete_short_panes() {
            let scheduled: Vec<_> = [$($start..$end),*].into_iter().flatten().collect();
            assert_eq!(scheduled, (0..STATES.len()).collect::<Vec<_>>());
        }
    }
}

short_panes! {
    short_panes_first: 0..5;
    short_panes_second: 5..10;
    short_panes_third: 10..15;
}
