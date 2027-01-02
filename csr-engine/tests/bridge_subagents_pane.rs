//! SUBAGENTS1 S2: subagents are worker rows under their lead on the Home card, the Bridge page
//! node map and `bridge ps`. T8 and T9 of `.plans/bridge-card/subagents1/DESIGN.md`.
use csr_engine::bridge::{
    agents::{AgentKey, AgentRecord},
    item::{ItemKind, Origin, Provider, Trust},
    scope,
    store::{self, BridgeStore, PublishRequest},
};
use csr_engine::companion::{
    bridge_view::load_snapshot,
    cli::PaneArgs,
    pane::Pane,
    paths::Paths,
    png,
    render::{kitty, theme::Theme},
};
use csr_engine::storage::Storage;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const VIEWER: &str = "viewer-claude";
const RUN: &str = "0ae18241-02f2-4048-be31-204ba55e4455";
const SUB: &str = "Claude Code (Opus) · subagent · ";
const CELL: (u32, u32) = (26, 58);

/// How a child reads at `now`: seconds since it started, since it was last seen, and since it
/// finished.
#[derive(Clone, Copy)]
struct Age(f64, f64, Option<f64>);
const WORKING: Age = Age(720., 10., None);
const QUIET: Age = Age(900., 240., None);
const DONE: Age = Age(900., 60., Some(40.));

struct Fx {
    home: tempfile::TempDir,
    paths: Paths,
    repo: PathBuf,
    room: String,
    worktree: String,
    db: BridgeStore,
    now: f64,
}

impl Fx {
    /// A git repo with an enrolled, live viewer and the Neon reader, plus `peers` as
    /// `(session, provider)`.
    fn new(peers: &[(&str, Provider)]) -> Self {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().to_path_buf());
        let repo = home.path().join("repo");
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
        let now = store::now_secs().ceil() + 2.;
        scope::set_enabled(
            &paths.keep,
            true,
            "test",
            &[Provider::Claude, Provider::Codex, Provider::Agy],
        )
        .unwrap();
        Storage::open(&paths.db).unwrap();
        let (room, worktree) =
            scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
        let proc = scope::proc_info(std::process::id()).unwrap();
        let live = Some((proc.pid, proc.started_at_us));
        let fx = Self {
            home,
            paths,
            repo,
            room,
            worktree,
            db,
            now,
        };
        store::explicit_join(&fx.db, &fx.room, &fx.origin(VIEWER), live, now - 30.).unwrap();
        for &(session, provider) in peers {
            let origin = Origin {
                provider,
                session: session.into(),
                worktree: fx.worktree.clone(),
            };
            store::explicit_join(&fx.db, &fx.room, &origin, live, now - 60.).unwrap();
        }
        fs::write(fx.paths.keep.join("reader"), "neon").unwrap();
        let looks = fx.paths.keep.join("neon/looks");
        fs::create_dir_all(&looks).unwrap();
        fs::write(
            looks.join(format!("{VIEWER}.json")),
            json!({"at": now - 8400.}).to_string(),
        )
        .unwrap();
        fx
    }

    fn origin(&self, session: &str) -> Origin {
        Origin {
            provider: Provider::Claude,
            session: session.into(),
            worktree: self.worktree.clone(),
        }
    }

    /// The viewer is the room lead, so its node reads `lead`.
    fn viewer_leads(&self) {
        self.set_lead(VIEWER);
    }

    fn set_lead(&self, session: &str) {
        let lead = self.origin(session);
        let records = self.paths.keep.join("bridge-leads");
        fs::create_dir_all(&records).unwrap();
        fs::write(
            records.join(blake3::hash(self.room.as_bytes()).to_hex().as_str()),
            json!({
                "lead": lead,
                "info": {"origin": lead, "harness": "Claude Code", "model": "Opus", "role": "lead",
                         "label": "Claude Code (Opus)"},
                "observers": {}, "since": self.now, "ended": false, "handoff": "Fixture",
                "pending": false, "closing_note": "", "launchers": {}
            })
            .to_string(),
        )
        .unwrap();
    }

    /// One child of the viewer. The parent is live, so the row must be written.
    fn child(&self, id: &str, description: &str, age: Age) {
        let mut rec = AgentRecord::new(
            AgentKey {
                parent_session: VIEWER.into(),
                agent_id: id.into(),
            },
            Provider::Claude,
            self.room.clone(),
            self.now,
        );
        rec.description = Some(description.into());
        rec.agent_type = Some("general-purpose".into());
        rec.model = Some("claude-opus-5-5".into());
        rec.started_at = self.now - age.0;
        rec.last_seen = self.now - age.1;
        rec.finished_at = age.2.map(|done| self.now - done);
        assert!(
            self.db.upsert_agent(&rec).unwrap(),
            "child {id} not written"
        );
    }

    fn args(&self) -> PaneArgs {
        use clap::Parser;
        #[derive(Parser)]
        struct Args {
            #[command(flatten)]
            pane: PaneArgs,
        }
        Args::parse_from([
            "test",
            "--repo",
            self.repo.to_str().unwrap(),
            "--sid",
            VIEWER,
            "--frame",
            "--cols",
            "35",
            "--rows",
            "30",
        ])
        .pane
    }

    fn pane(&self, theme: Theme) -> Pane {
        kitty::set_cell_override(Some(CELL));
        let mut pane = Pane::new(self.paths.clone(), &self.args());
        pane.theme = theme;
        pane.pixels = true;
        pane.enable_cards();
        pane
    }

    fn keep(&self) -> &Path {
        &self.paths.keep
    }
}

fn runs_at(pane: &mut Pane, rows: usize, at: f64) -> Vec<String> {
    pane.frame(35, rows, at);
    pane.instrument_metrics
        .as_ref()
        .expect("instrument metrics")
        .text_runs
        .iter()
        .map(|run| run.4.clone())
        .collect()
}

fn runs(pane: &mut Pane, at: f64) -> Vec<String> {
    runs_at(pane, 30, at)
}

/// Draw Home then the Bridge page, optionally saving the pictures.
fn pages(fx: &Fx, theme: Theme, case: &str) -> (Vec<String>, Vec<String>) {
    let mut pane = fx.pane(theme);
    let mut out = Vec::new();
    for page in ["home", "bridge"] {
        if page == "bridge" {
            pane.key("g");
        }
        let shown = runs(&mut pane, fx.now);
        if let Some(dir) = std::env::var_os("CSR_SUBAGENTS_PNG") {
            let lines = pane.frame(35, 30, fx.now);
            let image = png::compose(&lines, &pane.placed, 35, 30, CELL, theme).unwrap();
            let color = if theme == Theme::Dark {
                "dark"
            } else {
                "light"
            };
            image
                .save(Path::new(&dir).join(format!("{case}-{page}-{color}.png")))
                .unwrap();
        }
        out.push(shown);
    }
    kitty::set_cell_override(None);
    let bridge = out.pop().unwrap();
    (out.pop().unwrap(), bridge)
}

#[test]
fn t8_children_never_change_the_drawn_nodes() {
    let peers = [
        ("peer-codex", Provider::Codex),
        ("peer-claude-a", Provider::Claude),
        ("peer-claude-b", Provider::Claude),
        ("peer-agy", Provider::Agy),
        ("peer-codex-b", Provider::Codex),
    ];
    let fx = Fx::new(&peers);
    fx.viewer_leads();
    let nodes = |at: f64| {
        let snapshot = load_snapshot(fx.keep(), &fx.repo, VIEWER, at).with_card(
            &fx.paths,
            &fx.repo,
            VIEWER,
            &Value::Null,
            &Value::Null,
            at,
        );
        let card = snapshot.card;
        let names: Vec<_> = card
            .nodes
            .iter()
            .map(|n| (n.name.clone(), n.is_self, n.sessions.clone()))
            .collect();
        (names, card.folded_nodes, card.agent_count)
    };
    let strip = |shown: Vec<String>| -> BTreeSet<String> {
        shown
            .into_iter()
            .map(|s| {
                if !s.contains(" · ") {
                    return s;
                }
                s.split(" · ")
                    .filter(|part| {
                        !part
                            .strip_suffix(" sub")
                            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            })
            .filter(|s| {
                !s.starts_with(SUB) && !s.contains("more subagents") && !s.starts_with("└ ")
            })
            .filter(|s| {
                !["working · ", "quiet · ", "done · "]
                    .iter()
                    .any(|p| s.starts_with(p))
            })
            // The masthead's worker counts (row 2) count the subagents on purpose.
            .filter(|s| !(s.starts_with("Claude ") && s.contains(" · Codex ")))
            // The helper tally counts observed subagents independently of node placement.
            .filter(|s| !s.starts_with("Today: "))
            .collect()
    };
    let before = nodes(fx.now);
    let (home0, bridge0) = pages(&fx, Theme::Dark, "nodes0");
    assert!(
        before.0.iter().any(|(label, ..)| label.contains("Neon")),
        "the Neon reader must be drawn: {before:?}"
    );
    assert!(before.0.iter().any(|(_, is_self, _)| *is_self));
    for (i, state) in [WORKING, WORKING, QUIET, DONE].into_iter().enumerate() {
        fx.child(&format!("a{i}"), &format!("Worker {i}"), state);
    }
    let after = nodes(fx.now);
    assert_eq!(before, after, "children changed the node list");
    let (home4, bridge4) = pages(&fx, Theme::Dark, "nodes4");
    assert!(home4.iter().any(|s| s.ends_with(" · 4 sub")), "{home4:?}");
    // Row 2 counts this session's subagents that have not ended: 3 of the 4 (one is Done).
    assert!(home4.iter().any(|s| s.starts_with("Claude 3 · Codex 0")));
    assert!(home0.iter().any(|s| s.starts_with("Claude 0 · Codex 0")));
    assert!(bridge0
        .iter()
        .any(|s| s == "Today: no recorded helper starts"));
    // Just after midnight some of the four started yesterday, and "Today" must not count them.
    let day = |at: f64| {
        chrono::DateTime::from_timestamp(at as i64, 0)
            .unwrap()
            .with_timezone(&chrono::Local)
            .date_naive()
    };
    let started = [WORKING, WORKING, QUIET, DONE]
        .iter()
        .filter(|age| day(fx.now - age.0) == day(fx.now))
        .count();
    let tally = match started {
        0 => "Today: no recorded helper starts".to_owned(),
        n => format!("Today: {n} helpers, {n} Opus."),
    };
    assert!(bridge4.contains(&tally), "{tally}: {bridge4:?}");
    assert!(
        bridge4.iter().any(|s| s.ends_with("lead · 4 sub")),
        "the Bridge map's lead line carries the count: {bridge4:?}"
    );
    assert_eq!(strip(home0), strip(home4), "Home nodes changed");
    assert_eq!(strip(bridge0), strip(bridge4), "Bridge nodes changed");
}

#[path = "support/bridge_subagents_ps.rs"]
mod ps;

fn assert_no_overlaps(pane: &Pane, label: &str) {
    let runs = &pane.instrument_metrics.as_ref().unwrap().text_runs;
    for i in 0..runs.len() {
        for j in i + 1..runs.len() {
            let (a, b) = (&runs[i], &runs[j]);
            let w = a.2.min(b.2) - a.0.max(b.0);
            let h = a.3.min(b.3) - a.1.max(b.1);
            assert!(
                !(w > 0.5 && h > 0.5),
                "{label}: {:?} at ({:.1},{:.1}) overlaps {:?} at ({:.1},{:.1})",
                a.4,
                a.0,
                a.1,
                b.4,
                b.0,
                b.1
            );
        }
    }
}

fn pane_at(fx: &Fx, sid: &str, rows: usize, theme: Theme) -> Pane {
    use clap::Parser;
    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        pane: PaneArgs,
    }
    let args = Args::parse_from([
        "test",
        "--repo",
        fx.repo.to_str().unwrap(),
        "--sid",
        sid,
        "--frame",
        "--cols",
        "35",
        "--rows",
        &rows.to_string(),
    ])
    .pane;
    kitty::set_cell_override(Some(CELL));
    let mut pane = Pane::new(fx.paths.clone(), &args);
    pane.theme = theme;
    pane.pixels = true;
    pane.enable_cards();
    pane
}

fn map_runs_above_lb(pane: &Pane) -> Vec<(f32, f32, f32, f32, String)> {
    let m = pane.instrument_metrics.as_ref().unwrap();
    let stop_y = m
        .text_runs
        .iter()
        .filter(|r| r.4.starts_with("Load balancer") || r.4 == "Nodes")
        .map(|r| r.1)
        .reduce(f32::min)
        .expect("Load balancer or Nodes heading");
    m.text_runs
        .iter()
        .filter(|r| r.1 < stop_y)
        .cloned()
        .collect()
}

fn add_child(
    fx: &Fx,
    parent: &str,
    id: &str,
    desc: &str,
    started_ago: f64,
    seen_ago: f64,
    finished_ago: Option<f64>,
) {
    let mut rec = AgentRecord::new(
        AgentKey {
            parent_session: parent.into(),
            agent_id: id.into(),
        },
        Provider::Claude,
        fx.room.clone(),
        fx.now,
    );
    rec.description = Some(desc.into());
    rec.agent_type = Some("general-purpose".into());
    rec.model = Some("opus".into());
    rec.shape = Some("background".into());
    rec.started_at = fx.now - started_ago;
    rec.last_seen = fx.now - seen_ago;
    rec.finished_at = finished_ago.map(|d| fx.now - d);
    assert!(fx.db.upsert_agent(&rec).unwrap(), "child {id} not written");
}

fn visible_turn_ids(runs: &[String]) -> BTreeSet<String> {
    runs.iter()
        .filter_map(|s| s.split_once("Keep turn "))
        .filter_map(|(_, rest)| rest.split(|c: char| !c.is_ascii_digit()).next())
        .filter(|n| !n.is_empty())
        .map(|n| format!("t-keep-{n}"))
        .collect()
}

fn add_decision_step(fx: &Fx, origin: &Origin, tid: &str, key: &str, at: f64) {
    fx.db
        .publish_in_turn(
            PublishRequest {
                room: fx.room.clone(),
                origin: origin.clone(),
                kind: ItemKind::Decision,
                summary: format!("Decision {key}"),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: key.to_owned(),
                caused_by: None,
                observed_at: at,
                ttl_secs: None,
            },
            None,
            tid,
        )
        .unwrap();
}

fn seed_keep_turn(fx: &Fx, origin: &Origin, k: usize, steps: usize, base_at: f64) -> String {
    let tid = format!("t-keep-{k}");
    let label = format!("Keep turn {k}");
    fx.db
        .begin_turn(&fx.room, origin, &tid, Some(&label), base_at)
        .unwrap();
    fx.db
        .finish_turn(&fx.room, origin, &tid, None, base_at + 1.)
        .unwrap();
    for s in 1..=steps {
        add_decision_step(
            fx,
            origin,
            &tid,
            &format!("{tid}-d{s}"),
            base_at + 0.1 * s as f64,
        );
    }
    tid
}

#[test]
fn s4_zero_turns_on_page_1_never_folds_branches_for_nodes() {
    let fx = Fx::new(&[
        ("peer-1", Provider::Claude),
        ("peer-2", Provider::Codex),
        ("peer-3", Provider::Agy),
    ]);
    fx.viewer_leads();
    let origin = fx.origin(VIEWER);
    seed_keep_turn(&fx, &origin, 1, 3, fx.now - 100.);
    for (id, desc) in [("c1", "First"), ("c2", "Second"), ("c3", "Third")] {
        add_child(&fx, VIEWER, id, desc, 60., 10., None);
    }

    for theme in [Theme::Dark, Theme::Light] {
        let mut pane = pane_at(&fx, VIEWER, 20, theme);
        pane.key("g");
        let bridge = runs_at(&mut pane, 20, fx.now);
        assert_no_overlaps(&pane, &format!("zero-turns-35x20-{theme:?}"));
        assert!(
            visible_turn_ids(&bridge).is_empty(),
            "35x20 {theme:?}: fixture expects 0 turns on page 1: {bridge:?}"
        );
        let map_words: Vec<String> = map_runs_above_lb(&pane).into_iter().map(|r| r.4).collect();
        assert!(
            map_words.iter().any(|s| s == "└ +1 more")
                && map_words.iter().any(|s| s.starts_with("└ Opus · ")),
            "35x20 {theme:?}: 0 turns on page 1 must stay Full instead of folding for Nodes: {map_words:?}"
        );
        kitty::set_cell_override(None);
    }
}
