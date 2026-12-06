use super::*;
use crate::bridge::item::Origin;

const GEMINI: &str = "Gemini Models";

fn window(started_at: f64, ended_at: Option<f64>) -> RunWindow {
    RunWindow {
        started_at,
        ended_at,
        settled: true,
        processes: BTreeMap::new(),
    }
}

fn observed(left_pct: f64, observed_at: f64, age_s: f64) -> Observed {
    Observed {
        group: GEMINI.into(),
        left_pct,
        observed_at,
        age_s,
        resets: Some(9_999.),
    }
}

fn reading(name: &str, observed: Observed) -> Reading {
    Reading {
        name: name.into(),
        at: String::new(),
        message: String::new(),
        blocked: false,
        observed: Some(observed),
    }
}

fn run(id: &str, provider: Provider, model: &str, window: Option<RunWindow>) -> Run {
    Run {
        supervisor: None,
        id: id.into(),
        lane: "neon".into(),
        worktree: "/tmp/wt".into(),
        directory: "/tmp/wt/run".into(),
        label: id.into(),
        room: "r_test".into(),
        lead: Origin {
            provider: Provider::Claude,
            session: "lead".into(),
            worktree: "/tmp/wt".into(),
        },
        task_key: id.into(),
        conversation: None,
        provider,
        model: model.into(),
        created: 900.,
        pid: 0,
        start: 0,
        argv: String::new(),
        state: "done".into(),
        detail: String::new(),
        stopped_by: None,
        sandbox_bypasses: Default::default(),
        last_item: String::new(),
        grants: vec![],
        unguarded: false,
        guard_incident: None,
        budget: None,
        before: vec![],
        after: vec![],
        window,
        attempt: 1,
        seat: false,
        lead_term: 0,
    }
}

/// A Gemini run from 1000 to 1100 with the given `after` sample.
fn gemini_run(after: Option<Observed>) -> Run {
    let mut me = run(
        "me",
        Provider::Agy,
        "gemini-4-neon-high",
        Some(window(1000., Some(1100.))),
    );
    me.before.push(reading("gemini", observed(56.7, 960., 40.)));
    me.after.extend(after.map(|a| reading("gemini", a)));
    me
}

fn none_alive(_: &Run) -> bool {
    false
}

#[test]
fn gate_delta_reports_points_and_freshness_from_snapshots() {
    let me = gemini_run(Some(observed(55.9, 1105., 35.)));
    let all = [];
    let got = compute(&me, &all, 1200., &none_alive);
    assert_eq!(got.len(), 1);
    let d = &got[0];
    assert_eq!(d.gate, "gemini");
    assert_eq!(d.status, Status::Ok);
    assert_eq!(d.before_pct, Some(56.7));
    assert_eq!(d.after_pct, Some(55.9));
    assert!(
        (d.delta_pts.unwrap() + 0.8).abs() < 1e-9,
        "{:?}",
        d.delta_pts
    );
    assert_eq!((d.before_age_s, d.after_age_s), (Some(40), Some(35)));
    assert_eq!(d.shared_runs, 0);
    assert!(
        d.line
            .starts_with("gemini: 56.7% -> 55.9% left (-0.8 pts) · readings 40s/35s old · "),
        "{}",
        d.line
    );
    // The JSON row `bridge ps --json` carries.
    let json = serde_json::to_value(d).unwrap();
    for key in [
        "gate",
        "before_pct",
        "after_pct",
        "delta_pts",
        "before_age_s",
        "after_age_s",
        "shared_runs",
        "status",
    ] {
        assert!(json.get(key).is_some(), "missing {key}");
    }
    assert_eq!(json["status"], "ok");
    // A real zero is a zero: the meter was read after the run and did not move.
    let flat = gemini_run(Some(observed(56.7, 1105., 35.)));
    let d = &compute(&flat, &all, 1200., &none_alive)[0];
    assert_eq!((d.status, d.delta_pts), (Status::Ok, Some(0.)));
}

#[test]
fn gate_delta_is_unknown_not_zero_when_after_reading_is_stale() {
    let all = [];
    // The newest sample is 271 s old at the read and was taken before the run ended.
    let stale = gemini_run(Some(observed(56.7, 1090., 271.)));
    let d = &compute(&stale, &all, 1500., &none_alive)[0];
    assert_eq!(d.status, Status::Stale);
    assert_eq!(d.delta_pts, None);
    assert!(
        d.line.starts_with("gemini: unknown (no fresh reading"),
        "{}",
        d.line
    );
    assert!(!d.line.contains("0.0 pts"), "{}", d.line);
    // A sample taken at the very instant the run ended is not after it either.
    let at_end = gemini_run(Some(observed(56.7, 1100., 5.)));
    let d = &compute(&at_end, &all, 1500., &none_alive)[0];
    assert_eq!((d.status, d.delta_pts), (Status::Stale, None));
    // No after sample at all.
    let missing = gemini_run(None);
    let d = &compute(&missing, &all, 1500., &none_alive)[0];
    assert_eq!((d.status, d.delta_pts), (Status::Unknown, None));
    assert!(d.line.contains("unknown (no fresh reading"), "{}", d.line);
    // A window reset or a meter that went up is not a negative cost.
    let mut reset = gemini_run(Some(observed(90., 1105., 5.)));
    reset.after[0].observed.as_mut().unwrap().resets = Some(99_999.);
    let d = &compute(&reset, &all, 1500., &none_alive)[0];
    assert_eq!((d.status, d.delta_pts), (Status::Unknown, None));
    let up = gemini_run(Some(observed(90., 1105., 5.)));
    let d = &compute(&up, &all, 1500., &none_alive)[0];
    assert_eq!((d.status, d.delta_pts), (Status::Unknown, None));
    // The supervisor is still polling: say so while it can be waiting, not after.
    let mut waiting = gemini_run(Some(observed(56.7, 1090., 271.)));
    waiting.window.as_mut().unwrap().settled = false;
    assert!(compute(&waiting, &all, 1200., &none_alive)[0].pending);
    assert!(!compute(&waiting, &all, 99_999., &none_alive)[0].pending);
    // A run that has not ended has no delta yet.
    let mut live = gemini_run(None);
    live.window.as_mut().unwrap().ended_at = None;
    assert!(compute(&live, &all, 1200., &none_alive).is_empty());
}

#[test]
fn gate_delta_marks_shared_when_another_run_of_the_provider_overlaps() {
    let gemini = "gemini-4-neon-high";
    let other = |id: &str, provider, model: &str, w: RunWindow| run(id, provider, model, Some(w));
    let all = vec![
        // Overlaps from the right and sits on the same Gemini meter.
        other("a", Provider::Agy, gemini, window(1050., Some(1200.))),
        // Still alive, started during the run.
        other("e", Provider::Agy, gemini, window(1090., None)),
        // Same provider, other meter (Claude and GPT models).
        other(
            "b",
            Provider::Agy,
            "claude-opus-5-5",
            window(1050., Some(1200.)),
        ),
        // Other provider.
        other("c", Provider::Codex, "gpt-5.4", window(1050., Some(1200.))),
        // Ended before this run began; started after it ended.
        other("f", Provider::Agy, gemini, window(900., Some(990.))),
        other("d", Provider::Agy, gemini, window(1200., Some(1300.))),
        // Finished with no recorded window: cannot be placed, so it is not counted.
        run("g", Provider::Agy, gemini, None),
    ];
    let mut me = gemini_run(Some(observed(55.9, 1105., 35.)));
    me.window.as_mut().unwrap().processes = BTreeMap::from([("agy".to_owned(), 3)]);
    let alive = |r: &Run| r.id == "e";
    let d = &compute(&me, &all, 1200., &alive)[0];
    assert_eq!(d.shared_runs, 2);
    assert_eq!(d.processes, Some(3));
    assert!(
        d.line.contains("shared: 2 other agy runs (upper bound"),
        "{}",
        d.line
    );
    assert!(
        d.line.contains("3 agy processes alive at run end"),
        "{}",
        d.line
    );
    // The run itself in the registry is never its own neighbour.
    let mut with_me = all;
    with_me.push(gemini_run(None));
    let d = &compute(&me, &with_me, 1200., &alive)[0];
    assert_eq!(d.shared_runs, 2);
    // Alone: the line still says the meter is account-wide.
    let d = &compute(&me, &[], 1200., &none_alive)[0];
    assert_eq!(d.shared_runs, 0);
    assert!(
        d.line.contains("shared: no other bridge agy runs"),
        "{}",
        d.line
    );
}

#[test]
fn gate_delta_flags_the_leads_meter_and_counts_no_foreign_processes() {
    // A Claude-led Gemini run also reads the lead's `claude` gate in its snapshots.
    let mut me = gemini_run(Some(observed(55.9, 1105., 35.)));
    let claude = |left, at, age| {
        let mut o = observed(left, at, age);
        o.group = "Claude".into();
        o
    };
    me.before.push(reading("claude", claude(80., 960., 40.)));
    me.after.push(reading("claude", claude(79., 1105., 5.)));
    me.window.as_mut().unwrap().processes = BTreeMap::from([("claude".to_owned(), 20)]);
    let got = compute(&me, &[], 1200., &none_alive);
    assert_eq!(got.len(), 2);
    assert!(got[0].own_meter && !got[1].own_meter);
    assert!(
        got[1].line.contains("not this run's meter"),
        "{}",
        got[1].line
    );
    assert_eq!(got[1].processes, None, "claude names match desktop helpers");
    assert!(own_meter(&me, got_before(&me, "gemini")));
    assert!(!own_meter(&me, got_before(&me, "claude")));
}

fn got_before<'a>(run: &'a Run, name: &str) -> &'a Observed {
    run.before
        .iter()
        .find(|b| b.name == name)
        .and_then(|b| b.observed.as_ref())
        .unwrap()
}

/// What `bridge ps` prints for a saved run: the same rows, from the registry on disk.
#[test]
fn gate_delta_shows_in_the_ps_rows_of_a_saved_run() {
    let tmp = tempfile::tempdir().unwrap();
    let keep = tmp.path().join(".claude-self-reflect/csr-companion");
    let worktree = tmp.path().join("repo");
    std::fs::create_dir_all(&worktree).unwrap();
    crate::bridge::scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
    let mut me = gemini_run(Some(observed(55.9, 1105., 35.)));
    me.id = uuid::Uuid::new_v4().to_string();
    me.worktree = worktree;
    me.directory = keep.join("bridge-control").join(&me.id);
    me.created = 990.;
    me.lead.worktree = me.worktree.to_string_lossy().into_owned();
    std::fs::create_dir_all(&me.directory).unwrap();
    state::save(&keep, &me).unwrap();
    let rows = crate::bridge::run_cli::ps_rows(&keep).unwrap();
    let row = rows.iter().find(|r| r["run"] == me.id.as_str()).unwrap();
    let delta = &row["gate_delta"][0];
    println!("ps line: {}", delta["line"].as_str().unwrap());
    assert_eq!(delta["gate"], "gemini");
    assert_eq!(delta["status"], "ok");
    assert_eq!(delta["before_age_s"], 40);
    assert_eq!(delta["after_age_s"], 35);
    assert_eq!(delta["shared_runs"], 0);
    assert!(delta["line"].as_str().unwrap().contains("-0.8 pts"));
}

#[test]
fn gate_delta_merge_keeps_the_newer_sample_and_waits_for_every_gate() {
    let mut after = vec![reading("gemini", observed(56.0, 1090., 10.))];
    let names = vec!["gemini".to_owned()];
    assert!(!all_fresh(&after, &names, 1100.));
    // An older sample never replaces a newer one, and a reading with no number is skipped.
    let mut blank = reading("gemini", observed(1., 1., 1.));
    blank.observed = None;
    merge(
        &mut after,
        vec![reading("gemini", observed(40., 1080., 20.)), blank],
    );
    assert_eq!(after[0].observed.as_ref().unwrap().left_pct, 56.0);
    merge(
        &mut after,
        vec![reading("gemini", observed(55.0, 1130., 3.))],
    );
    assert_eq!(after[0].observed.as_ref().unwrap().left_pct, 55.0);
    assert!(all_fresh(&after, &names, 1100.));
    assert!(!all_fresh(&after, &["codex".to_owned()], 1100.));
    assert!(all_fresh(&after, &[], 1100.));
}

fn credit_observed(left_pct: f64, observed_at: f64) -> Observed {
    Observed {
        group: crate::bridge::capacity::API_GROUP.into(),
        left_pct,
        observed_at,
        age_s: 0.,
        resets: None,
    }
}

/// A Claude run on an API lane (its label says so) from 1000 to 1100, with the credit gate and
/// the plan's weekly gate both read before it.
fn api_run(after: Option<Observed>) -> Run {
    let mut me = run(
        "api1",
        Provider::Claude,
        "claude-sonnet-5-5",
        Some(window(1000., Some(1100.))),
    );
    me.label = "api-sonnet (API)".into();
    me.before
        .push(reading("api-credit", credit_observed(90., 990.)));
    let mut plan = observed(70., 990., 10.);
    plan.group = "Claude".into();
    me.before.push(reading("claude-week", plan));
    me.after.extend(after.map(|a| reading("api-credit", a)));
    me
}

#[test]
fn an_api_worker_draws_on_the_api_credit_and_not_on_the_plan_meter() {
    let me = api_run(Some(credit_observed(89.5, 1110.)));
    assert_eq!(group_of(&me), Some("API credit"));
    let got = compute(&me, &[], 1200., &none_alive);
    let credit = got.iter().find(|d| d.gate == "api-credit").unwrap();
    assert_eq!(credit.status, Status::Ok);
    assert!(credit.own_meter);
    assert!((credit.delta_pts.unwrap() + 0.5).abs() < 1e-9);
    assert!(credit
        .line
        .starts_with("api-credit: 90.0% -> 89.5% left (-0.5 pts)"));
    assert!(credit.line.contains("no other bridge api runs"));
    // The plan's gate is not this worker's meter.
    let plan = got.iter().find(|d| d.gate == "claude-week").unwrap();
    assert!(!plan.own_meter);
}

#[test]
fn two_api_workers_share_the_credit_meter_and_a_plan_worker_does_not() {
    let me = api_run(Some(credit_observed(89., 1110.)));
    let mut other = api_run(None);
    other.id = "api2".into();
    other.window = Some(window(1050., Some(1150.)));
    let mut plan_run = run(
        "plan",
        Provider::Claude,
        "claude-opus-5-5",
        Some(window(1000., Some(1100.))),
    );
    plan_run.label = "plan-worker".into();
    let all = [other, plan_run];
    let credit = compute(&me, &all, 1200., &none_alive)
        .into_iter()
        .find(|d| d.gate == "api-credit")
        .unwrap();
    assert_eq!(credit.shared_runs, 1);
    assert!(api_lane_label_cases());
}

fn api_lane_label_cases() -> bool {
    use crate::bridge::api_lane::is_api_label;
    is_api_label("api-sonnet (API)")
        && is_api_label("my label (api-sonnet, API)")
        && !is_api_label("api-sonnet")
        && !is_api_label("API")
}
