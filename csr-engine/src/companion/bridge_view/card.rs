use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bridge::item::Provider;
use crate::bridge::store::{PaneRoomItems, SessionRecord};
use crate::companion::{array, masthead, neon, paths::Paths};

use super::{scope, store, BridgeRow, BridgeSnapshot, ROOM_BUDGET};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BridgeLane {
    Claude,
    Codex,
    Neon,
    Agy,
}

impl BridgeLane {
    fn for_provider(provider: Provider) -> Self {
        match provider {
            Provider::Claude => Self::Claude,
            Provider::Codex => Self::Codex,
            Provider::Agy => Self::Agy,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Neon => "Neon",
            Self::Agy => "agy",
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
}

impl BridgeNode {
    fn new(lane: BridgeLane, state: impl Into<String>, sessions: Vec<String>) -> Self {
        let mut name = lane.name().to_owned();
        if sessions.len() > 1 {
            name.push_str(&format!(" ×{}", sessions.len()));
        }
        Self {
            lane,
            name,
            state: state.into(),
            gauge: None,
            compacting_seconds: None,
            sessions,
            working_since: None,
            event_id: None,
        }
    }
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

    pub fn label(self) -> String {
        let left = (100. - self.percent).clamp(0., 100.);
        if self.age_seconds > 600. {
            let minutes = (self.age_seconds / 60.).floor();
            format!("{left:.0}% left · {minutes:.0}m old")
        } else {
            format!("{left:.0}% left")
        }
    }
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeCardSnapshot {
    #[serde(default)]
    pub viewer_provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_lead: Option<Provider>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub viewer_is_lead: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_lead_label: Option<String>,
    /// Weekly readings stay available even for lanes with no session in this room.
    #[serde(default)]
    pub weekly: [Option<BridgeGauge>; 3],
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
}

impl Default for BridgeCardSnapshot {
    fn default() -> Self {
        Self {
            weekly: [None; 3],
            viewer_provider: None,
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
        }
    }
}

impl BridgeCardSnapshot {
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

    pub fn addressed_heading(&self) -> &'static str {
        if self.viewer_is_lead {
            match self.room_lead_label.as_deref() {
                Some("AGY (Neon)") => return "For AGY (Neon) · lead",
                Some("AGY (Orchestrator)") => return "For AGY (Orchestrator) · lead",
                Some("Codex (Astra)") => return "For Codex (Astra) · lead",
                Some("Claude Code (Opus)") => return "For Claude Code (Opus) · lead",
                _ => return "For the room lead",
            }
        }
        match self.viewer() {
            Provider::Claude => "For Claude",
            Provider::Codex => "For Codex",
            Provider::Agy => "For Neon",
        }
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
        let indices: HashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.as_str(), i))
            .collect();
        let index = |id: &str| indices.get(id).copied();
        let mut card = Self {
            viewer_provider: explicit.map(|(provider, _)| provider).or_else(|| {
                peers
                    .iter()
                    .find(|p| p.session == viewer_sid)
                    .map(|p| p.provider)
            }),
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
            ..Self::default()
        };
        card.nodes.clear();
        for provider in [Provider::Claude, Provider::Codex, Provider::Agy] {
            let mut sessions: Vec<_> = peers
                .iter()
                .filter(|p| p.provider == provider)
                .map(|p| p.session.clone())
                .collect();
            if provider == card.viewer() {
                if !viewer_sid.is_empty() && !sessions.iter().any(|s| s == viewer_sid) {
                    sessions.push(viewer_sid.to_owned());
                }
            } else if sessions.is_empty() {
                continue;
            }
            let newest = sessions
                .iter()
                .filter_map(|sid| items.context_percent.get(sid))
                .filter(|(at, _)| (0. ..=600.).contains(&(now - at)))
                .max_by(|a, b| a.0.total_cmp(&b.0));
            let state = newest.map_or_else(String::new, |(_, percent)| {
                format!("window {percent:.0}% full")
            });
            card.nodes.push(BridgeNode::new(
                BridgeLane::for_provider(provider),
                state,
                sessions,
            ));
        }
        for node in &mut card.nodes {
            let activity: Vec<_> = node
                .sessions
                .iter()
                .filter_map(|sid| items.activity.get(sid))
                .collect();
            node.working_since = activity
                .iter()
                .filter_map(|turn| turn.working_since)
                .max_by(f64::total_cmp);
            let mut events: Vec<_> = activity
                .iter()
                .filter_map(|turn| turn.event_id.as_deref())
                .collect();
            events.sort_unstable();
            node.event_id = (!events.is_empty()).then(|| events.join("|"));
        }
        card.arrange_nodes();
        card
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
        if let Some(node) = self.nodes.iter_mut().find(|n| n.lane == BridgeLane::Codex) {
            for sid in observed {
                if !node.sessions.iter().any(|existing| existing == sid) {
                    node.sessions.push(sid.to_owned());
                }
            }
            node.name = if node.sessions.len() > 1 {
                format!("Codex ×{}", node.sessions.len())
            } else {
                "Codex".into()
            };
        } else {
            let sessions: Vec<_> = observed.map(str::to_owned).collect();
            if !sessions.is_empty() {
                self.nodes
                    .push(BridgeNode::new(BridgeLane::Codex, "", sessions));
            }
        }
    }

    fn arrange_nodes(&mut self) {
        self.agent_count = self
            .nodes
            .iter()
            .map(|node| node.sessions.len().max(1))
            .sum();
        self.nodes.sort_by_key(|n| match n.lane {
            BridgeLane::Claude => 0,
            BridgeLane::Codex => 1,
            BridgeLane::Neon => 2,
            BridgeLane::Agy => 3,
        });
        if self.nodes.len() > 2
            || self
                .nodes
                .get(1)
                .is_some_and(|n| n.lane == BridgeLane::Codex)
        {
            self.nodes.swap(0, 1);
        }
        // The +N label counts sessions beyond the three peer slots, even
        // when those sessions are grouped by provider in the visible nodes.
        self.folded_nodes = self.agent_count.saturating_sub(4);
        self.nodes.truncate(4);
    }
}

impl BridgeSnapshot {
    /// Add the home card's gauge readings and live reader state from this frame.
    pub fn with_card(
        mut self,
        paths: &Paths,
        repo: &Path,
        viewer_sid: &str,
        data: &Value,
        figure: &Value,
        now: f64,
    ) -> Self {
        if !self.enabled
            || (self.card.viewer_provider.is_none()
                && crate::companion::paths::vendor_session(viewer_sid).is_some())
        {
            let db = store::default_path(&paths.keep);
            let peers = db
                .exists()
                .then(|| scope::resolve_room(repo, Instant::now() + ROOM_BUDGET))
                .flatten()
                .and_then(|(room, _)| store::read_room_peers(&db, &room, now).ok())
                .unwrap_or_default();
            self.card = BridgeCardSnapshot::from_room(
                viewer_sid,
                &peers,
                PaneRoomItems::default(),
                &[],
                now,
            );
        }
        let bare =
            crate::companion::paths::vendor_session(viewer_sid).map_or(viewer_sid, |(_, id)| id);
        self.card.include_live_codex(data, repo, bare);
        if neon::selected(paths) {
            let receipt = neon::last(paths, viewer_sid);
            let state = neon_state(repo, &data["look"], &receipt, now);
            let mut neon = BridgeNode::new(BridgeLane::Neon, state, vec![]);
            if neon.state.starts_with("reading") {
                neon.working_since = data["look"]["at"].as_f64();
                neon.event_id = neon.working_since.map(|at| format!("neon:read:{at}"));
            } else {
                neon.event_id = receipt["at"].as_f64().map(|at| format!("neon:done:{at}"));
            }
            self.card.nodes.push(neon);
        }
        let claude = claude_week(data, figure, now);
        let week = &data["codex"]["week"];
        let codex = BridgeGauge::from_reading(
            week["percent"].as_f64(),
            &week["at"],
            &week["resets_at"],
            now,
        );
        let gemini = gemini_week(&data["limits"], now);
        self.card.weekly = [claude, codex, gemini];
        let lead = self
            .room
            .as_deref()
            .filter(|_| self.enabled)
            .and_then(|room| crate::bridge::lead::current(&paths.keep, room));
        self.card.room_lead = lead.as_ref().map(|o| o.origin.provider);
        self.card.viewer_is_lead = lead.as_ref().is_some_and(|o| o.origin.session == bare);
        self.card.room_lead_label = lead.as_ref().map(|info| info.label.clone());
        let viewer_is_claude = self.card.viewer() == Provider::Claude;
        for node in &mut self.card.nodes {
            if let Some(info) = lead
                .as_ref()
                .filter(|o| BridgeLane::for_provider(o.origin.provider) == node.lane)
            {
                node.name = format!("{} · lead", info.label);
            }
            node.gauge = match node.lane {
                BridgeLane::Claude => {
                    if viewer_is_claude && node.sessions.is_empty() && !viewer_sid.is_empty() {
                        node.sessions.push(viewer_sid.to_owned());
                    }
                    if viewer_is_claude {
                        node.state = claude_state(&figure["ctx"]);
                        node.compacting_seconds =
                            figure["compacting"]["elapsed"].as_f64().map(|s| s as u64);
                    }
                    claude
                }
                BridgeLane::Codex => codex,
                BridgeLane::Neon | BridgeLane::Agy => gemini,
            };
        }
        self.card.arrange_nodes();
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
    let at = if data["claude_fields"]["rate_limits"]
        .as_object()
        .is_some_and(|rates| !rates.is_empty())
    {
        &data["claude_at"]
    } else {
        &data["limits_at"]
    };
    BridgeGauge::from_reading(week["used"].as_f64(), at, &week["resets"], now)
}

fn gemini_week(limits: &Value, now: f64) -> Option<BridgeGauge> {
    let reading = limits.get("agy").unwrap_or(&limits["agy_bridge"]);
    let group = array(&reading["groups"])
        .iter()
        .find(|g| g["name"] == "Gemini Models")?;
    let bucket = array(&group["buckets"])
        .iter()
        .find(|b| b["window"] == "weekly")?;
    let left = bucket["left"].as_f64().filter(|n| (0. ..=1.).contains(n))?;
    BridgeGauge::from_reading(
        Some((1. - left) * 100.),
        &reading["at"],
        &bucket["resets"],
        now,
    )
}

fn neon_state(repo: &Path, look: &Value, receipt: &Value, now: f64) -> String {
    let read_at = receipt["at"].as_f64();
    if look["kind"] == "looking"
        && look["at"].as_f64().is_some_and(|at| {
            (0. ..60.).contains(&(now - at)) && read_at.is_none_or(|read| at > read)
        })
    {
        return repo.file_name().map_or_else(
            || "reading".into(),
            |name| format!("reading {}", name.to_string_lossy()),
        );
    }
    if let Some(why) = receipt["outcome"].as_str().and_then(|outcome| {
        outcome
            .strip_prefix("neon-denied:")
            .or_else(|| outcome.strip_prefix("neon-error:"))
    }) {
        return format!("paused: {why}");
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
        assert_eq!(card.nodes[0].name, "Codex ×2");
        assert_eq!(card.nodes[0].state, "window 84% full");
        assert_eq!(card.nodes[1].lane, BridgeLane::Claude);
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
        assert_eq!(card.nodes[0].name, "Codex ×4");
        assert_eq!(card.folded_nodes, 2);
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
            "paused: reader busy"
        );
    }
}
