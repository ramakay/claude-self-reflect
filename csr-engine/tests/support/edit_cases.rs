use super::*;
use csr_engine::bridge::{
    goals::store::{Feedback, Proposal},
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
fn keyboard_dispatch_respects_modal_quit_and_typing() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    let (mut b, mut r) = pair(&p, 44, 38, false);
    text_input(&mut r, "V");
    assert!(b.key("v"));
    let lines = b.frame(44, 38, NOW);
    compare(&b, &r.state, &lines, "shift V");
    key(&mut b, &mut r, "escape");
    key(&mut b, &mut r, "T");
    assert_eq!(r.state.pane.click_target(0, 0)["popup"], true);
    r.state.last_key = Some(Instant::now());
    text_input(&mut r, "q");
    assert_eq!(r.state.pane.click_target(0, 0)["popup"], true);
    r.state.last_key = None;
    text_input(&mut r, "Q");
    assert!(b.key("q"));
    let lines = b.frame(44, 38, NOW);
    compare(&b, &r.state, &lines, "modal quit");
    assert_eq!(r.state.pane.click_target(0, 0)["popup"], false);
    let mut ev = KeyEvent {
        key: Key::Text("c".into()),
        mods: Default::default(),
    };
    assert!(!interrupt(&ev));
    ev.mods.ctrl = true;
    assert!(interrupt(&ev));
    ev.key = Key::Command('c');
    assert!(interrupt(&ev));
    ev.mods.ctrl = false;
    ev.mods.cmd = true;
    assert!(!interrupt(&ev));
}
#[test]
fn declare_correct_check_reopen_then_reject_in_private_store() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    isolate_room(&p);
    let room = room_id();
    let path = store::default_path(&p.keep);
    let list = || {
        BridgeStore::open_read_only(&path)
            .unwrap()
            .goals(&room, "project", false)
            .unwrap()
    };
    let mut r = live(&p);
    open_action(&mut r, 0);
    assert!(r.state.pane.editing_goal());
    text_input(&mut r, "qGB रेखा ✅z");
    press(&mut r, Key::Backspace);
    text_input(&mut r, "bad\npaste");
    press(&mut r, Key::Enter);
    let after = list();
    assert_eq!(after.len(), 1);
    let g = &after[0];
    assert_eq!(g.title, "qGB रेखा ✅");
    assert!(g.shared);
    assert_eq!(g.feedback, "accepted");
    assert_eq!(r.state.look, theme::Look::Tide);
    open_action(&mut r, 1);
    text_input(&mut r, " ignored");
    press(&mut r, Key::Escape);
    assert_eq!(list()[0].revision, g.revision);
    open_action(&mut r, 1);
    text_input(&mut r, " revised");
    press(&mut r, Key::Enter);
    assert_eq!(list()[0].title, "qGB रेखा ✅ revised");
    open_action(&mut r, 3);
    text_input(&mut r, "match all items");
    press(&mut r, Key::Enter);
    drop(r);
    let mut r = live(&p);
    let fresh = list();
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].id, g.id);
    assert_eq!(fresh[0].revision, g.revision + 2);
    assert_eq!(fresh[0].criterion, "match all items");
    assert_eq!(
        r.state.pane.native_goals().0.unwrap()[0].criterion,
        "match all items"
    );
    open_action(&mut r, 2);
    assert!(list().is_empty());
    drop(r);
    assert!(live(&p).state.pane.native_goals().0.unwrap().is_empty());
}
#[test]
fn stale_revision_cannot_overwrite_other_editor() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    isolate_room(&p);
    let room = room_id();
    let db = BridgeStore::open(&store::default_path(&p.keep)).unwrap();
    let goal = db
        .propose_goal(
            &room,
            &Proposal {
                scope: "project",
                title: "Initial",
                actor: "Charter",
                origin: "Test",
                alias: "one",
                shared: false,
                candidate: true,
                criterion: "",
            },
        )
        .unwrap();
    let mut r = live(&p);
    open_action(&mut r, 1);
    assert!(r.state.pane.editing_goal());
    text_input(&mut r, " local");
    let winner = db
        .goal_feedback(
            &room,
            goal.id,
            goal.revision,
            Feedback::Correct {
                title: Some("Other editor"),
                criterion: None,
                scope: None,
            },
        )
        .unwrap();
    press(&mut r, Key::Enter);
    let all = db.goals(&room, "project", false).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].revision, winner.revision);
    assert_eq!(all[0].title, "Other editor");
    assert!(r.state.pane.editing_goal());
    press(&mut r, Key::Escape);
    open_action(&mut r, 0);
    assert_eq!(
        db.goals(&room, "project", false).unwrap()[0].feedback,
        "accepted"
    );
    open_action(&mut r, 3);
    assert_eq!(db.goals(&room, "project", true).unwrap().len(), 1);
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
#[test]
fn unicode_limit_and_literal_commands_never_submit_the_editor() {
    kitty::set_cell_override(Some((22, 40)));
    let (_home, p) = state_home("02-running");
    isolate_room(&p);
    let room = room_id();
    let db = BridgeStore::open(&store::default_path(&p.keep)).unwrap();
    let mut r = live(&p);
    open_action(&mut r, 0);
    text_input(&mut r, "enter");
    text_input(&mut r, "escape");
    text_input(&mut r, "backspace");
    let prefix = format!("enterescapebackspace{}", "x".repeat(216));
    assert_eq!(prefix.len(), 236);
    text_input(&mut r, &"x".repeat(216));
    text_input(&mut r, "🦉q");
    assert!(r.state.pane.editing_goal());
    assert!(db.goals(&room, "project", false).unwrap().is_empty());
    press(&mut r, Key::Backspace);
    text_input(&mut r, "界🦉");
    text_input(&mut r, "!");
    press(&mut r, Key::Enter);
    let list = db.goals(&room, "project", false).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].title, format!("{prefix}界!"));
}
