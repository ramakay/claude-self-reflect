use super::*;
use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use csr_engine::companion::render::text;
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[path = "bridge_action_cases.rs"]
mod bridge_action_cases;

#[path = "bridge_folded_viewer.rs"]
mod bridge_folded_viewer;
#[path = "bridge_legend_cases.rs"]
mod bridge_legend_cases;

#[path = "bridge_model_label.rs"]
mod bridge_model_label;

struct Room {
    _home: tempfile::TempDir,
    paths: Paths,
    repo: PathBuf,
    store: BridgeStore,
    room: String,
    peer: Origin,
}

impl Room {
    fn new(peer_present: bool) -> Self {
        Self::with_node_times(peer_present, NOW - 12., NOW - 360.)
    }

    fn with_node_times(peer_present: bool, joined_at: f64, active_at: f64) -> Self {
        let (home, paths) = state_home("02-running");
        let file = paths.keep.join("usage/sess-now.json");
        let mut reading: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        reading["rateLimits"][1]["percentUsed"] = json!(10);
        write_json(&file, &reading);
        write_json(&paths.keep.join("model-limits.json"), &json!({"on":true}));
        write_json(
            &paths.keep.join("claude-usage.json"),
            &json!({
                "at":NOW-60., "scoped":[{"model":"Fable","used":8.,"resets":NOW+86400.,"of_week":4.,"allowance":50.}]
            }),
        );
        let repo = home.path().join("work");
        let mut git = Command::new("git");
        for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_"))
        {
            git.env_remove(key);
        }
        assert!(git
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        fs::write(paths.keep.join("reader"), "neon").unwrap();
        write_json(
            &paths.keep.join("neon/looks/sess-now.json"),
            &json!({"at":NOW-180., "outcome":"none"}),
        );
        write_json(
            &paths.keep.join("agy-usage.json"),
            &json!({"at":NOW-840.,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":0.39,"resets":NOW+86400.}]}]}),
        );
        scope::set_enabled(
            &paths.keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex],
        )
        .unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let store = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
        let host = Origin {
            provider: Provider::Claude,
            session: "sess-now".into(),
            worktree: worktree.clone(),
        };
        let peer = Origin {
            provider: Provider::Codex,
            session: "0a21f000-fixture-codex".into(),
            worktree,
        };
        store::explicit_join(&store, &room, &host, None, joined_at).unwrap();
        if peer_present {
            store::explicit_join(&store, &room, &peer, None, joined_at).unwrap();
            store
                .begin_turn(
                    &room,
                    &peer,
                    "earlier",
                    Some("Check the fixture"),
                    NOW - 800.,
                )
                .unwrap();
            store
                .finish_turn(
                    &room,
                    &peer,
                    "earlier",
                    Some("The fixture is ready. Both themes have readings."),
                    NOW - 500.,
                )
                .unwrap();
            store
                .begin_turn(
                    &room,
                    &peer,
                    "active",
                    Some("Build the Bridge card"),
                    active_at,
                )
                .unwrap();
        }
        Self {
            _home: home,
            paths,
            repo,
            store,
            room,
            peer,
        }
    }

    fn publish(&self, kind: ItemKind, summary: &str, addressed: bool, at: f64) {
        self.publish_from(&self.peer, kind, summary, addressed, at);
    }

    fn publish_from(
        &self,
        origin: &Origin,
        kind: ItemKind,
        summary: &str,
        addressed: bool,
        at: f64,
    ) {
        self.store
            .publish(
                PublishRequest {
                    room: self.room.clone(),
                    origin: origin.clone(),
                    kind,
                    summary: summary.into(),
                    data: if kind == ItemKind::ContextState {
                        json!({"pct":84.0})
                    } else {
                        json!({})
                    },
                    to: addressed.then(|| "sess-now".into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: summary.into(),
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                },
                Some(&self.paths.keep),
            )
            .unwrap();
    }

    fn pane(&self, rows: usize, theme: Theme) -> Pane {
        let mut a = args("main", "sess-now", 35, rows);
        a.repo = self.repo.clone();
        let mut pane = Pane::new(self.paths.clone(), &a);
        pane.theme = theme;
        pane.pixels = true;
        pane.enable_cards();
        pane
    }
}

#[path = "bridge_card_round4.rs"]
mod round4;

fn words(pane: &Pane) -> String {
    pane.instrument_metrics
        .as_ref()
        .unwrap()
        .text_runs
        .iter()
        .map(|r| r.4.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn vendor_fixture(provider: Provider) -> (Room, String, String) {
    let room = Room::new(true);
    let id = "vendor-fixture";
    let sid = format!("{}:{id}", provider.as_str());
    let viewer = Origin {
        provider,
        session: id.into(),
        worktree: room.peer.worktree.clone(),
    };
    store::explicit_join(&room.store, &room.room, &viewer, None, NOW - 5.).unwrap();
    room.store
        .publish(
            PublishRequest {
                room: room.room.clone(),
                origin: room.peer.clone(),
                kind: ItemKind::Ask,
                summary: "Review the pane".into(),
                data: json!({}),
                to: Some(id.into()),
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "pane ask".into(),
                caused_by: None,
                observed_at: NOW - 2.,
                ttl_secs: None,
            },
            Some(&room.paths.keep),
        )
        .unwrap();
    let dir = csr_engine::mirror::transcripts_dir(room.paths.db.parent().unwrap())
        .join(format!("agent-{}", provider.as_str()));
    fs::create_dir_all(&dir).unwrap();
    let row = format!(
        "{}\n",
        json!({"type":"user","timestamp":"2026-10-18T10:00:00Z","message":{"content":"Read this session only"}})
    );
    fs::write(
        dir.join(format!("{id}.jsonl.zst")),
        zstd::stream::encode_all(row.as_bytes(), 3).unwrap(),
    )
    .unwrap();
    (room, sid, row)
}

#[test]
fn arrival_advances_four_band_frames_without_building_data() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    let mut pane = room.pane(30, Theme::Dark);
    pane.frame(35, 30, NOW);
    room.publish(ItemKind::ContextState, "window", false, NOW + 1.);
    pane.frame(35, 30, NOW + 1.);
    assert!(pane.arrival_frame(NOW + 1.).is_none());
    let metrics = pane.instrument_metrics.as_ref().unwrap();
    let card = metrics
        .cards
        .iter()
        .find(|c| c.title == "Bridge overview")
        .unwrap();
    let node_row = (card.top + 66.) / metrics.height * 29.;
    let metrics_height = metrics.height;
    let before = pane.placed.clone();
    let builds = pane.data_builds;
    room.publish(ItemKind::Ask, "Please review", true, NOW + 2.);
    let mut at = NOW + 2.;
    pane.frame(35, 30, at);
    let mut previous = vec![];
    for frame in 0..4 {
        if frame > 0 {
            at += 0.1;
            assert!(pane.arrival_frame(at).is_some());
        }
        assert_eq!(pane.placed, before);
        let overlays = pane.arrival_overlays();
        let changed: Vec<_> = overlays.iter().map(|p| (p.row, p.row + p.rows)).collect();
        assert!(
            !overlays.is_empty()
                && overlays != previous
                && changed.iter().all(|&(start, end)| {
                    let extent = 24. / metrics_height * 29.;
                    start as f32 >= (node_row - extent).floor()
                        && end as f32 <= (node_row + extent).ceil()
                }),
            "{changed:?} vs node row {node_row}"
        );
        previous = overlays.to_vec();
        for (elapsed, remaining) in [(0., 100.), (0.099, 1.), (0.1, 0.)] {
            let wait = pane.arrival_wait(at + elapsed).unwrap().as_secs_f64() * 1000.;
            assert!((wait - remaining).abs() < 0.001);
        }
    }
    at += 0.1;
    assert!(pane.arrival_frame(at).is_some());
    assert!(pane.arrival_overlays().is_empty());
    assert_ne!(pane.placed, before);
    assert_eq!(pane.placed.len(), 1, "the completed picture is now visible");
    assert!(words(&pane).contains("Please review"));
    assert!(pane.arrival_frame(at).is_none());
    assert_eq!(pane.data_builds, builds + 1);
    pane.pixels = false;
    room.publish(ItemKind::Task, "Text arrival", true, NOW + 3.);
    pane.frame(35, 30, NOW + 3.);
    assert!(pane.arrival_frame(NOW + 3.).is_none());
    set_cell_override(None);
}
