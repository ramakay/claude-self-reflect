use super::*;

#[test]
fn earlier_here_drops_noise_and_fills_spare_room_with_starter_questions() {
    let c = fresh_with_history(4);
    let text = text_rows(&c, 100, 60, Open::default()).join("\n");
    assert!(text.contains("Last time here · 1d ago"), "{text}");
    assert!(!text.contains("64f9b5b9"), "{text}");
    assert!(text.contains("2d ago · Question number 0"), "{text}");
    assert!(text.contains("✓ 3d ago · Question number 1"), "{text}");
    assert!(!text.lines().any(|l| l.starts_with("? ")), "{text}");
    assert!(!text.contains("Question number 0 ·"), "{text}");
    let after = text.split("Earlier here").nth(1).unwrap();
    assert!(after.contains("Try a question"), "{text}");
    assert_eq!(earlier_intent("you asked: x"), "x");
    assert_eq!(earlier_intent("something"), "something");
    assert_eq!(history_mark("unknown"), None);
    let png = std::env::var_os("CSR_FRESH_PNG");
    for (name, n) in [("fresh-session", 19), ("fresh-few", 4)] {
        let c = fresh_with_history(n);
        let (pm, _) = draw(&c, 1210, 1700, Theme::Dark, Open::default(), false).expect("draws");
        if let Some(dir) = &png {
            save(&format!("{}/{name}.png", dir.to_string_lossy()), &pm);
        }
    }
}

#[test]
fn a_short_panes_start_card_keeps_an_estimate_marker_with_its_numbers() {
    // The compact card drops its separate note under the legend. Exercise both figure heights
    // directly, since a standalone Usage page gives the start enough room for the full version.
    let c = start_on(drill_composition(7, 4, false), None);
    let f = fonts().unwrap();
    for theme in [Theme::Dark, Theme::Light] {
        let t = theme.tokens();
        let full = dash_plan(&f, &c, t).expect("start plan");
        let mut compact = dash_plan(&f, &c, t).expect("start plan");
        compact.fit(DashFit {
            credit: true,
            compact_rings: true,
            lean: false,
            bare: false,
        });
        assert!(dash_full_h(&compact) + 0.5 < dash_full_h(&full));
        for (plan, full) in [(&compact, false), (&full, true)] {
            let mut canvas = Canvas::dry();
            draw_dashboard(&mut canvas, &f, &c, plan, P, dash_full_h(plan), false, t);
            let d = canvas.dash.expect("start dashboard");
            assert!(d.no_reading && !d.segments.is_empty());
            let head = d.context_head.as_deref().expect("start heading");
            assert!(head.contains("est."), "{theme:?}: {head}");
            assert!(d.est_marks > 0, "{theme:?}: {head}");
            assert_eq!(d.start_note.is_some(), full, "{theme:?}: {head}");
            if !full {
                assert!(head.contains("2 unmeasured"), "{theme:?}: {head}");
            }
        }
    }
}
