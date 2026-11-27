use super::*;

#[test]
fn mid_height_context_uses_side_ring_and_small_gauges() {
    let fonts = fonts().expect("instrument fonts");
    let top = 16.;
    // The post-compaction and away readings, at the old 44x30 and 60x40 Context heights.
    for (tokens, weekly) in [(65_000, 52), (192_000, 54)] {
        let mut c = Composition::build(&json!({}), &json!({"id":"sess-now"}), 0.);
        c.figure = json!({
            "layout": "rings",
            "ctx": {"tokens": tokens, "size": 1_000_000},
            "trend": 6400,
            "quotas": [{"code":"5H","used":2}, {"code":"7D","used":weekly}],
            "cache": {"cold": true, "text": "CACHE COLD ~192k"},
        });
        c.codex_week = json!({"percent":41});
        c.requests = vec![(1., 1_200.), (2., 12_000.), (3., 4_400.)];
        for height in [294.531, 261.594] {
            for theme in [Theme::Dark, Theme::Light] {
                let at = format!("{tokens} tokens at {height}pt {theme:?}");
                let mut canvas = Canvas::pooled(W, top + height + P);
                let (_, ring, _, _, mid) = figure(
                    &mut canvas,
                    &fonts,
                    &c,
                    top,
                    height,
                    theme.tokens(),
                    false,
                    false,
                    DashFit {
                        credit: true,
                        compact_rings: false,
                        lean: false,
                        bare: false,
                    },
                )
                .expect("Context drew");
                let mid = mid.unwrap_or_else(|| panic!("{at}: expected a side ring"));
                assert!(ring.is_none(), "{at}: also drew a full scaled ring");
                assert_eq!(canvas.quota_gauges.len(), 4, "{at}: missing gauges");
                let (_, _, radius) = mid.ring;
                let expected = mid.radius_inner.clamp(25., mid.radius_max);
                assert!(
                    (radius - expected).abs() < 0.05,
                    "{at}: {radius} != {expected}"
                );
                assert!((15.99..=30.01).contains(&mid.gauge_r), "{at}: gauge radius");

                let (group_top, group_bottom) = mid.group;
                let title_bottom = top + 16. + 18. + 8.;
                let card_bottom = top + height;
                let top_band = group_top - title_bottom;
                let bottom_band = card_bottom - 16. - group_bottom;
                assert!(top_band <= 24.5 && bottom_band <= 24.5, "{at}: empty bands");
                assert!(group_bottom <= card_bottom - 15.5, "{at}: group below card");
                let ring_right = mid.ring.0 + radius;
                assert!(
                    mid.gauges_left >= ring_right + 7.5,
                    "{at}: gauges overlap ring"
                );
                assert!(
                    mid.gauge_label_y + 2. <= mid.details_y,
                    "{at}: label overlap"
                );
                assert!(
                    mid.details_y <= group_bottom + 0.5,
                    "{at}: details below group"
                );
                let slot = (card_bottom - 16. - title_bottom).max(0.);
                let group_height = group_bottom - group_top;
                assert!(
                    group_height >= slot * 0.45 || group_height >= 2. * radius - 0.5,
                    "{at}: mid group uses {group_height} of {slot}pt"
                );
            }
        }
    }
}
