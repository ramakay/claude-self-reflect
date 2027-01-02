use super::*;
use csr_engine::bridge::{
    scope,
    store::{self, BridgeStore},
};
fn press(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Default::default(),
    });
    rt.frame(0.016);
}
fn text_input(rt: &mut Runtime<State>, t: &str) {
    press(rt, Key::Text(t.into()))
}
fn open_action(rt: &mut Runtime<State>, index: usize) {
    press(rt, Key::Enter);
    for _ in 0..index {
        press(rt, Key::Down);
    }
    press(rt, Key::Enter);
}
fn live(p: &Paths) -> Runtime<State> {
    let mut a = args("main", "sess-now", 44, 40);
    a.frame = false;
    let mut pane = Pane::new(p.clone(), &a);
    pane.pixels = true;
    let mut s = State::new(pane, 44, 40, Some(NOW));
    s.set_look(theme::Look::Tide);
    let mut rt = Runtime::new(s, view, (W, H), Env::new(true, 1.));
    rt.on_key = Some(input);
    rt.frame(0.);
    rt.frame(0.016);
    text_input(&mut rt, "G");
    assert!(rt.state.pane.native_goals().2);
    rt
}
fn room_id() -> String {
    scope::resolve_room(&pane_home::repo(), Instant::now() + Duration::from_secs(5))
        .unwrap()
        .0
}
#[test]
fn convert_decision_then_change_scope_without_losing_provenance() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    isolate_room(&p);
    let room = room_id();
    let db = BridgeStore::open(&store::default_path(&p.keep)).unwrap();
    let sources = db.goal_sources(&room, "project").unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].1, "Choose release time");
    let mut r = live(&p);
    open_action(&mut r, 1);
    press(&mut r, Key::Enter);
    assert!(r.state.pane.editing_goal());
    press(&mut r, Key::Escape);
    assert!(db.goals(&room, "project", false).unwrap().is_empty());
    assert_eq!(db.goal_sources(&room, "project").unwrap(), sources);
    open_action(&mut r, 1);
    press(&mut r, Key::Enter);
    text_input(&mut r, " tomorrow");
    press(&mut r, Key::Enter);
    let list = db.goals(&room, "project", false).unwrap();
    assert_eq!(list.len(), 1);
    let g = &list[0];
    assert_eq!(g.title, "Choose release time tomorrow");
    assert!(!g.shared);
    assert!(db.goal_sources(&room, "project").unwrap().is_empty());
    open_action(&mut r, 5);
    text_input(&mut r, "/");
    press(&mut r, Key::Enter);
    assert!(r.state.pane.editing_goal());
    assert_eq!(
        db.goals(&room, "project", false).unwrap()[0].revision,
        g.revision
    );
    press(&mut r, Key::Backspace);
    text_input(&mut r, "-beta");
    press(&mut r, Key::Enter);
    assert!(db.goals(&room, "project", false).unwrap().is_empty());
    let moved = db.goals(&room, "project-beta", false).unwrap();
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0].id, g.id);
    assert_eq!(moved[0].revision, g.revision + 1);
    assert_eq!(moved[0].origin, g.origin);
    assert!(db.goal_sources(&room, "project-beta").unwrap().is_empty());
    assert!(live(&p).state.pane.native_goals().0.unwrap().is_empty());
}
