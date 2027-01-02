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

#[test]
fn text_scale_at_every_size_in_both_themes() {
    for i in 0..D6_SIZES.len() {
        for theme in THEMES {
            no_pane_size_draws_text_smaller_than_d6a4787f_did(i, theme);
        }
    }
}

#[test]
fn number_keys_at_every_width_and_in_a_tall_pane() {
    let sizes = (34..=80).map(|cols| (cols, 30)).chain([(76, 67)]);
    pixel_number_keys_answer_their_own_dream_choice(sizes);
}

#[test]
fn short_panes_in_every_state() {
    all_states_draw_the_whole_instrument_from_32_columns_in_short_panes(&STATES);
}
