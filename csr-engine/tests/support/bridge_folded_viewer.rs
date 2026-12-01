use super::*;
use csr_engine::companion::{
    bridge_view::{load_snapshot, BridgeLane},
    png,
};

fn crowded_room() -> Room {
    let room = Room::new(true);
    let usage = room.paths.keep.join("usage/sess-now.json");
    let mut reading: Value = serde_json::from_slice(&fs::read(&usage).unwrap()).unwrap();
    reading["model"] = json!("Opus");
    write_json(&usage, &reading);
    let lead = &room.peer;
    let records = room.paths.keep.join("bridge-leads");
    fs::create_dir(&records).unwrap();
    write_json(
        &records.join(blake3::hash(room.room.as_bytes()).to_hex().as_str()),
        &json!({
            "lead": lead, "since": NOW - 60., "ended": false, "closing_note": "",
            "info": {"origin": lead, "harness": "Codex", "model": "Sol",
                     "role": "lead", "label": "Codex (Sol)"},
            "handoff": "", "pending": false, "launchers": {}
        }),
    );
    for i in 0..6 {
        let origin = Origin {
            provider: Provider::Codex,
            session: format!("fixture-worker-{i}"),
            worktree: lead.worktree.clone(),
        };
        store::explicit_join(
            &room.store,
            &room.room,
            &origin,
            None,
            NOW - 20. + f64::from(i),
        )
        .unwrap();
        let id = format!("a1100000-0000-4000-8000-{i:012}");
        let directory = room.paths.home.join(&id);
        write_json(
            &room
                .paths
                .keep
                .join("bridge-control")
                .join(&id)
                .join("state.json"),
            &json!({
                "id": id, "lane": format!("worker-{i}"), "worktree": room.repo,
                "directory": directory, "label": format!("Worker {i}"),
                "room": room.room, "lead": lead, "task_key": "fixture",
                "conversation": origin.session, "provider": "codex", "model": format!("Fixture {i}"),
                "created": NOW - 120., "pid": 0, "start": 0, "argv": "", "state": "done",
                "detail": "", "last_item": "", "grants": [], "before": [], "after": [], "attempt": 1
            }),
        );
    }
    room
}

#[test]
fn crowded_bridge_puts_the_viewer_at_the_hub_and_omits_the_marker_for_an_absent_viewer() {
    let room = crowded_room();
    let bridge = load_snapshot(&room.paths.keep, &room.repo, "sess-now", NOW).with_card(
        &room.paths,
        &room.repo,
        "sess-now",
        &Value::Null,
        &Value::Null,
        NOW,
    );
    assert_eq!(bridge.card.agent_count, 9);
    assert_eq!(bridge.card.folded_nodes, 4);
    assert_eq!(bridge.card.nodes.len(), 5);
    assert_eq!(bridge.card.nodes[0].role.as_deref(), Some("lead"));
    // The Neon reader is kept (it was the first node cut before), so four workers fold, and
    // the viewer stays last, where "+4 more" is drawn.
    assert!(bridge.card.nodes[1..3]
        .iter()
        .all(|node| node.role.as_deref() == Some("worker")));
    assert_eq!(bridge.card.nodes[3].lane, BridgeLane::Neon);
    assert!(bridge.card.nodes[4].is_self);

    set_cell_override(Some((26, 58)));
    let shots = std::env::var_os("CSR_FOLDED_VIEWER_SHOTS").map(PathBuf::from);
    for (viewer, state) in [("sess-now", "crowded"), ("absent-viewer", "absent")] {
        for (theme, palette) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
            for page in ["main", "bridge"] {
                let mut a = args(page, viewer, 35, 30);
                a.repo = room.repo.clone();
                let mut pane = Pane::new(room.paths.clone(), &a);
                pane.theme = theme;
                pane.pixels = true;
                pane.enable_cards();
                let frame = pane.frame(35, 30, NOW);
                assert_eq!(frame.len(), 30);
                let metrics = pane.instrument_metrics.as_ref().unwrap();
                let markers: Vec<_> = metrics
                    .text_runs
                    .iter()
                    .filter(|r| r.4 == "you are here")
                    .collect();
                if page == "bridge" && state == "crowded" {
                    assert_eq!(markers.len(), 1);
                    let marker = markers[0];
                    // The Codex lead is the root. The viewer is a child of it, and the marker
                    // sits under the viewer's own name. A named session draws its session
                    // name (T1.6); a name too wide for its column draws the model word alone.
                    let viewer_name = metrics.text_runs.iter().find(|r| {
                        (r.4.starts_with("Claude") || r.4.starts_with("claude-") || r.4 == "Opus")
                            && (r.0 + r.2 - marker.0 - marker.2).abs() < 12.
                            && (0. ..30.).contains(&(marker.1 - r.1))
                    });
                    assert!(
                        viewer_name.is_some(),
                        "the viewer marker must sit under the Claude viewer's name"
                    );
                    let lead_top = metrics
                        .text_runs
                        .iter()
                        // The lead's label, or its "vendor · model" line under a session name.
                        .filter(|r| {
                            r.4.starts_with("Codex (Sol)") || r.4.starts_with("Codex · Sol")
                        })
                        .map(|r| r.1)
                        .fold(f32::MAX, f32::min);
                    assert!(
                        lead_top < marker.1,
                        "the room lead is the root, above the viewer"
                    );
                } else {
                    assert!(markers.is_empty(), "the page unexpectedly marked a viewer");
                }
                // A named node reads "<name> · <label>" in Nodes and "<vendor> · <model>" in the
                // map (T1.6), so a label may end a run.
                let labels = |expected: &str| {
                    (metrics.text_runs.iter())
                        .any(|r| r.4 == expected || r.4.ends_with(&format!(" · {expected}")))
                };
                assert!(
                    labels("Codex (Sol)") || labels("(Sol)") || labels("Codex (Sol) · lead"),
                    "the Codex lead label must fit"
                );
                if state == "crowded" {
                    assert!(
                        labels("Claude Code (Opus)") || labels("(Opus)") || labels("Opus"),
                        "the Claude viewer label must fit"
                    );
                }
                if let Some(dir) = &shots {
                    fs::create_dir_all(dir).unwrap();
                    let stem = format!("{state}-{page}-{palette}-35x30");
                    let image =
                        png::compose(&frame, &pane.placed, 35, 30, (26, 58), theme).unwrap();
                    assert_eq!(image.dimensions(), (910, 1740));
                    image.save(dir.join(format!("{stem}.png"))).unwrap();
                    let mut text_pane = Pane::new(room.paths.clone(), &a);
                    text_pane.theme = theme;
                    text_pane.pixels = false;
                    let lines: Vec<_> = text_pane
                        .frame(35, 30, NOW)
                        .iter()
                        .map(|line| text::plain(line))
                        .collect();
                    fs::write(
                        dir.join(format!("{stem}.frame.txt")),
                        lines.join("\n") + "\n",
                    )
                    .unwrap();
                }
            }
        }
    }
    set_cell_override(None);
}
