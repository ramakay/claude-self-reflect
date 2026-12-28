//! What the Bridge page says beside its nodes: how many are here and at work, what waits for
//! this session, the offer, the load balancer's facts and the room's turns. The facts are the old
//! Bridge page's; only the words that repeat a node are left out.
use super::{age_words, MapData, MapNode};
use crate::bridge::item::Provider;
use crate::bridge::routing::Job;
use crate::bridge::team;
use crate::companion::bridge_view::{
    BridgeGauge, BridgeSnapshot, BridgeTurnStatus, BridgeTurnView,
};
use chrono::{Local, TimeZone};

/// A request that waits for this session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapAsk {
    /// What opens it.
    pub id: String,
    /// The node it came from.
    pub from: String,
    /// "Codex asked Claude: Do we keep the old order?"
    pub line: String,
    /// "just now", "4m ago".
    pub at: String,
}

/// One vendor's week.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapWeek {
    /// `claude`, `codex` or `agy`: the mark to draw.
    pub provider: &'static str,
    pub name: &'static str,
    /// Percent left; `None` with no reading.
    pub left: Option<u8>,
    /// "resets in 3d 22h", or how old the reading is.
    pub note: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Part {
    Waiting,
    Now,
    #[default]
    Earlier,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapTurn {
    pub id: String,
    pub part: Part,
    /// The node it came from, and the name to show for it.
    pub from: String,
    pub who: String,
    /// What the turn was asked to do; empty when the store kept no prompt.
    pub prompt: String,
    /// `working`, `done`, `needs you`, `read`, `not read yet`, `not answered`, "Claude's turn".
    pub status: String,
    /// "10:36".
    pub clock: String,
    pub at: f64,
    pub steps: Vec<String>,
    pub messages: Vec<MapMessage>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapMessage {
    pub item_id: String,
    pub sender: String,
    pub who: String,
    pub provider: String,
    pub to: String,
    pub text: String,
    pub status: String,
    pub clock: String,
    pub file: Option<String>,
    pub event: bool,
    pub you: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapRoom {
    pub enabled: bool,
    pub count: MapCount,
    pub asks: Vec<MapAsk>,
    /// "Handoff needs you · Fable weekly at 92% ...".
    pub offer: Option<String>,
    pub helper_offer: Option<(String, String, String)>,
    /// What the last action did; it goes away by itself.
    pub notice: Option<String>,
    /// "Lead: Release 10.1.6".
    pub lead: String,
    pub weeks: Vec<MapWeek>,
    /// ("Build", "Codex Sol"): the kind of work and who gets it.
    pub routes: Vec<(String, String)>,
    /// Lines of the balancer that are not a route: the queue, the hand-off setting.
    pub rules: Vec<String>,
    pub turns: Vec<MapTurn>,
}

impl MapRoom {
    /// Add an observed event to the chronological Earlier section without changing turn order.
    pub fn add_event(&mut self, at: f64, text: String) {
        let turn = MapTurn {
            at,
            clock: clock(at),
            messages: vec![MapMessage {
                text,
                clock: clock(at),
                event: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let pos = self
            .turns
            .iter()
            .position(|t| t.part == Part::Earlier && t.at < at)
            .unwrap_or(self.turns.len());
        self.turns.insert(pos, turn);
    }
}

fn clock(at: f64) -> String {
    let at = Local.timestamp_opt(at as i64, 0).single();
    at.map_or_else(String::new, |t| t.format("%-I:%M %p").to_string())
}

fn ago(secs: f64) -> String {
    if secs < 60. {
        "just now".into()
    } else {
        format!("{} ago", age_words(secs))
    }
}

fn week(provider: &'static str, name: &'static str, g: Option<BridgeGauge>, now: f64) -> MapWeek {
    let note = match g {
        None => "no reading".into(),
        Some(g) if g.stale() => format!("read {}", ago(g.age_seconds)),
        Some(g) => g
            .reset_words(now)
            .map_or_else(String::new, |(long, _)| format!("resets in {long}")),
    };
    MapWeek {
        provider,
        name,
        left: g.map(|g| (100. - g.percent).clamp(0., 100.).round() as u8),
        note,
    }
}

fn status(value: BridgeTurnStatus, viewer: &str) -> String {
    match value {
        BridgeTurnStatus::Working => "working".into(),
        BridgeTurnStatus::Done => "done".into(),
        BridgeTurnStatus::NeedsYou => "needs you".into(),
        BridgeTurnStatus::AgentTurn => format!("{viewer}'s turn"),
        BridgeTurnStatus::Read => "read".into(),
        BridgeTurnStatus::NotReadYet => "not read yet".into(),
        BridgeTurnStatus::NotAnswered => "not answered".into(),
        BridgeTurnStatus::Sent => "sent".into(),
        BridgeTurnStatus::Queued => "queued".into(),
        BridgeTurnStatus::NotConfirmed => "not confirmed".into(),
    }
}

/// The steps, the reply and the files of a turn, as the old page listed them.
fn steps(turn: &BridgeTurnView) -> Vec<String> {
    let mut out = turn.steps.clone();
    if let Some(last) = out.last_mut().filter(|_| turn.overflow > 0) {
        last.push_str(&format!(" · and {} more", turn.overflow));
    }
    let files = match turn.files {
        1 => "1 file".to_owned(),
        n => format!("{n} files"),
    };
    if let Some(reply) = &turn.reply {
        out.push(format!("{reply} · {files}"));
    } else if !turn.open && turn.files > 0 {
        out.push(format!("{files} changed"));
    }
    out
}

fn turn(nodes: &[MapNode], viewer: &str, t: &BridgeTurnView) -> MapTurn {
    let from = team::bare(&t.origin_session).to_owned();
    let node = nodes.iter().find(|n| n.key == from);
    MapTurn {
        id: t.id.clone(),
        part: if t.status.waiting() {
            Part::Waiting
        } else if t.open {
            Part::Now
        } else {
            Part::Earlier
        },
        who: match node {
            Some(n) if n.you => format!("{} (you)", n.name),
            Some(n) => n.name.clone(),
            None => t.origin_label.clone(),
        },
        from: from.clone(),
        prompt: t.prompt.trim().to_owned(),
        status: status(t.status, viewer),
        clock: clock(t.started_at),
        at: t.started_at,
        steps: steps(t),
        messages: t
            .chat
            .iter()
            .map(|message| {
                let you = node.is_some_and(|n| n.you) || t.origin_label == "You";
                let name = node.map_or(t.origin_label.as_str(), |n| n.name.as_str());
                let (sender, who) = match &message.agent {
                    Some(id) => (
                        format!("{from}/{id}"),
                        format!(
                            "{} · {}",
                            name,
                            message.agent_name.as_deref().unwrap_or("Subagent")
                        ),
                    ),
                    None => (
                        from.clone(),
                        if you {
                            "You".to_owned()
                        } else {
                            name.to_owned()
                        },
                    ),
                };
                let to = message
                    .to
                    .as_deref()
                    .map(team::bare)
                    .map_or_else(String::new, |id| {
                        nodes.iter().find(|n| n.key == id).map_or_else(
                            || {
                                message
                                    .recipient_label
                                    .clone()
                                    .unwrap_or_else(|| crate::bridge::item::short_sid(id))
                            },
                            |n| if n.you { "You".into() } else { n.name.clone() },
                        )
                    });
                MapMessage {
                    item_id: message.id.clone(),
                    sender,
                    who,
                    provider: message.provider.clone(),
                    to,
                    text: message.text.clone(),
                    status: status(message.status, viewer),
                    clock: clock(message.at),
                    file: message.file.clone(),
                    event: message.event,
                    you: you && message.agent.is_none(),
                }
            })
            .collect(),
    }
}

/// Who is in the room. Every number is a kind of card on the Bridge page: a session's card, a
/// card with the chip "Worker", and a subagent's card that is not finished. The title bar and
/// Home say the same numbers, so they read this too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MapCount {
    /// Sessions people opened: not the ones a bridge run opened.
    pub sessions: usize,
    /// Sessions of bridge runs.
    pub workers: usize,
    pub subagents: usize,
    /// Requests that wait for this session.
    pub waiting: usize,
    /// The three first numbers together, by vendor: Claude, Codex, agy.
    pub by_vendor: [usize; 3],
    /// Workers on the API, which have no card.
    pub api: usize,
}

impl MapCount {
    pub(in crate::companion) fn of(b: &BridgeSnapshot, nodes: &[MapNode]) -> Self {
        let mut out = Self {
            waiting: b.card.waiting_rows.len(),
            api: b.card.api.map_or(0, |a| a.active),
            ..Self::default()
        };
        for n in nodes.iter().filter(|n| !n.key.starts_with("loose-")) {
            let agents = n.agents.iter().filter(|a| !a.finished).count();
            out.subagents += agents;
            if n.run.is_some() {
                out.workers += 1;
            } else {
                out.sessions += 1;
            }
            let vendor = ["claude", "codex", "agy"]
                .iter()
                .position(|v| *v == n.provider);
            if let Some(i) = vendor {
                out.by_vendor[i] += 1 + agents;
            }
        }
        out
    }
    /// "4 sessions · 2 workers · 3 subagents": a kind with nobody in it is not said.
    pub fn people(&self) -> String {
        let word = |n: usize, one: &str| match n {
            0 => None,
            1 => Some(format!("1 {one}")),
            n => Some(format!("{n} {one}s")),
        };
        let words = [
            word(self.sessions, "session"),
            word(self.workers, "worker"),
            word(self.subagents, "subagent"),
        ];
        let words: Vec<String> = words.into_iter().flatten().collect();
        if words.is_empty() {
            "No one is here".into()
        } else {
            words.join(" · ")
        }
    }
    /// "1 waits for you", or nothing.
    pub fn waits(&self) -> Option<String> {
        match self.waiting {
            0 => None,
            1 => Some("1 waits for you".into()),
            n => Some(format!("{n} wait for you")),
        }
    }
    /// "Claude 3 · Codex 4 · agy 2": the same people by vendor.
    pub fn vendors(&self) -> String {
        let [claude, codex, agy] = self.by_vendor;
        let all = [
            ("Claude", claude),
            ("Codex", codex),
            ("agy", agy),
            ("API", self.api),
        ];
        let words = all.into_iter().filter(|(_, n)| *n > 0);
        let words: Vec<String> = words.map(|(name, n)| format!("{name} {n}")).collect();
        words.join(" · ")
    }
}

/// Who gets a kind of work, by the names a person knows.
fn route(b: &BridgeSnapshot, work: &str, who: &str) -> (String, String) {
    let who = match who {
        "no eligible lane" => {
            // Who could do this kind of work at all, by the engine's own rule.
            let research = work.starts_with("Research");
            let mut fit = (b.card.lane_words.values())
                .filter(|l| l.job == Job::Dreamer || (!research && l.job == Job::Builder))
                .peekable();
            if fit.peek().is_none() {
                "no one is set up for it"
            } else if !crate::companion::agy::enabled() && fit.all(|l| l.provider == Provider::Agy)
            {
                "agy is off"
            } else {
                "no one can take it now"
            }
        }
        "the lead itself" => "the lead",
        "lead (unavailable)" => "no lead now",
        "Claude session" => "the Claude session",
        "Claude session (unassigned)" => "no Claude session now",
        lane => b.card.lane_words.get(lane).map_or(lane, |l| &*l.words),
    };
    (work.replace(" / ", ", "), who.to_owned())
}

/// The balancer's settings, in a sentence.
fn rule(line: &str) -> String {
    if line.starts_with("Auto lead hand-off: on") {
        "The lead hands over by itself before its week runs out".into()
    } else if line.starts_with("Auto lead hand-off: off") {
        "The lead does not hand over by itself".into()
    } else if line == "Queue waiting for dependencies" {
        "The queued tasks wait for other tasks".into()
    } else {
        line.to_owned()
    }
}

pub(super) fn build(b: &BridgeSnapshot, nodes: &[MapNode], now: f64) -> MapRoom {
    let viewer = b.card.viewer().display_name();
    let mut routes = Vec::new();
    let mut rules = Vec::new();
    for line in &b.card.routing_lines {
        match line.split_once(" → ") {
            Some((work, who)) => routes.push(route(b, work, who)),
            None => rules.push(rule(line)),
        }
    }
    // The balancer's other lines are its settings: the weeks are drawn as bars, and each run is
    // on its own card. How the lead hands over is said when there is one.
    let leads = nodes.iter().find(|n| n.lead);
    let settings = b.card.balance.iter().skip(1).filter(|l| {
        let elsewhere = l.starts_with("Week left") || l.starts_with("Run ");
        !elsewhere && (leads.is_some() || !l.starts_with("Auto lead"))
    });
    rules.extend(settings.map(|l| rule(l)));
    let lead = match leads {
        Some(n) => format!("Lead: {}", n.name),
        None => "No lead yet".to_owned(),
    };
    let mut gemini = week("agy", "Gemini", b.card.weekly[2], now);
    if let Some(five) = b.card.gemini_five_hour {
        let left = (100. - five.percent).clamp(0., 100.);
        gemini.note = format!("5 hours: {left:.0}% left");
    }
    let mut room = MapRoom {
        enabled: b.enabled,
        count: MapCount::of(b, nodes),
        asks: b
            .card
            .waiting_rows
            .iter()
            .filter_map(|&i| b.rows.get(i))
            .map(|row| MapAsk {
                id: row.id.clone(),
                from: team::bare(&row.origin_session).to_owned(),
                line: row.headline.clone(),
                at: ago(now - row.observed_at),
            })
            .collect(),
        offer: b.offer_summary.clone(),
        helper_offer: b
            .card
            .viewer_is_lead
            .then(|| b.card.helper_offer.clone())
            .flatten(),
        notice: b.action_notice.clone(),
        lead,
        weeks: vec![
            week("claude", "Claude", b.card.weekly[0], now),
            week("codex", "Codex", b.card.weekly[1], now),
            gemini,
        ],
        routes,
        rules,
        turns: b.turns.iter().map(|t| turn(nodes, viewer, t)).collect(),
    };
    for event in &b.room_events {
        room.add_event(event.at, event.text.clone());
    }
    room
}

/// Who gave each node its work, by key: the session that started its run, else the session that
/// leads its open task, else the room's lead. A giver must hang on the lead itself, so the tree
/// is never deeper than lead, peer, worker, and never turns back on itself.
pub(super) fn hang(data: &mut MapData, asked: &[(String, String)]) {
    let lead = data.nodes.iter().find(|n| n.lead).map(|n| n.key.clone());
    let known = |key: &str, nodes: &[MapNode]| nodes.iter().any(|n| n.key == key);
    let wanted: Vec<Option<String>> = data
        .nodes
        .iter()
        .map(|n| {
            asked
                .iter()
                .find(|(child, _)| *child == n.key)
                .map(|(_, giver)| giver.clone())
                .filter(|giver| {
                    !n.lead
                        && *giver != n.key
                        && Some(giver) != lead.as_ref()
                        && known(giver, &data.nodes)
                })
        })
        .collect();
    for (i, giver) in wanted.iter().enumerate() {
        let Some(giver) = giver else { continue };
        let at = data.nodes.iter().position(|n| n.key == *giver);
        // The giver works for someone else itself: both stay under the lead.
        if at.is_some_and(|at| wanted[at].is_none()) {
            data.nodes[i].giver = Some(giver.clone());
        }
    }
}
