use super::*;

fn lane(name: &str, provider: Provider, job: Job, live: usize, capacity: usize) -> Lane {
    Lane {
        name: name.into(),
        provider,
        job,
        session: None,
        live,
        capacity,
        gate: None,
        muted: false,
    }
}

fn fleet(lanes: Vec<Lane>) -> Fleet<'static> {
    Fleet {
        lanes,
        peers: &[],
        lead: Some((Provider::Claude, "fixture-lead")),
        viewer: "fixture-lead",
        now: 1_000.,
        global_full: false,
    }
}

#[test]
fn queued_build_prefers_sol_and_reports_why_other_lanes_cannot_run() {
    let mut neon = lane("neon", Provider::Agy, Job::Dreamer, 0, 1);
    neon.gate = Some("quota 12%".into());
    let mut muted = lane("muted", Provider::Codex, Job::Builder, 0, 1);
    muted.muted = true;
    let fleet = fleet(vec![
        lane("spare", Provider::Codex, Job::Builder, 0, 2),
        lane("sol", Provider::Codex, Job::Builder, 1, 2),
        lane("full", Provider::Codex, Job::Builder, 2, 2),
        muted,
        neon,
    ]);
    let choices = fleet.rank(Kind::Build, None);
    let route = |name| {
        let choice = choices
            .iter()
            .find(|choice| choice.lane.as_deref() == Some(name))
            .unwrap();
        (choice.rank, choice.reason.as_deref())
    };
    assert_eq!(route("sol"), (Some(1), None));
    assert_eq!(route("spare"), (Some(2), None));
    assert_eq!(route("neon"), (None, Some("quota 12%")));
    assert_eq!(route("full"), (None, Some("full 2/2")));
    assert_eq!(route("muted"), (None, Some("muted")));
}

#[test]
fn empty_queue_shows_work_by_role_and_global_capacity_blocks_builds() {
    let mut fleet = fleet(vec![
        lane("sol", Provider::Codex, Job::Builder, 1, 2),
        lane("neon", Provider::Agy, Job::Dreamer, 0, 1),
    ]);
    assert_eq!(
        fleet.routing(None, false).fallback,
        [
            "Build → sol",
            "Research / images → neon",
            "Browser → Claude session (unassigned)",
            "Review / install → the lead itself",
        ]
    );
    fleet.global_full = true;
    assert!(fleet
        .rank(Kind::Build, None)
        .iter()
        .all(|choice| { choice.rank.is_none() && choice.reason.as_deref() == Some("fleet full") }));
    let waiting = fleet.routing(None, true);
    assert!(waiting.waiting && waiting.fallback.is_empty());
}
