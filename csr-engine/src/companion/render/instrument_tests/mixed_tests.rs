use super::*;

#[test]
fn every_drawn_circle_has_its_own_tap_and_its_swatch_sits_in_its_caption() {
    let c = quota_composition();
    for theme in [Theme::Dark, Theme::Light] {
        let t = theme.tokens();
        let (width, avail) = (1210_u32, 1800_u32);
        let (pm, m) = draw(&c, width, avail, theme, usage(false), false).expect("draws");
        let codes: Vec<_> = m.quota_gauges.iter().map(|g| g.code.as_str()).collect();
        assert_eq!(codes, vec!["5H", "7D", "cache", "Codex 7D"], "{theme:?}");
        let taps: Vec<_> = m.quota_gauges.iter().map(|g| g.tap.expect("tap")).collect();
        for (g, tap) in m.quota_gauges.iter().zip(&taps) {
            assert!(tap.0 < g.center.0 && g.center.0 < tap.2, "{}", g.code);
            assert!(tap.1 <= g.center.1 - g.radius + 0.01, "{}", g.code);
            assert!(tap.3 > g.center.1 + g.radius, "{}", g.code);
            assert_eq!(
                Gauge::from_code(&g.code).map(Gauge::code),
                Some(g.code.as_str())
            );
        }
        for pair in taps.windows(2) {
            assert!(pair[0].2 <= pair[1].0 + 0.01, "taps overlap: {pair:?}");
        }
        // The swatch is in the caption, not in a row of its own: each slot's caption band
        // (the two caption lines under its ring) holds the colour its ring is drawn in.
        let scale = (width as f32 / W).min(avail as f32 / m.height);
        let left = (width as f32 - (W * scale).round().min(width as f32)) / 2.;
        for (i, (code, ink)) in [("5H", t.claude), ("7D", t.claude), ("cache", t.mint)]
            .into_iter()
            .enumerate()
        {
            let tap = taps[i];
            let band = (tap.3 - 2. * theme::CAPTION_LINE - S1, tap.3);
            let slot = ((tap.2 - tap.0) * scale) as u32;
            let found = ink_px(
                &pm,
                band,
                scale,
                (tap.0 * scale).max(left) as u32,
                slot,
                ink,
            );
            assert!(
                found >= 15,
                "{theme:?}: {found} {code}-coloured px in its caption"
            );
            let amber = ink_px(
                &pm,
                band,
                scale,
                (tap.0 * scale).max(left) as u32,
                slot,
                t.amber,
            );
            assert_eq!(amber, 0, "{theme:?}: {code} caption has warning amber");
        }
        // Nothing under the captions: the old legend row's band is empty of swatch colour.
        let below = (taps[0].3 + 1., taps[0].3 + NOTES_H);
        let width_px = (W * scale) as u32;
        assert_eq!(
            ink_px(&pm, below, scale, left as u32, width_px, t.claude),
            0,
            "{theme:?}: a legend row is still drawn under the captions"
        );
    }
}
