use super::*;
use crate::bridge::{
    budget::Budget,
    schema::{Config, Lane},
};
use std::{fs, process::Command};

fn meter(keep: &Path, at: f64, left: f64, resets: f64) {
    fs::write(
        keep.join("agy-usage.json"),
        json!({"at": at, "groups": [
            {"name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.10}]},
            {"name": "Claude and GPT models", "buckets": [
                {"window": "weekly", "left": left, "resets": resets}
            ]}
        ]})
        .to_string(),
    )
    .unwrap();
}

struct Sleeper(Child);

impl Sleeper {
    fn new() -> Self {
        Self(Command::new("/bin/sleep").arg("30").spawn().unwrap())
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn budget1_fake_meter_polls_and_stops_only_its_recorded_child() {
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path();
    fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
    let config: Config = toml::from_str(include_str!("../../bridge.toml")).unwrap();
    let lane: Lane = toml::from_str(
        r#"provider = "agy"
binary = "/bin/false"
model = "claude-sonnet-5-5-medium"
gates = ["agy-claude-gpt"]
kit = "fixture"
max_live = 1"#,
    )
    .unwrap();
    let now = store::now_secs();
    meter(keep, now - 1., 0.90, now + 500.);
    let points = crate::bridge::budget::parse_points("2").unwrap();
    let mut budget = Budget::new(points);
    budget
        .prepare(
            keep,
            &config,
            &lane,
            Provider::Agy,
            "claude-sonnet-5-5-medium",
            &[],
        )
        .unwrap();
    let mut child = Sleeper::new();
    let mut unrelated = Sleeper::new();
    let pid = child.0.id();
    let id = uuid::Uuid::new_v4().to_string();
    let run_dir = keep.join("run");
    fs::create_dir(&run_dir).unwrap();
    fs::create_dir_all(run_state::control(keep, &id).unwrap()).unwrap();
    let room = item::room_id(&keep.to_string_lossy());
    let run: Run = serde_json::from_value(json!({
        "id": id, "lane": "sonnet", "worktree": keep, "directory": run_dir, "label": "fixture",
        "room": room, "lead": {"provider": "codex", "session": "budget-lead", "worktree": keep},
        "task_key": "budget-test", "conversation": "worker", "provider": "agy",
        "model": "claude-sonnet-5-5-medium", "created": now, "pid": pid,
        "start": scope::proc_info(pid).unwrap().started_at_us, "argv": run_state::argv_after_exec(pid, |a| a == "/bin/sleep 30"),
        "state": "running", "detail": "", "last_item": "", "grants": [],
        "before": [], "after": [], "attempt": 1, "budget": budget
    })).unwrap();
    run_state::save(keep, &run).unwrap();
    let tick = Instant::now();
    let mut monitor = Monitor::new(budget, tick);
    meter(keep, now + 1., 0.88, now + 500.);
    assert!(observe_budget(
        keep,
        &run,
        &mut monitor,
        tick + Duration::from_secs(179),
        now + 179.
    )
    .unwrap()
    .is_none());
    assert!(observe_budget(
        keep,
        &run,
        &mut monitor,
        tick + Duration::from_secs(180),
        now + 180.
    )
    .unwrap()
    .is_none());
    meter(keep, now + 181., 0.875, now + 500.);
    assert!(observe_budget(
        keep,
        &run,
        &mut monitor,
        tick + Duration::from_secs(359),
        now + 359.
    )
    .unwrap()
    .is_none());
    let incident = observe_budget(
        keep,
        &run,
        &mut monitor,
        tick + Duration::from_secs(360),
        now + 360.,
    )
    .unwrap()
    .expect("2.5 exceeds a 2-point budget");
    assert!(stop_owned(&run, &mut unrelated.0).is_err());
    handle_incident(keep, &run, &mut child.0, &incident)
        .unwrap()
        .unwrap();
    assert!(child.0.try_wait().unwrap().is_some());
    assert!(unrelated.0.try_wait().unwrap().is_none());
    let saved = run_state::read(keep, &id).unwrap();
    assert_eq!(saved.state, "budget, stopped");
    assert!(saved.detail.contains("2.50 percentage points (budget 2)"));
    assert!(saved
        .detail
        .contains("The meter is account-wide, so other sessions also move it."));
    assert!(
        !saved.last_item.is_empty(),
        "the lead must receive a blocker"
    );
    let db = rusqlite::Connection::open(store::default_path(keep)).unwrap();
    let count: i64 = db.query_row(
        "SELECT count(*) FROM bridge_items WHERE room=?1 AND kind='blocker' AND to_session='budget-lead'",
        [&room],
        |row| row.get(0),
    ).unwrap();
    assert_eq!(count, 1);
}
