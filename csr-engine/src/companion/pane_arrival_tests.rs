use super::*;
use crate::companion::{
    bridge_view::BridgeNode,
    cli::PaneArgs,
    paths::Paths,
    render::{instrument::LAYOUT_WIDTH, kitty},
};
use clap::Parser;
use image::RgbaImage;
use serde_json::{json, Value};

const SIZE: (usize, usize) = (35, 30);
const CELL: (u32, u32) = (16, 34);

fn fixture() -> Composition {
    let mut c = Composition::build(&Value::Null, &json!({"id": "viewer"}), 1000.);
    c.bridge.enabled = true;
    c.bridge.card.agent_count = 4;
    // Put the hub in the middle of the source order so peers have to skip it.
    c.bridge.card.nodes = [
        BridgeLane::Codex,
        BridgeLane::Claude,
        BridgeLane::Agy,
        BridgeLane::Neon,
    ]
    .into_iter()
    .zip(["Codex", "Claude", "AGY", "Neon"])
    .map(|(lane, name)| BridgeNode {
        lane,
        name: name.into(),
        is_self: lane == BridgeLane::Claude,
        sessions: vec![name.into()],
        ..BridgeNode::default()
    })
    .collect();
    // The Bridge map resolves its hub from the enrolled session ID.
    let mut card = serde_json::to_value(&c.bridge.card).unwrap();
    card["room_viewer"] = json!("Claude");
    c.bridge.card = serde_json::from_value(card).unwrap();
    c
}

/// Two sessions of one vendor are two nodes. Compared with the first of its lane, the second
/// looked new at every draw, and a flash started each second in a room where nothing happened.
#[test]
fn two_sessions_of_one_vendor_ring_only_for_a_new_event() {
    let mut c = fixture();
    let codex = |name: &str, event: &str| BridgeNode {
        lane: BridgeLane::Codex,
        name: name.into(),
        sessions: vec![name.into()],
        event_id: Some(event.into()),
        ..BridgeNode::default()
    };
    c.bridge.card.nodes[0] = codex("Codex", "turn:1:1");
    c.bridge.card.nodes.insert(1, codex("Codex 2", "turn:2:1"));
    let scene = Scene {
        bridge: c.bridge.clone(),
        top: 0.,
        height: 1000.,
        size: SIZE,
        cell: CELL,
        theme: Theme::Dark,
        page: true,
        branch_mode: children::BranchMode::Full,
        left: 0.,
        width: 1.,
    };
    let rung = |bridge: &BridgeSnapshot| {
        let mut events = Events::default();
        events.observe(&scene, bridge);
        events.lanes.len()
    };
    assert_eq!(rung(&c.bridge), 0, "nothing happened");
    let mut next = c.bridge.clone();
    next.card.nodes[1].event_id = Some("turn:2:2".into());
    assert_eq!(rung(&next), 1, "the second session's turn moved");
    let mut joined = c.bridge.clone();
    joined.card.nodes.push(codex("Codex 3", "turn:3:1"));
    assert_eq!(rung(&joined), 1, "a third session came with a turn");
    let mut neon = c.bridge.clone();
    let read = neon.card.nodes.last_mut().unwrap();
    read.sessions = vec!["another look".into()];
    assert_eq!(
        rung(&neon),
        0,
        "Neon is one node, whichever sessions it reads"
    );
}

#[test]
fn click_during_arrival_opens_the_observation_in_the_displayed_picture() {
    use crate::companion::render::observation::ObsCard;
    let (_home, mut pane) = super::super::tests::quiet_pane();
    kitty::set_cell_override(Some(CELL));
    pane.pixels = true;
    pane.cards = true;
    let mut c = fixture();
    c.confusing = vec![json!({"line": "original observation"})];
    pane.bridge_frame(&c, None, 35, 90);
    let row = pane
        .act_row("observe:0:0")
        .expect("original observation row");
    let picture = pane.placed.clone();
    c.now += 1.;
    c.bridge.card.nodes[0].event_id = Some("new-event".into());
    c.confusing.insert(0, json!({"line": "new neighbour"}));
    pane.bridge_frame(&c, None, 35, 90);
    assert!(!pane.arrival_overlays().is_empty());
    assert!(
        pane.placed == picture,
        "arrival keeps the displayed picture"
    );
    assert!(pane.click(row, 2, c.now));
    let opened = pane.popup.unwrap();
    assert!(
        opened.card == ObsCard::Confusing,
        "click opens the observation card"
    );
    assert!(
        opened.line == "original observation",
        "click opens the displayed row"
    );
    kitty::set_cell_override(None);
}

#[cfg(feature = "rune-native")]
#[test]
fn native_navigation_reuses_only_the_current_session_and_grid() {
    let (_home, mut pane) = super::super::tests::quiet_pane();
    pane.enable_native();
    crate::bridge::scope::set_enabled(
        &pane.paths.keep,
        true,
        "test",
        &[crate::bridge::item::Provider::Codex],
    )
    .unwrap();
    pane.native_navigation = Some((pane.sid.clone(), pane.root.clone(), (35, 90), fixture()));
    let reads = pane.data_builds;
    let queries = pane.queries();
    pane.instrument_open.bridge = true;
    assert!(pane.native_navigation_frame(35, 90).is_some());
    assert!(pane.instrument_open.bridge);
    assert_eq!(pane.data_builds, reads);
    assert_eq!(pane.queries(), queries);
    assert!(pane.native_navigation_frame(36, 90).is_none());
    pane.sid.push_str("-new");
    assert!(pane.native_navigation_frame(35, 90).is_none());
}

#[test]
fn landing_without_scene_metrics_draws_the_destination_and_installs_its_offer() {
    let (_home, mut pane) = super::super::tests::quiet_pane();
    kitty::set_cell_override(Some(CELL));
    pane.pixels = true;
    pane.cards = true;
    let mut c = fixture();
    pane.bridge_frame(&c, None, 35, 90);
    c.now += 1.;
    c.bridge.card.nodes[0].event_id = Some("new-event".into());
    pane.bridge_frame(&c, None, 35, 90);
    for _ in 0..3 {
        c.now += PERIOD * 2.;
        pane.arrival_frame(c.now).expect("scheduled flash frame");
    }
    assert!(pane.arrival.flight.is_some(), "flight is ready to land");

    // Lose the metrics after the last flash, before the landing redraw.
    pane.instrument_metrics = None;
    c.now += PERIOD * 2.;
    c.confusing = vec![json!({"line":"destination observation"})];
    let offer = crate::bridge::offer::HandoffOffer {
        source_label: "Fable".into(),
        source_used_pct: 95.,
        target_provider: crate::bridge::item::Provider::Codex,
        target_label: "Codex".into(),
        target_used_pct: 20.,
        task: None,
        action: "Send to Codex".into(),
        summary: "Handoff ready".into(),
    };
    let drawn = pane.bridge_frame(&c, Some(offer.clone()), 35, 90);
    assert!(!drawn.is_empty(), "landing draws a frame");
    assert!(pane.arrival.flight.is_none(), "flight finished");
    assert!(pane.arrival.scene.is_some(), "landing restored the scene");
    assert!(
        pane.act_row("observe:0:0").is_some(),
        "destination row is active"
    );
    assert!(
        pane.bridge_offer == Some(offer),
        "destination offer is active"
    );
    kitty::set_cell_override(None);
}

fn pixels(placement: &Placement) -> RgbaImage {
    image::load_from_memory(&placement.png)
        .unwrap()
        .into_rgba8()
}

fn center(sprite: &Placement) -> (f32, f32) {
    let mut weight = 0.;
    let mut xsum = 0.;
    let mut ysum = 0.;
    for (x, y, px) in pixels(sprite).enumerate_pixels() {
        let alpha = f32::from(px[3]);
        weight += alpha;
        xsum += alpha * (x as f32 + 0.5);
        ysum += alpha * (y as f32 + 0.5);
    }
    assert!(weight > 0.);
    (
        sprite.col as f32 * CELL.0 as f32 + xsum / weight,
        sprite.row as f32 * CELL.1 as f32 + ysum / weight,
    )
}

#[test]
fn arrival_rings_center_on_all_four_icons() {
    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        pane: PaneArgs,
    }
    kitty::set_cell_override(Some(CELL));
    let home = tempfile::tempdir().unwrap();
    let args = Args::parse_from(["csr-engine", "--frame", "--sid", "viewer"]).pane;
    let mut pane = Pane::new(Paths::new(home.path().to_owned()), &args);
    pane.view = "main".into();
    pane.pixels = true;
    pane.cards = true;
    let c = fixture();
    let incoming = BridgeRow {
        prompt_item: None,
        id: "new-ask".into(),
        room: "fixture".into(),
        origin_session: "Codex".into(),
        origin_label: "Codex".into(),
        kind: "ask".into(),
        headline: "Review the node map".into(),
        caption: String::new(),
        threaded_reply: false,
        has_body: false,
        body_kind: None,
        body_bytes: 0,
        observed_at: c.now,
    };
    let mut errors = Vec::new();
    for theme in [Theme::Dark, Theme::Light] {
        pane.theme = theme;
        pane.instrument_open.bridge = false;
        pane.instrument_frame(&c, SIZE.0, SIZE.1);
        let home_hits = pane
            .instrument_metrics
            .as_ref()
            .unwrap()
            .bridge_node_hits
            .clone();
        assert_eq!(home_hits.len(), 4);
        let left = home_hits[0].0;
        let width = home_hits[0].2 * 4.;
        for page in [false, true] {
            pane.instrument_open.bridge = page;
            pane.instrument_frame(&c, SIZE.0, SIZE.1);
            let scene = pane.current_scene(c.bridge.clone(), SIZE, page).unwrap();
            let base = &pane.placed[0];
            let (pixel_width, pixel_height) = pixels(base).dimensions();
            let scale = (pixel_width as f32 / LAYOUT_WIDTH).min(pixel_height as f32 / scene.height);
            let sx = scene.width * pixel_width as f32 / LAYOUT_WIDTH;
            let sy = (scene.height * scale).round() / scene.height;
            let expected = if page {
                let peer_x = |column: f32| left + width / 3. * (column + 0.5);
                // Bridge page title + map inset. The peer rail sits below the hub.
                vec![
                    (peer_x(0.), scene.top + 162.),
                    (left + width / 2., scene.top + 80.),
                    (peer_x(1.), scene.top + 162.),
                    (peer_x(2.), scene.top + 162.),
                ]
            } else {
                home_hits
                    .iter()
                    .map(|&(x, y, w, _)| (x + w / 2., y + 22.))
                    .collect()
            };
            let [start, hub] = [expected[0], expected[1]];
            let bus = if page { scene.top + 132. } else { start.1 };
            let waypoints = [start, (start.0, bus), (hub.0, bus), hub];
            for ((x, y), (expected_x, expected_y)) in
                scene.route(&incoming).unwrap().into_iter().zip(waypoints)
            {
                assert!((x - expected_x).abs() <= 0.5 && (y - expected_y).abs() <= 0.5);
            }
            pane.arrival = Arrival::default();
            pane.arrival.pending.incoming = Some(incoming.clone());
            pane.arrival.pending.lanes = c.bridge.card.nodes.iter().map(|n| n.lane).collect();
            pane.start_flash(&scene, c.now);
            let flight = pane.arrival.flight.as_mut().unwrap();
            assert!(flight.advance(c.now));
            assert_eq!(flight.overlays.len(), 5);
            for (sprite, (x, y)) in flight.overlays.iter().zip(expected) {
                let (actual_x, actual_y) = center(sprite);
                let actual = (
                    (actual_x - scene.left * pixel_width as f32) / sx,
                    actual_y / sy,
                );
                if (actual.0 - x).abs() > 0.5 || (actual.1 - y).abs() > 0.5 {
                    errors.push(format!(
                        "{theme:?} page={page}: ring {actual:?}, icon ({x}, {y})"
                    ));
                }
            }
            if let Some(dest) = std::env::var_os("CSR_VIEW1_A1_PNG") {
                assert!(flight.advance(c.now + PERIOD));
                let mut frame = pixels(&flight.base[0]);
                for sprite in &flight.overlays {
                    image::imageops::overlay(
                        &mut frame,
                        &pixels(sprite),
                        (sprite.col * CELL.0 as usize) as i64,
                        (sprite.row * CELL.1 as usize) as i64,
                    );
                }
                let view = if page { "bridge" } else { "home" };
                let path = std::path::PathBuf::from(dest)
                    .join(format!("{view}-{theme:?}.png").to_lowercase());
                frame.save(path).unwrap();
            }
        }
    }
    kitty::set_cell_override(None);
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}
