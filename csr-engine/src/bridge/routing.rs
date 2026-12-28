//! Read-only task routing shared by the pane and the dreamer fleet snapshot.

use std::path::Path;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Mutex, PoisonError,
};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fleet::{latest_stored_reading, open_bridge_db_readonly, parse_reading_at, DbBudget};
use super::gates;
use super::item::Provider;
use super::lead::{
    eligible::{self, Class, ModelFacts},
    policy::Policy,
};
use super::run_state::{self, Run};
use super::schema::{Config, Gate, Provider as LaneProvider, Unknown};
use super::store::{self, SessionRecord};
use crate::companion::{
    forecast,
    forecast_head::{self, RoomWeight},
};

#[path = "routing_tasks.rs"]
mod tasks;
use tasks::Task;
pub(crate) use tasks::{open_tasks, visible_open_task_count};

/// What the pane's read of the routing may take, in milliseconds. After it the frame has no routes.
static READ_BUDGET: AtomicU64 = AtomicU64::new(50);
/// Test seam, like `companion::sources::set_compaction_scan_budget`: a budget that no busy host
/// can use up, so that a page is compared with its routes on it. Production keeps the 50 ms.
#[doc(hidden)]
#[cfg(any(test, feature = "test-seams"))]
pub fn set_read_budget(budget: Duration) {
    let ms = u64::try_from(budget.as_millis()).unwrap_or(u64::MAX);
    READ_BUDGET.store(ms, Ordering::Relaxed);
}
const MAX_STORED_GATE_AGE: f64 = 3600.;
const ACTIVE_SESSION_AGE: f64 = 300.;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Job {
    Lead,
    Builder,
    Reviewer,
    Dreamer,
    Browser,
}

/// Optional helper override. Both explicitly permits an architect to do worker work.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HelperClass {
    Architect,
    Worker,
    Both,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Call {
    Architect,
    Worker,
}

impl Call {
    pub(crate) const ALL: [Self; 2] = [Self::Architect, Self::Worker];
    pub(crate) fn index(self) -> usize {
        match self {
            Self::Architect => 0,
            Self::Worker => 1,
        }
    }
    fn kind(self) -> Kind {
        match self {
            Self::Architect => Kind::Architecture,
            Self::Worker => Kind::Build,
        }
    }
}

impl HelperClass {
    fn supports(self, call: Call) -> bool {
        matches!(
            (self, call),
            (Self::Both, _) | (Self::Architect, Call::Architect) | (Self::Worker, Call::Worker)
        )
    }
}

impl Job {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Lead => "lead",
            Self::Builder => "builder",
            Self::Reviewer => "reviewer",
            Self::Dreamer => "dreamer",
            Self::Browser => "browser",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Build,
    Architecture,
    Research,
    Browser,
    Review,
    Unknown,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Architecture => "Architecture",
            Self::Research => "Research / images",
            Self::Browser => "Browser",
            Self::Review => "Review / install",
            Self::Unknown => "Unknown task type",
        }
    }

    fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "build" | "builder" | "implement" | "implementation" | "test" | "worker" => Self::Build,
            "architecture" | "architect" => Self::Architecture,
            "research" | "dreamer" | "image" | "images" => Self::Research,
            "browser" | "browser_driving" => Self::Browser,
            "review" | "reviewer" | "install" | "lead" => Self::Review,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Debug)]
struct Lane {
    name: String,
    provider: Provider,
    job: Job,
    session: Option<String>,
    live: usize,
    capacity: usize,
    gate: Option<String>,
    muted: bool,
    week_left: Option<f64>,
    week_reset: Option<f64>,
    room: Option<bool>,
    group: &'static str,
    forecast_gate_ok: bool,
    model: Option<String>,
    helper_class: Option<HelperClass>,
    needs_yes: bool,
    stay_until: Option<f64>,
    weekly_floor: Option<f64>,
    hour_floor: Option<f64>,
}

impl Lane {
    fn weight(&self) -> RoomWeight {
        RoomWeight {
            open: self.room.unwrap_or_else(|| {
                self.week_left
                    .is_some_and(|left| forecast_head::window_has_room(100. - left, false))
            }),
            week_reset: self.week_reset,
            week_left: self.week_left,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Choice {
    pub task_id: Option<String>,
    pub lane: Option<String>,
    pub session: Option<String>,
    pub provider: Provider,
    pub job: Job,
    pub rank: Option<usize>,
    pub reason: Option<String>,
    pub offer_reason: String,
    pub model: Option<String>,
    pub model_label: String,
    pub needs_yes: bool,
    pub call: Option<Call>,
    pub stay_until: Option<f64>,
    pub weekly_floor: Option<f64>,
    pub hour_floor: Option<f64>,
    pub free: usize,
    pub quota_group: &'static str,
    pub role_fit: u8,
    pub forecast_eligible: bool,
    pub(crate) label: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Routing {
    pub next_label: Option<String>,
    pub choices: Vec<Choice>,
    pub build_choices: Vec<Choice>,
    pub architect_choices: Vec<Choice>,
    pub delivery: Option<super::helper_assignment::Delivery>,
    pub fallback: Vec<String>,
    pub unassigned: Option<String>,
    pub waiting: bool,
    // Preferred identities also supply role labels when there is no queued task.
    pub browser: Option<String>,
}

impl Routing {
    pub(super) fn prompt_lines(&self) -> impl Iterator<Item = String> + '_ {
        let queued = self.next_label.as_ref().map(|task| {
            if let Some(choice) = self.choices.iter().find(|choice| choice.rank == Some(1)) {
                format!("Queued {task} · Assign: {}", choice.label)
            } else {
                let reason = self.unassigned.as_deref().unwrap_or("waiting for capacity");
                format!("Queued {task} · Assign: unassigned ({reason})")
            }
        });
        let waiting = self
            .waiting
            .then(|| "Queue waiting for dependencies".to_owned());
        queued
            .into_iter()
            .chain(waiting)
            .chain(self.fallback.iter().cloned())
    }
}

struct Fleet<'a> {
    lanes: Vec<Lane>,
    peers: &'a [SessionRecord],
    lead: Option<(Provider, &'a str)>,
    viewer: &'a str,
    now: f64,
    global_full: bool,
    stays: [Option<super::helper_assignment::StayPick>; 2],
}

impl Fleet<'_> {
    fn active_claude(&self, sid: &str) -> bool {
        self.peers.iter().any(|peer| {
            peer.session == sid
                && peer.provider == Provider::Claude
                && peer.left_at.is_none()
                && (0. ..ACTIVE_SESSION_AGE).contains(&(self.now - peer.last_seen))
                && peer.agent_pid.is_none_or(|pid| {
                    super::scope::is_agent_process_alive(pid, peer.agent_started_at)
                })
        })
    }

    fn browser(&self, task: Option<&Task>) -> Option<&str> {
        if let Some(target) = task.and_then(|task| task.target.as_deref()) {
            // An explicit target binds the ask even while that session is away.
            return self
                .peers
                .iter()
                .find(|p| p.session == target && self.active_claude(&p.session))
                .map(|p| p.session.as_str());
        }
        if let Some(origin) = task
            .and_then(|task| task.claude_origin.as_deref())
            .filter(|sid| self.active_claude(sid))
        {
            return self
                .peers
                .iter()
                .find(|peer| peer.session == origin)
                .map(|peer| peer.session.as_str());
        }
        if self.active_claude(self.viewer) {
            return Some(self.viewer);
        }
        let mut active = self.peers.iter().filter(|p| self.active_claude(&p.session));
        let first = active.next()?;
        active.next().is_none().then_some(first.session.as_str())
    }

    fn session_choice(&self, kind: Kind, task: Option<&Task>) -> Option<Choice> {
        let (provider, sid, job, label) = match kind {
            Kind::Review => {
                let (provider, sid) = self.lead?;
                (provider, sid, Job::Lead, "the lead itself")
            }
            Kind::Browser => (
                Provider::Claude,
                self.browser(task)?,
                Job::Browser,
                "Claude session",
            ),
            _ => return None,
        };
        let muted = self.peers.iter().any(|peer| {
            peer.session == sid && peer.muted_until.is_some_and(|until| until > self.now)
        });
        Some(Choice {
            task_id: task.map(|task| task.root_item.clone()),
            lane: None,
            session: Some(sid.to_owned()),
            provider,
            job,
            rank: (!muted).then_some(1),
            reason: muted.then(|| "muted".into()),
            offer_reason: label.into(),
            model: None,
            model_label: label.into(),
            needs_yes: false,
            call: None,
            stay_until: None,
            weekly_floor: None,
            hour_floor: None,
            free: 0,
            quota_group: "",
            role_fit: 0,
            forecast_eligible: false,
            label: label.into(),
        })
    }

    fn rank(&self, kind: Kind, task: Option<&Task>) -> Vec<Choice> {
        if matches!(kind, Kind::Browser | Kind::Review) {
            return self.session_choice(kind, task).into_iter().collect();
        }
        if kind == Kind::Unknown {
            return vec![];
        }
        let call = match kind {
            Kind::Build => Some(Call::Worker),
            Kind::Architecture => Some(Call::Architect),
            _ => None,
        };
        let stay = call.and_then(|c| self.stays[c.index()].as_ref());
        let mut lanes: Vec<_> = self
            .lanes
            .iter()
            .map(|lane| {
                let class_ok = call.is_none_or(|c| {
                    lane.helper_class.is_some_and(|class| class.supports(c))
                        && !(c == Call::Worker && lane.needs_yes)
                });
                let fit = match (kind, lane.job) {
                    (Kind::Build | Kind::Architecture, Job::Builder)
                    | (Kind::Research, Job::Dreamer)
                        if class_ok =>
                    {
                        Some(0)
                    }
                    (Kind::Build | Kind::Architecture, Job::Dreamer) if class_ok => Some(2),
                    _ => None,
                };
                let reason = if lane.muted {
                    Some("muted".to_owned())
                } else if let Some(gate) = &lane.gate {
                    Some(gate.clone())
                } else if lane.live >= lane.capacity {
                    Some(format!("full {}/{}", lane.live, lane.capacity))
                } else if self.global_full {
                    Some("fleet full".into())
                } else {
                    fit.is_none().then(|| "different role".into())
                };
                (lane, fit.unwrap_or(u8::MAX), reason)
            })
            .collect();
        lanes.sort_by(|(a, af, ar), (b, bf, br)| {
            let preferred = |lane: &Lane| {
                matches!(
                    (kind, lane.name.as_str()),
                    (Kind::Build, "sol") | (Kind::Research, "neon")
                )
            };
            let stays = |l: &Lane, reason: &Option<String>| {
                reason.is_none()
                    && stay.is_some_and(|s| {
                        s.lane == l.name
                            && s.model == l.model
                            && s.provider == l.provider
                            && l.week_left.is_none_or(|left| left > 0.)
                            && s.until.is_some_and(|at| at > self.now)
                            && s.until
                                .zip(l.stay_until)
                                .is_some_and(|(a, b)| (a - b).abs() <= 60.)
                    })
            };
            ar.is_some()
                .cmp(&br.is_some())
                .then_with(|| stays(b, br).cmp(&stays(a, ar)))
                .then_with(|| af.cmp(bf))
                .then_with(|| forecast_head::compare_room(a.weight(), b.weight()))
                .then_with(|| preferred(b).cmp(&preferred(a)))
                .then_with(|| {
                    (b.capacity - b.live.min(b.capacity))
                        .cmp(&(a.capacity - a.live.min(a.capacity)))
                })
                .then_with(|| a.name.cmp(&b.name))
        });
        let mut rank = 0;
        lanes
            .into_iter()
            .map(|(lane, fit, reason)| {
                let vendor = group_name(lane.group).unwrap_or(lane.provider.display_name());
                Choice {
                    task_id: task.map(|task| task.root_item.clone()),
                    lane: Some(lane.name.clone()),
                    session: lane.session.clone(),
                    provider: lane.provider,
                    job: lane.job,
                    rank: reason.is_none().then(|| {
                        rank += 1;
                        rank
                    }),
                    reason,
                    offer_reason: lane.week_left.map_or_else(
                        || format!("{}: eligible {} lane", vendor, lane.job.label()),
                        |left| {
                            let again = lane.week_reset.map_or(String::new(), |at| {
                                format!(", full again {}", forecast::clock(at, self.now))
                            });
                            format!("{vendor}: {left:.0}% left{again}")
                        },
                    ),
                    model: lane.model.clone(),
                    model_label: lane
                        .model
                        .as_deref()
                        .map_or("Unknown model".into(), super::team::model_word),
                    needs_yes: lane.needs_yes,
                    call,
                    stay_until: lane.stay_until,
                    weekly_floor: lane.weekly_floor,
                    hour_floor: lane.hour_floor,
                    free: lane.capacity - lane.live.min(lane.capacity),
                    quota_group: lane.group,
                    role_fit: fit,
                    forecast_eligible: fit != u8::MAX
                        && !lane.muted
                        && lane.live < lane.capacity
                        && !self.global_full
                        && lane.forecast_gate_ok,
                    label: lane.name.clone(),
                }
            })
            .collect()
    }

    fn routing(&self, task: Option<&Task>, queued: bool) -> Routing {
        let build_choices = self.rank(Call::Worker.kind(), None);
        let architect_choices = self.rank(Call::Architect.kind(), None);
        let browser = self
            .browser(task.filter(|task| task.kind == Kind::Browser))
            .map(str::to_owned);
        if let Some(task) = task {
            let mut choices = match task.kind {
                Kind::Build => build_choices.clone(),
                Kind::Architecture => architect_choices.clone(),
                _ => self.rank(task.kind, Some(task)),
            };
            for choice in &mut choices {
                choice.task_id = Some(task.root_item.clone());
            }
            let unassigned = match task.kind {
                Kind::Unknown => Some("type unknown"),
                Kind::Browser if browser.is_none() => Some("Claude session unassigned"),
                Kind::Review if choices.is_empty() => Some("lead unassigned"),
                _ if !choices.iter().any(|choice| choice.rank == Some(1)) => {
                    Some("no eligible lane")
                }
                _ => None,
            };
            return Routing {
                next_label: Some(task.label.clone()),
                choices,
                build_choices,
                architect_choices,
                delivery: None,
                fallback: vec![],
                unassigned: unassigned.map(str::to_owned),
                browser,
                waiting: false,
            };
        }
        if queued {
            return Routing {
                waiting: true,
                browser,
                build_choices,
                architect_choices,
                ..Routing::default()
            };
        }
        let fallback = [
            Kind::Build,
            Kind::Architecture,
            Kind::Research,
            Kind::Browser,
            Kind::Review,
        ]
        .into_iter()
        .map(|kind| {
            let ranked;
            let choices = match kind {
                Kind::Build => &build_choices,
                Kind::Architecture => &architect_choices,
                _ => {
                    ranked = self.rank(kind, None);
                    &ranked
                }
            };
            let pick = choices
                .iter()
                .find(|choice| choice.rank == Some(1))
                .map(|choice| choice.label.as_str())
                .unwrap_or(match kind {
                    Kind::Browser => "Claude session (unassigned)",
                    Kind::Review => "lead (unavailable)",
                    _ => "no eligible lane",
                });
            format!("{} → {pick}", kind.label())
        })
        .collect();
        Routing {
            choices: build_choices.clone(),
            build_choices,
            architect_choices,
            fallback,
            browser,
            ..Routing::default()
        }
    }
}

fn stored_gate(room_runs: &[&Run], name: &str, now: f64) -> Option<(bool, Option<f64>)> {
    let reading = latest_stored_reading(room_runs, name)?;
    let age = now - parse_reading_at(&reading.at)? as f64;
    if !(0. ..MAX_STORED_GATE_AGE).contains(&age)
        || reading.message.to_ascii_lowercase().contains("unknown")
    {
        return None;
    }
    Some((
        reading.blocked,
        super::lead::report::percent_left(&reading.message),
    ))
}

#[derive(Clone, Debug)]
struct GateBlock {
    words: String,
    cause: GateCause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateCause {
    Quota,
    Other,
}

impl GateBlock {
    fn other(words: impl Into<String>) -> Self {
        Self {
            words: words.into(),
            cause: GateCause::Other,
        }
    }
}

fn gate_block(
    gate: &Gate,
    name: &str,
    keep: &Path,
    room_runs: &[&Run],
    week: Option<&Value>,
    now: f64,
) -> Option<GateBlock> {
    let quota = |left: f64| GateBlock {
        words: format!("quota {left:.0}%"),
        cause: GateCause::Quota,
    };
    match gate {
        Gate::Reading {
            group,
            window,
            min_left_pct,
            max_age_secs,
        } => {
            let reading = gates::local_reading(keep, group, window, *max_age_secs, now)
                .or_else(|| {
                    if group != "Codex" || window != "weekly" {
                        return None;
                    }
                    week.and_then(|week| {
                        gates::checked_reading(
                            now,
                            *max_age_secs,
                            week["at"].as_f64()?,
                            100. - week["percent"].as_f64()?,
                            week["resets_at"].as_f64(),
                        )
                    })
                    .or_else(|| gates::provider_reading(keep, group, window, *max_age_secs, now))
                })
                .filter(|reading| reading.resets.is_none_or(|reset| reset > now));
            match reading {
                Some(reading) => (reading.left < *min_left_pct).then(|| quota(reading.left)),
                None => Some(GateBlock::other("quota unknown")),
            }
        }
        Gate::Command {
            on_unknown,
            min_left_pct,
            ..
        } => match stored_gate(room_runs, name, now) {
            Some((blocked, left)) => (blocked
                || left
                    .zip(*min_left_pct)
                    .is_some_and(|(left, floor)| left < floor))
            .then(|| left.map_or_else(|| GateBlock::other(format!("{name} blocked")), quota)),
            None if *on_unknown == Unknown::Block => {
                Some(GateBlock::other(format!("{name} unknown")))
            }
            None => None,
        },
        Gate::Credit { min_left_usd } => match super::api_lane::credit_floor(now) {
            Some(left) => {
                (left < *min_left_usd).then(|| GateBlock::other(format!("credit ${left:.0}")))
            }
            None => Some(GateBlock::other("credit unknown")),
        },
        Gate::BuilderFree { .. } => match stored_gate(room_runs, name, now) {
            Some((false, _)) => None,
            Some((true, _)) => Some(GateBlock::other("builder disk")),
            None => Some(GateBlock::other("disk unknown")),
        },
    }
}

pub(crate) fn lane_job(name: &str, lane: &super::schema::Lane) -> Job {
    lane.job.unwrap_or(match (&lane.provider, name) {
        (LaneProvider::Agy, "neon") => Job::Dreamer,
        (_, "review" | "reviewer" | "duck") => Job::Reviewer,
        _ => Job::Builder,
    })
}

/// Resolve only from already observed data. No model command is invoked by a read.
pub(crate) fn observed_model(
    name: &str,
    lane: &super::schema::Lane,
    runs: &[&Run],
    policy: Option<&Policy>,
) -> Option<String> {
    match &lane.model {
        super::schema::Model::Literal(model) => (!model.trim().is_empty()).then(|| model.clone()),
        super::schema::Model::Resolve { .. } => runs
            .iter()
            .filter(|run| {
                run.lane == name
                    && run.provider == super::fleet::schema_provider(&lane.provider)
                    && !run.model.is_empty()
            })
            .max_by(|a, b| a.created.total_cmp(&b.created))
            .map(|run| run.model.clone())
            .or_else(|| {
                let policy = policy?;
                name.split(|c: char| !c.is_alphanumeric())
                    .find(|token| {
                        policy
                            .ladder
                            .rules
                            .iter()
                            .any(|rule| rule.family.eq_ignore_ascii_case(token))
                    })
                    .map(str::to_owned)
            }),
    }
}

fn model_class(
    lane: &super::schema::Lane,
    model: Option<&str>,
    policy: Option<&Policy>,
) -> Option<HelperClass> {
    lane.helper_class.or_else(|| {
        let facts = ModelFacts {
            model: model.map(str::to_owned),
            effort: lane.effort.clone(),
            source: "helper model",
        };
        match eligible::judge(policy?, &facts).class? {
            Class::Lead => Some(HelperClass::Architect),
            Class::Worker => Some(HelperClass::Worker),
        }
    })
}

pub(super) fn supports_call(
    keep: &Path,
    lane: &super::schema::Lane,
    model: &str,
    call: Call,
) -> bool {
    model_class(lane, Some(model), Policy::load(keep).ok().as_ref())
        .is_some_and(|class| class.supports(call))
}

pub(crate) fn plan_group(
    cfg: &Config,
    lane: &super::schema::Lane,
    model: Option<&str>,
) -> &'static str {
    if super::api_lane::is_api(lane) {
        return super::capacity::API_GROUP;
    }
    match lane.provider {
        LaneProvider::Claude => "Claude",
        LaneProvider::Codex => "Codex",
        LaneProvider::Agy => model
            .and_then(super::lead::report::agy_group_from_label)
            .or_else(|| {
                let mut groups = lane.gates.iter().filter_map(|name| {
                    let group = match cfg.gates.get(name)? {
                        Gate::Reading { group, .. } => group,
                        Gate::Command {
                            group: Some(group), ..
                        } => group,
                        _ => return None,
                    };
                    match group.as_str() {
                        gates::AGY_GEMINI => Some(gates::AGY_GEMINI),
                        gates::AGY_CLAUDE_GPT => Some(gates::AGY_CLAUDE_GPT),
                        _ => None,
                    }
                });
                let first = groups.next()?;
                groups.all(|g| g == first).then_some(first)
            })
            .unwrap_or(""),
    }
}

pub(crate) fn group_name(group: &str) -> Option<&'static str> {
    use crate::companion::render::instrument::page_facts::usage_lanes::Plan;
    Some(
        match group {
            "Claude" => Plan::Claude,
            "Codex" => Plan::Codex,
            gates::AGY_GEMINI => Plan::Gemini,
            gates::AGY_CLAUDE_GPT => Plan::Antigravity,
            _ => return None,
        }
        .name(),
    )
}

pub(crate) fn load(
    keep: &Path,
    cfg: &Config,
    room: &str,
    viewer: &str,
    runs: &[Run],
    codex_week: Option<&Value>,
    now: f64,
) -> Option<Routing> {
    let mut conn = open_bridge_db_readonly(keep)?;
    let budget = Duration::from_millis(READ_BUDGET.load(Ordering::Relaxed));
    let mut db = DbBudget::new(&mut conn, budget);
    let room_runs: Vec<_> = runs.iter().filter(|run| run.room == room).collect();
    let live_runs: Vec<_> = runs.iter().filter(|run| run_state::alive(run)).collect();
    let read = Inputs {
        keep,
        cfg,
        room,
        viewer,
        room_runs: &room_runs,
        live_runs: &live_runs,
        codex_week,
        now,
    }
    .read(&mut db);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    or_last(
        &mut last,
        &format!("{room} {viewer} {}", keep.display()),
        read,
        now,
    )
}

/// A start must never reuse the pane's stand-in ranking. The supplied label identifies
/// the queued task only when it matches; other launches use the build-worker ranking.
pub(super) fn fresh_offer(
    keep: &Path,
    cfg: &Config,
    room: &str,
    viewer: &str,
    label: Option<&str>,
    explicit: Option<&str>,
    now: f64,
) -> Option<Choice> {
    let routes = fresh_routes(keep, cfg, room, viewer, Some(label), now)?;
    let explicit_architect = routes.next_label.is_none()
        && explicit.is_some_and(|name| {
            let fits = |choices: &[Choice]| {
                choices
                    .iter()
                    .any(|c| c.lane.as_deref() == Some(name) && c.role_fit < u8::MAX)
            };
            fits(&routes.architect_choices) && !fits(&routes.build_choices)
        });
    let choices = if explicit_architect {
        routes.architect_choices
    } else {
        routes.choices
    };
    choices
        .into_iter()
        .find(|choice| choice.rank == Some(1) && choice.lane.is_some())
}

pub(crate) fn fresh_waiting_offer(
    keep: &Path,
    repo: &Path,
    room: &str,
    viewer: &str,
    now: f64,
) -> Option<(String, String, String, String)> {
    let cfg = super::config::load(keep, repo).ok()?.config;
    let routes = fresh_routes(keep, &cfg, room, viewer, None, now)?;
    let task = routes.next_label?;
    let choice = routes
        .choices
        .into_iter()
        .find(|choice| choice.rank == Some(1) && choice.lane.is_some() && !choice.needs_yes)?;
    Some((task, choice.lane?, choice.offer_reason, choice.task_id?))
}

pub(super) fn fresh_routes(
    keep: &Path,
    cfg: &Config,
    room: &str,
    viewer: &str,
    label: Option<Option<&str>>,
    now: f64,
) -> Option<Routing> {
    let runs = run_state::list(keep).ok()?;
    let room_runs = runs
        .iter()
        .filter(|run| run.room == room)
        .collect::<Vec<_>>();
    let live_runs = runs
        .iter()
        .filter(|run| run_state::alive(run))
        .collect::<Vec<_>>();
    let mut conn = open_bridge_db_readonly(keep)?;
    let mut db = DbBudget::new(
        &mut conn,
        Duration::from_millis(READ_BUDGET.load(Ordering::Relaxed)),
    );
    Inputs {
        keep,
        cfg,
        room,
        viewer,
        room_runs: &room_runs,
        live_runs: &live_runs,
        codex_week: None,
        now,
    }
    .read_for(&mut db, label, false)
}
/// How long the routes last read stand in for a read that its budget cut short, in seconds: as
/// long as the lane rows do.
const STAND_IN: f64 = 75.;
/// Whose routes they are, when they were read, and the routes.
type Last = Option<(String, f64, Routing)>;
static LAST: Mutex<Last> = Mutex::new(None);
/// What was just read, or for a while what was read before it: on a busy machine the routes left
/// the page for a frame and came back.
fn or_last(last: &mut Last, whose: &str, read: Option<Routing>, now: f64) -> Option<Routing> {
    if let Some(read) = &read {
        *last = Some((whose.to_owned(), now, read.clone()));
    }
    let before = last
        .as_ref()
        .filter(|(who, at, _)| who == whose && (0. ..STAND_IN).contains(&(now - at)));
    read.or_else(|| before.map(|(.., routes)| routes.clone()))
}

#[derive(Clone, Copy, Debug, Default)]
struct QuotaWeight {
    weight: RoomWeight,
    stay_until: Option<f64>,
    empty: bool,
    old: bool,
}

fn quota_weight(
    keep: &Path,
    group: &str,
    history: &[(String, forecast::Sample)],
    codex_week: Option<&Value>,
    now: f64,
) -> QuotaWeight {
    let reading = |week: bool| {
        let (kind, window) = match (group, week) {
            ("Claude", true) => ("seven_day".to_owned(), "weekly"),
            ("Claude", false) => ("five_hour".to_owned(), "five_hour"),
            ("Codex", true) => ("codex:weekly".to_owned(), "weekly"),
            ("Codex", false) => return None,
            (gates::AGY_GEMINI | gates::AGY_CLAUDE_GPT, week) => {
                let window = if week { "weekly" } else { "5h" };
                (format!("agy:{group}:{window}"), window)
            }
            _ => return None,
        };
        let local = gates::local_reading(keep, group, window, 3600, now);
        let own = if group == "Codex" {
            codex_week.and_then(|w| {
                gates::checked_reading(
                    now,
                    3600,
                    w["at"].as_f64()?,
                    100. - w["percent"].as_f64()?,
                    w["resets_at"].as_f64(),
                )
            })
        } else {
            local
        };
        let past = history
            .iter()
            .filter(|(k, _)| *k == kind)
            .max_by(|a, b| a.1.at.total_cmp(&b.1.at))
            .and_then(|(_, s)| {
                gates::checked_reading(now, 3600, s.at, 100. - s.used, Some(s.resets))
            });
        let latest = match (own, past) {
            (Some(a), Some(b)) if b.age + 60. < a.age => Some(b),
            (Some(a), _) => Some(a),
            (None, b) => b,
        }?;
        if latest.resets.is_some_and(|r| r <= now) {
            return None;
        }
        let used = 100. - latest.left;
        let len = if week { 604_800. } else { 18_000. };
        let runs_out = latest
            .resets
            .and_then(|r| forecast::window_forecast(history, &kind, len, used, r, now))
            .is_some_and(|e| e.runs_out.is_some());
        Some((latest, forecast_head::window_has_room(used, runs_out)))
    };
    let week = reading(true);
    let hour = reading(false);
    let stay_until = week.as_ref().or(hour.as_ref()).and_then(|(r, _)| r.resets);
    let empty = [week.as_ref(), hour.as_ref()]
        .into_iter()
        .flatten()
        .any(|(r, _)| r.left <= 0.);
    let old = [true, false].into_iter().any(|weekly| {
        let kind = match (group, weekly) {
            ("Claude", true) => "seven_day".into(),
            ("Claude", false) => "five_hour".into(),
            ("Codex", true) => "codex:weekly".into(),
            ("Codex", false) => return false,
            (gates::AGY_GEMINI | gates::AGY_CLAUDE_GPT, w) => {
                format!("agy:{group}:{}", if w { "weekly" } else { "5h" })
            }
            _ => return false,
        };
        (if weekly {
            week.is_none()
        } else {
            hour.is_none()
        }) && history.iter().any(|(k, _)| *k == kind)
    });
    QuotaWeight {
        weight: RoomWeight {
            open: (week.is_some() || hour.is_some())
                && week.as_ref().is_none_or(|(_, open)| *open)
                && hour.as_ref().is_none_or(|(_, open)| *open),
            week_reset: week.as_ref().and_then(|(r, _)| r.resets),
            week_left: week.map(|(r, _)| r.left),
        },
        stay_until,
        empty,
        old,
    }
}

type Weights = std::collections::HashMap<&'static str, QuotaWeight>;
type MeterStamp = Option<(std::time::SystemTime, u64)>;
type KeptPolicy = (std::path::PathBuf, MeterStamp, Option<Policy>);
#[derive(PartialEq)]
struct WeightKey {
    keep: std::path::PathBuf,
    minute: i64,
    files: [MeterStamp; 3],
    codex: Option<Value>,
}
thread_local! {
    static WEIGHTS: std::cell::RefCell<Option<(WeightKey, Weights)>> = const { std::cell::RefCell::new(None) };
    static POLICY: std::cell::RefCell<Option<KeptPolicy>> = const { std::cell::RefCell::new(None) };
}

fn helper_policy(keep: &Path, cached: bool) -> Option<Policy> {
    if !cached {
        return Policy::load(keep).ok();
    }
    let path = super::lead::policy::path(keep);
    let stamp = std::fs::metadata(&path)
        .ok()
        .and_then(|m| Some((m.modified().ok()?, m.len())));
    POLICY.with_borrow_mut(|kept| {
        if let Some((_, _, policy)) = kept
            .as_ref()
            .filter(|(old, seen, _)| *old == path && *seen == stamp)
        {
            return policy.clone();
        }
        let policy = Policy::load(keep).ok();
        *kept = Some((path, stamp, policy.clone()));
        policy
    })
}

fn quota_weights(keep: &Path, codex: Option<&Value>, now: f64, cached: bool) -> Weights {
    let read = || {
        let history = forecast::history(keep, now);
        ["Claude", "Codex", gates::AGY_GEMINI, gates::AGY_CLAUDE_GPT]
            .into_iter()
            .map(|group| (group, quota_weight(keep, group, &history, codex, now)))
            .collect()
    };
    if !cached {
        return read();
    }
    let key = WeightKey {
        keep: keep.to_owned(),
        minute: (now / 60.).floor() as i64,
        files: [forecast::FILE, "agy-usage.json", "agy-login.json"].map(|file| {
            let m = std::fs::metadata(keep.join(file)).ok()?;
            Some((m.modified().ok()?, m.len()))
        }),
        codex: codex.cloned(),
    };
    WEIGHTS.with_borrow_mut(|kept| {
        if let Some((_, weights)) = kept.as_ref().filter(|(old, _)| *old == key) {
            return weights.clone();
        }
        let weights = read();
        *kept = Some((key, weights.clone()));
        weights
    })
}

#[derive(Clone, Copy)]
pub(super) struct Inputs<'a> {
    pub keep: &'a Path,
    pub cfg: &'a Config,
    pub room: &'a str,
    pub viewer: &'a str,
    pub room_runs: &'a [&'a Run],
    pub live_runs: &'a [&'a Run],
    pub codex_week: Option<&'a Value>,
    pub now: f64,
}

impl Inputs<'_> {
    pub(super) fn read(self, db: &mut DbBudget<'_>) -> Option<Routing> {
        self.read_for(db, None, true)
    }

    fn read_for(
        self,
        db: &mut DbBudget<'_>,
        for_launch: Option<Option<&str>>,
        cached: bool,
    ) -> Option<Routing> {
        let Self {
            keep,
            cfg,
            room,
            viewer,
            live_runs,
            now,
            ..
        } = self;
        let peers = store::room_peers(db.connection()?, room, now).ok()?;
        let (mut task, mut queued) = match for_launch.flatten() {
            Some(label) => tasks::matching(db.connection()?, room, viewer, now, label).ok()?,
            None => tasks::oldest(db.connection()?, room, viewer, now).ok()?,
        };
        if let Some(label) = for_launch {
            if label.is_none() {
                task = None;
                queued = false;
            }
        }
        let lead = super::lead::current(keep, room).map(|lead| lead.origin);
        let delivery = lead
            .as_ref()
            .and_then(|lead| super::helper_assignment::last_told(keep, room, &lead.session));
        let stays = delivery
            .as_ref()
            .map(|d| d.picks.clone())
            .unwrap_or_default();
        let lanes = self.lanes(&peers, cached, false);
        let mut routing = Fleet {
            lanes,
            peers: &peers,
            lead: lead
                .as_ref()
                .map(|lead| (lead.provider, lead.session.as_str())),
            viewer,
            now,
            global_full: live_runs.iter().filter(|run| !run.seat).count()
                >= cfg.safety.max_live_runs,
            stays,
        }
        .routing(task.as_ref(), queued);
        routing.delivery = delivery;
        Some(routing)
    }

    fn lanes(self, peers: &[SessionRecord], cached: bool, advice: bool) -> Vec<Lane> {
        let Self {
            keep,
            cfg,
            room_runs,
            live_runs,
            codex_week,
            now,
            ..
        } = self;
        let policy = helper_policy(keep, cached);
        let weights = quota_weights(keep, codex_week, now, cached);
        let agy_signed_out = crate::companion::agy_login::words(keep).is_some();
        cfg.lanes
            .iter()
            .map(|(name, lane)| {
                let provider = super::fleet::schema_provider(&lane.provider);
                let mut matching = peers.iter().filter(|peer| {
                    peer.provider == provider
                        && room_runs.iter().any(|run| {
                            run.lane == *name && run.conversation.as_deref() == Some(&peer.session)
                        })
                });
                let first = matching.next();
                let session = first
                    .into_iter()
                    .chain(matching)
                    .find(|peer| peer.muted_until.is_none_or(|until| until <= now));
                let blocked: Vec<_> = lane
                    .gates
                    .iter()
                    .filter_map(|name| {
                        if let Some(gate) = cfg.gates.get(name) {
                            gate_block(gate, name, keep, room_runs, codex_week, now)
                        } else {
                            Some(GateBlock::other(format!("{name} unknown")))
                        }
                    })
                    .collect();
                let forecast_gate_ok = blocked.iter().all(|block| block.cause == GateCause::Quota);
                let gate = blocked.into_iter().next().map(|block| block.words);
                let model = observed_model(name, lane, room_runs, policy.as_ref());
                let helper_class = model_class(lane, model.as_deref(), policy.as_ref());
                let group = plan_group(cfg, lane, model.as_deref());
                let quota = weights.get(group).copied().unwrap_or_default();
                let weight = quota.weight;
                let needs_yes =
                    super::launch::needs_owner_yes(name, lane, model.as_deref().unwrap_or(name));
                let automatic = model.as_deref().is_some_and(|model| {
                    if advice {
                        !super::api_lane::is_api(lane)
                            && lane.job != Some(Job::Lead)
                            && (super::launch::automatic_model_allowed(name, lane, model)
                                || super::launch::architecture_model_allowed(name, lane, model))
                    } else {
                        super::launch::automatic_worker_allowed(keep, name, lane, model)
                            || super::launch::architecture_offer_allowed(keep, name, lane, model)
                    }
                });
                let signed_out = provider == Provider::Agy && agy_signed_out;
                let gate = if signed_out {
                    Some("Antigravity is signed out or needs an update".into())
                } else if group.is_empty() {
                    Some("quota group unknown".into())
                } else if quota.old && gate.is_none() {
                    Some("quota reading old".into())
                } else if quota.empty {
                    Some("quota 0%".into())
                } else if automatic {
                    gate
                } else {
                    Some("requires explicit lane or consent".into())
                };
                let quota_floor = |weekly: bool| {
                    lane.gates
                        .iter()
                        .filter_map(|name| match cfg.gates.get(name)? {
                            Gate::Reading {
                                group: g,
                                window,
                                min_left_pct,
                                ..
                            } if g == group && (window == "weekly") == weekly => {
                                Some(*min_left_pct)
                            }
                            Gate::Command {
                                group: Some(g),
                                min_left_pct,
                                ..
                            } if g == group && weekly => *min_left_pct,
                            Gate::Command {
                                argv, min_left_pct, ..
                            } if group == "Claude" && weekly => {
                                super::capacity::claude_command_floor(argv, *min_left_pct)
                            }
                            _ => None,
                        })
                        .reduce(f64::max)
                };
                Lane {
                    name: name.clone(),
                    provider,
                    job: lane_job(name, lane),
                    session: session.or(first).map(|peer| peer.session.clone()),
                    live: live_runs.iter().filter(|run| run.lane == *name).count(),
                    capacity: lane.max_live,
                    gate,
                    muted: first.is_some() && session.is_none(),
                    week_left: weight.week_left,
                    week_reset: weight.week_reset,
                    room: Some(weight.open),
                    group,
                    forecast_gate_ok: forecast_gate_ok
                        && automatic
                        && !signed_out
                        && !quota.old
                        && !group.is_empty(),
                    model,
                    helper_class,
                    needs_yes,
                    stay_until: quota.stay_until,
                    weekly_floor: quota_floor(true),
                    hour_floor: quota_floor(false),
                }
            })
            .collect()
    }
}

/// Advice when Bridge is off. Uses the same ladder, gates and ranker without offering a launch
/// or opening the Bridge database; the room's recorded runs supply observed model names.
pub(crate) fn preview(
    keep: &Path,
    cfg: &Config,
    room: Option<&str>,
    runs: &[Run],
    now: f64,
) -> Routing {
    let room_runs: Vec<_> = runs
        .iter()
        .filter(|r| Some(r.room.as_str()) == room)
        .collect();
    let live_runs: Vec<_> = runs.iter().filter(|r| run_state::alive(r)).collect();
    let inputs = Inputs {
        keep,
        cfg,
        room: room.unwrap_or(""),
        viewer: "",
        room_runs: &room_runs,
        live_runs: &live_runs,
        codex_week: None,
        now,
    };
    Fleet {
        lanes: inputs.lanes(&[], true, true),
        peers: &[],
        lead: None,
        viewer: "",
        now,
        global_full: live_runs.iter().filter(|run| !run.seat).count() >= cfg.safety.max_live_runs,
        stays: Default::default(),
    }
    .routing(None, false)
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
