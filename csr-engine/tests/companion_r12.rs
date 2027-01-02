//! Round 12 companion pane & live bridge contract tests and AFTER shot exporter.
#[path = "support/pane_home.rs"]
mod pane_home;

use csr_engine::bridge::{
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use csr_engine::companion::{
    pane::Pane,
    paths::Paths,
    render::{instrument::Metrics, kitty::set_cell_override},
};
use pane_home::{args, state_home, write_json, NOW};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

struct R12Room {
    _home: tempfile::TempDir,
    paths: Paths,
    repo: PathBuf,
    store: BridgeStore,
    room: String,
    worktree: String,
    host: Origin,
}

struct WorkerRunSpec<'a> {
    id: &'a str,
    lane: &'a str,
    label: &'a str,
    provider: Provider,
    model: &'a str,
    session: &'a str,
    state: &'a str,
    brief: &'a str,
    outbox_note: Option<&'a str>,
}

impl R12Room {
    fn new(state: &str) -> Self {
        let (home, paths) = state_home(state);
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

        // Set 23% left Claude, 35% left Codex, 99% left Gemini for new-window realism.
        let usage_file = paths.keep.join("usage/sess-now.json");
        let mut reading: Value = if usage_file.exists() {
            serde_json::from_slice(&fs::read(&usage_file).unwrap()).unwrap()
        } else {
            json!({"session_id": "sess-now", "rateLimits": [{}, {"percentUsed": 77}]})
        };
        reading["rateLimits"] = json!([
            {"code": "5H", "percentUsed": 12},
            {"code": "7D", "percentUsed": 77, "resetsAt": NOW + 17. * 3600.}
        ]);
        write_json(&usage_file, &reading);
        write_json(
            &paths.keep.join("codex-usage.json"),
            &json!({
                "at": NOW - 60.,
                "week": {"percent": 65., "at": NOW - 60., "resets_at": NOW + (3. * 24. + 8.) * 3600.}
            }),
        );
        write_json(
            &paths.keep.join("agy-usage.json"),
            &json!({
                "at": NOW - 120.,
                "groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.99, "resets": NOW + (6. * 24. + 23.) * 3600.}]}]
            }),
        );
        write_json(&paths.keep.join("model-limits.json"), &json!({"on": true}));
        fs::write(paths.keep.join("reader"), "neon").unwrap();
        write_json(
            &paths.keep.join("neon/looks/sess-now.json"),
            &json!({"at": NOW - 60., "outcome": "neon-denied:rate limit"}),
        );

        scope::set_enabled(
            &paths.keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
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
        store::explicit_join(&store, &room, &host, None, NOW - 10.).unwrap();
        Self {
            _home: home,
            paths,
            repo,
            store,
            room,
            worktree,
            host,
        }
    }

    fn set_usage_model(&self, sid: &str, model: &str) {
        let p = self.paths.keep.join(format!("usage/{sid}.json"));
        let mut v: Value = if p.exists() {
            serde_json::from_slice(&fs::read(&p).unwrap()).unwrap()
        } else {
            json!({})
        };
        v["model"] = json!(model);
        write_json(&p, &v);
    }

    fn seed_codex_week_and_resets(&self) {
        // Ensure pane sources read Codex week via codex/week or state DB if needed.
        // Pane also reads codex usage from `usage-limits` / `codex-usage.json`.
        write_json(
            &self.paths.keep.join("limits.json"),
            &json!({
                "claude": {"used": 77., "at": NOW - 60., "resets": NOW + 17. * 3600.},
                "codex": {"week": {"percent": 65., "at": NOW - 60., "resets_at": NOW + (3. * 24. + 8.) * 3600.}}
            }),
        );
    }

    fn write_lead(&self, session: &str, provider: Provider, label: &str, model: Option<&str>) {
        let hash = blake3::hash(self.room.as_bytes()).to_hex().to_string();
        let dir = self.paths.keep.join("bridge-leads");
        fs::create_dir_all(&dir).unwrap();
        let origin = Origin {
            provider,
            session: session.into(),
            worktree: self.worktree.clone(),
        };
        fs::write(
            dir.join(hash),
            json!({
                "lead": origin,
                "info": {
                    "origin": origin,
                    "harness": match provider {
                        Provider::Claude => "Claude Code",
                        Provider::Codex => "Codex",
                        Provider::Agy => "AGY",
                        Provider::Pi => "Pi",
                    },
                    "model": model,
                    "role": "lead",
                    "label": label,
                },
                "launchers": {},
                "since": NOW - 600.,
                "ended": false,
                "closing_note": "",
                "handoff": "",
                "pending": false,
                "announced": true,
                "room": self.room,
                "available": {},
                "checked_at": NOW - 10.,
                "duties": {},
                "labels": {},
                "previous": [],
            })
            .to_string(),
        )
        .unwrap();
    }

    fn write_worker_run(&self, spec: WorkerRunSpec<'_>) {
        let dir = self.paths.keep.join("bridge-control").join(spec.id);
        fs::create_dir_all(dir.join("outbox")).unwrap();
        fs::write(dir.join("brief.md"), spec.brief).unwrap();
        if let Some(note) = spec.outbox_note {
            fs::write(dir.join("outbox/01-note.md"), note).unwrap();
        }
        let pid = std::process::id();
        let start = scope::ancestor_chain(pid)
            .first()
            .map_or(0, |p| p.started_at_us);
        fs::write(
            dir.join("state.json"),
            json!({
                "id": spec.id,
                "lane": spec.lane,
                "worktree": self.repo,
                "directory": dir,
                "label": spec.label,
                "room": self.room,
                "lead": self.host,
                "task_key": spec.label,
                "conversation": spec.session,
                "provider": spec.provider.as_str(),
                "model": spec.model,
                "created": NOW - 180.,
                "pid": pid,
                "start": start,
                "argv": "",
                "state": spec.state,
                "detail": "",
                "last_item": spec.outbox_note.unwrap_or(""),
                "grants": [],
                "before": [],
                "after": [],
                "attempt": 1
            })
            .to_string(),
        )
        .unwrap();
    }

    fn pane(&self, sid: &str, rows: usize) -> Pane {
        let mut a = args("main", sid, 35, rows);
        a.repo = self.repo.clone();
        let mut pane = Pane::new(self.paths.clone(), &a);
        pane.pixels = true;
        pane.enable_cards();
        pane
    }
}

fn words(m: &Metrics) -> String {
    m.text_runs
        .iter()
        .map(|r| r.4.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

fn fill_ratio(m: &Metrics) -> f32 {
    (m.height - m.last_card_bottom_pad) / m.height.max(1.)
}

#[test]
fn home_uses_three_sizes_stacked_word_meters_dreamer_sentence_and_fills_35x30() {
    set_cell_override(Some((26, 58)));
    let room = R12Room::new("02-running");
    room.seed_codex_week_and_resets();

    // Seed dreamer history: 139 looks, 10 nothing, 1 handed to Claude.
    let mut log = fs::File::create(room.paths.keep.join("dreams.jsonl")).unwrap();
    use std::io::Write;
    for i in 0..10 {
        writeln!(
            log,
            "{}",
            json!({"kind": "look", "session": "sess-now", "outcome": "none", "at": NOW - 300. + i as f64})
        )
        .unwrap();
    }
    for i in 10..139 {
        writeln!(
            log,
            "{}",
            json!({"kind": "look", "session": "sess-now", "outcome": "ok", "at": NOW - 200. + i as f64})
        )
        .unwrap();
    }

    let mut pane = room.pane("sess-now", 30);
    pane.frame(35, 30, NOW);
    let m = pane.instrument_metrics.as_ref().unwrap();
    assert!(m.clipped.is_none(), "clipped: {:?}", m.clipped);
    assert!(m.overdrawn.is_empty(), "overdrawn: {:?}", m.overdrawn);

    // Item 5: Fill >= 90% of height at 35x30.
    assert!(
        fill_ratio(m) >= 0.90,
        "expected >= 90% height fill at 35x30, got {:.3} (pad={})",
        fill_ratio(m),
        m.last_card_bottom_pad
    );

    // Item 1: At most 3 distinct text font sizes on Home, and % left is body size or larger.
    let mut size_samples: BTreeMap<i32, String> = BTreeMap::new();
    for r in &m.text_runs {
        if r.4.chars().all(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)) {
            continue;
        }
        size_samples
            .entry(((r.3 - r.1) * 2.).round() as i32)
            .or_insert_with(|| r.4.clone());
    }
    assert!(
        size_samples.len() <= 3,
        "expected <= 3 distinct sizes on Home, got {:?}",
        size_samples
    );
    let body_h = m
        .text_runs
        .iter()
        .find(|r| r.4.contains("of the week left"))
        .map(|r| r.3 - r.1)
        .expect("meter row missing");
    let min_h = m
        .text_runs
        .iter()
        .map(|r| r.3 - r.1)
        .fold(f32::INFINITY, f32::min);
    assert!(
        body_h >= min_h - 0.1,
        "meter run height {body_h} must be >= caption {min_h}"
    );

    // Item 2 & Item 4: Stacked weekly limits in words + explicit Bridge state line.
    let all = words(m);
    assert!(
        all.contains("Claude · 38% of the week left") && all.contains("resets in"),
        "{all}"
    );
    assert!(all.contains("Codex · 59% of the week left"), "{all}");
    assert!(all.contains("Gemini · 99% of the week left"), "{all}");
    assert!(
        all.contains("Bridge on · no other agents in this repo · g opens Bridge"),
        "{all}"
    );
    // Item 3: Plain dreamer sentence, no "0 of 20M" and no bare spinner glyph.
    assert!(!all.contains("0 of 20M"), "{all}");
    assert!(!all.contains('\u{25cc}'), "{all}");
    assert!(all.contains("looked 139 times"), "{all}");
    assert!(all.contains("10 found nothing new"), "{all}");

    // Ensure no two text runs on the same horizontal band overlap or overflow card right edge.
    for (i, a) in m.text_runs.iter().enumerate() {
        assert!(a.2 <= 574.5, "run {:?} overflows right edge {}", a.4, a.2);
        for b in &m.text_runs[i + 1..] {
            let y_overlap = (a.1.max(b.1) + 2.) < a.3.min(b.3);
            let x_overlap = a.0.max(b.0) < a.2.min(b.2);
            assert!(
                !(y_overlap && x_overlap),
                "overlapping runs: {a:?} vs {b:?}"
            );
        }
    }
    set_cell_override(None);
}

#[test]
fn bridge_off_vendor_usage_and_room_now_labels_and_tap_to_bridge_work() {
    set_cell_override(Some((26, 58)));

    // 1. Bridge off state line
    let off_room = R12Room::new("02-running");
    scope::set_enabled(&off_room.paths.keep, false, "test", &[]).unwrap();
    let mut off_pane = off_room.pane("sess-now", 30);
    off_pane.frame(35, 30, NOW);
    let off_m = off_pane.instrument_metrics.as_ref().unwrap();
    assert!(words(off_m).contains("Bridge off · w turns it on"));
    assert!(fill_ratio(off_m) >= 0.90);

    // 2. Codex & AGY usage views (`v`) render stacked weekly meters and fill 35x30 height.
    for sid in ["codex:vendor-1", "agy:vendor-2"] {
        let mut upane = off_room.pane(sid, 30);
        upane.key("v");
        upane.frame(35, 30, NOW);
        let um = upane.instrument_metrics.as_ref().unwrap();
        let uwords = words(um);
        assert!(
            uwords.contains("Weekly limits")
                && uwords.contains("of the week left")
                && uwords.contains("Context and compaction are available in Claude sessions."),
            "{sid}: {uwords}"
        );
        assert!(fill_ratio(um) >= 0.90, "{sid}: fill={}", fill_ratio(um));
        assert!(um.clipped.is_none());
    }

    // 3. Room-now proof state (Items 7, 8, 10, 11):
    // 1 Claude Code (Opus) lead + 1 other Claude session + 1 Codex (Astra) worker (live run) + 1 AGY (Neon) dreamer
    let room = R12Room::new("02-running");
    room.set_usage_model("sess-now", "claude-opus-5-5");
    room.write_lead(
        "sess-now",
        Provider::Claude,
        "Claude Code (Opus)",
        Some("claude-opus-5-5"),
    );
    let other_claude = Origin {
        provider: Provider::Claude,
        session: "claude-peer-2".into(),
        worktree: room.worktree.clone(),
    };
    store::explicit_join(&room.store, &room.room, &other_claude, None, NOW - 8.).unwrap();
    room.set_usage_model("claude-peer-2", "claude-opus-5-5");
    let worker_codex = Origin {
        provider: Provider::Codex,
        session: "codex-astra-1".into(),
        worktree: room.worktree.clone(),
    };
    store::explicit_join(&room.store, &room.room, &worker_codex, None, NOW - 5.).unwrap();
    let worker_run_id = uuid::Uuid::new_v4().to_string();
    room.write_worker_run(WorkerRunSpec {
        id: &worker_run_id,
        lane: "astra",
        label: "r12-pane",
        provider: Provider::Codex,
        model: "gpt-5.3-astra",
        session: "codex-astra-1",
        state: "running",
        brief: "# Brief\n\n## Build\n1. **Lead label**.\n2. **Meter rows**.\n3. **Node map**.\n",
        outbox_note: Some("1. Completed lead label; step 2 of 3 in progress."),
    });

    let mut pane = room.pane("sess-now", 30);
    pane.frame(35, 30, NOW);
    let m = pane.instrument_metrics.as_ref().unwrap();
    let all = words(m);

    // Bridge-on-top when a live run is active (Item 8).
    assert_eq!(
        m.cards.get(1).map(|c| c.title),
        Some("Bridge overview"),
        "expected Bridge card on top when live run is active: {:?}",
        m.cards
    );
    // The full header (HEADER1) fits this rich pane: nothing cut, nothing drawn past its card.
    assert_eq!(m.cards[0].title, "header");
    assert!(m.clipped.is_none(), "clipped: {:?}", m.clipped);
    assert!(m.overdrawn.is_empty(), "overdrawn: {:?}", m.overdrawn);
    // Labels in words without (model unknown), without glued +N / ×2, and with honest Neon spacing.
    assert!(!all.contains("model unknown"), "{all}");
    assert!(!all.contains("×2"), "{all}");
    assert!(!all.to_lowercase().contains("rate limit"), "{all}");
    assert!(
        all.contains("Claude Code (Opus)")
            || (all.contains("Claude Code") && all.contains("(Opus)")),
        "{all}"
    );
    assert!(all.contains("Codex (Astra)"), "{all}");
    assert!(all.contains("agy (Neon)"), "{all}");
    assert!(
        all.contains("lead") && all.contains("worker") && all.contains("dreamer"),
        "{all}"
    );
    assert!(all.contains("reads every 3 min"), "{all}");
    assert!(!m.bridge_node_hits.is_empty(), "expected node tap targets");

    // Tap first node rect -> opens Bridge page (`g`) router map & detail blocks (Item 10).
    let (nx, ny, nw, nh) = m.bridge_node_hits[0];
    let tap_row = ((ny + nh / 2.) / m.height * 29.) as usize;
    let tap_col = ((nx + nw / 2.) / 605. * 35.) as usize;
    assert!(pane.click(tap_row, tap_col, NOW + 1.));
    pane.frame(35, 30, NOW + 1.);
    let gm = pane.instrument_metrics.as_ref().unwrap();
    let gwords = words(gm);
    assert!(
        gm.cards.iter().any(|c| c.title == "Bridge"),
        "expected Bridge page open after tapping node: {:?}",
        gm.cards
    );
    assert!(gwords.contains("you are here"), "{gwords}");
    assert!(
        gm.text_runs.windows(2).any(|rows| {
            rows[0].4 == "running r12-pane · 3m"
                && rows[1].4 == "Lead label"
                && rows[1].1 > rows[0].1
        }),
        "{gwords}"
    );
    let title_run = gm
        .text_runs
        .iter()
        .find(|r| r.4 == "Bridge")
        .expect("Bridge title run missing");
    let hdr_run = gm
        .text_runs
        .iter()
        .find(|r| r.4.starts_with("Claude ") && r.4.contains(" waiting for you"))
        .expect("Bridge header summary run missing");
    assert!(
        hdr_run.0 >= title_run.2 + 10.,
        "Bridge header overlap: title={title_run:?} header={hdr_run:?}"
    );
    set_cell_override(None);
}

#[test]
fn anukriti_two_claude_peers_with_zero_runs_shows_bridge_on_peers_and_items_move() {
    set_cell_override(Some((26, 58)));
    let room = R12Room::new("02-running");
    room.set_usage_model("sess-now", "claude-opus-5-5");
    let peer2 = Origin {
        provider: Provider::Claude,
        session: "claude-campaigns-2".into(),
        worktree: room.worktree.clone(),
    };
    store::explicit_join(&room.store, &room.room, &peer2, None, NOW - 4.).unwrap();
    room.set_usage_model("claude-campaigns-2", "claude-opus-5-5");
    room.store
        .publish(
            PublishRequest {
                room: room.room.clone(),
                origin: peer2,
                kind: ItemKind::Decision,
                summary: "Campaign audio track approved".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: true,
                trust: Trust::Observed,
                event_key: "r12:anukriti-1".into(),
                caused_by: None,
                observed_at: NOW - 2.,
                ttl_secs: None,
            },
            Some(&room.paths.keep),
        )
        .unwrap();

    let mut pane = room.pane("sess-now", 30);
    pane.frame(35, 30, NOW);
    let m = pane.instrument_metrics.as_ref().unwrap();
    let all = words(m);
    assert!(all.contains("Bridge"), "{all}");
    assert!(all.contains("Claude Code (Opus)"), "{all}");
    assert!(
        all.contains("Campaign audio track approved")
            || all.contains("items")
            || all.contains("moved"),
        "{all}"
    );
    assert!(fill_ratio(m) >= 0.90);
    set_cell_override(None);
}

#[test]
fn pane_w_key_turns_bridge_on_but_never_turns_bridge_off() {
    set_cell_override(Some((26, 58)));

    // When the bridge is off, pressing `w` enables it and shows an enable notice.
    let off = R12Room::new("02-running");
    scope::set_enabled(&off.paths.keep, false, "test", &[]).unwrap();
    assert!(!scope::is_enabled(&off.paths.keep));
    let mut p_off = off.pane("sess-now", 30);
    p_off.frame(35, 30, NOW);
    let off_words = words(p_off.instrument_metrics.as_ref().unwrap());
    assert!(
        off_words.contains("Bridge off") && off_words.contains("w turns it on"),
        "off state words: {off_words}"
    );
    assert!(!off_words.contains("w off"), "{off_words}");

    assert!(p_off.key("w"));
    assert!(
        scope::is_enabled(&off.paths.keep),
        "pressing w when bridge is off must turn bridge on"
    );
    p_off.frame(35, 30, NOW + 0.1);
    let after_on = words(p_off.instrument_metrics.as_ref().unwrap());
    assert!(!after_on.contains("w off"), "{after_on}");

    // When the bridge is already on, pressing `w` must NOT disable it and must show the CLI off hint.
    let on = R12Room::new("02-running");
    assert!(scope::is_enabled(&on.paths.keep));
    let mut p_on = on.pane("sess-now", 30);
    p_on.frame(35, 30, NOW);
    let before_w = words(p_on.instrument_metrics.as_ref().unwrap());
    assert!(!before_w.contains("w off"), "{before_w}");

    assert!(p_on.key("w"));
    assert!(
        scope::is_enabled(&on.paths.keep),
        "pressing w when bridge is on must NEVER turn bridge off"
    );
    p_on.frame(35, 30, NOW + 0.1);
    let hint_words = words(p_on.instrument_metrics.as_ref().unwrap());
    assert!(
        hint_words.contains("csr-engine companion bridge off"),
        "expected CLI hint in Home card, got: {hint_words}"
    );
    assert!(!hint_words.contains("w off"), "{hint_words}");

    // Check actual steady-state rendered footer on Bridge page (`g`) when bridge is ON (pixels & text).
    let off_before = R12Room::new("02-running");
    scope::set_enabled(&off_before.paths.keep, false, "test", &[]).unwrap();
    for pixels in [true, false] {
        let mut p = on.pane("sess-now", 30);
        p.pixels = pixels;
        assert!(p.key("g"));
        let rows_out = p.frame(35, 30, NOW + 0.15);
        let footer = rows_out.last().expect("footer row");
        assert!(
            footer.contains("g back") && footer.contains("q close"),
            "pixels={pixels}: footer={footer:?}"
        );
        assert!(
            !footer.contains("w off"),
            "pixels={pixels}: Bridge ON footer must not show w off: {footer:?}"
        );
        let legend_keys = p.acts[&29]["keys"].as_array().expect("legend keys");
        assert!(
            !legend_keys.iter().any(|k| k[2] == "w"),
            "pixels={pixels}: Bridge ON legend must not bind w: {legend_keys:?}"
        );

        let mut p_bridge_off = off_before.pane("sess-now", 30);
        p_bridge_off.pixels = pixels;
        assert!(p_bridge_off.key("g"));
        let off_rows = p_bridge_off.frame(35, 30, NOW + 0.16);
        let off_footer = off_rows.last().expect("off footer row");
        assert!(
            off_footer.contains("w on"),
            "pixels={pixels}: Bridge OFF footer must keep w on: {off_footer:?}"
        );
        let off_keys = p_bridge_off.acts[&29]["keys"]
            .as_array()
            .expect("off legend keys");
        assert!(
            off_keys.iter().any(|k| k[2] == "w"),
            "pixels={pixels}: Bridge OFF legend must bind w: {off_keys:?}"
        );
    }

    // Also on the Bridge page (`g`), pressing `w` leaves bridge on and shows the CLI hint, never `w off`.
    assert!(p_on.key("g"));
    p_on.frame(35, 30, NOW + 0.2);
    let page_words = words(p_on.instrument_metrics.as_ref().unwrap());
    assert!(!page_words.contains("w off"), "{page_words}");

    assert!(p_on.key("w"));
    assert!(scope::is_enabled(&on.paths.keep));
    p_on.frame(35, 30, NOW + 0.3);
    let page_hint = words(p_on.instrument_metrics.as_ref().unwrap());
    assert!(
        page_hint.contains("csr-engine companion bridge off"),
        "expected CLI hint on Bridge page, got: {page_hint}"
    );

    set_cell_override(None);
}

#[test]
fn view1_a2_routes_the_same_queued_build_in_home_bridge_and_dreamer() {
    use csr_engine::companion::app::dreamer::text::with_fleet_orders;
    use csr_engine::companion::render::theme::Theme;

    let room = R12Room::new("02-running");
    fs::write(
        room.paths.keep.join("bridge.toml"),
        include_str!("../src/bridge/bridge.toml").replace("lanes = {}", "")
            + r#"
[kits.test]
rules = "/dev/null"
studio = "none"
kickoff = "/dev/null"

[lanes.sol]
provider = "codex"
binary = "/usr/bin/true"
model = "test-sol"
gates = []
kit = "test"
max_live = 2

[lanes.neon]
provider = "agy"
binary = "/usr/bin/true"
model = "test-neon"
gates = ["neon"]
kit = "test"
max_live = 1
"#,
    )
    .unwrap();
    write_json(
        &room.paths.keep.join("agy-usage.json"),
        &json!({
            "at": NOW - 15.,
            "groups": [{"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.12}]}]
        }),
    );
    room.write_lead("sess-now", Provider::Claude, "Claude Code", Some("Opus"));
    let sol = Origin {
        provider: Provider::Codex,
        session: "fixture-sol".into(),
        worktree: room.worktree.clone(),
    };
    store::explicit_join(&room.store, &room.room, &sol, None, NOW - 10.).unwrap();
    room.write_worker_run(WorkerRunSpec {
        id: "93b99e52-e66c-4765-b654-b2eae3398998",
        lane: "sol",
        label: "Synthetic work",
        provider: Provider::Codex,
        model: "test-sol",
        session: &sol.session,
        state: "running",
        brief: "Synthetic work",
        outbox_note: None,
    });
    for (task, origin, target) in [
        ("private-fixture", sol, Some("different-session".to_owned())),
        ("E2E1", room.host.clone(), None),
    ] {
        room.store
            .publish(
                PublishRequest {
                    room: room.room.clone(),
                    origin,
                    kind: ItemKind::Task,
                    summary: "Run the synthetic build".into(),
                    data: json!({"task": task, "status": "queued", "kind": "build"}),
                    to: target,
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::Observed,
                    event_key: format!("view1-a2-fixture-queue-{task}"),
                    caused_by: None,
                    observed_at: NOW - 5.,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
    }

    let fleet = csr_engine::bridge::fleet::snapshot_for_session(
        &room.paths.keep,
        &room.repo,
        "sess-now",
        Provider::Claude,
        NOW,
    )
    .unwrap();
    let dreamer = with_fleet_orders("Fixture prompt", &fleet);
    assert!(!dreamer.contains("private-fixture"), "{dreamer}");
    let shots = std::env::var_os("CSR_VIEW1_A2_SHOTS").map(PathBuf::from);
    set_cell_override(Some((16, 34)));
    let mut rendered = Vec::new();
    for (theme, name) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        let mut pane = room.pane("sess-now", 30);
        pane.theme = theme;
        pane.frame(35, 30, NOW);
        let home = words(pane.instrument_metrics.as_ref().unwrap());
        if let Some(dir) = &shots {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join(format!("home-{name}.png")), &pane.placed[0].png).unwrap();
        }
        pane.key("g");
        pane.frame(35, 30, NOW + 0.1);
        let bridge = words(pane.instrument_metrics.as_ref().unwrap());
        if let Some(dir) = &shots {
            fs::write(dir.join(format!("bridge-{name}.png")), &pane.placed[0].png).unwrap();
        }
        rendered.push((home, bridge));
    }
    set_cell_override(None);
    for (home, bridge) in rendered {
        assert!(
            home.contains("next: E2E1")
                && bridge.contains("next: E2E1")
                && bridge.contains("quota 12%")
                && dreamer.contains("Queued E2E1 · Assign: sol"),
            "home: {home}\nbridge: {bridge}\ndreamer: {dreamer}"
        );
    }
}

#[test]
fn export_r12_after_shots_when_env_set() {
    let Some(dir) = std::env::var_os("CSR_R12_SHOTS") else {
        return;
    };
    let dir = PathBuf::from(dir);
    fs::create_dir_all(&dir).unwrap();
    set_cell_override(Some((26, 58)));

    let save = |pane: &Pane, name: &str| {
        if let Some(placed) = pane.placed.first() {
            fs::write(dir.join(format!("{name}.png")), &placed.png).unwrap();
        }
    };

    // 1. new-window-35x30 and 35x60
    let solo = R12Room::new("02-running");
    solo.seed_codex_week_and_resets();
    for (rows, tag) in [(30, "new-window-35x30"), (60, "new-window-35x60")] {
        let mut p = solo.pane("sess-now", rows);
        p.frame(35, rows, NOW);
        save(&p, tag);
    }

    // 1b. bridge-on-w-hint-35x30 (pressing w when bridge is on shows CLI hint, never turns off)
    let mut p_on_w = solo.pane("sess-now", 30);
    p_on_w.frame(35, 30, NOW);
    p_on_w.key("w");
    p_on_w.frame(35, 30, NOW + 0.1);
    save(&p_on_w, "bridge-on-w-hint-35x30");

    // 2. bridge-off-35x30
    let off = R12Room::new("02-running");
    scope::set_enabled(&off.paths.keep, false, "test", &[]).unwrap();
    let mut p_off = off.pane("sess-now", 30);
    p_off.frame(35, 30, NOW);
    save(&p_off, "bridge-off-35x30");

    // 3. fresh-dream-35x30 (open offer/question)
    let dream = R12Room::new("03-ready");
    let mut p_dream = dream.pane("sess-now", 30);
    p_dream.frame(35, 30, NOW);
    save(&p_dream, "fresh-dream-35x30");

    // 4. codex-usage-35x30 and agy-usage-35x30
    for (sid, tag) in [
        ("codex:vendor-1", "codex-usage-35x30"),
        ("agy:vendor-2", "agy-usage-35x30"),
    ] {
        let mut p = solo.pane(sid, 30);
        p.key("v");
        p.frame(35, 30, NOW);
        save(&p, tag);
    }

    // 5. two-agents-35x30 & room-now-35x30 & bridge-page-35x30
    let two = R12Room::new("02-running");
    let peer_codex = Origin {
        provider: Provider::Codex,
        session: "codex-two-1".into(),
        worktree: two.worktree.clone(),
    };
    store::explicit_join(&two.store, &two.room, &peer_codex, None, NOW - 5.).unwrap();
    let mut p_two = two.pane("sess-now", 30);
    p_two.frame(35, 30, NOW);
    save(&p_two, "two-agents-35x30");

    let rn = R12Room::new("02-running");
    rn.set_usage_model("sess-now", "claude-opus-5-5");
    rn.write_lead(
        "sess-now",
        Provider::Claude,
        "Claude Code (Opus)",
        Some("claude-opus-5-5"),
    );
    let other_cl = Origin {
        provider: Provider::Claude,
        session: "claude-peer-2".into(),
        worktree: rn.worktree.clone(),
    };
    store::explicit_join(&rn.store, &rn.room, &other_cl, None, NOW - 8.).unwrap();
    rn.set_usage_model("claude-peer-2", "claude-opus-5-5");
    let wk = Origin {
        provider: Provider::Codex,
        session: "codex-astra-1".into(),
        worktree: rn.worktree.clone(),
    };
    store::explicit_join(&rn.store, &rn.room, &wk, None, NOW - 5.).unwrap();
    let rn_worker_id = uuid::Uuid::new_v4().to_string();
    rn.write_worker_run(WorkerRunSpec {
        id: &rn_worker_id,
        lane: "astra",
        label: "r12-pane",
        provider: Provider::Codex,
        model: "gpt-5.3-astra",
        session: "codex-astra-1",
        state: "running",
        brief: "# Brief\n\n## Build\n1. **Lead label**.\n2. **Meter rows**.\n3. **Node map**.\n",
        outbox_note: Some("1. Completed lead label; working on step 2."),
    });
    let mut p_rn = rn.pane("sess-now", 30);
    p_rn.frame(35, 30, NOW);
    save(&p_rn, "room-now-35x30");
    p_rn.key("g");
    p_rn.frame(35, 30, NOW);
    save(&p_rn, "bridge-page-35x30");

    // 6. anukriti-two-claude-35x30
    let anu = R12Room::new("02-running");
    anu.set_usage_model("sess-now", "claude-opus-5-5");
    let anu2 = Origin {
        provider: Provider::Claude,
        session: "claude-campaigns-2".into(),
        worktree: anu.worktree.clone(),
    };
    store::explicit_join(&anu.store, &anu.room, &anu2, None, NOW - 4.).unwrap();
    anu.set_usage_model("claude-campaigns-2", "claude-opus-5-5");
    let mut p_anu = anu.pane("sess-now", 30);
    p_anu.frame(35, 30, NOW);
    save(&p_anu, "anukriti-two-claude-35x30");

    set_cell_override(None);
}
