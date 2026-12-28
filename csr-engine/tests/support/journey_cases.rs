use super::*;

#[test]
fn folded_title_opens_the_selected_card_and_restores_it_after_detail() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    let (mut base, mut rt) = pair(&p, 44, 30, false);
    let home = base.acts.clone();
    let row = base.act_row("instrument:stack").expect("folded cards");
    let span = home[&row]["stack"]
        .as_array()
        .unwrap()
        .iter()
        .find(|span| span[2] == 1)
        .expect("Should be title");
    let col = (span[0].as_u64().unwrap() + span[1].as_u64().unwrap()) as usize / 2;
    click(&mut base, &mut rt, row, col);
    assert_eq!(base.instrument_open.stack, Some(1));
    let expanded = base.hit_rows();
    let item = base.act_row("observe:1:0").expect("expanded observation");
    click(&mut base, &mut rt, item, 12);
    assert_eq!(base.click_target(0, 0)["popup"], true);
    key(&mut base, &mut rt, "escape");
    assert_eq!(base.instrument_open.stack, Some(1));
    assert_eq!(base.hit_rows(), expanded);
    key(&mut base, &mut rt, "n");
    assert_ne!(base.instrument_open.stack, Some(1));
    key(&mut base, &mut rt, "e");
    assert_eq!(base.acts, home);
}

#[test]
fn digits_and_tab_walk_review_items_without_answering_a_dream() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("08b-nothing");
    let file = p.keep.join("dreams.jsonl");
    let record = json!({"kind":"look","session":"sess-now","at":NOW-5.,"outcome":"none",
        "confusing_claude":[{"line":"Wrong folder selected.","evidence":"Turn 2: use the source tree"},
            {"line":"Skipped the review.","evidence":"Turn 9: review the patch"}],
        "should_be":[{"kind":"skill","line":"Verify the report.","evidence":"Turn 15: inspect the totals"}]});
    std::fs::write(&file, format!("{record}\n")).unwrap();
    let (mut base, mut rt) = pair(&p, 44, 38, true);
    let home = base.hit_rows();
    key(&mut base, &mut rt, "2");
    assert!(base.ui_mark().contains("Skipped the review."));
    for (shift, expected) in [(false, "Verify the report."), (true, "Skipped the review.")] {
        let mut ev = KeyEvent {
            key: Key::Tab,
            mods: Default::default(),
        };
        ev.mods.shift = shift;
        rt.key(ev);
        rt.frame(0.016);
        assert!(base.key(if shift { "shift+tab" } else { "tab" }));
        let lines = base.frame(44, 38, NOW);
        compare(&base, &rt.state, &lines, "modal tab");
        assert!(base.ui_mark().contains(expected));
    }
    key(&mut base, &mut rt, "1");
    assert!(base.ui_mark().contains("Wrong folder selected."));
    click(&mut base, &mut rt, 2, 8);
    assert_eq!(base.click_target(0, 0)["popup"], false);
    assert_eq!(base.hit_rows(), home);
    assert!(rt.state.pane.answered.is_none());
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        format!("{record}\n")
    );
}

#[test]
fn threads_page_keys_scroll_and_return_to_the_same_rows() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    let dreams: Vec<_> = (0..48)
        .map(|i| {
            json!({"id":format!("timeline-{i}"),
        "line":format!("What if we checked item {i}?"),"confidence":0.8})
        })
        .collect();
    let log = json!({"kind":"batch","session":"sess-now","at":NOW-20.,"dreams":dreams});
    std::fs::write(p.keep.join("dreams.jsonl"), format!("{log}\n")).unwrap();
    let (mut base, mut rt) = pair(&p, 44, 30, false);
    key(&mut base, &mut rt, "t");
    let top = words(&base);
    for (dy, step, expected) in [(-40., 2, 2), (40., -2, 0)] {
        rt.wheel_event(WheelEvent::new(0., dy).at(125., TOP + 110.));
        rt.frame(0.016);
        base.scroll(step);
        let lines = base.frame(44, 30, NOW);
        compare(&base, &rt.state, &lines, "wheel");
        assert_eq!(base.instrument_open.scroll, expected);
    }
    for (event, step, expected) in [
        (Key::PageDown, 8, 8),
        (Key::PageUp, -8, 0),
        (Key::PageUp, -8, 0),
    ] {
        rt.key(KeyEvent {
            key: event,
            mods: Default::default(),
        });
        rt.frame(0.016);
        base.scroll(step);
        let lines = base.frame(44, 30, NOW);
        compare(&base, &rt.state, &lines, "thread paging");
        assert_eq!(base.instrument_open.scroll, expected);
        assert_eq!(words(&base) == top, expected == 0);
    }
    key(&mut base, &mut rt, "escape");
    assert_eq!(rt.state.active(), 0);
}
#[test]
fn pulse_scroll_preserves_navigation_and_summary_routes() {
    use pane_home::{args, state_home, NOW};
    use rune::{Env, Runtime};
    kitty::set_cell_override(Some((22, 40)));
    for (w, h) in [(484., 964.), (396., 804.), (330., 745.)] {
        let (_home, p) = state_home("02-running");
        let (cols, rows) = grid(w, h);
        let mut pane = Pane::new(p, &args("main", "sess-now", cols, rows));
        pane.pixels = true;
        pane.enable_cards();
        let mut s = State::new(pane, cols, rows, Some(NOW));
        s.set_look(theme::Look::Pulse);
        let mut r = Runtime::new(s, super::super::view, (w, h), Env::new(false, 1.));
        for _ in 0..4 {
            r.frame(0.016);
        }
        let before = r.scroll_offset_f64("pulse-home").unwrap().1;
        for _ in 0..3 {
            r.wheel_event(WheelEvent::new(0., -50.).at(145., 360.));
            r.frame(0.016);
        }
        for _ in 0..8 {
            r.frame(0.016);
        }
        assert!(
            r.scroll_offset_f64("pulse-home").unwrap().1 > before,
            "scroll missing at {w}"
        );
        assert_eq!(r.state.active(), 0);
        assert!(r.state.pane.answered.is_none());
        let press = |r: &mut Runtime<State>, x: f32, y: f32| {
            r.pointer_down(x, y);
            r.frame(0.016);
            r.pointer_up(x, y);
            for _ in 0..4 {
                r.frame(0.016);
            }
        };
        press(&mut r, w * 0.5, 65.);
        assert_eq!(r.state.active(), 4, "quota chip");
        let usage_top = if r.state.visual.is_some() { 268. } else { 187. };
        assert_eq!(
            r.state.rows,
            grid(w, h - usage_top - 72. + TOP).1,
            "stale usage layout"
        );
        press(&mut r, 16. + (w - 32.) / 12., h - 32.);
        assert_eq!(r.state.active(), 0, "dock");
        assert_eq!(
            r.state.rows,
            grid(w, (w * 1.65).clamp(620., 1080.).max(h - 187. - 72.) + TOP).1,
            "home should return to full size"
        );
        press(&mut r, w - 47., 65.);
        assert_eq!(r.state.active(), 5, "bridge chip");
        assert!(r.state.pane.answered.is_none());
    }
}

#[test]
fn stable_observation_survives_due_refresh_only() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    let (cols, rows) = grid(W, H);
    let mut pane = Pane::new(p, &args("main", "sess-now", cols, rows));
    pane.pixels = true;
    pane.enable_cards();
    let mut s = State::new(pane, cols, rows, Some(NOW));
    s.set_look(theme::Look::Pulse);
    let mut rt = Runtime::new(s, super::super::view, (W, H), Env::new(false, 1.));
    rt.on_key = Some(input);
    for _ in 0..4 {
        rt.frame(0.016);
    }
    let target = "observe:0:0";
    if rt.state.pane.act_row(target).is_none() {
        rt.key(KeyEvent {
            key: Key::Text("e".into()),
            mods: Default::default(),
        });
        for _ in 0..4 {
            rt.frame(0.016);
        }
    }
    let row = rt
        .state
        .pane
        .act_row(target)
        .expect("What confused the agent");
    let [left, top, width, height] = rt
        .elements()
        .iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some("csr-page"))
        .unwrap()
        .rect;
    let x = left + width * 0.4;
    let y = top + height * (row as f32 + 0.5) / rt.state.rows as f32;
    assert!(
        (97.0..H - 72.).contains(&y),
        "observation outside the Pulse feed"
    );
    // Try the rejected release first so both trials use the same card and position.
    for reason in ["refresh", "due"] {
        assert_eq!(rt.state.pane.click_target(row, 12)["popup"], false);
        rt.pointer_down(x, y);
        rt.frame(0.016);
        rt.state.draw(reason);
        rt.invalidate();
        rt.frame(0.016);
        assert_eq!(
            rt.state.pane.hit_rows().get(&row).map(String::as_str),
            Some(target)
        );
        rt.pointer_up(x, y);
        rt.frame(0.016);
        assert_eq!(
            rt.state.pane.click_target(row, 12)["popup"],
            reason == "due",
            "{reason}"
        );
    }
    assert!(rt
        .state
        .pane
        .ui_mark()
        .contains("Misread which pane should change."));
}
