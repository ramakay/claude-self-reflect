//! Fixed readings from the approved usage drawing. The production route builder supplies picks.
use super::*;
use crate::bridge::{
    helper_assignment::{Delivery, StayPick},
    item::Provider,
    routing::Job,
};
use crate::companion::render::instrument::page_facts::usage_lanes::{Headline, Money};

const NOW: f64 = 1_798_307_760.;
const HOUR: f64 = 3600.;
fn at(date: &str) -> f64 {
    chrono::DateTime::parse_from_rfc3339(&format!("{date}-08:00"))
        .unwrap()
        .timestamp() as f64
}
fn dec(date: &str) -> f64 {
    at(&format!("2026-12-{date}"))
}
fn jan(date: &str) -> f64 {
    at(&format!("2027-01-{date}"))
}
fn lane(plan: Plan, used: Option<f64>, reset: f64, now: f64, len: f64, reach: Option<f64>) -> Lane {
    let key = format!(
        "{}-{}",
        plan.name(),
        if len == WEEK { "weekly" } else { "5h" }
    );
    let mut lane = Lane {
        key,
        plan,
        name: plan.name().into(),
        subject: plan.name().into(),
        len,
        ..Lane::default()
    };
    if let Some(used) = used {
        let reach = reach.unwrap_or(used * len / (now - (reset - len)));
        let out = (reach > 100.).then_some(now + (100. - used) / (reach - used) * (reset - now));
        lane.used = Some(used);
        lane.resets = Some(reset);
        lane.at = Some(now - 30.);
        lane.at_reset = Some(reach);
        lane.out = out;
        lane.state = if out.is_some() {
            State::RunsOut
        } else {
            State::Lasts
        };
        lane.low = used >= 90.;
        lane.said = out.map_or_else(
            || "Has quota until reset.".into(),
            |out| {
                format!(
                    "Runs out about {}.",
                    crate::companion::forecast::clock(out, now)
                )
            },
        );
    } else {
        lane.said = "No reading".into();
    }
    lane
}

pub fn picture_case(case: &str) -> Lanes {
    use Plan::*;
    let now = match case {
        "hard" => dec("27T10:18:00"),
        "late" => dec("26T22:40:00"),
        _ => NOW,
    };
    let mut all = Lanes {
        now,
        headline: Headline {
            text: "You're fine this week.".into(),
            warns: false,
            ..Headline::default()
        },
        ..Lanes::default()
    };
    let week = |plan, used, reset, reach| lane(plan, Some(used), reset, now, WEEK, reach);
    let unknown = |p| lane(p, None, 0., now, WEEK, None);
    let real = || {
        vec![
            week(Claude, 72., 1_798_380_000., None),
            week(Codex, 22., 1_798_844_075., None),
            week(Gemini, 55.8, 1_798_323_469., None),
            week(Antigravity, 87.9, 1_798_353_550., None),
        ]
    };
    all.week = match case {
        "hard" => vec![
            week(Claude, 52., dec("31T09:00:00"), Some(117.)),
            week(Codex, 41., dec("31T09:00:00"), Some(94.)),
            unknown(Gemini),
            unknown(Antigravity),
        ],
        "twice" => vec![
            week(Claude, 40., dec("29T14:00:00"), None),
            week(Codex, 8., jan("01T14:54:00"), None),
            week(Gemini, 35., dec("30T20:00:00"), None),
            unknown(Antigravity),
        ],
        "gap" => vec![
            week(Claude, 64., dec("30T16:00:00"), Some(135.)),
            week(Codex, 49., dec("31T09:00:00"), Some(118.)),
            unknown(Gemini),
            unknown(Antigravity),
        ],
        "close" => vec![
            week(Claude, 41., dec("28T17:00:00"), None),
            week(Codex, 9., dec("31T20:00:00"), None),
            week(Gemini, 50., dec("28T14:17:00"), None),
            week(Antigravity, 61., dec("28T15:30:00"), None),
        ],
        "late" => vec![
            week(Claude, 75., jan("01T08:00:00"), Some(96.)),
            week(Codex, 20., dec("29T09:00:00"), Some(40.)),
            week(Gemini, 30., jan("01T18:00:00"), Some(80.)),
            week(Antigravity, 40., dec("30T09:00:00"), Some(70.)),
        ],
        _ => real(),
    };
    for p in [Claude, Gemini, Antigravity] {
        let (used, reset) = match (case, p) {
            ("hard", Claude) => (Some(2.), now + 3.87 * HOUR),
            ("real", Gemini) => (Some(22.), 1_798_308_846.),
            ("hours", Claude) => (Some(93.), now + HOUR),
            ("hours-empty", Claude) => (Some(100.), now + HOUR),
            ("hours-empty-long", Antigravity) => (Some(100.), now + HOUR),
            (_, _) => (None, 0.),
        };
        all.hours.push(lane(p, used, reset, now, 5. * HOUR, None));
    }
    match case {
        "hours-empty" | "hours-empty-long" => {
            let empty = all.hours.iter_mut().find(|l| l.used == Some(100.)).unwrap();
            if case == "hours-empty-long" {
                // The longest real short-window subject and a different weekly plan.
                empty.subject = "Antigravity's 5-hour limit".into();
            }
            empty.state = State::Empty;
            empty.out = None;
            empty.at_reset = None;
            empty.said = format!(
                "Empty until {}",
                crate::companion::forecast::clock(now + HOUR, now)
            );
            all.headline = super::super::usage_lanes::headline(&all);
        }
        "old" => {
            all.week[2].state = State::Old;
            all.week[2].age = "2h 10m ago".into();
            all.week[2].out = None;
        }
        "fable" => {
            let mut f = week(Claude, 94., 1_798_380_000., Some(99.));
            f.name = "Fable".into();
            f.subject = "Fable".into();
            f.key = "model:Fable".into();
            all.week.insert(1, f);
            all.headline = super::super::usage_lanes::headline(&all);
        }
        "gap" => {
            all.headline = Headline {
                text: "No plan has quota Tue 9:00 pm to Wed 4:00 pm.".into(),
                warns: true,
                ..Headline::default()
            };
            all.gaps = vec![(dec("29T21:00:00"), dec("30T16:00:00"))];
        }
        "signed-out" => {
            all.week[2].state = State::SignedOut;
            all.week[2].out = None;
            all.hours[1].state = State::SignedOut;
        }
        "anew" => {
            all.week[1].state = State::Anew;
            all.week[1].used = None;
            all.hours[0].state = State::Anew;
        }
        "early" => {
            all.week[0].state = State::Early;
            all.week[0].out = None;
            all.week[0].at_reset = None;
            all.hours[0] = lane(
                Claude,
                Some(10.),
                now + 4. * HOUR,
                now,
                5. * HOUR,
                Some(30.),
            );
            all.hours[0].state = State::Early;
            all.hours[0].at_reset = None;
        }
        "real" => {
            all.money = Some(Money {
                left: "$14.77 left of $200".into(),
                share: Some(0.926),
                spent: "Today $0.00, 7 days $1.53".into(),
                note: "By ledger".into(),
                ..Money::default()
            })
        }
        _ => {}
    }
    let choice = |call, model: &str, plan: Plan, ask| {
        let (provider, group, floor) = match plan {
            Claude => (Provider::Claude, "Claude", 10.),
            Codex => (Provider::Codex, "Codex", 0.),
            Gemini => (Provider::Agy, "Gemini Models", 15.),
            Antigravity => (Provider::Agy, "Claude and GPT models", 15.),
        };
        let name = format!("{}-{}", model, plan.name());
        let mut c = Choice {
            task_id: None,
            lane: Some(name.clone()),
            session: None,
            provider,
            job: Job::Builder,
            rank: None,
            reason: None,
            offer_reason: String::new(),
            model: Some(model.into()),
            model_label: model.into(),
            needs_yes: ask,
            call: Some(call),
            stay_until: None,
            weekly_floor: Some(floor),
            hour_floor: None,
            free: 1,
            quota_group: group,
            role_fit: 0,
            forecast_eligible: true,
            label: name,
        };
        c.forecast_eligible =
            all.week.iter().any(|l| l.plan == plan && l.fresh()) && case != "nohelper";
        if case == "nohelper" {
            c.free = 0;
            c.reason = Some("full 1/1".into());
        } else if !c.forecast_eligible {
            c.reason = Some("unavailable".into());
        } else if weights(&all, plan, now, &c).is_none() {
            c.reason = Some("quota gate".into());
        }
        c
    };
    let mut choices = [
        vec![
            choice(Call::Architect, "Neon Orchestrator", Gemini, false),
            choice(Call::Architect, "Opus", Antigravity, false),
            choice(Call::Architect, "Astra", Codex, true),
        ],
        vec![
            choice(Call::Worker, "Sonnet", Claude, false),
            choice(Call::Worker, "Sonnet", Antigravity, false),
            choice(Call::Worker, "Sol", Codex, false),
        ],
    ];
    if case == "noarch" {
        choices[0].clear();
    }
    if case == "notsetup" {
        choices.iter_mut().for_each(Vec::clear);
    }
    for candidates in &mut choices {
        let mut ranks: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.reason.is_none())
            .map(|(i, c)| {
                (
                    i,
                    weights(&all, plan(c.quota_group).unwrap(), now, c).unwrap(),
                )
            })
            .collect();
        ranks.sort_by(|a, b| compare_room(a.1, b.1));
        for (rank, (i, _)) in ranks.into_iter().enumerate() {
            candidates[i].rank = Some(rank + 1);
        }
    }
    let mut input = Inputs {
        enabled: case != "off",
        other_lead: case == "other",
        is_lead: case != "other",
        configured: case != "notsetup",
        choices,
        lead_provider: Some(if case == "other" { "Codex" } else { "Claude" }.into()),
        today: crate::bridge::helper_assignment::Tally {
            complete: true,
            ..Default::default()
        },
        ..Default::default()
    };
    if case != "ready" && case != "off" && case != "other" {
        input.told = Some(Delivery {
            at: None,
            recipient: Provider::Claude,
            helper: None,
            picks: Call::ALL.map(|call| {
                input.choices[call.index()]
                    .iter()
                    .find(|c| c.rank == Some(1))
                    .map(|c| StayPick {
                        lane: c.lane.clone().unwrap(),
                        model: c.model.clone(),
                        provider: c.provider,
                        until: c.stay_until,
                    })
            }),
        });
    }
    all.balancer = build(&all, &input);
    all
}

#[cfg(test)]
#[test]
fn usage_lanes_picture_states_have_real_routes() {
    for name in [
        "real",
        "ready",
        "off",
        "other",
        "nohelper",
        "notsetup",
        "hard",
        "noarch",
        "twice",
        "gap",
        "close",
        "old",
        "fable",
        "late",
        "hours",
        "hours-empty",
        "signed-out",
        "anew",
        "early",
    ] {
        let all = picture_case(name);
        for route in &all.balancer.routes {
            assert!(route.legs.len() <= 8, "{name}");
            assert!(
                route.legs.windows(2).all(|a| a[0].to == a[1].from),
                "{name}"
            );
            if let Some(pick) = &route.now {
                assert_eq!(
                    route.legs.first().and_then(|l| l.model.as_deref()),
                    Some(pick.model.as_str()),
                    "{name}"
                );
            }
        }
    }
    let real = picture_case("real");
    assert_eq!(
        real.balancer.routes[0].now.as_ref().unwrap().model,
        "Neon Orchestrator"
    );
    assert!(
        picture_case("hard").balancer.routes[0]
            .now
            .as_ref()
            .unwrap()
            .needs_yes
    );
    assert!(picture_case("nohelper")
        .balancer
        .routes
        .iter()
        .all(|r| r.now.is_none() && r.reason == "no model free" && !r.models.is_empty()));
    assert!(picture_case("notsetup")
        .balancer
        .routes
        .iter()
        .all(|r| r.now.is_none() && r.reason == "no model set up" && r.models.is_empty()));
    assert!(picture_case("noarch").balancer.routes[0].models.is_empty());
    let empty = picture_case("hours-empty");
    let worker = &empty.balancer.routes[1];
    assert!(worker.legs.iter().any(|l| {
        l.plan == Some(Plan::Claude) && l.from >= empty.now + DISPLAYED_CHANGE_HORIZON
    }));
    assert_eq!(
        worker
            .models
            .iter()
            .find(|m| m.plan == Some(Plan::Claude))
            .unwrap()
            .status,
        "ready"
    );
    assert_eq!(
        picture_case("fable").headline.text,
        "Fable quota is 94% used."
    );
}
