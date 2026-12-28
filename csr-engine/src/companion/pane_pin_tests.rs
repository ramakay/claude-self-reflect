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
    assert!(copy.contains("Turn 7"), "copy cites the second observation");
    c.confusing.remove(2);
    pane.instrument_frame(&c, 40, 30);
    pane.key("c");
    assert!(
        pane.take_copy().as_deref() == Some(copy.as_str()),
        "removed observation keeps its evidence"
    );
}

fn card() -> Composition {
    Composition::build(&Value::Null, &json!({"id":"sess-x"}), 1000.)
}

#[test]
fn removing_an_observation_keeps_its_evidence_when_a_sibling_cites_the_same_turn() {
    let (_home, mut pane) = tests::quiet_pane();
    pane.pixels = false;
    let mut c = card();
    c.confusing = vec![
        json!({"line":"same line", "evidence":"Turn 7: missing invoice", "send":"first draft"}),
        json!({"line":"same line", "evidence":"Turn 7: stale receipt", "send":"second draft"}),
    ];
    pane.instrument_frame(&c, 60, 40);
    assert!(pane.open_observation(ObsCard::Confusing, 1));
    let opened = pane.instrument_frame(&c, 60, 40);
    assert!(
        opened.iter().any(|row| row.contains("stale receipt")),
        "opened popup shows the second quote"
    );

    c.confusing.pop();
    let pinned = pane.instrument_frame(&c, 60, 40);
    assert!(
        pinned.iter().any(|row| row.contains("stale receipt")),
        "surviving sibling must not replace the opened evidence"
    );
    pane.key("c");
    assert!(
        pane.take_copy().as_deref() == Some("second draft"),
        "copy stays with the removed observation"
    );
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
    assert!(
        pane.take_copy().as_deref() == Some("first reading"),
        "copy uses the open Bridge item"
    );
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
    assert!(popup.scroll == 3, "popup keeps its scroll position");
    assert!(
        popup.note == Some(("Draft ready", true)),
        "popup keeps its note"
    );
    pane.key("c");
    assert!(
        pane.take_copy().as_deref() == Some("first reading"),
        "empty snapshot keeps the previous copy"
    );
    c.bridge_items.push(item);
    c.bridge_items[0]["copy"] = json!("updated reading");
    pane.instrument_frame(&c, 40, 30);
    pane.key("c");
    assert!(
        pane.take_copy().as_deref() == Some("updated reading"),
        "copy follows the restored Bridge item"
    );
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
    assert!(
        pane.popup_send.as_deref() == Some(send.as_str()),
        "reworded observation keeps its draft"
    );
    pane.key("c");
    assert!(
        pane.take_copy().as_deref() == Some("original draft"),
        "copy keeps the original draft"
    );
}

#[test]
fn team_sheet_drops_pinned_invitation_when_live_item_disappears() {
    let (_home, mut pane) = tests::quiet_pane();
    let mut c = card();
    c.bridge_items = vec![json!({
        "id":bridge_view::TEAM_ID, "kind":"team", "team":[],
        "copy":"old room invitation",
        "invitation":{"room":"old","folder":"/fixture","name":"old","contact":"sess-x"}
    })];
    pane.popup_frame(&c);
    assert!(pane.open_observation(ObsCard::Bridge, 0));
    pane.popup_frame(&c);
    assert!(pane.popup_copy.is_some());
    c.bridge_items.clear();
    assert!(pane.popup_frame(&c).1.is_none());
    assert!(pane.popup.is_none());
    assert!(pane.popup_copy.is_none());
    assert!(pane.pinned_items.is_empty());
}

#[test]
fn team_copy_rechecks_live_invitation_before_next_frame() {
    let (_home, mut pane) = tests::quiet_pane();
    let mut c = card();
    c.bridge_items = vec![json!({
        "id":bridge_view::TEAM_ID, "kind":"team", "team":[],
        "copy":"old room invitation",
        "invitation":{"room":"old","folder":"/fixture","name":"old","contact":"sess-x"}
    })];
    pane.popup_frame(&c);
    assert!(pane.open_observation(ObsCard::Bridge, 0));
    pane.popup_frame(&c);
    assert!(pane.popup_copy.is_some());
    // The actual bridge is disabled in this isolated pane; the previous frame
    // alone is insufficient authority to copy the invitation.
    assert!(pane.popup_key("c"));
    assert!(pane.take_copy().is_none());
    assert!(pane.popup.is_none());
}
