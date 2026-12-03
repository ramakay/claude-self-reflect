use csr_engine::bridge::{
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
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant, UNIX_EPOCH},
};

const VIEWER: &str = "viewer-claude";
const PEER: &str = "peer-codex";
const RUN: &str = "0ae18241-02f2-4048-be31-204ba55e4455";
const CONFIG: &str = r#"
schema = 1

[defaults]
timezone = "America/Los_Angeles"
watch_poll_secs = 30

[safety]
forbid_args = []
forbid_grants = []
deny = []
agy_workdir_without_env = true
one_implementer_per_worktree = true
stop_only_own_pid = true
max_live_runs = 3

[gates.codex]
kind = "reading"
group = "Codex"
window = "weekly"
min_left_pct = 10
max_age_secs = 3600

[kits.plain]
rules = "/dev/null"
studio = "none"
kickoff = "/dev/null"

[lanes.sol]
provider = "codex"
binary = "/usr/bin/true"
model = "fixture"
gates = ["codex"]
kit = "plain"
max_live = 1
"#;
const COMMAND_GATE: &str = r#"
[gates.codex]
kind = "command"
argv = ["/usr/bin/false"]
block_exit = 75
unknown_exit = 69
on_unknown = "block"
when = ["before", "after"]
min_left_pct = 10
"#;

fn write(path: &Path, value: Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value.to_string()).unwrap();
}

fn check(case: &str, first: &str, second: Option<&str>) {
    use clap::Parser;
    #[derive(Parser)]
    struct Args {
        #[command(flatten)]
        pane: PaneArgs,
    }
    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_path_buf());
    let repo = home.path().join("repo");
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os().filter(|(k, _)| k.to_string_lossy().starts_with("GIT_")) {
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
        &[Provider::Claude, Provider::Codex],
    )
    .unwrap();
    Storage::open(&paths.db).unwrap();
    let (room, worktree) =
        scope::resolve_room(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
    let db = BridgeStore::open(&store::default_path(&paths.keep)).unwrap();
    let viewer = Origin {
        provider: Provider::Claude,
        session: VIEWER.into(),
        worktree: worktree.clone(),
    };
    let peer = Origin {
        provider: if case == "compacting" {
            Provider::Claude
        } else {
            Provider::Codex
        },
        session: if case == "compacting" {
            "peer-claude"
        } else {
            PEER
        }
        .into(),
        worktree,
    };
    let proc = scope::proc_info(std::process::id()).unwrap();
    let live = Some((proc.pid, proc.started_at_us));
    let last_seen = now
        - match case {
            "away" => 7200.,
            "age-boundary" => 90.,
            _ => 60.,
        };
    if case != "no-quota-gate" {
        db.publish(
            PublishRequest {
                room: room.clone(),
                origin: peer.clone(),
                kind: ItemKind::Decision,
                summary: "Fixture bridge event".into(),
                data: json!({}),
                to: None,
                body: None,
                enforce_body_cap: false,
                trust: Trust::Observed,
                event_key: "earlier".into(),
                caused_by: None,
                observed_at: now - 840.,
                ttl_secs: None,
            },
            None,
        )
        .unwrap();
    }
    let viewer_seen = now - if case == "age-boundary" { 7200. } else { 60. };
    store::explicit_join(&db, &room, &viewer, live, viewer_seen).unwrap();
    store::explicit_join(&db, &room, &peer, live, last_seen).unwrap();
    let config = match case {
        "command-quota" => {
            let gate = CONFIG.find("[gates.codex]").unwrap();
            let kit = CONFIG.find("[kits.plain]").unwrap();
            format!("{}{COMMAND_GATE}\n{}", &CONFIG[..gate], &CONFIG[kit..])
        }
        "no-quota-gate" => CONFIG.replace("gates = [\"codex\"]", "gates = []"),
        _ => CONFIG.to_owned(),
    };
    fs::write(paths.keep.join("bridge.toml"), config).unwrap();
    fs::write(paths.keep.join("reader"), "neon").unwrap();
    write(
        &paths.keep.join("neon/looks").join(format!("{VIEWER}.json")),
        json!({"at": now - 8400.}),
    );
    write(
        &paths.keep.join("agy-usage.json"),
        json!({
            "at": now - if case == "stale-quota" { 3601. } else { 60. },
            "groups": [{"name": "Codex", "buckets": [{
                "window": "weekly", "left": if case == "paused" { 0.08 } else { 0.80 },
                "resets": now + 7200.
            }]}]
        }),
    );
    if case == "compacting" {
        for who in [&viewer, &peer] {
            write(
                &paths
                    .keep
                    .join("compacting")
                    .join(format!("{}.json", who.session)),
                json!({"at": now - 40.}),
            );
            db.begin_turn(&room, who, "active", Some("Work"), now - 720.)
                .unwrap();
        }
    } else if case == "working" {
        db.begin_turn(&room, &peer, "active", Some("Work"), now - 720.)
            .unwrap();
    } else if matches!(case, "lost" | "ended") {
        // A turn opened 10 hours ago that never closed: its run's process died or its end was
        // recorded (`ended`), and the session never closed the turn.
        db.begin_turn(&room, &peer, "active", Some("Work"), now - 36_000.)
            .unwrap();
    }
    if matches!(case, "paused" | "muted") {
        db.mute_session(PEER, Some(now + 3600.), now).unwrap();
    }
    if matches!(
        case,
        "running" | "working" | "lost" | "ended" | "command-quota"
    ) || case.starts_with("stopped")
    {
        let dir = home.path().join("run");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("brief.md"), "## Build\n1. Build the pane\n").unwrap();
        let stopped = case.starts_with("stopped");
        let manual = case == "stopped-manual";
        let detail = match case {
            "stopped-loop" => "looping, stopped · repeated phrases",
            "stopped-manual" => "stopped by agy:lead",
            _ if stopped => "looping, stopped · step 2 · 64000 input tokens · input token ceiling",
            _ => "",
        };
        let readings = if case == "command-quota" {
            let at = chrono::DateTime::from_timestamp((now - 60.) as i64, 0).unwrap();
            json!([{"name": "codex", "at": at.to_rfc3339(), "message": "18% left", "blocked": false}])
        } else {
            json!([])
        };
        let mut run = json!({
            "id": RUN, "lane": "sol", "worktree": repo, "directory": dir, "label": "BRX2",
            "room": room, "lead": viewer, "task_key": "fixture",
            "conversation": if stopped || case == "command-quota" { "previous-codex" } else { PEER },
            "provider": "codex", "model": "", "created": now - 2400.,
            // The lost run's process is gone: no pid, no exit record, state still "running".
            "pid": if case == "lost" { 0 } else { proc.pid },
            "start": if case == "lost" { 0 } else { proc.started_at_us },
            "argv": "", "state": if manual { "stopped" } else if stopped || case == "ended" { "looping, stopped" } else if case == "command-quota" { "done" } else { "running" },
            "detail": detail,
            "last_item": "", "grants": [], "before": [], "after": readings, "attempt": 1
        });
        if manual {
            run["stopped_by"] = json!({"at": now - 599., "provider": "agy", "session": "lead"});
        }
        let state_path = dir.join("state.json");
        write(&state_path, run.clone());
        if matches!(case, "lost" | "ended") {
            // Its last write was 10 hours ago.
            fs::File::open(&state_path)
                .unwrap()
                .set_modified(UNIX_EPOCH + Duration::from_secs_f64(now - 36_000.))
                .unwrap();
        }
        if stopped {
            let age = match case {
                "stopped-recent" | "stopped-loop" => 599.,
                "stopped" => 1799.,
                _ => 1800.,
            };
            let stopped_at = UNIX_EPOCH + Duration::from_secs_f64(now - age);
            fs::File::open(&state_path)
                .unwrap()
                .set_modified(stopped_at)
                .unwrap();
        }
        write(
            &paths
                .keep
                .join("bridge-control")
                .join(RUN)
                .join("state.json"),
            run,
        );
        if matches!(case, "stopped-recent" | "stopped-manual") {
            for (at, visible) in [(now, true), (now + 1., false)] {
                let snapshot = load_snapshot(&paths.keep, &repo, VIEWER, at).with_card(
                    &paths,
                    &repo,
                    VIEWER,
                    &Value::Null,
                    &Value::Null,
                    at,
                );
                let worker = snapshot
                    .card
                    .nodes
                    .iter()
                    .find(|node| node.run.as_ref().is_some_and(|detail| detail.run_id == RUN));
                assert_eq!(worker.is_some(), visible, "{at}: {:?}", snapshot.card.nodes);
                if let Some(worker) = worker {
                    assert_eq!(worker.sessions, ["previous-codex"]);
                    assert_eq!(worker.role.as_deref(), Some("worker"));
                    assert_eq!(
                        worker.state,
                        if manual {
                            "stopped by agy:lead"
                        } else {
                            "looping, stopped"
                        }
                    );
                    assert!(worker.working_since.is_none());
                }
            }
        }
    }

    let args = Args::parse_from([
        "test",
        "--repo",
        repo.to_str().unwrap(),
        "--sid",
        VIEWER,
        "--frame",
        "--cols",
        "35",
        "--rows",
        "30",
    ])
    .pane;
    let cell = (26, 58);
    kitty::set_cell_override(Some(cell));
    for (theme, color) in [(Theme::Dark, "dark"), (Theme::Light, "light")] {
        let mut pane = Pane::new(paths.clone(), &args);
        pane.theme = theme;
        pane.pixels = true;
        pane.enable_cards();
        for page in ["home", "bridge"] {
            if page == "bridge" {
                pane.key("g");
            }
            let lines = pane.frame(35, 30, now);
            let metrics = pane.instrument_metrics.as_ref().unwrap_or_else(|| {
                panic!(
                    "{case}/{page}/{color}: no instrument metrics: {:?}",
                    &lines[..3]
                );
            });
            let shown: Vec<_> = metrics.text_runs.iter().map(|row| row.4.as_str()).collect();
            if let Some(out) = std::env::var_os("CSR_BRIDGE_STATUS_PNG") {
                let image = png::compose(&lines, &pane.placed, 35, 30, cell, theme).unwrap();
                image
                    .save(Path::new(&out).join(format!("{case}-{page}-{color}.png")))
                    .unwrap();
            }
            assert!(
                shown.contains(&first),
                "{case}/{page}/{color}: {first:?} missing: {shown:?}"
            );
            if matches!(case, "lost" | "ended") {
                assert!(
                    // The node row's `working · 10h`. The Bridge page's turn feed keeps its own
                    // bare `working` word for an open turn; that is not a run row.
                    !shown.iter().any(|s| s.starts_with("working ·")),
                    "{case}/{page}/{color}: a dead run reads working: {shown:?}"
                );
            }
            if case == "compacting" && page == "home" {
                assert!(
                    shown.contains(&"Compacting · 40s"),
                    "{case}/{page}/{color}: viewer compaction missing: {shown:?}"
                );
            }
            if let Some(second) = second {
                assert!(
                    shown.iter().any(|s| s.starts_with(second)),
                    "{case}/{page}/{color}: {second:?} missing: {shown:?}"
                );
            }
            for role_or_time in [
                if page == "home" {
                    "this session"
                } else {
                    "you are here"
                },
                "dreamer",
                "Read 140m ago",
            ] {
                assert!(
                    shown.contains(&role_or_time),
                    "{case}/{page}/{color}: {role_or_time:?} missing: {shown:?}"
                );
            }
            if matches!(case, "running" | "working") {
                let map_role = if page == "home" { "worker" } else { "builder" };
                // A named node's smaller line is "<vendor> · <role>" (T1.6).
                let suffix = format!(" · {map_role}");
                assert!(
                    shown.iter().any(|s| *s == map_role || s.ends_with(&suffix)),
                    "{case}/{page}/{color}: {map_role} map role missing: {shown:?}"
                );
                if page == "bridge" {
                    assert!(
                        shown
                            .iter()
                            .any(|s| s.ends_with("Codex (fixture) · worker")),
                        "{case}/{page}/{color}: worker identity missing from Nodes: {shown:?}"
                    );
                }
            }
            if case == "age-boundary" {
                let initial = pane.placed.clone();
                for offset in [5., 30., 59.5] {
                    pane.frame(35, 30, now + offset);
                    assert!(
                        pane.placed == initial,
                        "{page}/{color}: redrew at +{offset}s"
                    );
                }
                pane.frame(35, 30, now + 60.);
                assert!(pane.placed != initial, "{page}/{color}: missed age redraw");
                let metrics = pane.instrument_metrics.as_ref().unwrap();
                assert!(
                    metrics
                        .text_runs
                        .iter()
                        .any(|row| row.4 == "last turn 15m ago"),
                    "{page}/{color}: missing updated last-turn age"
                );
                let updated = pane.placed.clone();
                pane.frame(35, 30, now + 60.5);
                assert!(
                    pane.placed == updated,
                    "{page}/{color}: redrew after boundary"
                );
            }
        }
    }
    kitty::set_cell_override(None);
}

#[test]
fn compacting() {
    check("compacting", "compacting · 40s", None);
}
#[test]
fn working() {
    check("working", "working · 12m", None);
}
#[test]
fn a_run_whose_process_is_gone_reads_lost_not_working() {
    check("lost", "lost", Some("last seen 10h ago"));
}
#[test]
fn a_run_with_a_recorded_end_and_an_unclosed_turn_reads_ended_not_working() {
    check("ended", "looping, stopped", Some("ended 10h ago"));
}
#[test]
fn running() {
    check("running", "running BRX2 · 40m", Some("Build the pane"));
}
#[test]
fn paused() {
    check("paused", "paused · quota 8%", Some("resets "));
}
#[test]
fn muted() {
    check("muted", "muted", Some("until "));
}
#[test]
fn stopped() {
    check("stopped", "stopped · ceiling", None);
}
#[test]
fn stopped_worker_node_expires_at_ten_minutes() {
    check("stopped-recent", "stopped · ceiling", None);
}
#[test]
fn manually_stopped_worker_keeps_its_identity_and_attribution() {
    check("stopped-manual", "stopped by agy:lead", None);
}
#[test]
fn stopped_without_ceiling_keeps_its_reason() {
    check("stopped-loop", "looping, stopped", None);
}
#[test]
fn stopped_expires_at_thirty_minutes() {
    check("stopped-expired", "ready", Some("last turn 14m ago"));
}
#[test]
fn ready() {
    check("ready", "ready", Some("last turn 14m ago"));
}
#[test]
fn clock_boundary_updates_last_turn_age_after_quiet_frames() {
    check("age-boundary", "ready", Some("last turn 14m ago"));
}
#[test]
fn away() {
    check("away", "away", Some("seen 2h ago"));
}
#[test]
fn ready_without_quota_gate() {
    check("no-quota-gate", "ready", Some("last turn 1m ago"));
}
#[test]
fn stale_required_quota() {
    check("stale-quota", "away", Some("seen 1m ago"));
}
#[test]
fn ready_with_stored_command_reading() {
    check("command-quota", "ready", Some("last turn 14m ago"));
}
