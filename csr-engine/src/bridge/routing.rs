//! Read-only task routing shared by the pane and the dreamer fleet snapshot.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::fleet::{latest_stored_reading, open_bridge_db_readonly, parse_reading_at, DbBudget};
use super::gates;
use super::item::Provider;
use super::run_state::{self, Run};
use super::schema::{Config, Gate, Provider as LaneProvider, Unknown};
use super::store::{self, SessionRecord};

#[path = "routing_tasks.rs"]
mod tasks;
use tasks::Task;
pub(crate) use tasks::{open_tasks, visible_open_task_count};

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
    Research,
    Browser,
    Review,
    Unknown,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Build => "Build",
            Self::Research => "Research / images",
            Self::Browser => "Browser",
            Self::Review => "Review / install",
            Self::Unknown => "Unknown task type",
        }
    }

    fn parse(value: &str) -> Self {
        match value.to_ascii_lowercase().as_str() {
            "build" | "builder" | "implement" | "implementation" | "test" | "worker" => Self::Build,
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub lane: Option<String>,
    pub session: Option<String>,
    pub provider: Provider,
    pub job: Job,
    pub rank: Option<usize>,
    pub reason: Option<String>,
    label: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Routing {
    pub next_label: Option<String>,
    pub choices: Vec<Choice>,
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
            lane: None,
            session: Some(sid.to_owned()),
            provider,
            job,
            rank: (!muted).then_some(1),
            reason: muted.then(|| "muted".into()),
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
        let mut lanes: Vec<_> = self
            .lanes
            .iter()
            .map(|lane| {
                let fit = match (kind, lane.job) {
                    (Kind::Build, Job::Builder) if lane.name == "sol" => Some(0),
                    (Kind::Research, Job::Dreamer) if lane.name == "neon" => Some(0),
                    (Kind::Build, Job::Builder) | (Kind::Research, Job::Dreamer) => Some(1),
                    (Kind::Build, Job::Dreamer) => Some(2),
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
        lanes.sort_by_key(|(lane, fit, _)| {
            (
                *fit,
                std::cmp::Reverse(lane.capacity.saturating_sub(lane.live)),
                &lane.name,
            )
        });
        let mut rank = 0;
        lanes
            .into_iter()
            .map(|(lane, _, reason)| Choice {
                lane: Some(lane.name.clone()),
                session: lane.session.clone(),
                provider: lane.provider,
                job: lane.job,
                rank: reason.is_none().then(|| {
                    rank += 1;
                    rank
                }),
                reason,
                label: lane.name.clone(),
            })
            .collect()
    }

    fn routing(&self, task: Option<&Task>, queued: bool) -> Routing {
        let browser = self
            .browser(task.filter(|task| task.kind == Kind::Browser))
            .map(str::to_owned);
        if let Some(task) = task {
            let choices = self.rank(task.kind, Some(task));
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
                ..Routing::default()
            };
        }
        let fallback = [Kind::Build, Kind::Research, Kind::Browser, Kind::Review]
            .into_iter()
            .map(|kind| {
                let ranked = self.rank(kind, None);
                let pick = ranked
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
            choices: self.rank(Kind::Build, None),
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

fn gate_block(
    gate: &Gate,
    name: &str,
    keep: &Path,
    room_runs: &[&Run],
    week: Option<&Value>,
    now: f64,
) -> Option<String> {
    let quota = |left: f64| format!("quota {left:.0}%");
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
                None => Some("quota unknown".into()),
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
            .then(|| left.map_or_else(|| format!("{name} blocked"), quota)),
            None if *on_unknown == Unknown::Block => Some(format!("{name} unknown")),
            None => None,
        },
        Gate::Credit { min_left_usd } => match super::api_lane::credit_floor(now) {
            Some(left) => (left < *min_left_usd).then(|| format!("credit ${left:.0}")),
            None => Some("credit unknown".into()),
        },
        Gate::BuilderFree { .. } => match stored_gate(room_runs, name, now) {
            Some((false, _)) => None,
            Some((true, _)) => Some("builder disk".into()),
            None => Some("disk unknown".into()),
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
    let mut db = DbBudget::new(&mut conn, Duration::from_millis(50));
    let room_runs: Vec<_> = runs.iter().filter(|run| run.room == room).collect();
    let live_runs: Vec<_> = runs.iter().filter(|run| run_state::alive(run)).collect();
    Inputs {
        keep,
        cfg,
        room,
        viewer,
        room_runs: &room_runs,
        live_runs: &live_runs,
        codex_week,
        now,
    }
    .read(&mut db)
}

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
        let Self {
            keep,
            cfg,
            room,
            viewer,
            room_runs,
            live_runs,
            codex_week,
            now,
        } = self;
        let peers = store::room_peers(db.connection()?, room, now).ok()?;
        let (task, queued) = tasks::oldest(db.connection()?, room, viewer, now).ok()?;
        let lead = super::lead::current(keep, room).map(|lead| lead.origin);
        let lanes = cfg
            .lanes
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
                let gate = lane.gates.iter().find_map(|name| {
                    if let Some(gate) = cfg.gates.get(name) {
                        gate_block(gate, name, keep, room_runs, codex_week, now)
                    } else {
                        Some(format!("{name} unknown"))
                    }
                });
                Lane {
                    name: name.clone(),
                    provider,
                    job: lane_job(name, lane),
                    session: session.or(first).map(|peer| peer.session.clone()),
                    live: live_runs.iter().filter(|run| run.lane == *name).count(),
                    capacity: lane.max_live,
                    gate,
                    muted: first.is_some() && session.is_none(),
                }
            })
            .collect();
        Some(
            Fleet {
                lanes,
                peers: &peers,
                lead: lead
                    .as_ref()
                    .map(|lead| (lead.provider, lead.session.as_str())),
                viewer,
                now,
                global_full: live_runs.len() >= cfg.safety.max_live_runs,
            }
            .routing(task.as_ref(), queued),
        )
    }
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
