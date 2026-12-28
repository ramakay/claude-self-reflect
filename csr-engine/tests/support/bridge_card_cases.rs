use super::*;
use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use csr_engine::companion::render::{kitty, text};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[path = "bridge_action_cases.rs"]
mod bridge_action_cases;
#[path = "bridge_flash_cases.rs"]
mod bridge_flash_cases;
#[path = "bridge_folded_viewer.rs"]
mod bridge_folded_viewer;
#[path = "bridge_legend_cases.rs"]
mod bridge_legend_cases;
#[path = "bridge_meter_overlap.rs"]
mod bridge_meter_overlap;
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

    fn earlier_edits(&self) {
        for (key, at) in [("first edit", NOW - 700.), ("second edit", NOW - 600.)] {
            self.store
                .publish_in_turn(
                    PublishRequest {
                        room: self.room.clone(),
                        origin: self.peer.clone(),
                        kind: ItemKind::FileChanged,
                        summary: "Edited bridge_card.rs".into(),
                        data: json!({"path":"render/bridge_card.rs"}),
                        to: None,
                        body: Some((
                            csr_engine::bridge::item::BodyKind::Diff,
                            "@@ -1 +1 @@\n-previous\n+updated".into(),
                        )),
                        enforce_body_cap: true,
                        trust: Trust::Observed,
                        event_key: key.into(),
                        caused_by: None,
                        observed_at: at,
                        ttl_secs: None,
                    },
                    Some(&self.paths.keep),
                    "earlier",
                )
                .unwrap();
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
#[path = "bridge_card_round6.rs"]
mod round6;

fn home_bridge_words(pane: &Pane) -> String {
    let m = pane.instrument_metrics.as_ref().unwrap();
    let card = m
        .cards
        .iter()
        .find(|c| c.title == "Bridge overview")
        .unwrap();
    m.text_runs
        .iter()
        .filter(|r| r.1 >= card.top && r.3 <= card.top + card.height)
        .map(|r| r.4.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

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
fn qualified_vendor_panes_read_the_selected_session_and_address_its_viewer() {
    set_cell_override(Some((26, 58)));
    for (provider, label) in [(Provider::Codex, "Codex"), (Provider::Agy, "Neon")] {
        let (room, sid, row) = vendor_fixture(provider);
        let mut a = args("main", &sid, 35, 30);
        a.repo = room.repo.clone();
        let mut pane = Pane::new(room.paths.clone(), &a);
        pane.pixels = true;
        pane.enable_cards();
        pane.frame(35, 30, NOW);
        assert_eq!(fs::read_to_string(pane.transcript().unwrap()).unwrap(), row);
        let home = words(&pane);
        let who = if label == "Neon" { "agy" } else { label };
        for expected in [
            format!("1 for {who}"),
            who.to_owned(),
            "this session".to_owned(),
        ] {
            assert!(home.contains(&expected), "{expected}: {home}");
        }
        a.page = "usage".into();
        let mut usage = Pane::new(room.paths.clone(), &a);
        usage.pixels = true;
        usage.enable_cards();
        usage.frame(35, 30, NOW);
        let shown = words(&usage);
        assert!(
            shown.contains("Context and compaction are available in Claude sessions."),
            "{shown}"
        );
        assert!(!shown.contains("context 8%") && !shown.contains("300k"));
        if let Some(shots) = std::env::var_os("CSR_VENDOR_PANE_SHOTS") {
            for (version, bin) in [
                ("after", Some(env!("CARGO_BIN_EXE_csr-engine").into())),
                ("before", std::env::var_os("CSR_BRIDGE_BEFORE")),
            ] {
                let Some(bin) = bin else { continue };
                for page in ["main", "usage"] {
                    let target =
                        Path::new(&shots).join(format!("{version}-{}-{page}", provider.as_str()));
                    let result = Command::new(&bin)
                        .env("HOME", &room.paths.home)
                        .env("CSR_COMPANION_CELL", "26x58")
                        .args(["companion", "pane", "--repo"])
                        .arg(&room.repo)
                        .args([
                            "--sid",
                            &sid,
                            "--cols",
                            "35",
                            "--rows",
                            "30",
                            "--now",
                            &NOW.to_string(),
                            "--page",
                            page,
                            "--png",
                        ])
                        .arg(target)
                        .output()
                        .unwrap();
                    assert!(result.status.success(), "{result:?}");
                }
            }
        }
    }
    set_cell_override(None);
}

#[test]
fn weekly_labels_end_before_the_next_vendor_mark() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(false);
    for rows in [30, 60] {
        let mut pane = room.pane(rows, Theme::Dark);
        pane.frame(35, rows, NOW);
        let metrics = pane.instrument_metrics.as_ref().unwrap();
        let card = metrics
            .cards
            .iter()
            .find(|c| c.title == "Bridge overview")
            .unwrap();
        for (name, left, days) in [
            ("Claude", "90%", "3d"),
            ("Codex", "59%", "3d"),
            ("Gemini", "39%", "1d"),
        ] {
            let run = metrics
                .text_runs
                .iter()
                .find(|r| {
                    r.1 >= card.top
                        && r.3 <= card.top + card.height
                        && r.4.starts_with(name)
                        && r.4.contains("week left")
                })
                .unwrap();
            assert!(
                run.4.contains(left) && run.4.contains(days),
                "{rows} rows: {}",
                run.4
            );
            assert!(
                run.2 <= 574.,
                "{rows} rows: {} overflows card right edge ({})",
                run.4,
                run.2
            );
        }
    }
    set_cell_override(None);
}

#[test]
fn home_and_usage_show_measured_words_in_both_themes_and_heights() {
    set_cell_override(Some((26, 58)));
    for mode in ["on", "off", "no peers"] {
        for rows in [24, 30] {
            for theme in THEMES {
                let room = Room::new(mode != "no peers");
                if mode == "off" {
                    scope::set_enabled(&room.paths.keep, false, "test", &[]).unwrap();
                } else if mode == "on" {
                    room.earlier_edits();
                    room.publish(ItemKind::Decision, "Use the Studio build", false, NOW - 9.);
                    room.publish(ItemKind::ContextState, "window report", false, NOW - 6.);
                    room.publish(ItemKind::Ask, "Review the Bridge card?", true, NOW - 3.);
                }
                let mut pane = room.pane(rows, theme);
                let out = pane.frame(35, rows, NOW);
                let home = words(&pane);
                let required = if mode == "no peers" {
                    &[
                        "Claude · 90% of the week left",
                        "Codex · 59% of the week left",
                        "Gemini · 39% of the week left",
                        "Bridge on · no other agents in this repo · g opens Bridge",
                    ][..]
                } else {
                    &[
                        "Bridge",
                        "Claude",
                        "Neon",
                        "90% of the week left",
                        "39% of the week left",
                        "for Claude",
                    ]
                };
                for &required in required {
                    assert!(
                        home.contains(required),
                        "{mode} {rows} {theme:?}: missing {required}: {home}"
                    );
                }
                assert!(
                    !home.contains("On track") && !home.contains("Self-Reflect this session"),
                    "{home}"
                );
                let footer = out.last().unwrap();
                assert!(footer.contains("v usage"));
                let count = if mode == "on" { 1 } else { 0 };
                assert!(footer.contains(&format!("g bridge ({count})")), "{footer}");
                assert!(
                    !home.split_whitespace().any(|word| word == "reader"),
                    "{home}"
                );
                if mode == "on" {
                    for required in [
                        "Codex",
                        "window 84% full",
                        "1 for Claude",
                        "Review the Bridge card?",
                        "1 window update folded",
                    ] {
                        assert!(home.contains(required), "{required}: {home}");
                    }
                } else if mode == "off" {
                    assert!(
                        home.contains("Bridge off · w turns it on") && home.contains("Codex"),
                        "{home}"
                    );
                } else {
                    assert!(
                        !home.contains("For Claude")
                            && !home.contains("Recent")
                            && !home_bridge_words(&pane).contains("Neon"),
                        "{home}"
                    );
                }
                pane.key("g");
                let bridge_out = pane.frame(35, rows, NOW);
                let bridge_footer = text::plain(bridge_out.last().unwrap());
                assert!(
                    bridge_footer.contains("g back") && !bridge_footer.contains("d q"),
                    "{bridge_footer}"
                );
                assert_eq!(
                    bridge_footer
                        .split_whitespace()
                        .filter(|w| *w == "q")
                        .count(),
                    1
                );
                let bridge = words(&pane);
                for required in [
                    "Bridge",
                    "Claude",
                    "Neon",
                    "you are here",
                    "waiting for you",
                ] {
                    assert!(bridge.contains(required), "{required}: {bridge}");
                }
                if mode == "on" {
                    for required in [
                        "working · 6m",
                        "Claude's turn",
                        "Build the Bridge card",
                        "Earlier",
                        "For Claude",
                        "Edited bridge_card.rs · diff · 2 changes",
                        "The fixture is ready.",
                        "window 84% full",
                    ] {
                        assert!(bridge.contains(required), "{required}: {bridge}");
                    }
                    assert!(
                        !bridge.contains("needs you")
                            && !bridge.contains("window report")
                            && !bridge.contains("0a21f000 · window")
                            && !bridge.contains("Now ·"),
                        "{bridge}"
                    );
                    assert!(home.contains("59% of the week left"), "{home}");
                    assert!(
                        !home
                            .split_whitespace()
                            .any(|word| matches!(word, "41%" | "61%")),
                        "{home}"
                    );
                    pane.key("1");
                    pane.frame(35, rows, NOW);
                    assert!(words(&pane).contains("Review the Bridge card?"));
                    pane.key("g");
                }
                pane.key("g");
                pane.frame(35, rows, NOW);
                pane.key("v");
                pane.frame(35, rows, NOW);
                let usage = words(&pane);
                let dash = pane
                    .instrument_metrics
                    .as_ref()
                    .unwrap()
                    .dash
                    .as_ref()
                    .expect("Usage dashboard");
                assert!(dash.context_bar.is_some());
                for name in ["Claude", "Fable", "Codex", "Gemini"] {
                    assert!(usage.contains(name), "{name}: {usage}");
                }
                assert!(
                    usage.contains("Send big jobs to agy")
                        && usage.contains("Self-Reflect this session")
                );
                // The pace lines under the headline are gone: the columns' marks say it.
                assert!(!usage.contains("Claude: ~23% used at reset"));
                assert!(!usage.contains("for Claude"));
                pane.key("v");
                pane.frame(35, rows, NOW);
                assert!(words(&pane).contains(if mode == "no peers" {
                    "no other agents in this repo"
                } else {
                    "0 for Claude"
                }));
            }
        }
    }
    set_cell_override(None);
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

#[test]
fn an_open_claude_turn_shows_its_pending_tool_and_clears_it_when_finished() {
    use std::io::Write;
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    let host = Origin {
        provider: Provider::Claude,
        session: "sess-now".into(),
        worktree: room.peer.worktree.clone(),
    };
    room.store
        .begin_turn(
            &room.room,
            &host,
            "local",
            Some("Run the local checks"),
            NOW - 30.,
        )
        .unwrap();
    let file = room
        .paths
        .transcript("sess-now")
        .expect("fixture transcript");
    let append = |row: Value| {
        let mut handle = fs::OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(handle, "{row}").unwrap();
    };
    let stamp = chrono::DateTime::from_timestamp(NOW as i64, 0)
        .unwrap()
        .to_rfc3339();
    append(
        json!({"type":"assistant","sessionId":"sess-now","timestamp":stamp,"message":{
            "id":"local-active","role":"assistant","content":[{"type":"tool_use","id":"local-call","name":"Bash","input":{}}]
        }}),
    );
    let mut pane = room.pane(30, Theme::Dark);
    pane.key("g");
    pane.frame(35, 30, NOW);
    assert!(words(&pane).contains("Bash · running"), "{}", words(&pane));
    append(
        json!({"type":"user","sessionId":"sess-now","timestamp":stamp,"message":{
            "role":"user","content":[{"type":"tool_result","tool_use_id":"local-call","content":"done"}]
        }}),
    );
    pane.frame(35, 30, NOW + 1.);
    // Finishing this tool starts a ring on the old picture. Its label clears at landing.
    assert!(!pane.arrival_overlays().is_empty());
    assert!(words(&pane).contains("Bash · running"));
    let mut at = NOW + 1.;
    for _ in 0..4 {
        at += 0.1;
        pane.arrival_frame(at).expect("scheduled animation tick");
    }
    assert!(pane.arrival_overlays().is_empty());
    assert!(!words(&pane).contains("Bash · running"));
    set_cell_override(None);
}

#[test]
fn old_meter_uses_the_muted_ink_and_a_missing_meter_draws_no_number() {
    set_cell_override(Some((26, 58)));
    let room = Room::new(true);
    let file = room.paths.keep.join("agy-usage.json");
    let mut data: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    data["at"] = json!(NOW - 3660.);
    write_json(&file, &data);
    for theme in THEMES {
        let mut pane = room.pane(24, theme);
        pane.frame(35, 24, NOW);
        let metrics = pane.instrument_metrics.as_ref().unwrap();
        let run = metrics
            .text_runs
            .iter()
            .find(|r| r.4.starts_with("Gemini") && r.4.contains("39%"))
            .expect("stale gauge label");
        let png = image::load_from_memory(&pane.placed[0].png)
            .unwrap()
            .to_rgba8();
        let width = png.width() as f32;
        let x = |pt: f32| {
            (metrics.content_left * width
                + pt * metrics.content_width * width
                    / csr_engine::companion::render::instrument::LAYOUT_WIDTH) as u32
        };
        let y = |pt: f32| (pt * png.height() as f32 / metrics.height) as u32;
        let expected = theme.tokens().faint;
        let mut near = 0;
        for py in y(run.1)..y(run.3) {
            for px in x(run.0)..x(run.2) {
                if png
                    .get_pixel(px, py)
                    .0
                    .iter()
                    .zip(expected)
                    .take(3)
                    .all(|(c, d)| c.abs_diff(d) <= 4)
                {
                    near += 1;
                }
            }
        }
        assert!(
            near > 6,
            "{theme:?}: stale label must use muted ink: {near} pixels"
        );
    }
    write_json(&file, &json!({}));
    let mut pane = room.pane(24, Theme::Dark);
    pane.frame(35, 24, NOW);
    let words = words(&pane);
    assert!(
        words.contains("no reading") && !words.contains("39% left"),
        "{words}"
    );
    set_cell_override(None);
}

fn turn_activity_traffic(interval: i32, bridge_page: bool) {
    let room = Room::with_node_times(true, NOW, NOW);
    let mut pane = room.pane(30, Theme::Dark);
    if bridge_page {
        pane.key("g");
    }
    let mut shown: Option<kitty::Drawn> = None;
    let mut cut = kitty::BandCache::default();
    let mut transmit = |rows: Vec<String>, pane: &Pane| {
        let base = cut.update(&pane.placed, pane.bridge_bands());
        let (stream, next) =
            kitty::repaint_layered(shown.as_ref(), 35, 30, rows, base, pane.arrival_overlays());
        let changed: Vec<_> = shown
            .as_ref()
            .map(|s| {
                next.ids
                    .iter()
                    .zip(&s.ids)
                    .zip(base)
                    .filter(|((new, old), _)| new != old)
                    .map(|(_, p)| p.row)
                    .collect()
            })
            .unwrap_or_default();
        let overlay_uploads = stream.matches(",z=-1,").count();
        shown = Some(next);
        (stream.len(), changed, overlay_uploads)
    };
    // The lane table is read under a time limit, and before its first good read there is no older
    // one to stand in: on a crowded machine its rows can come one frame late, once. The traffic is
    // measured from a full picture, so the pane first gets a few frames to read it.
    for _ in 0..4 {
        pane.frame(35, 30, NOW);
    }
    let initial = pane.frame(35, 30, NOW);
    let initial_bytes = transmit(initial, &pane).0;
    let m = pane.instrument_metrics.as_ref().unwrap();
    let title = if bridge_page {
        "Bridge"
    } else {
        "Bridge overview"
    };
    let top = m.cards.iter().find(|c| c.title == title).unwrap().top;
    let center = (top + 66.) / m.height * 29.;
    let extent = 23. / m.height * 29.;
    let nodes = |row: usize| (row as f32) < center + extent && row as f32 + 1. > center - extent;
    let (mut bytes, mut flashes, mut quiet) = (initial_bytes, 0, 0);
    let mut flash_bytes = 0;
    for sec in 1..=60 {
        let event = sec % interval == 0;
        // All 60 samples and their flashes fit within the first displayed working minute.
        let mut at = NOW + f64::from(sec) - 0.5;
        if event {
            room.publish(
                ItemKind::Decision,
                &format!("Finished check {sec}"),
                false,
                at,
            );
        }
        let rows = pane.frame(35, 30, at);
        let (sent, changes, overlays) = transmit(rows, &pane);
        bytes += sent;
        if event {
            flash_bytes += sent;
            assert!(overlays > 0, "event {sec} did not flash");
            assert!(changes.is_empty(), "flash resent base rows {changes:?}");
            let builds = pane.data_builds;
            for _ in 1..4 {
                at += 0.1;
                let rows = pane.arrival_frame(at).expect("four cached flash frames");
                let (sent, changes, overlays) = transmit(rows, &pane);
                assert!(
                    overlays > 0 && changes.is_empty(),
                    "flash resent base rows {changes:?}"
                );
                bytes += sent;
                flash_bytes += sent;
            }
            at += 0.1;
            let rows = pane.arrival_frame(at).expect("restore settled picture");
            bytes += transmit(rows, &pane).0;
            assert_eq!(pane.data_builds, builds);
            flashes += 4;
        } else {
            assert!(
                !changes.iter().any(|&r| nodes(r)),
                "idle second {sec} resent {changes:?}"
            );
            quiet += 1;
        }
        assert!(pane.arrival_frame(at).is_none());
    }
    eprintln!("{title}, 60s at one event per {interval}s: {bytes} bytes ({}/s including initial {initial_bytes}), {flashes} flash frames ({flash_bytes} bytes), {quiet} quiet seconds", bytes / 60);
    assert_eq!((flashes, quiet), (4 * (60 / interval), 60 - 60 / interval));
    assert!(bytes < 60 * 100_000);
}

#[test]
fn sixty_seconds_of_turn_activity_keep_node_bands_quiet_between_events() {
    set_cell_override(Some((26, 58)));
    turn_activity_traffic(5, true);
    turn_activity_traffic(1, true);
    turn_activity_traffic(1, false);
    set_cell_override(None);
}

/// Export through the candidate CLI with precisely the same synthetic home as the word checks.
#[test]
fn export_home_and_usage_for_review() {
    let Some(dir) = std::env::var_os("CSR_BRIDGE_SHOTS").map(PathBuf::from) else {
        return;
    };
    let room = Room::new(true);
    room.earlier_edits();
    room.publish(ItemKind::Decision, "Use the Studio build", false, NOW - 9.);
    room.publish(ItemKind::Task, "Finish the first render", false, NOW - 8.);
    room.publish(ItemKind::ContextState, "Codex window", false, NOW - 6.);
    room.publish(ItemKind::Ask, "Review the Bridge card?", true, NOW - 3.);
    let render = |binary: &Path, page: &str, rows: usize, dest: &Path| {
        let result = Command::new(binary)
            .env("HOME", &room.paths.home)
            .env("CSR_COMPANION_CELL", "26x58")
            .args(["companion", "pane", "--repo"])
            .arg(&room.repo)
            .args([
                "--sid",
                "sess-now",
                "--cols",
                "35",
                "--rows",
                &rows.to_string(),
                "--now",
                &NOW.to_string(),
                "--page",
                page,
                "--png",
            ])
            .arg(dest)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    };
    for rows in [24, 30] {
        for page in ["main", "usage", "bridge"] {
            render(
                Path::new(env!("CARGO_BIN_EXE_csr-engine")),
                page,
                rows,
                &dir.join(format!("{page}-35x{rows}")),
            );
        }
        if let Some(base) = std::env::var_os("CSR_BRIDGE_BEFORE") {
            let old = dir.join(format!("before-35x{rows}"));
            render(Path::new(&base), "main", rows, &old);
            for theme in ["dark", "light"] {
                let read = |dir: &Path| -> Value {
                    let metrics: Value = serde_json::from_slice(
                        &fs::read(dir.join(format!("instrument-{theme}.metrics.json"))).unwrap(),
                    )
                    .unwrap();
                    metrics["dash"].clone()
                };
                let before = read(&old);
                let after = read(&dir.join(format!("usage-35x{rows}")));
                for field in ["headline", "context_head", "csr_row"] {
                    assert_eq!(before[field], after[field], "{field} at 35x{rows} {theme}");
                }
                let labels = |dash: &Value| {
                    dash["limits"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| (&v["code"], &v["name"], &v["line"]))
                        .map(|x| json!(x))
                        .collect::<Vec<_>>()
                };
                assert_eq!(labels(&before), labels(&after));
            }
        }
    }
}
