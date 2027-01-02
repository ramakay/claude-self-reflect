use super::*;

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
