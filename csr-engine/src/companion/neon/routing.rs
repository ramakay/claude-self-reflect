//! Subscription-only Dreamer routing for the Claude relay and vendor panes.
use super::{history, selected, Seat};
use crate::{
    bridge::{
        gates::{checked_reading, local_reading},
        item::Provider,
        lead,
        schema::{Billing, Config, Gate, Model, Provider as LaneProvider},
        scope, HeldFlock,
    },
    companion::{agy, codex_runs::CodexRolloutIndex, paths::Paths},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) const CONSENT: &str = "neon/failover-consent.json";
const FLOOR_MARGIN: f64 = 5.;
const LANES: [Lane; 5] = [
    Lane::Neon,
    Lane::AgyClaude,
    Lane::AgyGpt,
    Lane::CodexSol,
    Lane::Host,
];
const AGY_PARTNERS: &str = "Claude and GPT models";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Family {
    Gemini,
    Claude,
    Gpt,
}

impl Family {
    fn of(model: &str) -> Option<Self> {
        let model = model.to_ascii_lowercase();
        let model = model.strip_prefix("agy-").unwrap_or(&model);
        if model.starts_with("gemini") {
            Some(Self::Gemini)
        } else if model.starts_with("claude") {
            Some(Self::Claude)
        } else if model.starts_with("gpt") {
            Some(Self::Gpt)
        } else {
            None
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Lane {
    Neon,
    AgyClaude,
    AgyGpt,
    CodexSol,
    Host,
}

impl Lane {
    pub(crate) fn parse(slug: &str) -> Option<Self> {
        LANES.into_iter().find(|lane| lane.slug() == slug)
    }

    pub(crate) const fn family(self) -> Family {
        match self {
            Self::Neon => Family::Gemini,
            Self::AgyClaude | Self::Host => Family::Claude,
            Self::AgyGpt | Self::CodexSol => Family::Gpt,
        }
    }

    pub(crate) const fn slug(self) -> &'static str {
        match self {
            Self::Neon => "neon",
            Self::AgyClaude => "agy-claude",
            Self::AgyGpt => "agy-gpt",
            Self::CodexSol => "codex-sol",
            Self::Host => "host",
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Neon => "Neon",
            Self::AgyClaude => "Claude via AGY",
            Self::AgyGpt => "GPT via AGY",
            Self::CodexSol => "Codex Sol",
            Self::Host => "Claude",
        }
    }

    pub(crate) const fn is_remote(self) -> bool {
        !matches!(self, Self::Host)
    }

    pub(super) const fn disclosure(self) -> &'static str {
        match self {
            Self::Neon => super::GOOGLE_NOTICE,
            Self::AgyClaude => {
                "Allow Google Antigravity and Anthropic Claude to read scrubbed session text."
            }
            Self::AgyGpt => {
                "Allow Google Antigravity and OpenAI GPT to read scrubbed session text."
            }
            Self::CodexSol => {
                "Allow OpenAI Codex Sol to read scrubbed session text using included ChatGPT quota. Keep credit auto-recharge off."
            }
            Self::Host => {
                "Allow the subscription-backed Claude Code host to read in its session fork. Keep Claude extra usage off."
            }
        }
    }

    fn group(self) -> &'static str {
        match self {
            Self::Neon => "Gemini Models",
            Self::AgyClaude | Self::AgyGpt => AGY_PARTNERS,
            Self::CodexSol => "Codex",
            Self::Host => "Claude",
        }
    }

    fn authorized(self, paths: &Paths, lanes: &[Self]) -> bool {
        if !selected(paths) || crate::redact::scrub_disabled() {
            return false;
        }
        if crate::daemon::dream_cadence::dreaming_disabled()
            || !crate::companion::dreams::dreams_on(paths)
        {
            return false;
        }
        use Provider::{Agy, Claude, Codex};
        let required: &[_] = match self {
            Self::Neon => return agy_subscription(paths),
            Self::AgyClaude => &[Agy, Claude],
            Self::AgyGpt => &[Agy, Codex],
            Self::CodexSol => &[Codex],
            Self::Host => &[Claude],
        };
        lanes.contains(&self)
            && required
                .iter()
                .all(|&p| scope::is_provider_enabled(&paths.keep, p))
            && (!required.contains(&Agy) || agy_subscription(paths))
    }
}

fn agy_subscription(paths: &Paths) -> bool {
    let settings = crate::companion::paths::read_json(
        &paths.home.join(".gemini/antigravity-cli/settings.json"),
    );
    agy::enabled() && settings["modelProvider"] != "gemini"
}

pub(super) fn allowed(paths: &Paths) -> Vec<Lane> {
    serde_json::from_value(crate::companion::paths::read_json(
        &paths.keep.join(CONSENT),
    ))
    .unwrap_or_default()
}

#[derive(Clone)]
pub(crate) struct Remote {
    pub(crate) lane: Lane,
    pub(crate) model: String,
    pub(crate) seat: Seat,
    pub(super) native_session: Option<String>,
}

impl Remote {
    // Check opt-outs again after a transcript read or a wait for the global reader lock.
    pub(super) fn still_authorized(&self) -> bool {
        if let Some(sid) = &self.native_session {
            return super::native::authorized(&self.seat.paths, sid, self.lane)
                && (self.lane != Lane::CodexSol
                    || super::native::codex_signed_in(&self.seat.paths))
                && (self.lane != Lane::Neon || agy_subscription(&self.seat.paths));
        }
        self.lane
            .authorized(&self.seat.paths, &allowed(&self.seat.paths))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Quota {
    lane: Lane,
    status: String,
    left_pct: Option<f64>,
    sample_at: Option<f64>,
    resets_at: Option<f64>,
    floor_pct: f64,
    five_hour_left_pct: Option<f64>,
    five_hour_resets_at: Option<f64>,
}

impl Quota {
    fn eligible(&self) -> bool {
        self.status == "available"
    }
}

pub(crate) struct Plan {
    paths: Paths,
    key: String,
    session: history::Session,
    quota: Vec<Quota>,
    pub(crate) remote: Option<Remote>,
    pub(crate) lane: Option<Lane>,
    pub(crate) denied: &'static str,
}

impl Plan {
    pub(crate) fn lock(&self) -> std::io::Result<HeldFlock> {
        history::lock(&self.paths, &self.session.session)
    }

    pub(crate) fn record(&self, started: bool) -> std::io::Result<bool> {
        self.record_at(started, self.session.checked)
    }

    pub(crate) fn record_at(&self, started: bool, now: f64) -> std::io::Result<bool> {
        let mut session = self.session.clone();
        session.checked = now;
        history::record(
            &self.paths,
            self.key.clone(),
            session,
            self.quota.clone(),
            started,
        )
    }

    pub(crate) fn can_fork_host(&self, now: f64) -> bool {
        (self.lane != Some(Lane::Host) || Lane::Host.authorized(&self.paths, &allowed(&self.paths)))
            && host_ready(&self.paths, now)
    }

    pub(crate) fn failed(&self, now: f64) {
        if let Some(lane) = self.lane {
            if let Err(error) = history::failed(&self.paths, &self.key, lane, now) {
                tracing::warn!(%error, "could not record Dreamer reader failure");
            }
        }
    }
}

fn binding(paths: &Paths, cwd: &Path, sid: &str) -> (String, String, String, Option<String>) {
    let room = scope::resolve_room_in(
        &paths.keep,
        cwd,
        Instant::now() + Duration::from_millis(150),
    );
    let bridge_room = room.map(|(room, _)| room);
    let room = history::opaque(
        "csr dreamer room",
        &bridge_room
            .clone()
            .unwrap_or_else(|| cwd.to_string_lossy().into_owned()),
    );
    let session = history::opaque("csr dreamer session", sid);
    let key = format!("{room}/{session}");
    (key, room, session, bridge_room)
}

fn machine_config(paths: &Paths) -> Option<Config> {
    let text = std::fs::read_to_string(paths.keep.join("bridge.toml")).ok()?;
    toml::from_str(&text).ok()
}

fn weekly_policy(lane: Lane, config: Option<&Config>) -> (f64, u64) {
    let default = match lane {
        Lane::Neon => (20., 600),
        Lane::AgyClaude | Lane::AgyGpt | Lane::Host => (15., 3600),
        Lane::CodexSol => (10., 3600),
    };
    config
        .into_iter()
        .flat_map(|c| c.gates.values())
        .fold(default, |(floor, age), gate| match gate {
            Gate::Reading {
                group,
                window,
                min_left_pct,
                max_age_secs,
            } if group == lane.group() && window == "weekly" => {
                (floor.max(*min_left_pct), age.min(*max_age_secs))
            }
            Gate::Command {
                group: Some(group),
                min_left_pct: Some(points),
                ..
            } if group == lane.group() => (floor.max(*points), age),
            _ => (floor, age),
        })
}

fn quota(paths: &Paths, lane: Lane, config: Option<&Config>, now: f64) -> Quota {
    let (floor, max_age) = weekly_policy(lane, config);
    let group = lane.group();
    // Keep the last numbers in the receipt even when freshness or reset makes them unusable.
    let (reading, short, paid_credits) = if lane == Lane::CodexSol {
        let home = crate::hooks::install_codex::codex_home(&paths.home);
        let limits = CodexRolloutIndex::from_codex_home(home).refresh(now);
        let read = |window: &str| {
            let row = &limits[window];
            checked_reading(
                now,
                u64::MAX,
                row["at"].as_f64()?,
                100. - row["percent"].as_f64()?,
                row["resets_at"].as_f64(),
            )
        };
        (
            read("week"),
            read("five_hour"),
            limits["paid_credits"] == true,
        )
    } else {
        let read = |window| local_reading(&paths.keep, group, window, u64::MAX, now);
        let weekly = read("weekly");
        // Keep the native agy bucket through the reset and floor checks below.
        let native_short = match lane {
            Lane::Neon | Lane::AgyClaude | Lane::AgyGpt => read("5h"),
            _ => None,
        };
        (weekly, native_short.or_else(|| read("five_hour")), false)
    };
    let status = match &reading {
        _ if paid_credits => "paid credits available",
        None => "unknown meter",
        Some(r) if r.age > max_age as f64 => "stale meter",
        Some(r) if r.resets.is_some_and(|at| at > 0. && at <= now) => "awaiting reset sample",
        Some(r) if r.left <= floor => "quota floor",
        Some(_) => match &short {
            Some(r) if r.resets.is_some_and(|at| at > 0. && at <= now) => "awaiting reset sample",
            Some(r) if r.age > max_age as f64 => "stale meter",
            Some(r) if r.left <= floor => "five-hour quota floor",
            _ => "available",
        },
    };
    Quota {
        lane,
        status: status.into(),
        left_pct: reading.as_ref().map(|r| r.left),
        sample_at: reading.as_ref().map(|r| now - r.age),
        resets_at: reading.and_then(|r| r.resets),
        floor_pct: floor,
        five_hour_left_pct: short.as_ref().map(|r| r.left),
        five_hour_resets_at: short.and_then(|r| r.resets),
    }
}

pub(super) fn check_remote(remote: &Remote, now: f64) -> Result<(), &'static str> {
    if !remote.still_authorized() {
        return Err("neon-denied:reader switched off");
    }
    let paths = &remote.seat.paths;
    let config = machine_config(paths);
    let reading = if remote.native_session.is_some() {
        native_quota(paths, remote.lane, config.as_ref(), now)
    } else {
        quota(paths, remote.lane, config.as_ref(), now)
    };
    if reading.eligible() {
        Ok(())
    } else {
        Err("reader-denied:quota changed")
    }
}

fn native_quota(paths: &Paths, lane: Lane, config: Option<&Config>, now: f64) -> Quota {
    let mut q = quota(paths, lane, config, now);
    let (floor, age) = weekly_policy(Lane::Host, config);
    q.floor_pct = q.floor_pct.max(floor);
    if q.eligible() {
        if q.sample_at
            .is_none_or(|at| !(0. ..=age as f64).contains(&(now - at)))
        {
            q.status = "stale meter".into();
        } else if q.left_pct.is_some_and(|left| left <= q.floor_pct) {
            q.status = "quota floor".into();
        } else if q.five_hour_left_pct.is_some_and(|left| left <= q.floor_pct) {
            q.status = "five-hour quota floor".into();
        }
    }
    q
}

fn binary_on_path(home: &Path, name: &str) -> Option<PathBuf> {
    [home.join(".local/bin")]
        .into_iter()
        .chain(
            std::env::var_os("PATH")
                .into_iter()
                .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>()),
        )
        .filter(|p| p.is_absolute())
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

fn remote(paths: &Paths, lane: Lane, config: Option<&Config>) -> Option<Remote> {
    let agy = || {
        let local = paths.home.join(".local/bin/agy");
        if crate::companion::agy_login::used(&paths.home) && local.is_file() {
            Some(local)
        } else {
            agy::binary(&paths.home)
        }
    };
    let (binary, model) = match lane {
        Lane::Neon => (agy()?, super::MODEL),
        Lane::AgyClaude => (agy()?, "claude-opus-5-5-high"),
        Lane::AgyGpt => {
            let lane = config?.lanes.get("agy-gpt")?;
            let Model::Literal(model) = &lane.model else {
                return None;
            };
            if lane.provider != LaneProvider::Agy
                || lane.billing != Billing::Plan
                || Family::of(model) != Some(Family::Gpt)
                || !model.starts_with("gpt-")
                || model.split('-').any(|word| word == "astra")
            {
                return None;
            }
            (agy()?, model.as_str())
        }
        Lane::CodexSol => (binary_on_path(&paths.home, "codex")?, "gpt-6.2-sol"),
        Lane::Host => return None,
    };
    Some(Remote {
        lane,
        model: model.into(),
        native_session: None,
        seat: Seat {
            paths: paths.clone(),
            binary,
        },
    })
}

fn native_remote(
    paths: &Paths,
    sid: &str,
    lane: Lane,
    config: Option<&Config>,
    now: f64,
) -> Option<Remote> {
    let (binary, model) = match lane {
        Lane::CodexSol => {
            if !super::native::codex_signed_in(paths) {
                return None;
            }
            let configured = config
                .and_then(|c| c.lanes.get("sol"))
                .filter(|l| l.provider == LaneProvider::Codex && l.billing == Billing::Plan)
                .and_then(|l| crate::bridge::launch::model(l).ok());
            let model = configured.or_else(|| {
                let home = crate::hooks::install_codex::codex_home(&paths.home);
                let mut index = CodexRolloutIndex::from_codex_home(home);
                index.refresh(now);
                index.session_model(sid).map(str::to_owned)
            })?;
            (binary_on_path(&paths.home, "codex")?, model)
        }
        Lane::Neon if agy_subscription(paths) => {
            (agy::binary(&paths.home)?, super::MODEL.to_owned())
        }
        _ => return None,
    };
    Some(Remote {
        lane,
        model,
        native_session: Some(sid.to_owned()),
        seat: Seat {
            paths: paths.clone(),
            binary,
        },
    })
}

fn native_plan(paths: Paths, cwd: &Path, sid: &str, now: f64, lane: Lane) -> Plan {
    let (key, room, session, _) = binding(&paths, cwd, sid);
    let config = machine_config(&paths);
    let mut q = native_quota(&paths, lane, config.as_ref(), now);
    let mut remote = None;
    let denied = if !super::native::authorized(&paths, sid, lane) {
        "reader-denied:what-if reader off"
    } else if lane == Lane::CodexSol && !super::native::codex_signed_in(&paths) {
        "reader-denied:Codex signed out"
    } else if !q.eligible() {
        match q.status.as_str() {
            "quota floor" | "five-hour quota floor" => "reader-denied:quota floor",
            _ => "reader-denied:meter unavailable",
        }
    } else if history::load(&paths)
        .ok()
        .and_then(|h| {
            h.sessions
                .get(&key)
                .and_then(|s| s.failed.get(&lane))
                .copied()
        })
        .is_some_and(|at| at > now)
    {
        "reader-denied:reader retry cooldown"
    } else {
        remote = native_remote(&paths, sid, lane, config.as_ref(), now);
        "reader-denied:subscription reader unavailable"
    };
    let selected = remote.as_ref().map(|_| lane);
    let reason = if selected.is_some() {
        "own plan available"
    } else {
        denied.trim_start_matches("reader-denied:")
    };
    if selected.is_none() {
        q.status = reason.into();
    }
    Plan {
        paths,
        key,
        remote,
        lane: selected,
        denied,
        quota: vec![q],
        session: history::Session {
            room,
            session,
            lane: selected,
            lead: None,
            checked: now,
            reason: reason.into(),
            last_start: None,
            failed: Default::default(),
        },
    }
}

pub(crate) fn host_subscription(paths: &Paths) -> bool {
    let overrides = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ];
    let file = paths.home.join(".claude/settings.json");
    let settings = crate::companion::paths::read_json(&file);
    settings["apiKeyHelper"].is_null()
        && overrides.iter().all(|key| {
            std::env::var_os(key).is_none_or(|v| v.is_empty() || v == "0")
                && settings["env"][key].is_null()
        })
}

fn host_ready(paths: &Paths, now: f64) -> bool {
    let config = machine_config(paths);
    host_subscription(paths) && quota(paths, Lane::Host, config.as_ref(), now).eligible()
}

fn pick(
    order: &[Lane],
    quotas: &[Quota],
    lead: Option<Family>,
    previous: Option<&history::Session>,
) -> Option<Lane> {
    let reading = |lane| quotas.iter().find(|q| q.lane == lane && q.eligible());
    let chosen = order
        .iter()
        .filter_map(|&lane| reading(lane))
        .min_by_key(|q| lead == Some(q.lane.family()))?;
    let current = previous
        .filter(|old| old.lead == lead)
        .and_then(|old| old.lane)
        .and_then(reading);
    if let Some(current) = current.filter(|current| {
        (lead != Some(current.lane.family()) || lead == Some(chosen.lane.family()))
            && [chosen.left_pct, chosen.five_hour_left_pct]
                .into_iter()
                .flatten()
                .any(|left| left < chosen.floor_pct + FLOOR_MARGIN)
    }) {
        return Some(current.lane);
    }
    Some(chosen.lane)
}

pub(crate) fn plan(paths: Paths, cwd: &Path, sid: &str, now: f64, host_ready: bool) -> Plan {
    if super::native::chosen(&paths, sid) {
        if let Some(lane) = super::native::lane(sid) {
            return native_plan(paths, cwd, sid, now, lane);
        }
    }
    let (key, room, session, bridge_room) = binding(&paths, cwd, sid);
    let lead = bridge_room
        .as_deref()
        .and_then(|room| lead::room_roles(&paths.keep, room).0)
        .and_then(|info| {
            // The lead snapshot can predate an AGY model switch inside the same session.
            let live = (info.origin.provider == Provider::Agy)
                .then(|| lead::recover_origin_info(&paths.keep, &info.origin))
                .flatten()
                .and_then(|live| live.model);
            Family::of(live.as_deref().or(info.model.as_deref())?)
        });
    let allowed = allowed(&paths);
    let config = machine_config(&paths);
    let history = history::load(&paths).unwrap_or_default();
    let previous = history.sessions.get(&key);
    let mut order = vec![Lane::Neon];
    for &lane in &allowed {
        if !order.contains(&lane) {
            order.push(lane);
        }
    }
    let mut remotes = Vec::new();
    let mut quotas = Vec::new();
    for lane in LANES {
        let (floor, _) = weekly_policy(lane, config.as_ref());
        let mut q = Quota {
            lane,
            status: "consent or reader off".into(),
            left_pct: None,
            sample_at: None,
            resets_at: None,
            floor_pct: floor,
            five_hour_left_pct: None,
            five_hour_resets_at: None,
        };
        if lane.authorized(&paths, &allowed) {
            let provider_ready = if lane == Lane::Host {
                host_ready
                    && crate::companion::paths::vendor_session(sid).is_none()
                    && host_subscription(&paths)
            } else if let Some(provider) = remote(&paths, lane, config.as_ref()) {
                remotes.push(provider);
                true
            } else {
                false
            };
            if provider_ready {
                q = quota(&paths, lane, config.as_ref(), now);
                if q.eligible()
                    && previous
                        .and_then(|old| old.failed.get(&lane))
                        .is_some_and(|until| *until > now)
                {
                    q.status = "provider retry cooldown".into();
                }
            } else {
                q.status = "subscription reader unavailable".into();
            }
        }
        quotas.push(q);
    }
    let lane = pick(&order, &quotas, lead, previous);
    let prior = previous.map_or(Some(Lane::Neon), |old| old.lane);
    let prior_eligible = quotas
        .iter()
        .find(|q| Some(q.lane) == prior)
        .is_some_and(Quota::eligible);
    let denial = quotas
        .first()
        .map(|q| q.status.as_str())
        .unwrap_or_default();
    let denied = if crate::redact::scrub_disabled() {
        "reader-denied:scrubber off"
    } else if allowed.is_empty() {
        match denial {
            "quota floor" | "five-hour quota floor" => "reader-denied:Gemini quota floor",
            "stale meter" | "unknown meter" => "reader-denied:Gemini meter unavailable",
            "awaiting reset sample" => "reader-denied:waiting for Gemini meter reset",
            _ => "reader-denied:no eligible reader",
        }
    } else {
        "reader-denied:all approved readers unavailable"
    };
    let reason = if lane.is_none() {
        denied.trim_start_matches("reader-denied:")
    } else if previous.is_some_and(|old| old.lead != lead) {
        "lead family changed"
    } else if prior.is_none() {
        "availability recovered"
    } else if !prior_eligible {
        "previous reader unavailable"
    } else if previous.is_none() {
        "different family preferred"
    } else {
        "preferred reader available"
    };
    let remote = remotes.into_iter().find(|r| Some(r.lane) == lane);
    Plan {
        paths,
        key,
        lane,
        remote,
        denied,
        quota: quotas,
        session: history::Session {
            room,
            session,
            lane,
            lead,
            checked: now,
            reason: reason.into(),
            last_start: None,
            failed: Default::default(),
        },
    }
}

pub(super) fn effective(paths: &Paths, cwd: &Path, sid: &str) -> Option<(Option<Lane>, String)> {
    let (key, _, _, _) = binding(paths, cwd, sid);
    let history = history::load(paths).ok()?;
    let entry = history.sessions.get(&key)?;
    Some((entry.lane, entry.reason.clone()))
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
