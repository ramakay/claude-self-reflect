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
        let lead = self.origin(VIEWER);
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

fn rows_of(shown: &[String]) -> Vec<&str> {
    shown
        .iter()
        .map(String::as_str)
        .filter(|s| s.starts_with(SUB))
        .collect()
}

#[test]
fn t8_lead_with_three_children_says_3_sub_and_draws_three_rows() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    fx.child("a1", "Reel worker Hypit", WORKING);
    fx.child("a2", "Cover collage worker", QUIET);
    fx.child("a3", "Fetch pricing pages", DONE);
    for theme in [Theme::Dark, Theme::Light] {
        let (home, bridge) = pages(&fx, theme, "three");
        assert!(
            home.iter().any(|s| s == "lead · 3 sub"),
            "Home lacks `lead · 3 sub`: {home:?}"
        );
        assert!(
            !home.iter().any(|s| s.contains(SUB)),
            "Home must count children, not list them: {home:?}"
        );
        assert_eq!(rows_of(&bridge).len(), 3, "{bridge:?}");
        for state in ["working · 12m", "quiet · 4m", "done · 40s"] {
            assert!(bridge.iter().any(|s| s == state), "{state}: {bridge:?}");
        }
        assert!(
            !bridge.iter().any(|s| s.contains("more subagents")),
            "{bridge:?}"
        );
    }
}

#[test]
fn t8_a_lone_lead_with_a_child_is_not_compact() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    let (home, _) = pages(&fx, Theme::Dark, "alone");
    assert!(
        home.iter().any(|s| s.contains("no other agents")),
        "no children: the Home card stays compact: {home:?}"
    );
    fx.child("a1", "Reel worker Hypit", WORKING);
    let (home, _) = pages(&fx, Theme::Dark, "alone");
    assert!(
        !home.iter().any(|s| s.contains("no other agents")),
        "a lead with a live child is not alone: {home:?}"
    );
    assert!(home.iter().any(|s| s == "lead · 1 sub"), "{home:?}");
}

#[test]
fn t8_five_children_draw_three_rows_and_a_fold_line() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    for (i, desc) in ["One", "Two", "Three", "Four", "Five"].iter().enumerate() {
        fx.child(&format!("a{i}"), desc, if i < 2 { WORKING } else { QUIET });
    }
    let (home, bridge) = pages(&fx, Theme::Dark, "five");
    assert!(home.iter().any(|s| s == "lead · 5 sub"), "{home:?}");
    assert_eq!(rows_of(&bridge).len(), 3, "{bridge:?}");
    assert!(
        bridge.iter().any(|s| s == "+2 more subagents"),
        "fold line missing: {bridge:?}"
    );
    // Working children come first.
    let states: Vec<&str> = bridge
        .iter()
        .map(String::as_str)
        .filter(|s| s.starts_with("working ·") || s.starts_with("quiet ·"))
        .collect();
    assert_eq!(
        states[..2],
        ["working · 12m", "working · 12m"],
        "{states:?}"
    );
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
    assert!(
        bridge4.iter().any(|s| s.ends_with("lead · 4 sub")),
        "the Bridge map's lead line carries the count: {bridge4:?}"
    );
    assert_eq!(strip(home0), strip(home4), "Home nodes changed");
    assert_eq!(strip(bridge0), strip(bridge4), "Bridge nodes changed");
}

#[test]
fn t8_children_redraw_on_the_minute_and_leave_two_minutes_after_finishing() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    fx.child("a1", "Cover collage worker", QUIET);
    fx.child("a2", "Fetch pricing pages", DONE);
    let mut pane = fx.pane(Theme::Dark);
    pane.key("g");
    let shown = runs(&mut pane, fx.now);
    assert!(shown.iter().any(|s| s == "quiet · 4m"), "{shown:?}");
    assert!(shown.iter().any(|s| s == "done · 40s"), "{shown:?}");
    let shown = runs(&mut pane, fx.now + 60.5);
    assert!(
        shown.iter().any(|s| s == "quiet · 5m"),
        "missed the minute: {shown:?}"
    );
    assert!(shown.iter().any(|s| s == "done · 1m"), "{shown:?}");
    // Done at now-40s: it leaves the pane 120 s after finishing.
    let shown = runs(&mut pane, fx.now + 81.);
    assert!(
        !shown.iter().any(|s| s.starts_with("done ·")),
        "a finished child must leave after 2 minutes: {shown:?}"
    );
    assert_eq!(rows_of(&shown).len(), 1, "{shown:?}");
    kitty::set_cell_override(None);
}

#[test]
fn t8_a_child_item_names_the_child_in_its_headline() {
    let fx = Fx::new(&[]);
    let publish = |event_key: &str, data: Value, at: f64| {
        fx.db
            .publish(
                PublishRequest {
                    room: fx.room.clone(),
                    origin: fx.origin(VIEWER),
                    kind: ItemKind::FileChanged,
                    summary: "Edited src/lib.rs".into(),
                    data,
                    to: None,
                    body: None,
                    enforce_body_cap: false,
                    trust: Trust::Observed,
                    event_key: event_key.into(),
                    caused_by: None,
                    observed_at: at,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
    };
    publish("parent", json!({}), fx.now - 20.);
    publish(
        "child",
        json!({"agent": {"id": "a1", "type": "general-purpose", "desc": "Reel worker Hypit", "depth": 1}}),
        fx.now - 10.,
    );
    let snapshot = load_snapshot(fx.keep(), &fx.repo, VIEWER, fx.now);
    let headlines: Vec<&str> = snapshot.rows.iter().map(|r| r.headline.as_str()).collect();
    assert!(
        headlines.contains(&"Claude edited src/lib.rs"),
        "{headlines:?}"
    );
    assert!(
        headlines.contains(&"Claude subagent (Reel worker Hypit) edited src/lib.rs"),
        "{headlines:?}"
    );
    assert!(snapshot
        .rows
        .iter()
        .all(|r| r.headline.starts_with(&r.origin_label)));
}

// T9: `bridge ps`.

fn cli_command(fx: &Fx, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
    command
        .env("HOME", fx.home.path())
        .env("CODEX_HOME", fx.home.path().join(".codex"))
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CSR_BRIDGE_RUN")
        .env_remove("CSR_NO_BRIDGE")
        .env_remove("CLAUDE_CODE_SESSION_ID")
        .current_dir(&fx.repo)
        .args(["companion", "bridge"])
        .args(args);
    command
}

fn cli(fx: &Fx, args: &[&str]) -> std::process::Output {
    cli_command(fx, args).output().unwrap()
}

fn ps_json(fx: &Fx) -> Vec<Value> {
    let out = cli(fx, &["ps", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice::<Value>(&out.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// One live Codex run in the room, written the way `bridge run` leaves it.
fn live_run(fx: &Fx) {
    let proc = scope::proc_info(std::process::id()).unwrap();
    let dir = fx.home.path().join("run");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("brief.md"), "## Build\n1. Build the pane\n").unwrap();
    let run = json!({
        "id": RUN, "lane": "sol", "worktree": fx.repo, "directory": dir, "label": "BRX2",
        "room": fx.room, "lead": fx.origin(VIEWER), "task_key": "fixture",
        "conversation": "peer-codex", "provider": "codex", "model": "", "created": fx.now - 2400.,
        "pid": proc.pid, "start": proc.started_at_us, "argv": "", "state": "running",
        "detail": "", "last_item": "", "grants": [], "before": [], "after": [], "attempt": 1
    });
    for path in [
        dir.join("state.json"),
        fx.keep()
            .join("bridge-control")
            .join(RUN)
            .join("state.json"),
    ] {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, run.to_string()).unwrap();
    }
}

#[test]
fn t9_ps_lists_children_after_the_runs_and_leaves_run_rows_alone() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    live_run(&fx);
    let before = ps_json(&fx);
    assert_eq!(before.len(), 1, "{before:?}");
    assert!(
        before[0].get("kind").is_none(),
        "run rows stay as they were"
    );
    let text_before = String::from_utf8(cli(&fx, &["ps"]).stdout).unwrap();
    assert!(!text_before.lines().any(|l| l.starts_with("sub ")));

    for (i, state) in [WORKING, WORKING, QUIET, DONE, DONE]
        .into_iter()
        .enumerate()
    {
        fx.child(&format!("agent-{i}"), &format!("Worker {i}"), state);
    }
    let rows = ps_json(&fx);
    let (subs, runs): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r["kind"] == "subagent");
    assert_eq!(subs.len(), 5, "{rows:?}");
    assert_eq!(runs, before.iter().collect::<Vec<_>>(), "run rows changed");
    // Children come after the runs.
    assert!(rows[..1].iter().all(|r| r["kind"] != "subagent"));
    // Every key a run row has is on every child, so an old reader of the array does not fail.
    let keys: BTreeSet<_> = before[0].as_object().unwrap().keys().cloned().collect();
    for sub in &subs {
        let have: BTreeSet<_> = sub.as_object().unwrap().keys().cloned().collect();
        assert!(
            keys.is_subset(&have),
            "missing {:?}",
            keys.difference(&have)
        );
        assert_eq!(sub["lead"]["session"], VIEWER);
        assert_eq!(sub["worker"], "claude");
        assert!(sub["worker_label"].as_str().unwrap().starts_with(SUB));
    }
    let live: Vec<_> = subs.iter().filter(|s| s["live"] == true).collect();
    assert_eq!(live.len(), 3, "done children are not live");
    assert!(subs.iter().any(|s| s["state"] == "done"));
    assert!(runs.iter().all(|r| r["live"] == true));

    let text = String::from_utf8(cli(&fx, &["ps"]).stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    let first_sub = lines.iter().position(|l| l.starts_with("sub ")).unwrap();
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("sub ")).count(),
        5,
        "{text}"
    );
    assert!(
        lines[..first_sub].iter().all(|l| l.starts_with("sol ")),
        "{text}"
    );
    assert!(lines[first_sub].contains("agent-"), "{text}");
    assert!(
        lines[first_sub].contains(SUB.trim_end_matches(" · ")),
        "{text}"
    );
}

#[test]
fn t9_ps_with_no_database_prints_the_runs_and_creates_nothing() {
    let fx = Fx::new(&[]);
    live_run(&fx);
    let db = store::default_path(fx.keep());
    for suffix in ["", "-wal", "-shm"] {
        let mut name = db.clone().into_os_string();
        name.push(suffix);
        let _ = fs::remove_file(name);
    }
    let rows = ps_json(&fx);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(!db.exists(), "ps must not create bridge.db");
}

#[test]
fn t9_ps_keeps_run_output_when_the_child_database_is_locked() {
    let fx = Fx::new(&[]);
    live_run(&fx);
    fx.child("locked-child", "Child behind the lock", WORKING);
    let mut text_cmd = cli_command(&fx, &["ps"]);
    let mut json_cmd = cli_command(&fx, &["ps", "--json"]);
    let db = store::default_path(fx.keep());
    drop(fx.db);
    let locker = rusqlite::Connection::open(db).unwrap();
    locker
        .execute_batch(
            "PRAGMA locking_mode = EXCLUSIVE;
             BEGIN EXCLUSIVE;
             INSERT INTO bridge_maintenance(name) VALUES ('held-lock');",
        )
        .unwrap();

    // Hold the lock until both subprocesses exit, beyond their SQLite busy timeout.
    for (command, as_json) in [(&mut text_cmd, false), (&mut json_cmd, true)] {
        let out = command.output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(out.status.success(), "{stderr}");
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        assert!(
            stderr.starts_with("bridge ps: could not read child agents"),
            "{stderr}"
        );
        assert!(stderr.contains("database is locked"), "{stderr}");
        if as_json {
            let rows: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0]["run"], RUN);
        } else {
            let stdout = String::from_utf8(out.stdout).unwrap();
            assert!(
                stdout.starts_with("sol ") && stdout.contains(RUN),
                "{stdout}"
            );
            assert!(!stdout.lines().any(|line| line.starts_with("sub ")));
        }
    }
}

fn scan_metadata(fx: &Fx, id: &str) -> PathBuf {
    let project = fx.home.path().join(".claude/projects/proj");
    let subagents = project.join(VIEWER).join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(project.join(format!("{VIEWER}.jsonl")), "{}\n").unwrap();
    let path = subagents.join(format!("agent-{id}.meta.json"));
    fs::write(
        &path,
        r#"{"agentType":"Explore","description":"Scanned child"}"#,
    )
    .unwrap();
    path
}

#[test]
fn t9_ps_writable_persists_scanned_children() {
    let fx = Fx::new(&[]);
    let metadata = scan_metadata(&fx, "scanned-child");
    let child_present = || {
        ps_json(&fx)
            .iter()
            .any(|row| row["agent_id"] == "scanned-child")
    };
    assert!(child_present(), "first ps should discover the child");
    fs::remove_file(metadata).unwrap();
    assert!(child_present(), "second ps should read the persisted child");
}

#[cfg(unix)]
struct RestorePerms(Vec<(PathBuf, u32)>);

#[cfg(unix)]
impl Drop for RestorePerms {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for (path, mode) in &self.0 {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(*mode));
        }
    }
}

#[cfg(unix)]
fn chmod_keep_readonly(keep: &Path, db_path: &Path) -> RestorePerms {
    use std::os::unix::fs::PermissionsExt;
    let mut restore = vec![(keep.to_path_buf(), 0o700)];
    let mut targets = vec![db_path.to_path_buf()];
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = db_path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        if sidecar_path.exists() {
            targets.push(sidecar_path);
        }
    }
    for file in &targets {
        fs::set_permissions(file, fs::Permissions::from_mode(0o400)).unwrap();
        restore.push((file.clone(), 0o600));
    }
    fs::set_permissions(keep, fs::Permissions::from_mode(0o500)).unwrap();
    RestorePerms(restore)
}

#[cfg(unix)]
#[test]
fn t9_ps_readonly_sandbox_shows_recorded_and_scanned_children_without_persisting() {
    if unsafe { libc::geteuid() == 0 } {
        return;
    }
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    fx.child("recorded-1", "Recorded one", WORKING);
    fx.child("recorded-2", "Recorded two", Age(2400., 31. * 60., None));
    let refreshed = scan_metadata(&fx, "recorded-2");
    let modified = std::time::UNIX_EPOCH + Duration::from_secs_f64(fx.now - 3. * 60.);
    fs::File::open(refreshed)
        .unwrap()
        .set_modified(modified)
        .unwrap();

    // Also stage a third scan-discovered Claude subagent on disk without calling scan_claude.
    let proj = fx.home.path().join(".claude/projects/proj");
    let subagents = proj.join(VIEWER).join("subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(proj.join(format!("{VIEWER}.jsonl")), "{}\n").unwrap();
    fs::write(
        subagents.join("agent-scanned-3.meta.json"),
        json!({
            "agentType": "Explore",
            "description": "Scanned three",
            "model": "claude-opus-5-5",
            "spawnDepth": 1,
        })
        .to_string(),
    )
    .unwrap();

    let db_path = store::default_path(fx.keep());
    let _restore = chmod_keep_readonly(fx.keep(), &db_path);

    let run_probe = |args: &[&str]| -> Output {
        #[cfg(target_os = "macos")]
        {
            let csr_dir = fx
                .home
                .path()
                .canonicalize()
                .unwrap()
                .join(".claude-self-reflect");
            let profile = fx.home.path().join("deny.sb");
            fs::write(
                &profile,
                format!(
                    "(version 1)\n(allow default)\n(deny file-write* (subpath \"{}\"))\n",
                    csr_dir.display()
                ),
            )
            .unwrap();
            let mut cmd = Command::new("/usr/bin/sandbox-exec");
            cmd.arg("-f")
                .arg(&profile)
                .arg(env!("CARGO_BIN_EXE_csr-engine"));
            cmd.env("HOME", fx.home.path())
                .env("CODEX_HOME", fx.home.path().join(".codex"))
                .env_remove("CLAUDE_CONFIG_DIR")
                .env_remove("CSR_BRIDGE_RUN")
                .env_remove("CSR_NO_BRIDGE")
                .env_remove("CLAUDE_CODE_SESSION_ID")
                .current_dir(&fx.repo)
                .args(["companion", "bridge"])
                .args(args)
                .output()
                .unwrap()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Command::new(env!("CARGO_BIN_EXE_csr-engine"))
                .env("HOME", fx.home.path())
                .env("CODEX_HOME", fx.home.path().join(".codex"))
                .env_remove("CLAUDE_CONFIG_DIR")
                .env_remove("CSR_BRIDGE_RUN")
                .env_remove("CSR_NO_BRIDGE")
                .env_remove("CLAUDE_CODE_SESSION_ID")
                .current_dir(&fx.repo)
                .args(["companion", "bridge"])
                .args(args)
                .output()
                .unwrap()
        }
    };
    use std::process::Output;

    for args in [
        &["status"][..],
        &["team"][..],
        &["brief"][..],
        &["lead", "elect"][..],
        &["lead", "elect", "--stats"][..],
    ] {
        let out = run_probe(args);
        assert!(
            out.status.success(),
            "{args:?} failed under sandbox: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let ps_out = run_probe(&["ps", "--json"]);
    assert!(
        ps_out.status.success(),
        "ps --json failed under sandbox: {}",
        String::from_utf8_lossy(&ps_out.stderr)
    );
    let rows: Vec<Value> = serde_json::from_slice::<Value>(&ps_out.stdout)
        .unwrap()
        .as_array()
        .unwrap()
        .clone();
    let sub_ids: BTreeSet<String> = rows
        .iter()
        .filter(|r| r["kind"] == "subagent")
        .filter_map(|r| r["agent_id"].as_str().map(str::to_owned))
        .collect();
    for expected in ["recorded-1", "recorded-2", "scanned-3"] {
        assert!(
            sub_ids.contains(expected),
            "missing child {expected} in sandboxed ps output: {rows:?}"
        );
    }

    drop(_restore);
    let persisted: i64 = rusqlite::Connection::open(&db_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM bridge_agents", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        persisted, 2,
        "scan-discovered child must be merged in memory without persisting"
    );

    let refreshed_row = |rows: &[Value]| {
        let mut row = rows
            .iter()
            .find(|row| row["agent_id"] == "recorded-2")
            .unwrap()
            .clone();
        // The subprocesses sample the clock independently.
        row.as_object_mut().unwrap().remove("age_secs");
        row
    };
    let readonly = refreshed_row(&rows);
    let writable = refreshed_row(&ps_json(&fx));
    assert_eq!(readonly["state"], "quiet");
    assert_eq!(readonly["live"], true);
    assert_eq!(readonly, writable);
}

// S2b: background tasks, who leads, header words, whose peer it is.

const SECRET: &str = "SECRET_TOKEN_123";

/// A Claude Code 2.1.332 transcript for `session`: `started` background shells (a Bash tool_use
/// carrying a command, then the tool result with `backgroundTaskId`), then a `<task-notification>`
/// with a status for each id in `ended`. Last written `age` seconds ago.
fn transcript(fx: &Fx, session: &str, started: usize, ended: &[usize], age: f64) {
    let mut lines = Vec::new();
    for n in 1..=started {
        lines.push(
            json!({"type": "assistant", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": format!("toolu_{n}"), "name": "Bash",
             "input": {"command": format!("sleep 999 # {SECRET}"), "run_in_background": true}}]}}),
        );
        lines.push(json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": format!("toolu_{n}"), "content": "started"}]},
            "toolUseResult": {"stdout": "", "interrupted": false, "backgroundTaskId": format!("bgtask{n}")}}));
    }
    for n in ended {
        lines.push(json!({"type": "user", "message": {"role": "user", "content": format!(
            "<task-notification>\n<task-id>bgtask{n}</task-id>\n<tool-use-id>toolu_{n}</tool-use-id>\n\
             <output-file>/tmp/x</output-file>\n<status>completed</status>\n\
             <summary>Background command \"sleep 999 # {SECRET}\" completed (exit code 0)</summary>\n\
             </task-notification>")},
            "origin": {"kind": "task-notification"}}));
    }
    let dir = fx.paths.projects.join("-fixture-project");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{session}.jsonl"));
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    fs::write(&path, text.join("\n") + "\n").unwrap();
    let at = std::time::SystemTime::now() - Duration::from_secs_f64(age);
    fs::File::open(&path).unwrap().set_modified(at).unwrap();
}

#[test]
fn s2b_bg_shells_count_on_the_lead_line_and_never_show_a_command() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    fx.child("a1", "Reel worker Hypit", WORKING);
    fx.child("a2", "Cover collage worker", QUIET);
    transcript(&fx, VIEWER, 3, &[2], 30.);
    for theme in [Theme::Dark, Theme::Light] {
        let (home, bridge) = pages(&fx, theme, "bg");
        assert!(
            home.iter().any(|s| s == "lead · 2 sub · 2 bg"),
            "Home lacks `lead · 2 sub · 2 bg`: {home:?}"
        );
        // The map's smaller line opens with "vendor · model" for a named session (T1.6).
        assert!(
            bridge.iter().any(|s| s.ends_with("lead · 2 sub · 2 bg")),
            "the Bridge page draws `2 bg` on the lead's role line: {bridge:?}"
        );
        for run in home.iter().chain(&bridge) {
            assert!(!run.contains(SECRET), "a command reached the pane: {run}");
            assert!(
                !run.contains("sleep 999"),
                "a command reached the pane: {run}"
            );
        }
    }
}

#[test]
fn s2c_a_command_moved_to_the_background_after_its_timeout_counts_too() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    // One explicit background shell, two commands moved to the background by the timeout
    // (the id is only in the tool result's words), one of the moved ones then finished.
    transcript(&fx, VIEWER, 1, &[], 30.);
    let path = fx
        .paths
        .projects
        .join("-fixture-project")
        .join(format!("{VIEWER}.jsonl"));
    let mut text = fs::read_to_string(&path).unwrap();
    for n in 1..=2 {
        text.push_str(
            &json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": format!("toolu_m{n}"), "content": format!(
                "Command did not complete within its 120s timeout and was moved to the background \
                 (ID: mvtask{n}). Output is being written to: /tmp/{SECRET}.output. You will be \
                 notified when it completes.")}]}})
            .to_string(),
        );
        text.push('\n');
    }
    text.push_str(
        &json!({"type": "user", "message": {"role": "user", "content": format!(
        "<task-notification>\n<task-id>mvtask1</task-id>\n<status>failed</status>\n\
         <summary>{SECRET}</summary>\n</task-notification>")},
        "origin": {"kind": "task-notification"}})
        .to_string(),
    );
    text.push('\n');
    fs::write(&path, text).unwrap();
    let (home, bridge) = pages(&fx, Theme::Dark, "bg-moved");
    assert!(home.iter().any(|s| s == "lead · 2 bg"), "{home:?}");
    for run in home.iter().chain(&bridge) {
        assert!(
            !run.contains(SECRET),
            "a command or path reached the pane: {run}"
        );
    }
}

#[test]
fn s2b_a_lead_with_bg_shells_and_no_children_says_so() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    transcript(&fx, VIEWER, 3, &[], 30.);
    let (home, _) = pages(&fx, Theme::Dark, "bg-only");
    assert!(home.iter().any(|s| s == "lead · 3 bg"), "{home:?}");
}

#[test]
fn s2b_a_killed_session_stops_counting_ten_minutes_after_its_last_write() {
    let fx = Fx::new(&[]);
    fx.viewer_leads();
    fx.child("a1", "Reel worker Hypit", WORKING);
    transcript(&fx, VIEWER, 3, &[1], 11. * 60.);
    let (home, bridge) = pages(&fx, Theme::Dark, "bg-killed");
    assert!(home.iter().any(|s| s == "lead · 1 sub"), "{home:?}");
    assert!(
        !home.iter().chain(&bridge).any(|s| s.ends_with(" bg")),
        "a session silent for 11 minutes holds no bg tasks"
    );
}

/// The room lead is the Codex session `peer-codex`. `ended`: its record says the lead ended,
/// as a headless `codex exec` lead does after every turn. It is still the lead.
fn codex_lead(fx: &Fx, ended: bool) {
    let lead = Origin {
        provider: Provider::Codex,
        session: "peer-codex".into(),
        worktree: fx.worktree.clone(),
    };
    let records = fx.keep().join("bridge-leads");
    fs::create_dir_all(&records).unwrap();
    fs::write(
        records.join(blake3::hash(fx.room.as_bytes()).to_hex().as_str()),
        json!({
            "lead": lead,
            "info": {"origin": lead, "harness": "Codex", "model": "gpt-6-astra", "role": "lead",
                     "label": "Codex (gpt-6-astra)"},
            "observers": {}, "since": fx.now, "ended": ended, "handoff": "Fixture",
            "pending": false, "closing_note": "", "launchers": {}
        })
        .to_string(),
    )
    .unwrap();
}

/// Room lead Codex, viewer Claude: the Codex node says `lead`; the viewer says `you are here`.
fn check_codex_lead(fx: &Fx, case: &str) {
    for theme in [Theme::Dark, Theme::Light] {
        let (home, bridge) = pages(fx, theme, case);
        assert!(
            bridge.iter().any(|s| s.ends_with("Codex (Astra) · lead")),
            "the Codex lead needs its lead word in Nodes: {bridge:?}"
        );
        assert!(bridge.iter().any(|s| s == "you are here"), "{bridge:?}");
        // A named node's map line is "<vendor> · <model> · lead" (T1.6).
        assert_eq!(
            (bridge.iter())
                .filter(|s| *s == "lead" || s.ends_with(" · lead") && !s.contains(" (Astra)"))
                .count(),
            1,
            "one lead marker on the map, on the Codex node: {bridge:?}"
        );
        assert!(
            !home.iter().any(|s| s == "this session · lead"),
            "the viewer is not the lead: {home:?}"
        );
        assert!(
            home.iter().any(|s| s == "lead"),
            "Home draws the lead word on the Codex node: {home:?}"
        );
    }
}

#[test]
fn s2b_the_room_lead_draws_lead_and_the_viewer_does_not() {
    for ended in [false, true] {
        let fx = Fx::new(&[("peer-codex", Provider::Codex)]);
        codex_lead(&fx, ended);
        check_codex_lead(&fx, "lead-codex");
    }
}

#[test]
fn s2b_a_room_with_no_lead_record_draws_no_lead_word() {
    let fx = Fx::new(&[("peer-codex", Provider::Codex)]);
    let (home, bridge) = pages(&fx, Theme::Dark, "no-lead");
    for shown in [&home, &bridge] {
        assert!(
            !shown.iter().any(|s| s == "lead" || s.ends_with(" · lead")),
            "no lead record, no lead word: {shown:?}"
        );
    }
    // The viewer is the root, as before.
    let mut pane = fx.pane(Theme::Dark);
    pane.key("g");
    runs(&mut pane, fx.now);
    assert!(top_of(&pane, "you are here") < top_of(&pane, "Codex"));
    kitty::set_cell_override(None);
}

/// The top of the first run with these words on the Bridge page.
fn top_of(pane: &Pane, words: &str) -> f32 {
    pane.instrument_metrics
        .as_ref()
        .unwrap()
        .text_runs
        .iter()
        .filter(|run| run.4 == words)
        .map(|run| run.1)
        .fold(f32::MAX, f32::min)
}

#[test]
fn milestone_t1_2_lead_root_you_are_here() {
    // An ended lead record is still the lead: the root, with the viewer a child.
    let fx = Fx::new(&[("peer-codex", Provider::Codex)]);
    codex_lead(&fx, true);
    for theme in [Theme::Dark, Theme::Light] {
        let mut pane = fx.pane(theme);
        pane.key("g");
        let shown = runs(&mut pane, fx.now);
        // Map nodes are captioned by session name (T1.6). The header names the viewer too, at
        // the top of the page, so the viewer's map caption is its lowest run.
        // The lead's session is `peer-codex`; a Codex fallback name takes the id's last four.
        let lead = top_of(&pane, "codex-odex");
        let viewer = (pane.instrument_metrics.as_ref().unwrap().text_runs.iter())
            .filter(|run| run.4 == "claude-view")
            .map(|run| run.1)
            .fold(f32::MIN, f32::max);
        let here = top_of(&pane, "you are here");
        assert!(
            lead < viewer,
            "the Codex lead is the root, above the viewer ({lead} vs {viewer}): {shown:?}"
        );
        assert!(
            here > lead && (here - viewer).abs() < 40.,
            "`you are here` marks the viewer below the lead ({lead} {here} {viewer}): {shown:?}"
        );
    }
    kitty::set_cell_override(None);
    // The viewer leads: it stays the root.
    let fx = Fx::new(&[("peer-codex", Provider::Codex)]);
    fx.viewer_leads();
    let mut pane = fx.pane(Theme::Dark);
    pane.key("g");
    let shown = runs(&mut pane, fx.now);
    // A named node's role line opens with "vendor · model" (T1.6): "Claude · Opus · lead".
    let here = top_of(&pane, "you are here");
    let lead = (pane.instrument_metrics.as_ref().unwrap().text_runs.iter())
        .filter(|run| run.4 == "lead" || run.4.ends_with(" · lead"))
        .map(|run| run.1)
        .fold(f32::MAX, f32::min);
    assert!(
        here < top_of(&pane, "Codex"),
        "the viewer that leads is the root: {shown:?}"
    );
    // One node carries both words: `lead` sits under the same icon as `you are here`.
    assert_eq!(shown.iter().filter(|s| *s == "you are here").count(), 1);
    assert!(
        lead > here && lead - here < 90.,
        "one node carries `lead` and `you are here` ({here} {lead}): {shown:?}"
    );
    kitty::set_cell_override(None);
}

#[test]
fn s2b_a_room_lead_that_is_not_enrolled_is_still_drawn_as_lead() {
    for ended in [false, true] {
        let fx = Fx::new(&[]);
        codex_lead(&fx, ended);
        check_codex_lead(&fx, "lead-unenrolled");
    }
}

/// A Claude transcript whose newest assistant entry runs `model`.
fn model_transcript(fx: &Fx, session: &str, model: &str) {
    let dir = fx.paths.projects.join("-fixture-project");
    fs::create_dir_all(&dir).unwrap();
    let line = json!({"type": "assistant",
        "message": {"role": "assistant", "model": model, "content": []}});
    fs::write(dir.join(format!("{session}.jsonl")), format!("{line}\n")).unwrap();
}

#[test]
fn milestone_t1_3_nodes_group_under_their_open_task_and_its_lead() {
    let fx = Fx::new(&[("peer-codex", Provider::Codex), ("peer-agy", Provider::Agy)]);
    fx.viewer_leads();
    let publish =
        |kind: ItemKind, from: Provider, session: &str, to: &str, summary: &str, at: f64| {
            fx.db
                .publish(
                    PublishRequest {
                        room: fx.room.clone(),
                        origin: Origin {
                            provider: from,
                            session: session.into(),
                            worktree: fx.worktree.clone(),
                        },
                        kind,
                        summary: summary.into(),
                        data: json!({}),
                        to: Some(to.into()),
                        body: None,
                        enforce_body_cap: false,
                        trust: Trust::Observed,
                        event_key: format!("{session}-{summary}"),
                        caused_by: None,
                        observed_at: at,
                        ttl_secs: None,
                    },
                    None,
                )
                .unwrap();
        };
    let team = "Build the pane · led by Claude Code (Opus)";
    // No task yet: no heading, the list is as before.
    let (_, bridge) = pages(&fx, Theme::Dark, "teams-none");
    assert!(
        !bridge.iter().any(|s| s.contains(" · led by ")),
        "{bridge:?}"
    );
    assert!(!bridge.iter().any(|s| s == "Other"), "{bridge:?}");

    publish(
        ItemKind::Task,
        Provider::Claude,
        VIEWER,
        "peer-codex",
        "Build the pane",
        fx.now - 60.,
    );
    for theme in [Theme::Dark, Theme::Light] {
        let mut pane = fx.pane(theme);
        pane.key("g");
        let shown = runs(&mut pane, fx.now);
        assert!(shown.iter().any(|s| s == team), "{team}: {shown:?}");
        assert!(
            shown.iter().any(|s| s == "Other"),
            "nodes bound to no task sit under Other: {shown:?}"
        );
        assert!(
            top_of(&pane, team) < top_of(&pane, "Other"),
            "the team comes before Other: {shown:?}"
        );
    }
    kitty::set_cell_override(None);
    pages(&fx, Theme::Dark, "teams");
    pages(&fx, Theme::Light, "teams");
    // The worker answers: the task is done and the team is gone.
    publish(
        ItemKind::Answer,
        Provider::Codex,
        "peer-codex",
        VIEWER,
        "Pane built",
        fx.now - 30.,
    );
    let (_, bridge) = pages(&fx, Theme::Dark, "teams-done");
    assert!(
        !bridge.iter().any(|s| s.contains(" · led by ")),
        "{bridge:?}"
    );
}

#[test]
fn milestone_t1_4_load_balancer_in_words_on_the_bridge_page() {
    let fx = Fx::new(&[("peer-codex", Provider::Codex)]);
    codex_lead(&fx, false);
    // Setup's auto hand-off on: the words `bridge status` prints.
    let config = fx.keep().join("bridge.toml");
    let text = fs::read_to_string(&config).unwrap();
    assert!(text.contains("auto_handoff = false"), "{text}");
    fs::write(
        &config,
        text.replace("auto_handoff = false", "auto_handoff = true"),
    )
    .unwrap();
    for theme in [Theme::Dark, Theme::Light] {
        let (_, bridge) = pages(&fx, theme, "balancer");
        for want in [
            "Load balancer · Lead: Codex (Astra)",
            "Auto lead hand-off: on (below floor + 5 points)",
            "Week left · Claude no reading · Codex no reading · Gemini no reading",
        ] {
            assert!(bridge.iter().any(|s| s == want), "{want}: {bridge:?}");
        }
    }
    // Off says how to turn it on.
    fs::write(&config, text).unwrap();
    let (_, bridge) = pages(&fx, Theme::Dark, "balancer-off");
    assert!(
        bridge
            .iter()
            .any(|s| s == "Auto lead hand-off: off (setup can turn it on)"),
        "{bridge:?}"
    );
}

#[test]
fn s2c_a_cut_label_draws_the_model_word_alone_on_the_node_map() {
    let fable = "11111111-aaaa-4aaa-8aaa-fable0000001";
    let opus = "11111111-aaaa-4aaa-8aaa-opus00000001";
    let fx = Fx::new(&[
        (fable, Provider::Claude),
        (opus, Provider::Claude),
        ("peer-codex", Provider::Codex),
        ("peer-agy", Provider::Agy),
    ]);
    model_transcript(&fx, fable, "claude-fable-5-2");
    model_transcript(&fx, opus, "claude-opus-5-5");
    for theme in [Theme::Dark, Theme::Light] {
        let (_, bridge) = pages(&fx, theme, "model-word");
        // A named node (T1.6) carries the model word on its "vendor · model" line.
        for word in ["Fable", "Opus"] {
            assert!(
                bridge
                    .iter()
                    .any(|s| s == word || s.ends_with(&format!(" · {word}"))),
                "{word} missing: {bridge:?}"
            );
        }
        assert!(
            !bridge.iter().any(|s| s.starts_with("Claude Code…")),
            "a Claude label was cut to the harness: {bridge:?}"
        );
    }
}

#[test]
fn s2b_the_header_says_what_it_counts() {
    let fx = Fx::new(&[("peer-codex", Provider::Codex)]);
    // The Bridge page. The Home card keeps its words: 216 frame goldens hold them.
    let (_, bridge) = pages(&fx, Theme::Dark, "header");
    assert!(
        !bridge.iter().any(|s| s.contains(" for Claude")),
        "old header words: {bridge:?}"
    );
    assert!(
        bridge
            .iter()
            .any(|s| s.contains(" agents · ") && s.ends_with(" waiting for you")),
        "no plain header: {bridge:?}"
    );
}

#[test]
fn s2b_a_claude_peer_row_says_whose_it_is() {
    let fx = Fx::new(&[("e06aaf1b-1111-2222-3333-444455556666", Provider::Claude)]);
    let (_, bridge) = pages(&fx, Theme::Dark, "whose");
    // Its roster name (T1.6; with no registry entry, the short-id fallback) names it.
    assert!(
        bridge.iter().any(|s| s == "claude-e06a"),
        "the other Claude session is not named: {bridge:?}"
    );
    assert!(
        !bridge.iter().any(|s| s.contains("viewer-c")),
        "this session is not tagged: {bridge:?}"
    );
}

#[test]
fn s4_stale_unfinished_subagent_never_reads_running_or_working() {
    use csr_engine::bridge::agents::{state, AgentState, PANE_DONE_SECS, STALE_SECS};

    let now = 1_800_000_000.0;
    let mut rec = AgentRecord::new(
        AgentKey {
            parent_session: VIEWER.into(),
            agent_id: "a97a0e0931c87903a".into(),
        },
        Provider::Claude,
        "r_test",
        now - STALE_SECS - 60.0,
    );
    rec.started_at = now - STALE_SECS - 120.0;
    rec.finished_at = None;
    let (st, since) = state(&rec, now);
    eprintln!("=== s4 stale direct state ===\nstate={st:?} since={since}");
    assert_eq!(
        st,
        AgentState::Done,
        "stale unfinished record must read Done"
    );
    assert_eq!(since, rec.last_seen + STALE_SECS);

    let fx = Fx::new(&[]);
    fx.viewer_leads();
    // Stale past PANE_DONE_SECS: must not show at all.
    fx.child(
        "a97a0e0931c87903a",
        "Very stale worker",
        Age(STALE_SECS + 400., STALE_SECS + PANE_DONE_SECS + 60., None),
    );
    // Just turned stale (30s past STALE_SECS, within PANE_DONE_SECS): must read done, not working/quiet.
    fx.child(
        "a97a0e0931c87903b",
        "Recently staled worker",
        Age(STALE_SECS + 120., STALE_SECS + 30., None),
    );
    let (home, bridge) = pages(&fx, Theme::Dark, "s4-stale");
    eprintln!("=== s4 stale pane ===\nhome={home:#?}\nbridge={bridge:#?}");
    assert!(
        !bridge.iter().any(|s| s.contains("Very stale worker")),
        "very stale child must not be shown: {bridge:?}"
    );
    assert!(
        !bridge
            .iter()
            .any(|s| s.starts_with("working ·") || s.starts_with("quiet ·")),
        "stale unfinished children must never read working or quiet: {bridge:?}"
    );
    assert!(
        bridge.iter().any(|s| s == "done · 30s"),
        "recently staled child must read done · 30s: {bridge:?}"
    );
}

#[test]
fn s4_peer_subline_keeps_sub_count_when_truncated() {
    let peer_claude = "e06aaf1b-1111-2222-3333-444455556666";
    let fx = Fx::new(&[
        (peer_claude, Provider::Claude),
        ("peer-codex", Provider::Codex),
        ("peer-agy", Provider::Agy),
    ]);
    fx.viewer_leads();
    model_transcript(&fx, peer_claude, "claude-opus-5-5");
    fs::create_dir_all(fx.keep().join("usage")).unwrap();
    fs::write(
        fx.keep().join("usage").join(format!("{peer_claude}.json")),
        json!({"at": fx.now, "model": {"id": "claude-opus-5-5"}}).to_string(),
    )
    .unwrap();
    transcript(&fx, peer_claude, 3, &[], 30.);

    let mut child = AgentRecord::new(
        AgentKey {
            parent_session: peer_claude.into(),
            agent_id: "aa65e075d7ae4fdf8".into(),
        },
        Provider::Claude,
        fx.room.clone(),
        fx.now,
    );
    child.description = Some("diagnose maayakaar-77 bridge".into());
    child.agent_type = Some("general-purpose".into());
    child.model = Some("opus".into());
    child.shape = Some("background".into());
    child.started_at = fx.now - 60.;
    child.last_seen = fx.now - 10.;
    assert!(fx.db.upsert_agent(&child).unwrap());

    for theme in [Theme::Dark, Theme::Light] {
        let mut pane = fx.pane(theme);
        pane.key("g");
        let bridge = runs(&mut pane, fx.now);
        let m = pane.instrument_metrics.as_ref().unwrap();
        let lb_y = m
            .text_runs
            .iter()
            .find(|r| r.4.starts_with("Load balancer"))
            .map(|r| r.1)
            .expect("Load balancer card");
        let peer_cap = m
            .text_runs
            .iter()
            .find(|r| r.4 == "claude-e06a")
            .expect("claude-e06a peer caption");
        let peer_x = (peer_cap.0 + peer_cap.2) * 0.5;
        let peer_bottom = peer_cap.3;
        let peer_sublines: Vec<&str> = m
            .text_runs
            .iter()
            .filter(|r| {
                r.1 >= peer_bottom - 2.0
                    && r.1 < lb_y
                    && (((r.0 + r.2) * 0.5) - peer_x).abs() < 20.0
                    && !r.4.starts_with("└ ")
            })
            .map(|r| r.4.as_str())
            .collect();
        eprintln!("=== s4 peer subline ({theme:?}) ===\n{peer_sublines:#?}");
        assert!(
            peer_sublines
                .iter()
                .any(|s| s.contains("1 sub") && !s.contains('…')),
            "{theme:?}: peer subline beneath claude-e06a dropped or mangled `1 sub`: {peer_sublines:?} (all={bridge:?})"
        );
        kitty::set_cell_override(None);
    }
}

#[test]
fn s4_unenrolled_lead_counts_bg_tasks() {
    let fx = Fx::new(&[]);
    let lead_id = "lead-unenrolled";
    let lead = fx.origin(lead_id);
    let records = fx.keep().join("bridge-leads");
    fs::create_dir_all(&records).unwrap();
    fs::write(
        records.join(blake3::hash(fx.room.as_bytes()).to_hex().as_str()),
        json!({
            "lead": lead,
            "info": {"origin": lead, "harness": "Claude Code", "model": "Opus", "role": "lead",
                     "label": "Claude Code (Opus)"},
            "observers": {}, "since": fx.now, "ended": false, "handoff": "Fixture",
            "pending": false, "closing_note": "", "launchers": {}
        })
        .to_string(),
    )
    .unwrap();
    transcript(&fx, lead_id, 2, &[], 30.);

    let (home, bridge) = pages(&fx, Theme::Dark, "s4-unenrolled-bg");
    eprintln!("=== s4 unenrolled lead bg ===\nhome={home:#?}\nbridge={bridge:#?}");
    assert!(
        home.iter().any(|s| s == "lead · 2 bg"),
        "Home missed `2 bg` for unenrolled lead: {home:?}"
    );
    assert!(
        bridge.iter().any(|s| s.ends_with("lead · 2 bg")),
        "Bridge missed `2 bg` for unenrolled lead: {bridge:?}"
    );
}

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

#[test]
fn s4_router_map_shows_branch_rows_from_viewer_and_parent_views() {
    let parent = "0c829848-lead-parent";
    let fx = Fx::new(&[(parent, Provider::Claude)]);
    let lead = fx.origin(parent);
    let records = fx.keep().join("bridge-leads");
    fs::create_dir_all(&records).unwrap();
    fs::write(
        records.join(blake3::hash(fx.room.as_bytes()).to_hex().as_str()),
        json!({
            "lead": lead,
            "info": {"origin": lead, "harness": "Claude Code", "model": "Opus", "role": "lead",
                     "label": "Claude Code (Opus)"},
            "observers": {}, "since": fx.now, "ended": false, "handoff": "Fixture",
            "pending": false, "closing_note": "", "launchers": {}
        })
        .to_string(),
    )
    .unwrap();

    add_child(
        &fx,
        parent,
        "aa65e075d7ae4fdf8",
        "diagnose maayakaar-77 bridge",
        60.,
        10.,
        None,
    );
    // A child done more than PANE_DONE_SECS ago must not show in map branches or header count.
    add_child(
        &fx,
        parent,
        "old_done_1",
        "Expired child",
        400.,
        300.,
        Some(200.),
    );

    for (who, sid) in [("viewer", VIEWER), ("parent", parent)] {
        let mut home_limit_30 = None;
        for rows_n in [30, 20] {
            for theme in [Theme::Dark, Theme::Light] {
                let mut pane = pane_at(&fx, sid, rows_n, theme);
                let home = runs_at(&mut pane, rows_n, fx.now);
                let limit = pane.instrument_metrics.as_ref().unwrap().limit;
                if theme == Theme::Dark {
                    if rows_n == 30 {
                        home_limit_30 = Some(limit);
                    } else {
                        let limit_30 = home_limit_30.unwrap();
                        assert!(
                            limit < limit_30,
                            "{who} 35x{rows_n} must render shorter than 35x30: {limit} vs {limit_30}"
                        );
                    }
                }
                assert_no_overlaps(&pane, &format!("{who}-home-35x{rows_n}-{theme:?}"));
                let expected_home = if who == "parent" {
                    "3 agents · 1 sub · 0 for Claude Code (Opus) · lead"
                } else {
                    "3 agents · 1 sub · 0 for Claude"
                };
                assert!(
                    home.iter().any(|s| s == expected_home),
                    "{who} 35x{rows_n} {theme:?}: Home header missing `{expected_home}`: {home:?}"
                );

                pane.key("g");
                let bridge = runs_at(&mut pane, rows_n, fx.now);
                assert_no_overlaps(&pane, &format!("{who}-bridge-35x{rows_n}-{theme:?}"));
                assert!(
                    bridge
                        .iter()
                        .any(|s| s == "3 agents · 1 sub · 0 waiting for you"),
                    "{who} 35x{rows_n} {theme:?}: Bridge header missing `1 sub`: {bridge:?}"
                );
                let map = map_runs_above_lb(&pane);
                let map_words: Vec<&str> = map.iter().map(|r| r.4.as_str()).collect();
                assert!(
                    map_words.iter().any(|s| {
                        s.starts_with("└ Opus · ")
                            && s.contains("diagnose maayakaar-77")
                            && s.ends_with(" · 1m")
                    }),
                    "{who} 35x{rows_n} {theme:?}: branch row missing in router map: {map_words:?}"
                );
                assert!(
                    !map_words.iter().any(|s| s.contains("Expired child")),
                    "{who} 35x{rows_n} {theme:?}: expired child in map: {map_words:?}"
                );
                if rows_n == 30 {
                    assert!(
                        bridge
                            .iter()
                            .any(|s| s.starts_with(SUB) && s.contains("diagnose maayakaar-77")),
                        "{who} 35x{rows_n} {theme:?}: Nodes detail row missing: {bridge:?}"
                    );
                }
                kitty::set_cell_override(None);
            }
        }
    }

    // 3 live children under P: at most 2 branch rows + `└ +1 more`, header says `3 sub`.
    add_child(&fx, parent, "b2", "Second worker", 120., 15., None);
    add_child(&fx, parent, "b3", "Third worker", 180., 20., None);
    let mut pane = pane_at(&fx, VIEWER, 30, Theme::Dark);
    let home = runs(&mut pane, fx.now);
    assert!(
        home.iter().any(|s| s == "3 agents · 3 sub · 0 for Claude"),
        "{home:?}"
    );
    pane.key("g");
    let bridge = runs(&mut pane, fx.now);
    assert_no_overlaps(&pane, "three-children-35x30");
    assert!(
        bridge
            .iter()
            .any(|s| s == "3 agents · 3 sub · 0 waiting for you"),
        "{bridge:?}"
    );
    let map = map_runs_above_lb(&pane);
    let branches: Vec<&str> = map
        .iter()
        .map(|r| r.4.as_str())
        .filter(|s| s.starts_with("└ "))
        .collect();
    assert_eq!(branches.len(), 3, "2 rows + +1 more: {branches:?}");
    assert_eq!(
        branches
            .iter()
            .filter(|s| s.starts_with("└ Opus · "))
            .count(),
        2,
        "{branches:?}"
    );
    assert!(branches.contains(&"└ +1 more"), "{branches:?}");
    kitty::set_cell_override(None);
}

#[test]
fn s4_four_peer_map_shows_branch_row_under_non_lead_peer() {
    let peer_claude = "e06aaf1b-1111-2222-3333-444455556666";
    let fx = Fx::new(&[
        (peer_claude, Provider::Claude),
        ("peer-codex", Provider::Codex),
        ("peer-agy", Provider::Agy),
    ]);
    fx.viewer_leads();
    add_child(
        &fx,
        peer_claude,
        "aa65e075d7ae4fdf8",
        "diagnose maayakaar-77 bridge very long description text",
        60.,
        10.,
        None,
    );

    for rows_n in [30, 20] {
        for theme in [Theme::Dark, Theme::Light] {
            let mut pane = pane_at(&fx, VIEWER, rows_n, theme);
            pane.key("g");
            let _bridge = runs_at(&mut pane, rows_n, fx.now);
            assert_no_overlaps(&pane, &format!("four-peer-35x{rows_n}-{theme:?}"));
            let map = map_runs_above_lb(&pane);
            let peer_x = map
                .iter()
                .find(|r| r.4 == "claude-e06a")
                .map(|r| (r.0 + r.2) * 0.5)
                .expect("claude-e06a peer caption");
            let branch = map
                .iter()
                .find(|r| r.4.starts_with("└ Opus"))
                .expect("branch row under non-lead peer");
            let branch_x = (branch.0 + branch.2) * 0.5;
            assert!(
                branch.4.ends_with(" · 1m"),
                "35x{rows_n} {theme:?}: age must never be elided: {:?}",
                branch.4
            );
            assert!(
                (branch_x - peer_x).abs() < 40.,
                "35x{rows_n} {theme:?}: branch row ({branch_x:.1}) not under peer ({peer_x:.1}): {map:?}"
            );
            kitty::set_cell_override(None);
        }
    }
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

fn make_lead_fx() -> (Fx, &'static str, Origin) {
    let parent = "0c829848-lead-parent";
    let fx = Fx::new(&[(parent, Provider::Claude)]);
    let lead = fx.origin(parent);
    let records = fx.keep().join("bridge-leads");
    fs::create_dir_all(&records).unwrap();
    fs::write(
        records.join(blake3::hash(fx.room.as_bytes()).to_hex().as_str()),
        json!({
            "lead": lead,
            "info": {"origin": lead, "harness": "Claude Code", "model": "Opus", "role": "lead",
                     "label": "Claude Code (Opus)"},
            "observers": {}, "since": fx.now, "ended": false, "handoff": "Fixture",
            "pending": false, "closing_note": "", "launchers": {}
        })
        .to_string(),
    )
    .unwrap();
    (fx, parent, lead)
}

fn assert_branch_budget(
    rows_n: usize,
    turns: &[(usize, usize)],
    children: &[(&str, &str, f64, f64, Option<f64>)],
    expect_summary: Option<&str>,
    expect_branches: bool,
) {
    let (fx, parent, lead) = make_lead_fx();
    for (idx, &(_, steps)) in turns.iter().enumerate() {
        let k = idx + 1;
        seed_keep_turn(&fx, &lead, k, steps, fx.now - 100. - (k as f64) * 10.);
    }

    let mut baselines = Vec::new();
    for theme in [Theme::Dark, Theme::Light] {
        let mut pane = pane_at(&fx, VIEWER, rows_n, theme);
        pane.key("g");
        let bridge = runs_at(&mut pane, rows_n, fx.now);
        baselines.push(visible_turn_ids(&bridge));
        kitty::set_cell_override(None);
    }

    for &(id, desc, started_ago, seen_ago, finished_ago) in children {
        add_child(&fx, parent, id, desc, started_ago, seen_ago, finished_ago);
    }

    let expected_hdr = format!("3 agents · {} sub · 0 waiting for you", children.len());
    for (t_idx, theme) in [Theme::Dark, Theme::Light].into_iter().enumerate() {
        let mut pane = pane_at(&fx, VIEWER, rows_n, theme);
        pane.key("g");
        let bridge = runs_at(&mut pane, rows_n, fx.now);
        assert_no_overlaps(&pane, &format!("budget-35x{rows_n}-{theme:?}"));
        assert!(
            bridge.iter().any(|s| s == &expected_hdr),
            "35x{rows_n} {theme:?}: header missing `{expected_hdr}`: {bridge:?}"
        );
        let map_words: Vec<String> = map_runs_above_lb(&pane).into_iter().map(|r| r.4).collect();
        if expect_branches {
            if let Some(summary) = expect_summary {
                assert!(
                    map_words.iter().any(|s| s == summary),
                    "35x{rows_n} {theme:?}: expected `{summary}` in map: {map_words:?}"
                );
                assert!(
                    !map_words.iter().any(|s| s == "└ +1 more"),
                    "35x{rows_n} {theme:?}: should be folded instead of +1 more: {map_words:?}"
                );
            }
        } else {
            assert!(
                !map_words.iter().any(|s| s.starts_with("└ ")),
                "35x{rows_n} {theme:?}: expected hidden branches to protect page 1 turns: {map_words:?}"
            );
        }
        assert_eq!(
            visible_turn_ids(&bridge),
            baselines[t_idx],
            "35x{rows_n} {theme:?}: visible turn IDs changed from pre-branch baseline"
        );
        kitty::set_cell_override(None);
    }
}

#[test]
fn s4_router_map_folds_branch_rows_to_keep_turns_on_first_screen() {
    let three = [
        ("c1", "First sub", 60., 10., None),
        ("c2", "Second sub", 60., 10., None),
        ("c3", "Third sub", 60., 10., None),
    ];
    assert_branch_budget(
        30,
        &[(1, 3), (2, 3), (3, 3), (4, 3), (5, 0)],
        &three,
        Some("└ 3 subs"),
        true,
    );
    assert_branch_budget(20, &[(1, 1), (2, 3)], &three, Some("└ 3 subs"), true);
}

#[test]
fn s4_single_child_drops_branch_row_instead_of_pushing_turn_off_page_1() {
    let one = [("c1", "Single worker", 60., 10., None)];
    assert_branch_budget(
        30,
        &[(1, 3), (2, 3), (3, 3), (4, 1), (5, 3)],
        &one,
        None,
        false,
    );
    assert_branch_budget(20, &[(1, 1), (2, 0), (3, 3)], &one, None, false);
}

#[test]
fn s4_multi_child_drops_to_hidden_when_folded_still_pushes_turn() {
    let three = [
        ("c1", "First sub", 60., 10., None),
        ("c2", "Second sub", 60., 10., None),
        ("c3", "Third sub", 60., 10., None),
    ];
    assert_branch_budget(
        30,
        &[(1, 3), (2, 3), (3, 2), (4, 0), (5, 3)],
        &three,
        None,
        false,
    );
    assert_branch_budget(20, &[(1, 2), (2, 3)], &three, None, false);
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

#[test]
fn s4_crowded_room_header_counts_folded_parent_subagents() {
    let fx = Fx::new(&[
        ("peer-1", Provider::Claude),
        ("peer-2", Provider::Claude),
        ("peer-3", Provider::Claude),
        ("peer-agy", Provider::Agy),
    ]);
    fx.viewer_leads();
    model_transcript(&fx, "peer-1", "claude-opus-4-5");
    model_transcript(&fx, "peer-2", "claude-sonnet-4-5");
    model_transcript(&fx, "peer-3", "claude-haiku-4-5");
    add_child(
        &fx,
        "peer-agy",
        "folded-c1",
        "Folded parent worker",
        60.,
        10.,
        None,
    );

    for theme in [Theme::Dark, Theme::Light] {
        let mut pane = pane_at(&fx, VIEWER, 30, theme);
        let home = runs_at(&mut pane, 30, fx.now);
        assert!(
            home.iter().any(|s| s.contains("+1 more")),
            "{theme:?}: expected 6th peer folded into +1 more: {home:?}"
        );
        assert!(
            home.iter().any(|s| s.contains("agents · 1 sub · ")),
            "{theme:?}: Home header dropped folded parent's sub count: {home:?}"
        );
        pane.key("g");
        let bridge = runs_at(&mut pane, 30, fx.now);
        assert!(
            bridge
                .iter()
                .any(|s| s.ends_with("agents · 1 sub · 0 waiting for you")),
            "{theme:?}: Bridge header dropped folded parent's sub count: {bridge:?}"
        );
        kitty::set_cell_override(None);
    }
}

#[test]
fn s4_folded_caption_is_state_neutral_for_done_children() {
    let done_two = [
        ("d1", "Finished first", 90., 30., Some(30.)),
        ("d2", "Finished second", 90., 30., Some(30.)),
    ];
    assert_branch_budget(
        30,
        &[(1, 3), (2, 3), (3, 2), (4, 0), (5, 3)],
        &done_two,
        Some("└ 2 subs"),
        true,
    );
}

#[test]
fn s4_four_peer_branch_fits_long_custom_model_cjk_and_zwj_within_column() {
    let peer_claude = "e06aaf1b-1111-2222-3333-444455556666";
    let fx = Fx::new(&[
        (peer_claude, Provider::Claude),
        ("peer-codex", Provider::Codex),
        ("peer-agy", Provider::Agy),
    ]);
    fx.viewer_leads();

    let mut custom = AgentRecord::new(
        AgentKey {
            parent_session: peer_claude.into(),
            agent_id: "long_model_1".into(),
        },
        Provider::Claude,
        fx.room.clone(),
        fx.now,
    );
    custom.model = Some("SuperLongCustomEnterpriseModelName2026".into());
    custom.started_at = fx.now - 60.;
    custom.last_seen = fx.now - 10.;
    assert!(fx.db.upsert_agent(&custom).unwrap());

    let zwj_desc = "診断👩‍💻👨‍👩‍👧長い説明テキスト";
    add_child(&fx, peer_claude, "zwj_cjk_2", zwj_desc, 60., 10., None);

    for rows_n in [30, 20] {
        for theme in [Theme::Dark, Theme::Light] {
            let mut pane = pane_at(&fx, VIEWER, rows_n, theme);
            pane.key("g");
            let _ = runs_at(&mut pane, rows_n, fx.now);
            assert_no_overlaps(&pane, &format!("four-peer-bounds-35x{rows_n}-{theme:?}"));
            let map = map_runs_above_lb(&pane);
            let peer_x = map
                .iter()
                .find(|r| r.4 == "claude-e06a")
                .map(|r| (r.0 + r.2) * 0.5)
                .expect("claude-e06a peer caption");
            let col_w = map
                .iter()
                .filter(|r| r.4 == "Codex" || r.4 == "AGY")
                .map(|r| ((r.0 + r.2) * 0.5 - peer_x).abs())
                .reduce(f32::min)
                .expect("adjacent peer center");
            let col_left = peer_x - col_w * 0.5;
            let col_right = peer_x + col_w * 0.5;

            let peer_branches: Vec<_> = map
                .iter()
                .filter(|r| {
                    r.4.starts_with("└ ") && (((r.0 + r.2) * 0.5) - peer_x).abs() < col_w * 0.5
                })
                .collect();
            assert_eq!(peer_branches.len(), 2, "{peer_branches:?}");
            for run in &peer_branches {
                assert!(
                    run.0 >= col_left - 0.5 && run.2 <= col_right + 0.5,
                    "35x{rows_n} {theme:?}: `{}` ({:.1}..{:.1}) > [{col_left:.1}..{col_right:.1}]",
                    run.4,
                    run.0,
                    run.2
                );
                assert!(
                    run.4.ends_with(" · 1m"),
                    "35x{rows_n} {theme:?}: age elided in {:?}",
                    run.4
                );
            }
            assert!(
                peer_branches
                    .iter()
                    .any(|r| r.4.starts_with("└ SuperLong") && r.4.contains('…')),
                "35x{rows_n} {theme:?}: expected elided custom model row: {peer_branches:?}"
            );
            let cjk_row = peer_branches
                .iter()
                .find(|r| r.4.starts_with("└ Opus · "))
                .expect("CJK/ZWJ branch row");
            if let Some(prefix) = cjk_row
                .4
                .strip_prefix("└ Opus · ")
                .and_then(|s| s.strip_suffix("… · 1m"))
            {
                assert!(zwj_desc.starts_with(prefix), "unexpected cut: {prefix:?}");
                let next = zwj_desc[prefix.len()..].chars().next();
                assert!(
                    !prefix.ends_with('\u{200D}') && next != Some('\u{200D}'),
                    "35x{rows_n} {theme:?}: split inside ZWJ cluster at {prefix:?} ({:?})",
                    cjk_row.4
                );
            }
            kitty::set_cell_override(None);
        }
    }
}
