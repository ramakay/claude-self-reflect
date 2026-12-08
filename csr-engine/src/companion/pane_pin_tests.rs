use super::*;
use crate::companion::render::instrument::Composition;

#[test]
fn equal_observation_lines_keep_the_second_turn_after_an_insertion() {
    let (_home, mut pane) = tests::quiet_pane();
    let mut c = card();
    let item = |turn| json!({"line":"same line", "evidence":format!("Turn {turn}: evidence")});
    c.confusing = vec![item(3), item(7)];
    pane.instrument_frame(&c, 40, 30);
    assert!(pane.open_observation(ObsCard::Confusing, 1));
    pane.instrument_frame(&c, 40, 30);
    c.confusing.insert(0, json!({"line":"new line"}));
    pane.instrument_frame(&c, 40, 30);
    pane.key("c");
    let copy = pane.take_copy().unwrap();
    assert!(copy.contains("Turn 7"), "{copy}");
    c.confusing.remove(2);
    pane.instrument_frame(&c, 40, 30);
    pane.key("c");
    assert_eq!(pane.take_copy().as_deref(), Some(copy.as_str()));
}

fn card() -> Composition {
    Composition::build(&Value::Null, &json!({"id":"sess-x"}), 1000.)
}

#[test]
fn empty_bridge_snapshot_keeps_the_popup_until_live_content_returns() {
    let (_home, mut pane) = tests::quiet_pane();
    let mut c = card();
    let item = json!({"id":"fixture", "copy":"first reading", "headline":"first reading"});
    c.bridge_items.push(item.clone());
    pane.instrument_frame(&c, 40, 30);
    assert!(pane.open_observation(ObsCard::Bridge, 0));
    pane.instrument_frame(&c, 40, 30);
    pane.key("c");
    assert_eq!(pane.take_copy().as_deref(), Some("first reading"));
    let popup = pane.popup.as_mut().unwrap();
    popup.scroll = 3;
    popup.note = Some(("Draft ready", true));
    c.bridge_items.clear();
    pane.instrument_frame(&c, 40, 30);
    let popup = pane
        .popup
        .as_ref()
        .expect("popup survives an empty snapshot");
    assert!(popup.copied);
    assert_eq!(popup.scroll, 3);
    assert_eq!(popup.note, Some(("Draft ready", true)));
    pane.key("c");
    assert_eq!(pane.take_copy().as_deref(), Some("first reading"));
    c.bridge_items.push(item);
    c.bridge_items[0]["copy"] = json!("updated reading");
    pane.instrument_frame(&c, 40, 30);
    pane.key("c");
    assert_eq!(pane.take_copy().as_deref(), Some("updated reading"));
}

#[test]
fn reworded_observation_keeps_the_open_draft() {
    let (_home, mut pane) = tests::quiet_pane();
    let mut c = card();
    c.confusing = vec![json!({"line":"original wording", "send":"original draft"})];
    pane.instrument_frame(&c, 40, 30);
    assert!(pane.open_observation(ObsCard::Confusing, 0));
    pane.instrument_frame(&c, 40, 30);
    let send = pane.popup_send.clone().expect("draft");
    c.confusing[0] = json!({"line":"reworded", "send":"other draft"});
    pane.instrument_frame(&c, 40, 30);
    assert_eq!(pane.popup_send.as_deref(), Some(send.as_str()));
    pane.key("c");
    assert_eq!(pane.take_copy().as_deref(), Some("original draft"));
}
