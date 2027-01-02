use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bridge::item::Provider;
use crate::bridge::routing::{Choice, Job, Routing};
use crate::bridge::store::{PaneRoomItems, SessionRecord};
use crate::companion::{
    array, masthead,
    neon::{self, routing::Lane},
    paths::{vendor_session, Paths},
};

use super::node_status::{NodeAvailability, READY_SECS};
use super::runs_info::RoomContext;
use super::{scope, store, BridgeRow, BridgeSnapshot, ROOM_BUDGET};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BridgeLane {
    Claude,
    Codex,
    Neon,
    Agy,
    Pi,
}

impl BridgeLane {
    fn for_provider(provider: Provider) -> Self {
        match provider {
            Provider::Claude => Self::Claude,
            Provider::Codex => Self::Codex,
            Provider::Pi => Self::Pi,
            Provider::Agy => Self::Agy,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Neon => "agy",
            Self::Pi => "Pi",
            Self::Agy => "agy",
        }
    }

    fn provider(self) -> Option<Provider> {
        match self {
            Self::Claude => Some(Provider::Claude),
            Self::Codex => Some(Provider::Codex),
            Self::Pi => Some(Provider::Pi),
            Self::Agy => Some(Provider::Agy),
            Self::Neon => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeNode {
    pub lane: BridgeLane,
    pub name: String,
    pub state: String,
    pub gauge: Option<BridgeGauge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compacting_seconds: Option<u64>,
    pub sessions: Vec<String>,
    #[serde(default)]
    pub working_since: Option<f64>,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub harness: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_self: bool,
    #[serde(default)]
    pub more_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<super::runs_info::BridgeRunDetail>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_note: Option<String>,
    #[serde(default)]
    pub availability: NodeAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_role: Option<Job>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_rank: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_reason: Option<String>,
}

impl Default for BridgeNode {
    fn default() -> Self {
        Self {
            lane: BridgeLane::Claude,
            name: String::new(),
            state: String::new(),
            gauge: None,
            compacting_seconds: None,
            sessions: Vec::new(),
            working_since: None,
            event_id: None,
            harness: String::new(),
            model: None,
            role: None,
            is_self: false,
            more_count: 0,
            run: None,
            last_note: None,
            availability: NodeAvailability::default(),
            routing_role: None,
            routing_rank: None,
            routing_reason: None,
        }
    }
}

impl BridgeNode {
    fn new(lane: BridgeLane, state: impl Into<String>, sessions: Vec<String>) -> Self {
        let harness = lane.name().to_owned();
        let (name, model, role) = if lane == BridgeLane::Neon {
            (
                "agy (Neon)".to_owned(),
                Some("Neon".to_owned()),
                Some("dreamer".to_owned()),
            )
        } else {
            (harness.clone(), None, None)
        };
        let more_count = sessions.len().saturating_sub(1);
        Self {
            lane,
            name,
            state: state.into(),
            sessions,
            harness,
            model,
            role,
            more_count,
            ..Self::default()
        }
    }

    pub(crate) fn full_label(&self) -> String {
        let base = if !self.name.is_empty() {
            self.name.clone()
        } else if let Some(provider) = self.lane.provider() {
            crate::bridge::lead::label(provider, self.model.as_deref())
        } else {
            "agy (Neon)".to_owned()
        };
        let base = panel_harness_label(self.lane.provider(), base);
        match self
            .role
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            Some(role) if !base.contains(" · ") => format!("{base} · {role}"),
            _ => base,
        }
    }

    pub(crate) fn fold_words(&self) -> Option<String> {
        (self.more_count > 0).then(|| format!("+{} more", self.more_count))
    }

    pub(crate) fn session_count(&self) -> usize {
        self.sessions.len().max(1 + self.more_count)
    }

    fn set_identity(&mut self, provider: Provider, model: Option<String>, role: Option<&str>) {
        self.harness = panel_harness_label(
            Some(provider),
            crate::bridge::lead::harness(provider).to_owned(),
        );
        self.model = model.filter(|m| !m.trim().is_empty());
        self.name = panel_harness_label(
            Some(provider),
            crate::bridge::lead::label(provider, self.model.as_deref()),
        );
        self.role = role.map(str::to_owned);
    }
}

fn panel_harness_label(provider: Option<Provider>, label: String) -> String {
    if provider == Some(Provider::Agy) {
        if let Some(rest) = label.strip_prefix("AGY") {
            return format!("agy{rest}");
        }
    }
    label
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeGauge {
    pub percent: f64,
    pub age_seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<f64>,
}

impl BridgeGauge {
    fn from_reading(percent: Option<f64>, at: &Value, reset: &Value, now: f64) -> Option<Self> {
        let at = masthead::seconds_of(at).filter(|at| *at > 0.)?;
        Some(Self {
            percent: percent.filter(|n| n.is_finite() && *n >= 0.)?,
            age_seconds: (now - at).max(0.),
            resets_at: masthead::seconds_of(reset).filter(|&at| at > 0.),
        })
    }

    pub fn stale(self) -> bool {
        self.age_seconds > 3600.
    }

    pub(crate) fn reset_units(self, now: f64) -> Option<(u64, u64)> {
        let remaining = self.resets_at? - now;
        if remaining <= 0. {
            return None;
        }
        let unit = if remaining >= 3600. { 3600 } else { 60 };
        Some(((remaining / unit as f64).floor() as u64, unit))
    }

    /// Human-readable reset countdown, or `None` when no reset timestamp is available.
    pub(crate) fn reset_words(self, now: f64) -> Option<(String, String)> {
        let (n, unit) = self.reset_units(now)?;
        let short = match (unit, n) {
            (3600, 24..) => format!("{}d", n / 24),
            (3600, _) => format!("{n}h"),
            _ => format!("{n}m"),
        };
        let duration = if unit == 3600 && n >= 24 {
            format!("{short} {}h", n % 24)
        } else {
            short.clone()
        };
        Some((duration, short))
    }

    #[cfg(test)]
    pub(crate) fn weekly_label(self, now: f64, fits: impl Fn(&str) -> bool) -> String {
        let left = format!("{:.0}%", (100. - self.percent).clamp(0., 100.));
        if let Some((n, unit)) = self.reset_units(now) {
            let short = match (unit, n) {
                (3600, 24..) => format!("{}d", n / 24),
                (3600, _) => format!("{n}h"),
                _ => format!("{n}m"),
            };
            let duration = if unit == 3600 && n >= 24 {
                format!("{short} {}h", n % 24)
            } else {
                short.clone()
            };
            for label in [
                format!("{left} left · {duration} to reset"),
                format!("{left} left · {duration}"),
                format!("{left} · {short}"),
            ] {
                if fits(&label) {
                    return label;
                }
            }
        }
        let label = format!("{left} left");
        if fits(&label) {
            label
        } else {
            left
        }
    }

    #[cfg(test)]
    pub fn label(self) -> String {
        let left = (100. - self.percent).clamp(0., 100.);
        if self.age_seconds > 600. {
            let minutes = (self.age_seconds / 60.).floor();
            format!("{left:.0}% left · {minutes:.0}m old")
        } else {
            format!("{left:.0}% left")
        }
    }
    #[cfg(test)]
    pub(crate) fn node_label(self, now: f64, fits: impl Fn(&str) -> bool) -> String {
        if self.reset_units(now).is_some() {
            self.weekly_label(now, |s| !s.ends_with(" to reset") && fits(s))
        } else if fits(&self.label()) {
            self.label()
        } else {
            self.weekly_label(now, fits)
        }
    }
}

/// The API lanes' credit as the Home meter block shows it (the same `Credit` the Usage card's
/// API block reads). Absent for a user with no API source.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiMeter {
    /// Credit left: the Console balance when the daemon read one, else the ledger's.
    pub left: f64,
    /// The credit on record, the base the bar counts spent against.
    pub amount: Option<f64>,
    /// Ledger spend since local midnight.
    pub today: f64,
    /// API workers running now (the masthead's `API N`).
    pub active: usize,
}

impl ApiMeter {
    /// From the pane's `data["api_credit"]`; `None` with no source set up or no reading.
    pub fn of(data: &Value) -> Option<ApiMeter> {
        let credit: crate::companion::api_credit::Credit =
            serde_json::from_value(data["api_credit"].clone()).ok()?;
        (!credit.unconfigured).then_some(ApiMeter {
            left: credit.left,
            amount: credit.amount.filter(|a| *a > 0.),
            today: credit.today,
            active: credit.active,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeCardSnapshot {
    /// The API lanes' meter row under the three weekly rows; `None` with no API source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<ApiMeter>,
    #[serde(default)]
    pub viewer_provider: Option<Provider>,
    /// The enrolled viewer. The Home card can also show a local session outside the room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    room_viewer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_lead: Option<Provider>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub viewer_is_lead: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_lead_label: Option<String>,
    /// Weekly readings stay available even for lanes with no session in this room.
    #[serde(default)]
    pub weekly: [Option<BridgeGauge>; 3],
    /// Gemini's 5-hour reading (agy's `window == "5h"`), surfaced beside its weekly bar.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_five_hour: Option<BridgeGauge>,
    /// Why agy gives no reading, and how to put it right (agy_login.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_login: Option<[String; 2]>,
    #[serde(default)]
    pub waiting_deadline: Option<f64>,
    pub nodes: Vec<BridgeNode>,
    pub agent_count: usize,
    pub folded_nodes: usize,
    pub folded_updates: usize,
    #[serde(default)]
    pub waiting_rows: Vec<usize>,
    pub recent: Vec<usize>,
    pub arrival: Option<usize>,
    #[serde(default)]
    pub has_live_run: bool,
    #[serde(default)]
    pub item_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_task: Option<String>,
    #[serde(skip)]
    pub helper_offer: Option<(String, String, String)>,
    #[serde(skip)]
    pub(crate) build_choices: Vec<Choice>,
    #[serde(skip)]
    pub(crate) architect_choices: Vec<Choice>,
    #[serde(skip)]
    pub(crate) helper_today: crate::bridge::helper_assignment::Tally,
    #[serde(skip)]
    pub(crate) helper_told: Option<crate::bridge::helper_assignment::Delivery>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing_lines: Vec<String>,
    /// Subagents under their parent sessions; never entries in `nodes` (SUBAGENTS1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<super::children::BridgeChild>,
    /// Background shells and monitors per Claude session: count and when it stops being valid.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub bg: std::collections::BTreeMap<String, (usize, f64)>,
    /// The Bridge page's load-balancer words (T1.4), heading first; empty when off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub balance: Vec<String>,
    /// Open bridge tasks with their leads and bound sessions (T1.3); empty when none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub teams: Vec<super::teams::BridgeTeam>,
    /// Rune's node map only (empty otherwise): every session's node before peers are folded
    /// into one, and every child the store still keeps.
    #[serde(skip)]
    pub unfolded: Vec<BridgeNode>,
    #[serde(skip)]
    pub map_children: Vec<super::children::BridgeChild>,
    /// And each lane by what a person knows it as, "Codex Sol".
    #[serde(skip)]
    pub lane_words: std::collections::BTreeMap<String, super::runs_info::LaneWords>,
    #[serde(skip)]
    session_activity: HashMap<String, SessionActivity>,
}

#[derive(Clone, Debug, PartialEq)]
struct SessionActivity {
    availability: NodeAvailability,
    working_since: Option<f64>,
    event_id: Option<String>,
    has_open_turn: bool,
}

impl Default for BridgeCardSnapshot {
    fn default() -> Self {
        Self {
            api: None,
            weekly: [None; 3],
            gemini_five_hour: None,
            gemini_login: None,
            viewer_provider: None,
            room_viewer: None,
            room_lead: None,
            viewer_is_lead: false,
            room_lead_label: None,
            waiting_deadline: None,
            nodes: vec![BridgeNode::new(BridgeLane::Claude, "", vec![])],
            agent_count: 1,
            folded_nodes: 0,
            folded_updates: 0,
            waiting_rows: vec![],
            recent: vec![],
            arrival: None,
            has_live_run: false,
            item_count: 0,
            next_task: None,
            helper_offer: None,
            build_choices: Vec::new(),
            architect_choices: Vec::new(),
            helper_today: Default::default(),
            helper_told: None,
            routing_lines: Vec::new(),
            children: Vec::new(),
            bg: Default::default(),
            balance: Vec::new(),
            teams: Vec::new(),
            unfolded: Vec::new(),
            map_children: Vec::new(),
            lane_words: Default::default(),
            session_activity: HashMap::new(),
        }
    }
}

impl BridgeCardSnapshot {
    /// What Gemini's row needs beside its week: the five-hour reading, and why there is none.
    pub(crate) fn gemini(&self) -> (Option<BridgeGauge>, Option<&[String; 2]>) {
        (self.gemini_five_hour, self.gemini_login.as_ref())
    }

    pub(crate) fn room_viewer_index(&self) -> Option<usize> {
        let viewer = self.room_viewer.as_ref()?;
        self.nodes
            .iter()
            .position(|node| node.sessions.contains(viewer))
    }

    pub(crate) fn next_for(&self, node: &BridgeNode) -> Option<&str> {
        if node.routing_rank == Some(1) {
            self.next_task.as_deref()
        } else {
            None
        }
    }

    fn bind_routing(&mut self, room: &RoomContext, routing: &Routing) {
        self.build_choices.clone_from(&routing.build_choices);
        self.architect_choices
            .clone_from(&routing.architect_choices);
        self.helper_told.clone_from(&routing.delivery);
        self.next_task.clone_from(&routing.next_label);
        self.helper_offer = routing.next_label.as_ref().and_then(|task| {
            routing
                .choices
                .iter()
                .find(|choice| choice.rank == Some(1) && choice.lane.is_some() && !choice.needs_yes)
                .and_then(|choice| {
                    Some((
                        task.clone(),
                        choice.lane.clone()?,
                        choice.offer_reason.clone(),
                    ))
                })
        });
        self.routing_lines.clone_from(&routing.fallback);
        if routing.waiting {
            self.routing_lines
                .push("Queue waiting for dependencies".into());
        }
        if let (Some(task), Some(reason)) = (&routing.next_label, &routing.unassigned) {
            self.routing_lines.push(format!("next: {task} · {reason}"));
        }

        for node in &mut self.nodes {
            let browser = routing
                .browser
                .as_ref()
                .is_some_and(|sid| node.sessions.contains(sid));
            node.routing_rank = None;
            node.routing_reason = None;
            node.routing_role = match node.role.as_deref() {
                Some("lead") => Some(Job::Lead),
                Some("dreamer") => Some(Job::Dreamer),
                Some("duck") => Some(Job::Reviewer),
                _ if browser => Some(Job::Browser),
                _ => node
                    .run
                    .as_ref()
                    .and_then(|run| room.job(node.lane.provider()?, &run.lane)),
            };
        }

        let queued = self.next_task.is_some();
        let mut assigned = Vec::new();
        for choice in &routing.choices {
            let index = self
                .route_node(choice, room)
                .filter(|i| !assigned.contains(i));
            let index = index.or_else(|| {
                // A configured lane can take the next ask without a running session.
                if !queued || choice.rank != Some(1) {
                    return None;
                }
                let lane =
                    if choice.provider == Provider::Agy && choice.lane.as_deref() == Some("neon") {
                        BridgeLane::Neon
                    } else {
                        BridgeLane::for_provider(choice.provider)
                    };
                let mut node = BridgeNode::new(lane, "", choice.session.iter().cloned().collect());
                if let Some(name) = &choice.lane {
                    if lane != BridgeLane::Neon {
                        node.name = format!("{} ({name})", node.harness);
                    }
                }
                self.nodes.push(node);
                Some(self.nodes.len() - 1)
            });
            if let Some(index) = index {
                assigned.push(index);
                let node = &mut self.nodes[index];
                node.routing_role = Some(choice.job);
                if queued {
                    node.routing_rank = choice.rank;
                    node.routing_reason.clone_from(&choice.reason);
                }
            }
        }
    }

    fn route_node(&self, choice: &Choice, room: &RoomContext) -> Option<usize> {
        if choice.provider == Provider::Agy && choice.lane.as_deref() == Some("neon") {
            if let Some(index) = self
                .nodes
                .iter()
                .position(|node| node.lane == BridgeLane::Neon)
            {
                return Some(index);
            }
        }
        if let Some(sid) = &choice.session {
            if let Some(index) = self.nodes.iter().position(|node| {
                node.lane.provider() == Some(choice.provider) && node.sessions.contains(sid)
            }) {
                return Some(index);
            }
        }
        let lane = choice.lane.as_deref()?;
        self.nodes.iter().position(|node| {
            node.lane.provider() == Some(choice.provider)
                && (node.run.as_ref().is_some_and(|run| run.lane == lane)
                    || (choice.session.is_none()
                        && !node.is_self
                        && node.role.is_none()
                        && room.lane(choice.provider, "") == Some(lane)))
        })
    }

    /// Home previews the newest request. The remaining rows are available on Bridge.
    pub(crate) fn first_waiting(&self) -> Option<usize> {
        self.waiting_rows.first().copied()
    }

    pub fn viewer(&self) -> Provider {
        self.viewer_provider.unwrap_or(Provider::Claude)
    }

    pub(crate) fn viewer_lane(&self) -> BridgeLane {
        BridgeLane::for_provider(self.viewer())
    }

    pub fn addressed_heading(&self) -> String {
        if self.viewer_is_lead {
            if let Some(label) = self
                .room_lead_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return format!("For {label} · lead");
            }
            return "For the room lead".to_owned();
        }
        match self.viewer() {
            Provider::Claude => "For Claude".to_owned(),
            Provider::Codex => "For Codex".to_owned(),
            Provider::Pi => "For Pi".to_owned(),
            Provider::Agy => "For agy".to_owned(),
        }
    }

    fn latest_note_for(sessions: &[String], rows: &[BridgeRow]) -> Option<String> {
        rows.iter()
            .filter(|row| {
                row.kind != "context_state"
                    && !row.headline.trim().is_empty()
                    && (sessions.is_empty() || sessions.iter().any(|s| s == &row.origin_session))
            })
            .max_by(|a, b| a.observed_at.total_cmp(&b.observed_at))
            .map(|row| row.headline.clone())
    }

    pub(super) fn from_room(
        viewer_sid: &str,
        peers: &[SessionRecord],
        items: PaneRoomItems,
        rows: &[BridgeRow],
        now: f64,
    ) -> Self {
        let explicit = crate::companion::paths::vendor_session(viewer_sid);
        let viewer_sid = explicit.map_or(viewer_sid, |(_, id)| id);
        let viewer_peer = peers
            .iter()
            .find(|p| !viewer_sid.is_empty() && p.session == viewer_sid);
        let indices: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.as_str(), i))
            .collect();
        let index = |id: &str| indices.get(id).copied();
        let mut card = Self {
            viewer_provider: explicit
                .map(|(provider, _)| provider)
                .or_else(|| viewer_peer.map(|p| p.provider)),
            room_viewer: viewer_peer.map(|p| p.session.clone()),
            waiting_deadline: items.attention.next_change,
            folded_updates: items.folded_updates,
            waiting_rows: items
                .attention
                .waiting
                .iter()
                .filter_map(|id| index(id))
                .collect(),
            recent: items.recent.iter().filter_map(|id| index(id)).collect(),
            arrival: items.arrival.as_deref().and_then(index),
            item_count: rows.len() + items.folded_updates,
            ..Self::default()
        };
        card.nodes.clear();
        let mut seen = Vec::new();
        for peer in peers {
            if !seen.iter().any(|s| s == &peer.session) {
                seen.push(peer.session.clone());
                card.nodes.push(Self::build_session_node(
                    peer.provider,
                    Some(peer.session.as_str()),
                    peer.session == viewer_sid,
                    &items,
                    rows,
                    now,
                ));
                let live_pid = peer
                    .agent_pid
                    .is_some_and(|pid| scope::is_agent_process_alive(pid, peer.agent_started_at));
                let turn = items.activity.get(&peer.session);
                card.session_activity.insert(
                    peer.session.clone(),
                    SessionActivity {
                        availability: NodeAvailability {
                            seen: Some(peer.last_seen),
                            ready_until: (live_pid && peer.last_seen <= now)
                                .then_some(peer.last_seen + READY_SECS),
                            last_event: turn.and_then(|t| t.observed_at),
                            muted_until: peer.muted_until,
                            ..NodeAvailability::default()
                        },
                        working_since: turn.and_then(|t| t.working_since),
                        event_id: turn.and_then(|t| t.event_id.clone()),
                        has_open_turn: turn.is_some_and(|t| t.has_open_turn),
                    },
                );
            }
        }
        let viewer_provider = card.viewer();
        if viewer_peer.is_none() {
            let sid = (!viewer_sid.is_empty()).then_some(viewer_sid);
            card.nodes.push(Self::build_session_node(
                viewer_provider,
                sid,
                true,
                &items,
                rows,
                now,
            ));
        }
        card.merge_roleless_peers();
        card.arrange_nodes();
        card
    }

    fn build_session_node(
        provider: Provider,
        sid: Option<&str>,
        is_self: bool,
        items: &PaneRoomItems,
        rows: &[BridgeRow],
        now: f64,
    ) -> BridgeNode {
        let sessions: Vec<String> = sid.into_iter().map(str::to_owned).collect();
        let state = sid
            .and_then(|s| items.context_percent.get(s))
            .filter(|(at, _)| (0. ..=600.).contains(&(now - at)))
            .map_or_else(String::new, |(_, percent)| {
                format!("window {percent:.0}% full")
            });
        let mut node = BridgeNode::new(BridgeLane::for_provider(provider), state, sessions);
        node.is_self = is_self;
        if let Some(turn) = sid.and_then(|s| items.activity.get(s)) {
            node.working_since = turn.working_since;
            node.event_id = turn.event_id.clone();
        }
        node.last_note = Self::latest_note_for(&node.sessions, rows);
        node
    }

    fn merge_roleless_peers(&mut self) {
        let existing = std::mem::take(&mut self.nodes);
        for node in existing {
            if node.lane == BridgeLane::Neon
                || node.role.is_some()
                || node.is_self
                || node.run.is_some()
            {
                self.nodes.push(node);
                continue;
            }
            if let Some(target) = self.nodes.iter_mut().find(|other| {
                other.lane == node.lane
                    && other.model == node.model
                    && other.role.is_none()
                    && !other.is_self
                    && other.run.is_none()
            }) {
                for sid in node.sessions {
                    if !target.sessions.iter().any(|s| s == &sid) {
                        target.sessions.push(sid);
                    }
                }
                if !node.state.is_empty() {
                    target.state = node.state;
                }
                target.compacting_seconds = target.compacting_seconds.max(node.compacting_seconds);
                let a = &mut target.availability;
                let b = node.availability;
                let latest = |a: Option<f64>, b: Option<f64>| match (a, b) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    _ => a.or(b),
                };
                a.seen = latest(a.seen, b.seen);
                a.last_event = latest(a.last_event, b.last_event);
                a.ready_until = latest(a.ready_until, b.ready_until);
                a.muted_until = latest(a.muted_until, b.muted_until);
                if let Some(ws) = node.working_since {
                    target.working_since =
                        Some(target.working_since.map_or(ws, |prev| prev.max(ws)));
                }
                if let Some(ev) = node.event_id {
                    target.event_id = Some(match target.event_id.take() {
                        Some(prev) if prev != ev => format!("{prev}|{ev}"),
                        _ => ev,
                    });
                }
                if target.last_note.is_none() {
                    target.last_note = node.last_note;
                }
                target.more_count = target
                    .more_count
                    .saturating_add(1 + node.more_count)
                    .max(target.sessions.len().saturating_sub(1));
            } else {
                self.nodes.push(node);
            }
        }
    }

    fn include_live_codex(&mut self, data: &Value, repo: &Path, viewer_sid: &str) {
        // These rows have a rollout write less than 60 seconds old. Recent independent
        // activity is enough to show an unenrolled session, even with delivery switched off.
        let observed = array(&data["codex"]["rows"]).iter().filter_map(|row| {
            let sid = row["identity"]
                .as_str()
                .filter(|s| !s.is_empty() && *s != viewer_sid)?;
            let cwd = Path::new(row["cwd"].as_str()?);
            (!repo.as_os_str().is_empty() && cwd.starts_with(repo)).then_some(sid)
        });
        for sid in observed {
            if self
                .nodes
                .iter()
                .any(|n| n.sessions.iter().any(|existing| existing == sid))
            {
                continue;
            }
            self.nodes
                .push(BridgeNode::new(BridgeLane::Codex, "", vec![sid.to_owned()]));
        }
    }

    fn arrange_nodes(&mut self) {
        self.agent_count = self.nodes.iter().map(BridgeNode::session_count).sum();
        self.nodes.sort_by_key(|n| {
            let role_rank = match (n.role.as_deref(), n.is_self) {
                (Some("lead"), _) => 0,
                (Some("worker"), _) | (Some("orch"), _) => 1,
                (Some("duck"), _) => 2,
                // The Neon dreamer sorts before the idle peers: the peers fold into "+N more"
                // on the last node, and the dreamer must stay drawn.
                (Some("dreamer"), _) => 4,
                (_, true) => 3,
                _ => 5,
            };
            let lane_rank = match n.lane {
                BridgeLane::Claude => 0,
                BridgeLane::Codex => 1,
                BridgeLane::Agy => 2,
                BridgeLane::Neon => 3,
                BridgeLane::Pi => 4,
            };
            (role_rank, n.state != "looping, stopped", lane_rank)
        });
        self.folded_nodes = 0;
        let is_reader = |n: &BridgeNode| {
            n.lane == BridgeLane::Neon
                || (n.role.as_deref() == Some("dreamer") && n.sessions.is_empty())
        };
        let keeps = |n: &BridgeNode| n.is_self || is_reader(n);
        while self.nodes.len() > 5 {
            let Some(index) = self
                .nodes
                .iter()
                .rposition(|n| !keeps(n) && n.routing_rank != Some(1))
                .or_else(|| self.nodes.iter().rposition(|n| !keeps(n)))
            else {
                break;
            };
            self.folded_nodes += self.nodes.remove(index).session_count();
        }
        // "+N more" is drawn on the last node. It must not read as the dreamer's, so when the
        // reader came last, a peer takes the last place.
        let len = self.nodes.len();
        if self.folded_nodes > 0 && len > 1 && is_reader(&self.nodes[len - 1]) {
            self.nodes.swap(len - 2, len - 1);
        }
    }
}

impl BridgeSnapshot {
    /// Add the home card's gauge readings and live reader state from this frame.
    pub fn with_card(
        self,
        paths: &Paths,
        repo: &Path,
        viewer_sid: &str,
        data: &Value,
        figure: &Value,
        now: f64,
    ) -> Self {
        self.with_card_using_runs(
            paths,
            repo,
            viewer_sid,
            data,
            figure,
            now,
            &mut super::FrameRuns::new(&mut Default::default()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::companion) fn with_card_using_runs(
        mut self,
        paths: &Paths,
        repo: &Path,
        viewer_sid: &str,
        data: &Value,
        figure: &Value,
        now: f64,
        runs: &mut super::FrameRuns<'_>,
    ) -> Self {
        if !self.enabled
            || (self.card.viewer_provider.is_none()
                && crate::companion::paths::vendor_session(viewer_sid).is_some())
        {
            let db = store::default_path(&paths.keep);
            let peers = if db.exists() {
                let room = self.room.clone().or_else(|| {
                    scope::resolve_room_in(&paths.keep, repo, Instant::now() + ROOM_BUDGET)
                        .map(|(room, _)| room)
                });
                let peers = room
                    .as_deref()
                    .and_then(|room| store::read_room_peers(&db, room, now).ok())
                    .unwrap_or_default();
                if self.enabled {
                    // A successful retry also identifies the room for workers and teams.
                    self.room = room;
                }
                peers
            } else {
                Vec::new()
            };
            self.card = BridgeCardSnapshot::from_room(
                viewer_sid,
                &peers,
                PaneRoomItems::default(),
                &self.rows,
                now,
            );
        }
        let bare =
            crate::companion::paths::vendor_session(viewer_sid).map_or(viewer_sid, |(_, id)| id);
        self.card.children = self
            .room
            .as_deref()
            .filter(|_| self.enabled)
            .map_or_else(Vec::new, |room| {
                super::children::load(&paths.keep, room, now)
            });
        self.card.map_children = self
            .room
            .as_deref()
            .filter(|_| self.enabled && super::room_reads_kept())
            .map_or_else(Vec::new, |room| {
                super::children::load_for_map(&paths.keep, room, now)
            });
        self.card.include_live_codex(data, repo, bare);
        self.card.bg = Default::default();
        self.card.teams = Vec::new();
        if self.enabled {
            if let Some(room) = self.room.as_deref() {
                self.card.teams = super::teams::load(&store::default_path(&paths.keep), room, now);
            }
        }

        let (lead, observers) = self
            .room
            .as_deref()
            .filter(|_| self.enabled)
            .map(|room| crate::bridge::lead::room_roles(&paths.keep, room))
            .unwrap_or_default();
        // The existing nodes, this viewer and the room lead are the sessions whose run
        // details can land on a node below. Stopped workers are considered separately by the
        // run registry, since a stop window can create a node even for a departed peer.
        let mut displayed: HashSet<&str> = self
            .card
            .nodes
            .iter()
            .flat_map(|node| node.sessions.iter().map(String::as_str))
            .collect();
        displayed.insert(bare);
        if let Some(info) = &lead {
            displayed.insert(info.origin.session.as_str());
        }
        let mut room_ctx = self
            .room
            .as_deref()
            .filter(|_| self.enabled)
            .map(|room| {
                super::runs_info::load_room_context(
                    &paths.keep,
                    repo,
                    room,
                    bare,
                    data,
                    now,
                    runs.get(&paths.keep),
                    &displayed,
                )
            })
            .unwrap_or_default();
        drop(displayed);
        if let Some(room) = self.room.as_deref().filter(|_| self.enabled) {
            room_ctx.routing = runs.lanes(room, bare, room_ctx.routing.take(), now);
        }
        self.card.has_live_run = room_ctx.has_live_run;

        self.card.room_lead = lead.as_ref().map(|o| o.origin.provider);
        self.card.viewer_is_lead = lead.as_ref().is_some_and(|o| o.origin.session == bare);
        self.card.room_lead_label = lead
            .as_ref()
            .map(|info| panel_harness_label(Some(info.origin.provider), info.label.clone()));

        let claude = claude_week(data, figure, now);
        let week = &data["codex"]["week"];
        let codex = BridgeGauge::from_reading(
            week["percent"].as_f64(),
            &week["at"],
            &week["resets_at"],
            now,
        );
        let gemini = gemini_week(&data["limits"], now);
        let gemini_5h = gemini_five_hour(&data["limits"], now);
        self.card.weekly = [claude, codex, gemini];
        self.card.gemini_five_hour = gemini_5h;
        self.card.gemini_login =
            serde_json::from_value(data["limits"]["agy_login"].clone()).unwrap_or_default();
        self.card.api = ApiMeter::of(data);

        // Expand non-Neon nodes to per-session entries so every role/model stays distinct,
        // then re-fold only role-less peers that share the same (harness, model).
        let viewer_lane = self.card.viewer_lane();
        let existing = std::mem::take(&mut self.card.nodes);
        for mut node in existing {
            if node.lane == BridgeLane::Neon {
                continue;
            }
            if node.sessions.len() <= 1 {
                if node.sessions.is_empty() && node.lane == viewer_lane && !bare.is_empty() {
                    node.sessions.push(bare.to_owned());
                }
                self.card.nodes.push(node);
            } else {
                for sid in &node.sessions {
                    let mut single = BridgeNode::new(node.lane, "", vec![sid.clone()]);
                    single.is_self = !bare.is_empty() && sid == bare;
                    if let Some(cw) = self.context_windows.iter().find(|w| {
                        w.session == *sid && (0. ..=600.).contains(&(now - w.observed_at))
                    }) {
                        single.state = format!("window {:.0}% full", cw.percent);
                    }
                    single.last_note =
                        BridgeCardSnapshot::latest_note_for(&single.sessions, &self.rows);
                    self.card.nodes.push(single);
                }
            }
        }

        let mut stopped: Vec<_> = room_ctx
            .workers
            .iter()
            .filter(|(_, worker)| {
                worker.manual_stop_until.is_some()
                    || worker.loop_stop_until.is_some()
                    || worker.ceiling_until.is_some()
            })
            .collect();
        stopped.sort_unstable_by_key(|&(sid, _)| sid);
        for (sid, worker) in stopped {
            let dedicated = worker.manual_stop_until.is_some() || worker.loop_stop_until.is_some();
            let same_lane = self.card.nodes.iter().any(|node| {
                node.lane.provider() == Some(worker.provider)
                    && node
                        .sessions
                        .first()
                        .and_then(|session| room_ctx.lane(worker.provider, session))
                        == Some(worker.detail.lane.as_str())
            });
            if !self
                .card
                .nodes
                .iter()
                .any(|node| node.sessions.contains(sid))
                && (dedicated || !same_lane)
            {
                self.card.nodes.push(BridgeNode::new(
                    BridgeLane::for_provider(worker.provider),
                    worker.detail.state.clone(),
                    vec![sid.clone()],
                ));
            }
        }

        // The room lead is always a node, enrolled or not, so it can carry its `lead` word.
        if let Some(info) = &lead {
            let sid = info.origin.session.as_str();
            if !sid.is_empty()
                && sid != bare
                && !self
                    .card
                    .nodes
                    .iter()
                    .any(|n| n.sessions.iter().any(|s| s == sid))
            {
                self.card.nodes.push(BridgeNode::new(
                    BridgeLane::for_provider(info.origin.provider),
                    "",
                    vec![sid.to_owned()],
                ));
            }
        }

        if self.enabled {
            self.card.bg = super::children::bg(paths, &self.card.nodes, bare, now);
        }

        let mut session_activity = std::mem::take(&mut self.card.session_activity);
        for node in &mut self.card.nodes {
            let sid = node.sessions.first().cloned().unwrap_or_default();
            let sid = sid.as_str();
            if (!bare.is_empty() && sid == bare)
                || (node.sessions.is_empty() && node.lane == viewer_lane)
            {
                node.is_self = true;
            }
            let provider = node.lane.provider().unwrap_or(Provider::Agy);
            let mut has_open_turn = false;
            if let Some(activity) = session_activity.remove(sid) {
                node.availability = activity.availability;
                node.working_since = activity.working_since;
                node.event_id = activity.event_id;
                has_open_turn = activity.has_open_turn;
            }
            if let Some(lane) = room_ctx
                .lane(provider, sid)
                .and_then(|lane| room_ctx.lanes.get(&(provider, lane.to_owned())))
            {
                node.availability.running = lane.running.clone();
                node.availability.ceiling_until = lane.ceiling_until;
                node.availability.quota = lane.quota.clone();
            }
            let lead_hit = lead.as_ref().filter(|info| {
                (!sid.is_empty() && info.origin.session == sid)
                    || (node.is_self && info.origin.session == bare)
                    || (sid.is_empty() && node.is_self && info.origin.provider == provider)
            });
            let worker_hit = (!sid.is_empty())
                .then(|| room_ctx.workers.get(sid))
                .flatten();
            let observer_hit = observers.get(sid);
            let is_duck = !sid.is_empty() && room_ctx.ducks.contains(sid);

            // A Claude session's model is read from its own files each time: the usage file,
            // then the newest assistant entry in its transcript. A stored row or a lead snapshot
            // may be from before a `/model` switch, so they only fill in when neither has one.
            let model = (provider == Provider::Claude && !sid.is_empty())
                .then(|| crate::bridge::lead::current_claude_model(&paths.keep, sid))
                .flatten()
                .or_else(|| {
                    lead_hit
                        .or(observer_hit)
                        .and_then(|info| info.model.clone())
                })
                .or_else(|| worker_hit.and_then(|w| w.model.clone()))
                .or_else(|| {
                    (!sid.is_empty())
                        .then(|| room_ctx.session_models.get(sid).cloned())
                        .flatten()
                })
                .or_else(|| node.model.clone());
            let role = if lead_hit.is_some() {
                Some("lead")
            } else if observer_hit.is_some() {
                Some("observer")
            } else if let Some(worker) = worker_hit {
                Some(worker.role)
            } else if is_duck {
                Some("duck")
            } else {
                node.role.as_deref()
            }
            .map(str::to_owned);
            node.set_identity(provider, model, role.as_deref());

            if let Some(worker) = worker_hit {
                node.run = Some(worker.detail.clone());
                // An open turn never closes when the run's process dies, so a run that is not
                // live must not read "working" however old the turn is. A run with a recorded
                // end shows that state and its age (`node_status::lines`).
                if !worker.live && (node.working_since.take().is_some() || has_open_turn) {
                    if let Some(run) = node.run.as_mut() {
                        run.ended_since = worker.ended_at;
                    }
                }
                node.availability.manual_stop_until = worker.manual_stop_until;
                if worker.ceiling_until.is_none() {
                    node.availability.loop_stop_until = worker.loop_stop_until;
                }
                if node.state.is_empty()
                    || worker.detail.state == "looping, stopped"
                    || worker.detail.state.starts_with("stopped by ")
                {
                    node.state = worker.detail.state.clone();
                }
                if node.last_note.is_none() {
                    node.last_note = worker.detail.last_note.clone();
                }
            }
            if node.last_note.is_none() && !sid.is_empty() {
                node.last_note = BridgeCardSnapshot::latest_note_for(&node.sessions, &self.rows);
            }
            if provider == Provider::Claude && (node.is_self || self.enabled) {
                node.compacting_seconds = if node.is_self {
                    figure["compacting"]["elapsed"].as_f64().map(|s| s as u64)
                } else {
                    super::super::sources::compacting_since(paths, sid, now)
                        .map(|at| (now - at).max(0.) as u64)
                };
            }
            if node.is_self {
                if node.sessions.is_empty() && !viewer_sid.is_empty() {
                    node.sessions.push(viewer_sid.to_owned());
                }
                let cs = claude_state(&figure["ctx"]);
                if !cs.is_empty() && (provider == Provider::Claude || node.state.is_empty()) {
                    node.state = cs;
                }
            }
        }

        self.card.unfolded = if super::room_reads_kept() {
            self.card.nodes.clone()
        } else {
            Vec::new()
        };
        self.card.merge_roleless_peers();

        let vendor_route = vendor_session(viewer_sid)
            .and_then(|_| data["reader"]["lane"].as_str().and_then(Lane::parse))
            .filter(|lane| lane.is_remote());
        if let Some(route) = vendor_route.or_else(|| {
            data["reader"]["neon"]
                .as_bool()
                .unwrap_or_else(|| neon::selected(paths))
                .then_some(Lane::Neon)
        }) {
            let receipt = neon::last(paths, viewer_sid);
            let look = crate::companion::dreams::pane_look(data, viewer_sid);
            let state = neon_state(repo, look, &receipt, now);
            let lane = match route {
                Lane::CodexSol => BridgeLane::Codex,
                Lane::AgyClaude | Lane::AgyGpt => BridgeLane::Agy,
                Lane::Neon if data["reader"]["native"] == "agy" => BridgeLane::Agy,
                _ => BridgeLane::Neon,
            };
            let mut neon = BridgeNode::new(lane, state, vec![]);
            if route != Lane::Neon || data["reader"]["native"].is_string() {
                neon.name = data["reader"]["native"]
                    .as_str()
                    .unwrap_or_else(|| route.label())
                    .into();
                neon.role = Some("dreamer".into());
            }
            if let Some(reason) = data["reader"]["denied_reason"]
                .as_str()
                .filter(|_| data["reader"]["native"].is_string())
            {
                neon.state = reason
                    .split_once(':')
                    .map_or(reason, |(_, text)| text)
                    .to_owned();
            }
            if neon.state.starts_with("reading") {
                neon.working_since = look["at"].as_f64();
                neon.event_id = neon.working_since.map(|at| format!("neon:read:{at}"));
            } else {
                neon.event_id = receipt["at"].as_f64().map(|at| format!("neon:done:{at}"));
            }
            self.card.nodes.push(neon);
        }

        if let Some(routing) = &room_ctx.routing {
            self.card.bind_routing(&room_ctx, routing);
        }
        self.card.lane_words.clone_from(&room_ctx.lane_words);
        for node in &mut self.card.nodes {
            node.gauge = match node.lane {
                BridgeLane::Claude => claude,
                BridgeLane::Codex => codex,
                BridgeLane::Pi => None,
                BridgeLane::Agy
                    if node.sessions.is_empty() && node.role.as_deref() == Some("dreamer") =>
                {
                    None
                }
                BridgeLane::Neon | BridgeLane::Agy => gemini.or(gemini_5h),
            };
        }
        self.card.arrange_nodes();
        if self.enabled {
            self.card.balance = super::balance::lines(&self.card, &paths.keep);
            if let Some(room) = self.room.as_deref() {
                self.card.helper_today = crate::bridge::helper_assignment::today_data(
                    &paths.keep,
                    room,
                    runs.get(&paths.keep),
                    now,
                );
                self.card.balance.push(self.card.helper_today.words());
            }
        }
        self
    }
}

fn claude_state(ctx: &Value) -> String {
    let window = ctx["window"].as_f64().or_else(|| ctx["size"].as_f64());
    match (ctx["tokens"].as_f64(), window) {
        (Some(tokens), Some(window)) if window > 0. => {
            format!("context {:.0}%", 100. * tokens / window)
        }
        _ => String::new(),
    }
}

fn claude_week(data: &Value, figure: &Value, now: f64) -> Option<BridgeGauge> {
    let week = array(&figure["quotas"])
        .iter()
        .find(|q| q["code"] == "7D")?;
    let at = if week["at"].is_number() {
        &week["at"]
    } else if data["claude_fields"]["rate_limits"]
        .as_object()
        .is_some_and(|rates| !rates.is_empty())
    {
        &data["claude_at"]
    } else {
        &data["limits_at"]
    };
    BridgeGauge::from_reading(week["used"].as_f64(), at, &week["resets"], now)
}

fn gemini_bucket(limits: &Value, window: &str, now: f64) -> Option<BridgeGauge> {
    let reading = limits.get("agy").unwrap_or(&limits["agy_bridge"]);
    let group = array(&reading["groups"])
        .iter()
        .find(|g| g["name"] == "Gemini Models")?;
    let bucket = array(&group["buckets"])
        .iter()
        .find(|b| b["window"] == window)?;
    let raw_left = bucket["left"].as_f64().filter(|n| (0. ..=1.).contains(n))?;
    let expired = masthead::seconds_of(&bucket["resets"]).is_some_and(|r| r > 0. && r <= now);
    let (left, resets) = if expired {
        (1., &Value::Null)
    } else {
        (raw_left, &bucket["resets"])
    };
    BridgeGauge::from_reading(Some((1. - left) * 100.), &reading["at"], resets, now)
}

fn gemini_week(limits: &Value, now: f64) -> Option<BridgeGauge> {
    gemini_bucket(limits, "weekly", now)
}

fn gemini_five_hour(limits: &Value, now: f64) -> Option<BridgeGauge> {
    gemini_bucket(limits, "5h", now)
}

fn neon_state(repo: &Path, look: &Value, receipt: &Value, now: f64) -> String {
    let read_at = receipt["at"].as_f64();
    let timeout = if look["session"].as_str().and_then(vendor_session).is_some() {
        125.
    } else {
        60.
    };
    if look["kind"] == "looking"
        && look["at"].as_f64().is_some_and(|at| {
            (0. ..timeout).contains(&(now - at)) && read_at.is_none_or(|read| at > read)
        })
    {
        return repo.file_name().map_or_else(
            || "reading".into(),
            |name| format!("reading {}", name.to_string_lossy()),
        );
    }
    if let Some(outcome) = receipt["outcome"].as_str() {
        if let Some(reason) = neon::reasons::node_state(outcome, read_at, now) {
            return reason;
        }
        if let Some(reason) = outcome.strip_prefix("reader-denied:") {
            return format!("CSR paused · {reason}");
        }
        if let Some(reason) = outcome.strip_prefix("reader-error:") {
            return format!("Reader error: {reason}");
        }
    }
    read_at.map_or_else(
        || "waiting to read".to_owned(),
        |at| format!("Read {:.0}m ago", ((now - at).max(0.) / 60.).floor()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_successful_card_retry_restores_the_room_for_workers_only_when_enabled() {
        let home = tempfile::tempdir().unwrap();
        let paths = Paths::new(home.path().into());
        let repo = home.path().join("project");
        std::fs::create_dir(&repo).unwrap();
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        scope::folder_rooms::add(&paths.keep, home.path(), &repo, deadline).unwrap();
        let (room, _) = scope::resolve_room_in(&paths.keep, &repo, deadline).unwrap();
        drop(store::BridgeStore::open(&store::default_path(&paths.keep)).unwrap());
        for enabled in [true, false] {
            let card = BridgeSnapshot {
                enabled,
                ..Default::default()
            }
            .with_card(&paths, &repo, "agy:lead", &Value::Null, &Value::Null, 1.);
            assert_eq!(card.room.as_ref(), enabled.then_some(&room));
        }
    }

    #[test]
    fn weekly_reset_labels_fit_and_old_snapshots_load() {
        let mut snapshot = serde_json::to_value(BridgeCardSnapshot::default()).unwrap();
        snapshot["weekly"][0] = json!({"percent":74., "age_seconds":4000.});
        let card: BridgeCardSnapshot = serde_json::from_value(snapshot).unwrap();
        let mut gauge = card.weekly[0].unwrap();
        let now = 10_000.;
        assert_eq!(gauge.weekly_label(now, |_| true), "26% left");
        for (seconds, expected) in [
            (194400., "26% left · 2d 6h to reset"),
            (72000., "26% left · 20h to reset"),
            (2400., "26% left · 40m to reset"),
        ] {
            gauge.resets_at = Some(now + seconds);
            assert_eq!(gauge.weekly_label(now, |_| true), expected);
        }
        gauge.resets_at = Some(now + 194400.);
        assert_eq!(gauge.node_label(now, |_| true), "26% left · 2d 6h");
        assert_eq!(gauge.node_label(now, |s| s.len() <= 10), "26% · 2d");
        for expected in ["26% left · 2d 6h to reset", "26% left · 2d 6h", "26% · 2d"] {
            assert_eq!(
                gauge.weekly_label(now, |s| s.len() <= expected.len()),
                expected
            );
        }
    }

    #[test]
    fn bridge_gauge_labels_old_readings_and_greys_after_an_hour() {
        let now = 10_000.;
        let read =
            |at| BridgeGauge::from_reading(Some(39.), &json!(at), &Value::Null, now).unwrap();
        assert_eq!(read(now - 600.).label(), "61% left");
        assert_eq!(read(now - 840.).label(), "61% left · 14m old");
        assert!(!read(now - 3_600.).stale());
        assert!(read(now - 3_660.).stale());
        assert!(BridgeGauge::from_reading(None, &json!(now), &Value::Null, now).is_none());
        assert!(BridgeGauge::from_reading(Some(39.), &Value::Null, &Value::Null, now).is_none());
        assert!(BridgeCardSnapshot::default().nodes[0].gauge.is_none());
    }

    #[test]
    fn bridge_groups_live_peers_and_displays_the_newest_context_update() {
        let peer = |session: &str, provider| SessionRecord {
            session: session.to_owned(),
            provider,
            room: "repo".to_owned(),
            worktree: "/repos/work".to_owned(),
            agent_pid: None,
            agent_started_at: None,
            last_seen: 300.,
            muted_until: None,
            left_at: None,
        };
        let card = BridgeCardSnapshot::from_room(
            "claude-local",
            &[
                peer("codex-a", Provider::Codex),
                peer("codex-b", Provider::Codex),
                peer("agy-c", Provider::Agy),
            ],
            PaneRoomItems {
                context_percent: [
                    ("codex-a".to_owned(), (100., 92.)),
                    ("codex-b".to_owned(), (101., 84.)),
                ]
                .into_iter()
                .collect(),
                ..PaneRoomItems::default()
            },
            &[],
            300.,
        );
        assert_eq!(card.agent_count, 4);
        assert_eq!(card.nodes.len(), 3);
        let codex = card
            .nodes
            .iter()
            .find(|n| n.lane == BridgeLane::Codex)
            .expect("codex node");
        assert_eq!(codex.name, "Codex");
        assert_eq!(codex.more_count, 1);
        assert_eq!(codex.fold_words().as_deref(), Some("+1 more"));
        assert_eq!(codex.state, "window 84% full");
        assert!(card
            .nodes
            .iter()
            .any(|n| n.lane == BridgeLane::Claude && n.is_self));
    }

    #[test]
    fn bridge_counts_peer_sessions_over_three_even_when_they_share_a_node() {
        let mut card = BridgeCardSnapshot::default();
        card.nodes.push(BridgeNode::new(
            BridgeLane::Codex,
            "working",
            (0..4).map(|n| format!("codex-{n}")).collect(),
        ));
        card.nodes
            .push(BridgeNode::new(BridgeLane::Neon, "waiting to read", vec![]));
        card.arrange_nodes();
        assert_eq!(card.agent_count, 6);
        assert_eq!(card.nodes.len(), 3);
        let codex = card
            .nodes
            .iter()
            .find(|n| n.lane == BridgeLane::Codex)
            .expect("codex node");
        assert_eq!(codex.name, "Codex");
        assert_eq!(codex.more_count, 3);
        assert_eq!(codex.fold_words().as_deref(), Some("+3 more"));
        assert_eq!(card.folded_nodes, 0);
    }

    #[test]
    fn crowded_bridge_folding_keeps_the_viewer_even_if_every_peer_has_routing_precedence() {
        let mut card = BridgeCardSnapshot::default();
        card.nodes.clear();
        for i in 0..8 {
            let mut peer = BridgeNode::new(BridgeLane::Codex, "", vec![format!("peer-{i}")]);
            peer.role = Some(if i == 0 { "lead" } else { "worker" }.to_owned());
            peer.routing_rank = Some(1);
            card.nodes.push(peer);
        }
        let mut viewer = BridgeNode::new(BridgeLane::Claude, "", vec!["viewer".to_owned()]);
        viewer.is_self = true;
        card.nodes.push(viewer);
        card.arrange_nodes();
        assert_eq!(card.agent_count, 9);
        assert_eq!(card.folded_nodes, 4);
        assert_eq!(card.nodes.len(), 5);
        for (i, peer) in card.nodes[..4].iter().enumerate() {
            assert_eq!(peer.sessions[0], format!("peer-{i}"));
            assert_eq!(peer.routing_rank, Some(1));
        }
        assert!(card.nodes[4].is_self, "the fold dropped the viewer");
    }

    #[test]
    fn crowded_bridge_folding_keeps_the_neon_reader_and_folds_idle_peers_first() {
        let mut card = BridgeCardSnapshot::default();
        card.nodes.clear();
        let mut lead = BridgeNode::new(BridgeLane::Codex, "", vec!["lead".to_owned()]);
        lead.role = Some("lead".to_owned());
        let mut worker = BridgeNode::new(BridgeLane::Codex, "", vec!["worker".to_owned()]);
        worker.role = Some("worker".to_owned());
        let mut viewer = BridgeNode::new(BridgeLane::Claude, "", vec!["viewer".to_owned()]);
        viewer.is_self = true;
        // Two idle, role-less peers on different lanes, so they stay two nodes.
        let idle_codex = BridgeNode::new(BridgeLane::Codex, "", vec!["idle-c".to_owned()]);
        let idle_agy = BridgeNode::new(BridgeLane::Agy, "", vec!["idle-a".to_owned()]);
        let neon = BridgeNode::new(BridgeLane::Neon, "waiting to read", vec![]);
        for n in [idle_agy, neon, idle_codex, viewer, worker, lead] {
            card.nodes.push(n);
        }
        card.arrange_nodes();
        let labels: Vec<_> = card.nodes.iter().map(BridgeNode::full_label).collect();
        assert!(
            labels.iter().any(|l| l == "agy (Neon) · dreamer"),
            "the Neon reader was folded away: {labels:?}"
        );
        assert_eq!(card.nodes.len(), 5);
        assert_eq!(card.folded_nodes, 1);
        assert_eq!(card.agent_count, 6);
        let last = card.nodes.last().unwrap();
        assert!(
            last.lane != BridgeLane::Neon && last.role.is_none() && !last.is_self,
            "the '+1 more' must land on an idle peer: {labels:?}"
        );
        assert_eq!(card.nodes[0].role.as_deref(), Some("lead"));
        assert_eq!(card.nodes[1].role.as_deref(), Some("worker"));
        assert!(card.nodes[2].is_self);
        assert_eq!(card.nodes[3].lane, BridgeLane::Neon);
    }

    #[test]
    fn crowded_bridge_puts_the_fold_words_on_a_peer_not_on_the_neon_reader() {
        let mut card = BridgeCardSnapshot::default();
        card.nodes.clear();
        let mut lead = BridgeNode::new(BridgeLane::Codex, "", vec!["lead".to_owned()]);
        lead.role = Some("lead".to_owned());
        card.nodes.push(lead);
        for i in 0..3 {
            let mut worker = BridgeNode::new(BridgeLane::Codex, "", vec![format!("worker-{i}")]);
            worker.role = Some("worker".to_owned());
            card.nodes.push(worker);
        }
        let mut viewer = BridgeNode::new(BridgeLane::Claude, "", vec!["viewer".to_owned()]);
        viewer.is_self = true;
        card.nodes.push(viewer);
        card.nodes
            .push(BridgeNode::new(BridgeLane::Neon, "waiting to read", vec![]));
        card.arrange_nodes();
        assert_eq!(card.nodes.len(), 5);
        assert_eq!(card.folded_nodes, 1);
        assert!(
            card.nodes.iter().any(|n| n.lane == BridgeLane::Neon),
            "the Neon reader was folded away"
        );
        assert!(
            card.nodes.last().unwrap().lane != BridgeLane::Neon,
            "the last node carries '+N more' and must not be the dreamer"
        );
    }

    #[test]
    fn bridge_claude_gauge_ages_the_source_behind_the_displayed_week() {
        let now = 10_000.;
        let figure = json!({
            "quotas": [{"code": "7D", "used": 33.}],
            "ctx": {"tokens": 36_000., "size": 300_000., "window": 200_000.}
        });
        let mut data = json!({"claude_at": now - 840., "limits_at": now - 3660.});
        assert_eq!(claude_state(&figure["ctx"]), "context 18%");
        assert_eq!(
            claude_week(&data, &figure, now).unwrap().label(),
            "67% left · 61m old"
        );
        data["claude_fields"]["rate_limits"] = json!({"seven_day": {"used_percentage": 33.}});
        assert_eq!(
            claude_week(&data, &figure, now).unwrap().label(),
            "67% left · 14m old"
        );
        // A week fetched apart from the session's windows has its own age.
        let window = json!({"used_percentage": 40., "resets_at": 20_000., "at": now - 60.});
        let figure = json!({"quotas": [masthead::quota_slot("7D", &window, now)]});
        let gauge = claude_week(&data, &figure, now).unwrap();
        assert_eq!((gauge.percent, gauge.age_seconds), (40., 60.));
    }

    #[test]
    fn bridge_holds_aged_gemini_meter_and_neon_receipt_state() {
        let now = 10_000.;
        let repo = Path::new("/repos/Anukriti");
        let limits = json!({"agy_bridge": {"at": now - 3660., "groups": [{
            "name": "Gemini Models", "buckets": [{"window": "weekly", "left": 0.61}]
        }]}});
        let gauge = gemini_week(&limits, now).unwrap();
        assert_eq!(gauge.label(), "61% left · 61m old");
        assert!(gauge.stale());
        assert_eq!(
            neon_state(
                repo,
                &json!({"kind": "looking", "at": now - 3.}),
                &Value::Null,
                now
            ),
            "reading Anukriti"
        );
        assert_eq!(
            neon_state(
                repo,
                &Value::Null,
                &json!({"at": now - 180., "outcome": "read"}),
                now
            ),
            "Read 3m ago"
        );
        assert_eq!(
            neon_state(
                repo,
                &Value::Null,
                &json!({"at": now - 1., "outcome": "neon-denied:reader busy"}),
                now
            ),
            "Neon reading another session"
        );
        assert_eq!(
            neon_state(
                repo,
                &Value::Null,
                &json!({"at": now - 60., "outcome": "neon-denied:rate limit"}),
                now
            ),
            "Neon reads every 3 min · next in 2m"
        );
    }

    #[test]
    fn gemini_buckets_extract_both_windows_and_refill_expired_resets() {
        let now = 1_800_000_000.;
        let limits = json!({
            "agy": {
                "at": now - 60.,
                "groups": [{
                    "name": "Gemini Models",
                    "buckets": [
                        {"window": "5h", "left": 0.9937, "resets": now + 14_400.},
                        {"window": "weekly", "left": 0.3079, "resets": now + 259_200.}
                    ]
                }]
            }
        });
        let week = gemini_week(&limits, now).unwrap();
        let five = gemini_five_hour(&limits, now).unwrap();
        assert!(((100. - week.percent) - 30.79).abs() < 1e-6);
        assert_eq!(week.resets_at, Some(now + 259_200.));
        assert!(((100. - five.percent) - 99.37).abs() < 1e-6);
        assert_eq!(five.resets_at, Some(now + 14_400.));

        // Expired resets (resets <= now, epoch or RFC3339) refill to 100% left (0% used) with no reset.
        let expired = json!({
            "agy": {
                "at": now - 120.,
                "groups": [{
                    "name": "Gemini Models",
                    "buckets": [
                        {"window": "5h", "left": 0.25, "resets": now},
                        {"window": "weekly", "left": 0.40, "resets": "2020-01-01T00:00:00Z"}
                    ]
                }]
            }
        });
        let exp_week = gemini_week(&expired, now).unwrap();
        let exp_five = gemini_five_hour(&expired, now).unwrap();
        assert_eq!(exp_week.percent, 0.);
        assert_eq!(exp_week.resets_at, None);
        assert_eq!(exp_five.percent, 0.);
        assert_eq!(exp_five.resets_at, None);

        // Null / zero reset keeps reading percent with resets_at == None; stale agy_bridge is flagged.
        let null_reset = json!({
            "agy_bridge": {
                "at": now - 3660.,
                "groups": [{
                    "name": "Gemini Models",
                    "buckets": [
                        {"window": "5h", "left": 0.85, "resets": Value::Null},
                        {"window": "weekly", "left": 0.61, "resets": 0.}
                    ]
                }]
            }
        });
        let stale_w = gemini_week(&null_reset, now).unwrap();
        let stale_5 = gemini_five_hour(&null_reset, now).unwrap();
        assert!((stale_w.percent - 39.).abs() < 1e-6);
        assert_eq!(stale_w.resets_at, None);
        assert!(stale_w.stale());
        assert!((stale_5.percent - 15.).abs() < 1e-6);
        assert_eq!(stale_5.resets_at, None);
        assert!(stale_5.stale());
    }
}
