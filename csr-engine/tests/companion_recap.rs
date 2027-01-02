use csr_engine::companion::render::{
    instrument::{self, Composition, Open},
    theme::Theme,
};
use serde_json::json;

#[test]
fn empty_cards_stack_at_s3_and_the_final_card_owns_surplus_height() {
    let c = Composition::build(&json!({}), &json!({"id":"new-session"}), 1000.);
    assert!(c.empty_session);
    for theme in [Theme::Dark, Theme::Light] {
        for (cols, rows) in [(38, 30), (44, 30), (60, 40), (76, 67)] {
            let (_, m) = instrument::draw(
                &c,
                cols * 16,
                (rows - 1) * 34,
                theme,
                Open::default(),
                false,
            )
            .unwrap();
            let (help_y, help_h) = m.help_region.unwrap();
            assert!(
                help_h >= 190.,
                "final card must own surplus height: {help_h}"
            );
            let bridge = m
                .cards
                .iter()
                .find(|c| c.title == "Bridge overview")
                .unwrap();
            // The hero comes after the header (HEADER1).
            assert_eq!(m.cards[1].title, "hero");
            let first_gap = bridge.top - (m.cards[1].top + m.dream);
            let second_gap = help_y - (bridge.top + bridge.height);
            assert!(
                (first_gap - 12.).abs() < 0.1 && (second_gap - 12.).abs() < 0.1,
                "{first_gap} vs {second_gap}"
            );
            // The compact Bridge card stays a single short card. 140 is its height (138: 14 pt
            // top, 88 pt of meters at 28 pt a row, 2 pt gap, 34 pt of state words) plus 2 pt;
            // it was 125 over the old 116 pt card, whose meters sat on their labels. The
            // budget that matters is `help_h >= 190` above: the final card keeps the surplus.
            assert!(bridge.height <= 140. && m.dash.is_none());
            assert!((m.last_card_gap_px - 12.).abs() <= 2.);
        }
    }
}
