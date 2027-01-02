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
        week_left: None,
        week_reset: None,
        room: None,
        forecast_gate_ok: true,
        model: Some(
            match (provider, name) {
                (Provider::Pi, _) => {
                    unreachable!("Pi is independent and has no routed lane or provider hook")
                }
                (Provider::Claude, _) => "claude-sonnet-5-5-medium",
                (Provider::Codex, _) => "gpt-6.2-sol",
                (Provider::Agy, "neon") => "gemini-4-neon-high",
                (Provider::Agy, _) => "gemini-4-hydrogen-tiered-high",
            }
            .into(),
        ),
        helper_class: Some(if name == "neon" {
            HelperClass::Architect
        } else {
            HelperClass::Worker
        }),
        needs_yes: false,
        stay_until: None,
        weekly_floor: None,
        hour_floor: None,
        group: match provider {
            Provider::Pi => {
                unreachable!("Pi is independent and has no routed lane or provider hook")
            }
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Agy => gates::AGY_GEMINI,
        },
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
        stays: Default::default(),
    }
}

/// The read has 50 ms. On a busy machine it was cut short now and then, and for that frame the
/// load balancer had no routes.
#[test]
fn a_read_cut_short_shows_the_last_routes_of_the_same_room_for_a_while() {
    let routes = Routing {
        fallback: vec!["Build → sol".into()],
        ..Default::default()
    };
    let mut last = None;
    let says = |read: Option<Routing>| read.map(|r| r.fallback);
    assert_eq!(says(or_last(&mut last, "room me", None, 100.)), None);
    let read = or_last(&mut last, "room me", Some(routes.clone()), 100.);
    assert_eq!(says(read), Some(routes.fallback.clone()));
    let mut cut = |whose, now| says(or_last(&mut last, whose, None, now));
    assert_eq!(cut("room me", 174.), Some(routes.fallback.clone()));
    assert_eq!(cut("room me", 175.), None, "too old");
    assert_eq!(cut("room you", 101.), None, "another session's");
    // A read that found nothing to route is an answer, not a cut.
    let empty = or_last(&mut last, "room me", Some(Routing::default()), 110.);
    assert_eq!(says(empty), Some(vec![]));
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
            "Architecture → neon",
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

#[test]
fn eligible_workers_prefer_more_remaining_quota_within_a_role() {
    let mut first = lane("writer", Provider::Claude, Job::Builder, 0, 1);
    first.week_left = Some(20.);
    let mut second = lane("sol", Provider::Codex, Job::Builder, 0, 1);
    second.week_left = Some(96.);
    let fleet = fleet(vec![first, second]);
    let ranked = fleet.rank(Kind::Build, None);
    assert_eq!(ranked[0].lane.as_deref(), Some("sol"));
    assert_eq!(ranked[0].offer_reason, "Codex: 96% left");
}

#[test]
fn mock_week_uses_gemini_before_claude_and_codex() {
    let now = 1_798_307_760.;
    let home = tempfile::tempdir().unwrap();
    let history = [
        ("agy:Gemini Models:weekly", 55.8, 1_798_323_469.),
        ("seven_day", 72., 1_798_380_000.),
        ("codex:weekly", 22., 1_798_844_075.),
    ]
    .map(|(kind, used, resets)| {
        (
            kind.to_owned(),
            forecast::Sample {
                used,
                resets,
                at: now,
            },
        )
    });
    let mut gemini = lane("gemini", Provider::Agy, Job::Builder, 0, 1);
    let mut claude = lane("claude", Provider::Claude, Job::Builder, 0, 1);
    let mut codex = lane("sol", Provider::Codex, Job::Builder, 0, 1);
    for l in [&mut gemini, &mut claude, &mut codex] {
        let w = quota_weight(home.path(), l.group, &history, None, now);
        l.week_left = w.weight.week_left;
        l.week_reset = w.weight.week_reset;
        l.room = Some(w.weight.open);
    }
    let mut fleet = fleet(vec![claude, codex, gemini]);
    fleet.now = now;
    let ranked = fleet.rank(Kind::Build, None);
    assert_eq!(ranked[0].lane.as_deref(), Some("gemini"));
    assert_eq!(ranked[1].lane.as_deref(), Some("claude"));
    assert_eq!(
        ranked[0].offer_reason,
        format!(
            "Gemini: 44% left, full again {}",
            forecast::clock(1_798_323_469., now)
        )
    );
}

#[test]
fn higher_quota_builder_can_be_offered_ahead_of_low_but_eligible_sol() {
    let mut sol = lane("sol", Provider::Codex, Job::Builder, 0, 1);
    sol.week_left = Some(18.);
    let mut writer = lane("writer", Provider::Claude, Job::Builder, 0, 1);
    writer.week_left = Some(93.);
    let ranked = fleet(vec![sol, writer]).rank(Kind::Build, None);
    assert_eq!(ranked[0].lane.as_deref(), Some("writer"));
}

#[test]
fn all_workers_blocked_has_no_offer() {
    let mut sol = lane("sol", Provider::Codex, Job::Builder, 0, 1);
    sol.gate = Some("quota 2%".into());
    let mut writer = lane("writer", Provider::Claude, Job::Builder, 0, 1);
    writer.gate = Some("quota unknown".into());
    assert!(fleet(vec![sol, writer])
        .rank(Kind::Build, None)
        .iter()
        .all(|choice| choice.rank.is_none()));
}

#[test]
fn owners_models_keep_architects_out_of_worker_work_when_sol_is_full() {
    let now = 1_798_307_760.;
    let mut lanes = vec![
        lane("astra", Provider::Codex, Job::Builder, 0, 1),
        lane("sol", Provider::Codex, Job::Builder, 1, 1),
        lane("neon", Provider::Agy, Job::Dreamer, 0, 1),
        lane("orch", Provider::Agy, Job::Builder, 0, 1),
        lane("claude", Provider::Claude, Job::Builder, 0, 1),
        lane("sonnet-any", Provider::Claude, Job::Builder, 0, 1),
        lane("opus-flow", Provider::Agy, Job::Builder, 0, 1),
    ];
    for lane in &mut lanes {
        let model = match lane.name.as_str() {
            "astra" => "gpt-6.3-astra",
            "sol" => "gpt-6.2-sol",
            "neon" => "gemini-4-neon-high",
            "orch" => "gemini-pro-orchestrator-neon",
            "opus-flow" => "claude-opus-5-6",
            _ => "claude-sonnet-5-5-medium",
        };
        let config: super::super::schema::Lane = toml::from_str(&format!("provider = \"{}\"\nbinary = \"/usr/bin/true\"\nmodel = \"{model}\"\ngates = []\nkit = \"k\"\nmax_live = 1", lane.provider.as_str())).unwrap();
        lane.model = Some(model.into());
        lane.helper_class = model_class(&config, Some(model), Some(&Policy::default()));
        lane.needs_yes = super::super::launch::needs_owner_yes(&lane.name, &config, model);
        let (left, reset, room) = match lane.name.as_str() {
            "astra" | "sol" => (78., 1_798_844_075., false),
            "neon" | "orch" => (44.2, 1_798_323_469., true),
            "opus-flow" => (12.1, 1_798_353_550., false),
            _ => (28., 1_798_380_000., true),
        };
        lane.week_left = Some(left);
        lane.week_reset = Some(reset);
        lane.room = Some(room);
        lane.stay_until = Some(reset);
    }
    let mut fleet = fleet(lanes);
    fleet.now = now;
    let choices = fleet.rank(Kind::Build, None);
    assert_eq!(
        choices
            .iter()
            .find(|c| c.rank == Some(1))
            .and_then(|c| c.lane.as_deref()),
        Some("claude")
    );
    for name in ["astra", "orch", "opus-flow", "neon"] {
        assert!(
            choices
                .iter()
                .find(|c| c.lane.as_deref() == Some(name))
                .unwrap()
                .rank
                .is_none(),
            "{name} must not take worker work"
        );
    }
    let architects = fleet.rank(Kind::Architecture, None);
    assert_eq!(
        architects
            .iter()
            .find(|c| c.rank == Some(1))
            .and_then(|c| c.lane.as_deref()),
        Some("orch")
    );
    assert!(
        architects
            .iter()
            .find(|c| c.lane.as_deref() == Some("astra"))
            .unwrap()
            .needs_yes
    );
    assert!(architects
        .iter()
        .find(|c| c.lane.as_deref() == Some("sol"))
        .unwrap()
        .rank
        .is_none());
}

#[test]
fn a_delivered_worker_stays_below_headroom_until_reset_or_block() {
    let mut sol = lane("sol", Provider::Codex, Job::Builder, 0, 1);
    sol.week_left = Some(20.);
    sol.week_reset = Some(2000.);
    sol.stay_until = sol.week_reset;
    let mut claude = lane("claude", Provider::Claude, Job::Builder, 0, 1);
    claude.week_left = Some(50.);
    claude.week_reset = Some(1500.);
    let stay = super::super::helper_assignment::StayPick {
        lane: sol.name.clone(),
        model: sol.model.clone(),
        provider: sol.provider,
        until: sol.stay_until,
    };
    let mut fleet = fleet(vec![sol, claude]);
    fleet.stays[Call::Worker.index()] = Some(stay);
    assert_eq!(
        fleet.rank(Kind::Build, None)[0].lane.as_deref(),
        Some("sol")
    );
    fleet.lanes[0].gate = Some("quota 5%".into());
    assert_eq!(
        fleet.rank(Kind::Build, None)[0].lane.as_deref(),
        Some("claude")
    );
    fleet.lanes[0].gate = None;
    fleet.now = 2000.;
    fleet.lanes[1].week_reset = Some(3000.);
    fleet.lanes[1].stay_until = Some(3000.);
    assert_eq!(
        fleet.rank(Kind::Build, None)[0].lane.as_deref(),
        Some("claude")
    );
}

#[test]
fn weekly_worker_stay_survives_a_five_hour_reset() {
    let home = tempfile::tempdir().unwrap();
    let now = 100_000.;
    let week_reset = now + 4. * 86400.;
    let hour_reset = now + 3600.;
    let mut claude = lane("claude", Provider::Claude, Job::Builder, 0, 1);
    let mut sol = lane("sol", Provider::Codex, Job::Builder, 0, 1);
    sol.week_left = Some(90.);
    sol.week_reset = Some(now + 86400.);
    sol.stay_until = sol.week_reset;
    let reading = |at, hour_reset| {
        [
            ("seven_day", 80., week_reset),
            ("five_hour", 10., hour_reset),
        ]
        .map(|(kind, used, resets)| (kind.to_owned(), forecast::Sample { used, resets, at }))
    };
    let mut update = |at, reset| {
        let q = quota_weight(home.path(), "Claude", &reading(at, reset), None, at);
        claude.week_left = q.weight.week_left;
        claude.week_reset = q.weight.week_reset;
        claude.room = Some(q.weight.open);
        claude.stay_until = q.stay_until;
        claude.clone()
    };
    let first = update(now, hour_reset);
    let mut fleet = fleet(vec![first.clone(), sol]);
    fleet.now = now;
    fleet.stays[Call::Worker.index()] = Some(super::super::helper_assignment::StayPick {
        lane: first.name,
        model: first.model,
        provider: first.provider,
        until: first.stay_until,
    });
    assert_eq!(
        fleet.rank(Kind::Build, None)[0].lane.as_deref(),
        Some("claude")
    );
    fleet.now = hour_reset + 1.;
    fleet.lanes[0] = update(fleet.now, hour_reset + 18000.);
    assert_eq!(
        fleet.rank(Kind::Build, None)[0].lane.as_deref(),
        Some("claude")
    );
    assert_eq!(fleet.lanes[0].stay_until, Some(week_reset));
    let only_hour = quota_weight(
        home.path(),
        "Claude",
        &reading(now, hour_reset)[1..],
        None,
        now,
    );
    assert_eq!(only_hour.stay_until, Some(hour_reset));
}

#[test]
fn gate_cause_is_independent_of_display_words() {
    let home = tempfile::tempdir().unwrap();
    let gate = Gate::Reading {
        group: "Codex".into(),
        window: "weekly".into(),
        min_left_pct: 20.,
        max_age_secs: 3600,
    };
    let reading = serde_json::json!({"at": 999., "percent": 90., "resets_at": 2000.});
    let mut blocked = gate_block(&gate, "codex", home.path(), &[], Some(&reading), 1000.).unwrap();
    assert_eq!(blocked.cause, GateCause::Quota);
    blocked.words = "wait for reset".into();
    assert_eq!(blocked.cause, GateCause::Quota);
    assert_eq!(GateBlock::other("quota 10%").cause, GateCause::Other);
}

#[test]
fn model_labels_use_product_words() {
    for (model, label) in [
        ("gemini-4-neon-high", "Neon"),
        ("gemini-4-hydrogen-tiered-high", "Hydrogen"),
        ("gpt-6.2-sol", "Sol"),
        ("gpt-6.3-astra", "Astra"),
        ("gpt-6-luna", "Luna"),
        ("claude-sonnet-5-5-medium", "Sonnet"),
        ("claude-opus-5-6", "Opus"),
        ("claude-fable-5-2", "Fable"),
        ("gemini-pro-orchestrator-neon", "Neon Orchestrator"),
    ] {
        assert_eq!(super::super::team::model_word(model), label);
    }
}

#[test]
fn resolver_family_and_explicit_class_do_not_execute_model_command() {
    let config: super::super::schema::Lane = toml::from_str("provider = \"codex\"\nbinary = \"/usr/bin/true\"\nmodel = { resolve = [\"/usr/bin/false\"] }\ngates = []\nkit = \"k\"\nmax_live = 1").unwrap();
    let policy = Policy::default();
    assert_eq!(
        observed_model("sol", &config, &[], Some(&policy)).as_deref(),
        Some("sol")
    );
    assert!(observed_model("unknown", &config, &[], Some(&policy)).is_none());
    assert_eq!(
        model_class(&config, Some("astra"), Some(&policy)),
        Some(HelperClass::Architect)
    );
    let mut config = config;
    config.helper_class = Some(HelperClass::Both);
    assert!(model_class(&config, Some("astra"), Some(&policy))
        .unwrap()
        .supports(Call::Worker));
    assert!(super::super::launch::needs_owner_yes(
        "astra", &config, "astra"
    ));
}
