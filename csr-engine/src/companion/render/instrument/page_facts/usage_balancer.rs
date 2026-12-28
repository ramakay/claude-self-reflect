//! Facts for drawing the Bridge's work routing on the usage timeline. All Bridge evidence
//! comes from its already-read card; projecting the quota uses the cached usage lanes.
use super::usage_lanes::{Lane, Lanes, Plan, State};
use crate::bridge::routing::{Call, Choice};
use crate::companion::{
    bridge_view::BridgeSnapshot,
    forecast_head::{compare_room, window_has_room, RoomWeight},
};
use std::collections::BTreeMap;

const WEEK: f64 = 604_800.;
/// Changes in the last twelve hours are outside the displayed model schedule.
pub const DISPLAYED_CHANGE_HORIZON: f64 = WEEK - 43_200.;

#[derive(Clone, Debug, PartialEq)]
pub enum BalancerState {
    On {
        told_at: Option<f64>,
        told: Option<String>,
        told_helper: Option<String>,
    },
    Off(String),
    OtherLead,
}

impl Default for BalancerState {
    fn default() -> Self {
        Self::Off("Bridge off".into())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pick {
    pub plan: Plan,
    pub model: String,
    pub model_id: Option<String>,
    pub helper: String,
    pub reason: String,
    pub needs_yes: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    pub now: Option<Pick>,
    pub legs: Vec<Leg>,
    pub reason: String,
    pub complete: bool,
    pub models: Vec<ModelSetup>,
    /// A helper with quota left is closed for another reason: see its status.
    pub shut: bool,
}

const NO_MODEL_FREE: &str = "no model free";

impl Route {
    /// The words for a time without a model. "Free" is about quota, so it would be false while
    /// a helper with quota left is closed.
    pub fn nobody(&self) -> &'static str {
        if self.shut {
            "no open model"
        } else {
            NO_MODEL_FREE
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelSetup {
    pub model: String,
    pub plan: Option<Plan>,
    pub status: String,
    pub needs_yes: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Leg {
    pub plan: Option<Plan>,
    pub model: Option<String>,
    pub helper: Option<String>,
    pub from: f64,
    pub to: f64,
    pub needs_yes: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Balancer {
    pub state: BalancerState,
    pub lead: Option<String>,
    /// Architect first, worker second.
    pub routes: [Route; 2],
    /// Actual quota gaps, independent of whether a helper can be selected.
    pub gaps: Vec<(f64, f64)>,
    pub today: BTreeMap<String, usize>,
    pub offer_taken: (usize, usize),
    pub history_complete: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Inputs {
    enabled: bool,
    other_lead: bool,
    is_lead: bool,
    configured: bool,
    choices: [Vec<Choice>; 2],
    lead: Option<String>,
    told: Option<crate::bridge::helper_assignment::Delivery>,
    lead_provider: Option<String>,
    today: crate::bridge::helper_assignment::Tally,
}

impl Inputs {
    pub(super) fn of(bridge: &BridgeSnapshot) -> Self {
        let card = &bridge.card;
        Self {
            enabled: bridge.enabled,
            other_lead: card.room_lead.is_some() && !card.viewer_is_lead,
            is_lead: card.viewer_is_lead,
            configured: card.lane_words.values().any(|l| {
                matches!(
                    l.job,
                    crate::bridge::routing::Job::Builder | crate::bridge::routing::Job::Dreamer
                )
            }),
            choices: [card.architect_choices.clone(), card.build_choices.clone()],
            lead: card.room_lead_label.clone().or_else(|| {
                card.room_lead
                    .map(|p| crate::companion::bridge_view::provider_display(p).to_owned())
            }),
            told: card.helper_told.clone(),
            lead_provider: card
                .room_lead
                .map(|p| crate::companion::bridge_view::provider_display(p).to_owned()),
            today: card.helper_today.clone(),
        }
    }
}

fn plan(group: &str) -> Option<Plan> {
    Some(match group {
        "Claude" => Plan::Claude,
        "Codex" => Plan::Codex,
        "Gemini Models" => Plan::Gemini,
        "Claude and GPT models" => Plan::Antigravity,
        _ => return None,
    })
}

/// Usage at an event, and the next event of this window. The same estimated slope continues
/// from zero each time the window refills. A window with no pace uses its known reading.
fn projected(lane: &Lane, now: f64, at: f64) -> Option<(f64, Option<f64>, Option<f64>)> {
    let used = lane.used.filter(|_| lane.fresh())?;
    let Some(reset) = lane.resets.filter(|r| *r > now) else {
        return Some((used, None, None));
    };
    let rate = lane
        .at_reset
        .map_or(0., |r| (r - used).max(0.) / (reset - now));
    let (used, reset) = if at < reset {
        ((used + rate * (at - now)).min(100.), reset)
    } else {
        let elapsed = (at - reset) % lane.len;
        ((elapsed * rate).min(100.), at + lane.len - elapsed)
    };
    let out = if used < 100. && rate > 0. {
        Some(at + (100. - used) / rate).filter(|o| *o < reset)
    } else {
        None
    };
    Some((used, Some(reset), out))
}

fn threshold(lane: &Lane, choice: &Choice) -> f64 {
    if lane.len >= WEEK {
        choice.weekly_floor.unwrap_or(0.)
    } else {
        choice.hour_floor.unwrap_or(0.)
    }
}

fn weights(all: &Lanes, plan: Plan, at: f64, choice: &Choice) -> Option<RoomWeight> {
    let mut weight = RoomWeight {
        open: true,
        ..RoomWeight::default()
    };
    let mut read = false;
    for lane in candidate_windows(all, plan) {
        if lane.state == State::SignedOut || lane.state == State::Old {
            return None;
        }
        if let Some((used, reset, out)) = projected(lane, all.now, at) {
            read = true;
            let left = 100. - used;
            if left <= threshold(lane, choice) + 1e-8 {
                return None;
            }
            weight.open &= window_has_room(used, out.is_some());
            if lane.len >= WEEK {
                weight.week_reset = reset;
                weight.week_left = Some(left);
            }
        }
    }
    read.then_some(weight)
}

fn pick(choice: &Choice) -> Option<Pick> {
    Some(Pick {
        plan: plan(choice.quota_group)?,
        model: choice.model_label.clone(),
        model_id: choice.model.clone(),
        helper: choice.lane.clone()?,
        reason: choice.offer_reason.clone(),
        needs_yes: choice.needs_yes,
    })
}

fn candidate_windows(all: &Lanes, plan: Plan) -> impl Iterator<Item = &Lane> {
    all.week
        .iter()
        .chain(&all.hours)
        .filter(move |l| l.plan == plan && !l.key.starts_with("model:"))
}

fn next_stay(all: &Lanes, plan: Plan, at: f64) -> f64 {
    candidate_windows(all, plan)
        .find_map(|l| projected(l, all.now, at))
        .and_then(|(_, reset, _)| reset)
        .unwrap_or(f64::INFINITY)
}

fn events(all: &Lanes, plan: Plan, choice: &Choice, at: f64) -> Vec<f64> {
    candidate_windows(all, plan)
        .filter_map(|lane| {
            let (used, reset, out) = projected(lane, all.now, at)?;
            let floor_use = 100. - threshold(lane, choice);
            let rate = match (lane.at_reset, lane.used, lane.resets) {
                (Some(reach), Some(initial), Some(reset)) if reset > all.now => {
                    (reach - initial).max(0.) / (reset - all.now)
                }
                _ => 0.,
            };
            let gate = (rate > 0. && used < floor_use)
                .then_some(at + (floor_use - used) / rate)
                .filter(|t| reset.is_some_and(|r| *t < r));
            Some([reset, out, gate])
        })
        .flatten()
        .flatten()
        .filter(|t| *t > at + 0.001)
        .collect()
}

fn route(all: &Lanes, choices: &[Choice], call: Call) -> Route {
    let now = choices.iter().find(|c| c.rank == Some(1)).and_then(pick);
    let candidates: Vec<_> = choices
        .iter()
        .filter(|c| c.forecast_eligible)
        .filter_map(|c| Some((c, pick(c)?)))
        .filter(|(c, _)| c.role_fit < u8::MAX)
        .collect();
    let end = all.now + WEEK;
    let mut at = all.now;
    let mut steps: Vec<Leg> = vec![];
    let mut selected = candidates.iter().position(|(c, _)| c.rank == Some(1));
    let mut stay_until = selected.map_or(f64::INFINITY, |i| {
        candidates[i]
            .0
            .stay_until
            .unwrap_or_else(|| next_stay(all, candidates[i].1.plan, at))
    });
    while at < end {
        let still = selected.is_some_and(|i| {
            at < stay_until - 0.001
                && weights(all, candidates[i].1.plan, at, candidates[i].0).is_some()
        });
        if !still {
            selected = candidates
                .iter()
                .enumerate()
                .filter_map(|(i, (c, p))| Some((i, c, weights(all, p.plan, at, c)?)))
                .min_by(|a, b| {
                    a.1.role_fit
                        .cmp(&b.1.role_fit)
                        .then_with(|| compare_room(a.2, b.2))
                        .then_with(|| {
                            (call == Call::Worker && b.1.lane.as_deref() == Some("sol"))
                                .cmp(&(call == Call::Worker && a.1.lane.as_deref() == Some("sol")))
                        })
                        .then_with(|| b.1.free.cmp(&a.1.free))
                        .then_with(|| a.1.lane.cmp(&b.1.lane))
                })
                .map(|(i, _, _)| i);
            stay_until =
                selected.map_or(f64::INFINITY, |i| next_stay(all, candidates[i].1.plan, at));
        }
        let next = candidates
            .iter()
            .flat_map(|(c, p)| events(all, p.plan, c, at))
            .fold(end, f64::min);
        let choice = selected.map(|i| &candidates[i].1);
        let helper = choice.map(|p| p.helper.clone());
        if let Some(last) = steps.last_mut().filter(|last| last.helper == helper) {
            last.to = next;
        } else if steps.len() == 8 {
            break;
        } else {
            steps.push(Leg {
                plan: choice.map(|p| p.plan),
                model: choice.map(|p| p.model.clone()),
                helper,
                from: at,
                to: next,
                needs_yes: choice.is_some_and(|p| p.needs_yes),
            });
        }
        at = next;
    }
    let reason = if now.is_some() {
        String::new()
    } else if choices.iter().all(|c| c.role_fit == u8::MAX) {
        "no model set up".into()
    } else {
        NO_MODEL_FREE.into()
    };
    let week = |c: &Choice| {
        let plan = plan(c.quota_group)?;
        all.week
            .iter()
            .find(|l| l.plan == plan && !l.key.starts_with("model:"))
    };
    let has_quota = |l: &Lane| l.used.is_some() && l.fresh() && l.state != State::Empty;
    let shut = choices
        .iter()
        .any(|c| closed(c).is_some() && week(c).is_some_and(has_quota));
    let mut seen = std::collections::BTreeSet::new();
    let models = choices
        .iter()
        .filter(|c| c.role_fit < u8::MAX)
        .filter(|c| seen.insert((c.model_label.clone(), plan(c.quota_group).map(Plan::name))))
        .map(|c| {
            let plan = plan(c.quota_group);
            let lane = week(c);
            let status = if lane.is_none_or(|l| l.used.is_none()) {
                "no reading".into()
            } else if lane.is_some_and(|l| !l.fresh()) {
                "old reading".into()
            } else if c.rank == Some(1) {
                "now".into()
            } else if let Some(leg) = steps.iter().find(|leg| leg.helper == c.lane) {
                model_start_status(leg.from, all.now)
            } else if c.free == 0 {
                "full".into()
            } else if let Some(why) = closed(c) {
                why
            } else if c.reason.as_deref().is_some_and(|r| r.starts_with("quota")) {
                "at its limit".into()
            } else if let Some(out) = lane.and_then(|l| l.out) {
                let day = chrono::DateTime::from_timestamp(out as i64, 0)
                    .map(|t| t.with_timezone(&chrono::Local).format("%a").to_string())
                    .unwrap_or_default();
                format!("runs out {day}")
            } else {
                "ready".into()
            };
            ModelSetup {
                model: c.model_label.clone(),
                plan,
                status,
                needs_yes: c.needs_yes,
            }
        })
        .collect();
    Route {
        now,
        reason,
        complete: steps.last().is_some_and(|s| s.to >= end),
        legs: steps,
        models,
        shut,
    }
}

/// Why a helper takes no work although its plan may have quota left: a gate of the user's own
/// settings, or one that has no reading. `None` when it is open, busy, or stopped by quota.
fn closed(c: &Choice) -> Option<String> {
    let reason = c.reason.as_deref()?;
    let level = reason
        .strip_prefix("quota ")
        .is_some_and(|rest| rest == "gate" || rest.ends_with('%'));
    if c.forecast_eligible || c.free == 0 || c.role_fit == u8::MAX || level {
        return None;
    }
    Some(match reason {
        "requires explicit lane or consent" => "only when you ask".into(),
        "builder disk" => "build disk full".into(),
        "fleet full" => "helpers full".into(),
        other => other.to_owned(),
    })
}

fn model_start_status(from: f64, now: f64) -> String {
    if from >= now + DISPLAYED_CHANGE_HORIZON {
        return "ready".into();
    }
    let next_week = chrono::DateTime::from_timestamp(from as i64, 0)
        .zip(chrono::DateTime::from_timestamp(now as i64, 0))
        .is_some_and(|(from, now)| {
            use chrono::Datelike;
            let from = from.with_timezone(&chrono::Local).date_naive();
            let now = now.with_timezone(&chrono::Local).date_naive();
            from != now && from.weekday() == now.weekday()
        });
    let clock = crate::companion::forecast::clock(from, now);
    format!("from {}{clock}", if next_week { "next " } else { "" })
}

#[cfg(any(test, feature = "test-seams"))]
#[path = "usage_picture_cases.rs"]
mod picture_cases;
#[cfg(any(test, feature = "test-seams"))]
pub use picture_cases::picture_case;

pub(super) fn build(all: &Lanes, input: &Inputs) -> Balancer {
    let routes = Call::ALL.map(|call| route(all, &input.choices[call.index()], call));
    let told = input.told.as_ref().filter(|delivery| {
        routes.iter().zip(&delivery.picks).all(|(route, pick)| {
            route
                .now
                .as_ref()
                .zip(pick.as_ref())
                .is_some_and(|(now, pick)| now.helper == pick.lane && now.model_id == pick.model)
        })
    });
    let state = if !input.enabled {
        BalancerState::Off("Bridge off".into())
    } else if input.other_lead {
        BalancerState::OtherLead
    } else if !input.configured {
        BalancerState::Off("No helper set up".into())
    } else if !input.is_lead {
        BalancerState::Off("No lead yet".into())
    } else {
        BalancerState::On {
            told_at: told.and_then(|d| d.at),
            told: told.map(|d| {
                crate::companion::bridge_view::provider_display(d.recipient)
                    .replace("agy", "Antigravity")
            }),
            told_helper: told.and_then(|d| d.helper.clone()),
        }
    };
    let mut result = Balancer {
        state,
        lead: input
            .lead_provider
            .clone()
            .or_else(|| input.lead.clone())
            .map(|name| {
                if name == "agy" {
                    "Antigravity".into()
                } else {
                    name
                }
            }),
        gaps: all.gaps.clone(),
        today: input.today.counts.clone(),
        offer_taken: (input.today.accepted, input.today.offers),
        history_complete: input.today.complete,
        ..Balancer::default()
    };
    result.routes = routes;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{item::Provider, routing::Job};

    #[test]
    fn usage_lanes_model_schedule_uses_the_plot_horizon() {
        use chrono::{Local, TimeZone};
        let now = Local
            .with_ymd_and_hms(2026, 12, 26, 22, 0, 0)
            .single()
            .unwrap()
            .timestamp() as f64;
        let next_saturday = Local
            .with_ymd_and_hms(2027, 1, 2, 2, 0, 0)
            .single()
            .unwrap()
            .timestamp() as f64;
        assert!(next_saturday < now + DISPLAYED_CHANGE_HORIZON);
        assert_eq!(
            model_start_status(next_saturday, now),
            "from next Sat 2:00 am"
        );
        assert_eq!(
            model_start_status(now + DISPLAYED_CHANGE_HORIZON, now),
            "ready"
        );
        assert_eq!(model_start_status(now + WEEK - 3600., now), "ready");
    }

    #[test]
    fn usage_lanes_balancer_projects_mock_and_distinguishes_states() {
        let now = 1_798_307_760.;
        let lane = |plan, used: f64, reset: f64| {
            let reach = used / (1. - (reset - now) / WEEK);
            let empty = now + (100. - used) * (reset - now) / (reach - used);
            let out = (reach > 100.).then_some(empty);
            Lane {
                plan,
                len: WEEK,
                state: if out.is_some() {
                    State::RunsOut
                } else {
                    State::Lasts
                },
                used: Some(used),
                resets: Some(reset),
                at_reset: Some(reach),
                out,
                ..Lane::default()
            }
        };
        let mut all = Lanes {
            now,
            week: vec![
                lane(Plan::Gemini, 55.8, 1_798_323_469.),
                lane(Plan::Claude, 72., 1_798_380_000.),
                lane(Plan::Codex, 22., 1_798_844_075.),
            ],
            ..Lanes::default()
        };
        let choice = |group, provider, rank| Choice {
            task_id: None,
            lane: Some(format!("helper-{rank}")),
            session: None,
            provider,
            job: Job::Builder,
            rank: Some(rank),
            reason: None,
            offer_reason: "reason".into(),
            model: Some(format!("model-{rank}")),
            model_label: format!("Model {rank}"),
            needs_yes: false,
            call: Some(Call::Worker),
            stay_until: None,
            weekly_floor: Some(10.),
            hour_floor: None,
            free: 1,
            quota_group: group,
            role_fit: 0,
            forecast_eligible: true,
            label: String::new(),
        };
        let mut input = Inputs {
            enabled: true,
            is_lead: true,
            configured: true,
            choices: [
                vec![choice("Gemini Models", Provider::Agy, 1)],
                vec![
                    choice("Gemini Models", Provider::Agy, 1),
                    choice("Claude", Provider::Claude, 2),
                    choice("Codex", Provider::Codex, 3),
                ],
            ],
            ..Inputs::default()
        };
        let data = build(&all, &input);
        assert_eq!(
            data.state,
            BalancerState::On {
                told_at: None,
                told: None,
                told_helper: None,
            }
        );
        assert_eq!(data.routes[1].now.as_ref().unwrap().plan, Plan::Gemini);
        assert_eq!(
            (
                data.routes[1].legs[0].from,
                data.routes[1].legs[0].to,
                data.routes[1].legs[0].plan
            ),
            (now, 1_798_323_469., Some(Plan::Gemini))
        );
        assert_eq!(data.routes[1].legs[1].plan, Some(Plan::Claude));
        // Claude crosses 25% left during that stay but keeps it until the reset.
        assert_eq!(data.routes[1].legs[1].to, 1_798_380_000.);
        assert!(data.routes[1].legs.len() <= 8);
        assert_eq!(data.routes[0].now.as_ref().unwrap().plan, Plan::Gemini);
        let reset = now + 5. * 86400.;
        let mut codex = lane(Plan::Codex, 41., reset);
        codex.state = State::Lasts;
        codex.at_reset = Some(94.);
        codex.out = None;
        let sample = Lanes {
            now,
            week: vec![lane(Plan::Claude, 52., reset), codex],
            ..Lanes::default()
        };
        let sample_input = Inputs {
            choices: [
                vec![],
                vec![
                    choice("Codex", Provider::Codex, 1),
                    choice("Claude", Provider::Claude, 2),
                ],
            ],
            ..input.clone()
        };
        let sample_data = build(&sample, &sample_input);
        assert_eq!(
            sample_data.routes[1].now.as_ref().unwrap().plan,
            Plan::Codex
        );
        assert_eq!(sample_data.routes[1].legs[0].plan, Some(Plan::Codex));
        assert!(sample_data.routes[1].complete);
        // A helper that a gate closed is not out of quota: say what closes it, never "ready".
        let mut shut_input = sample_input.clone();
        for (reason, status) in [
            ("disk unknown", "disk unknown"),
            ("quota unknown", "quota unknown"),
            ("requires explicit lane or consent", "only when you ask"),
            ("quota 4%", "at its limit"),
        ] {
            for choice in &mut shut_input.choices[1] {
                choice.rank = None;
                choice.reason = Some(reason.into());
                choice.forecast_eligible = false;
            }
            let route = &build(&sample, &shut_input).routes[1];
            assert!(route.models.iter().all(|m| m.status == status), "{route:?}");
            let nobody = if status == "at its limit" {
                "no model free"
            } else {
                "no open model"
            };
            assert_eq!(route.nobody(), nobody, "{reason}");
            // An empty helper stays empty when its gate opens.
            let mut spent = sample.clone();
            for lane in &mut spent.week {
                lane.state = State::Empty;
            }
            let route = &build(&spent, &shut_input).routes[1];
            assert_eq!(route.nobody(), "no model free", "{reason}");
        }
        let week_reset = now + 4. * 86400.;
        let hour_reset = now + 3600.;
        let mut claude = lane(Plan::Claude, 80., week_reset);
        claude.at_reset = Some(85.);
        claude.out = None;
        claude.state = State::Lasts;
        let mut hour = lane(Plan::Claude, 10., hour_reset);
        hour.len = 18000.;
        hour.at_reset = Some(10.);
        let mut codex = lane(Plan::Codex, 10., now + 86400.);
        codex.at_reset = Some(10.);
        let window = Lanes {
            now,
            week: vec![claude, codex],
            hours: vec![hour],
            ..Lanes::default()
        };
        let worker = [
            choice("Claude", Provider::Claude, 1),
            choice("Codex", Provider::Codex, 2),
        ];
        let projected = route(&window, &worker, Call::Worker);
        assert_eq!(projected.legs[0].plan, Some(Plan::Claude));
        assert!(projected.legs[0].to >= week_reset, "{:?}", projected.legs);
        let mut short_only = window.clone();
        short_only.week.retain(|l| l.plan != Plan::Claude);
        assert_eq!(next_stay(&short_only, Plan::Claude, now), hour_reset);
        assert!(weights(&short_only, Plan::Claude, now, &worker[0]).is_some());
        input.told = Some(crate::bridge::helper_assignment::Delivery {
            at: Some(now - 30.),
            recipient: Provider::Claude,
            helper: Some("gemini".into()),
            picks: Default::default(),
        });
        assert!(matches!(
            build(&all, &input).state,
            BalancerState::On { told: None, .. }
        ));
        input.told.as_mut().unwrap().picks = [0, 1].map(|_| {
            Some(crate::bridge::helper_assignment::StayPick {
                lane: "helper-1".into(),
                model: Some("model-1".into()),
                provider: Provider::Agy,
                until: None,
            })
        });
        assert_eq!(
            build(&all, &input).state,
            BalancerState::On {
                told_at: Some(now - 30.),
                told: Some("Claude".into()),
                told_helper: Some("gemini".into()),
            }
        );
        input.choices = [vec![], vec![choice("Codex", Provider::Codex, 1)]];
        assert!(build(&all, &input).routes[1]
            .legs
            .iter()
            .any(|leg| leg.plan.is_none()));
        all.week.clear();
        input.choices = Default::default();
        let none = build(&all, &input);
        assert!(none.routes[1].now.is_none());
        assert_eq!(
            (
                none.routes[1].legs[0].from,
                none.routes[1].legs[0].to,
                none.routes[1].legs[0].plan
            ),
            (now, now + WEEK, None)
        );
        input.other_lead = true;
        assert_eq!(build(&all, &input).state, BalancerState::OtherLead);
        input.enabled = false;
        assert_eq!(
            build(&all, &input).state,
            BalancerState::Off("Bridge off".into())
        );
        input.enabled = true;
        input.other_lead = false;
        input.configured = false;
        assert_eq!(
            build(&all, &input).state,
            BalancerState::Off("No helper set up".into())
        );
    }
}
