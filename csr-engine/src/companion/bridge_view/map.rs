//! The room as Rune's node map reads it: one node per session, its subagents under it, and the
//! dreamer. Plain words and states only; where a box goes is the view's business
//! (`bin/rune_ui/bridge_map.rs`). Built from the snapshot the pane already holds.

use crate::bridge::agents::AgentState;
use crate::bridge::routing::Job;
use crate::bridge::team::{self, TeamMember};

use super::children::{age_words, BridgeChild};
use super::{node_status, BridgeLane, BridgeNode, BridgeSnapshot};

mod room;
pub use room::{MapAsk, MapCount, MapMessage, MapRoom, MapTurn, MapWeek, Part};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Act {
    Working,
    #[default]
    Idle,
    Away,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapAgent {
    pub id: String,
    /// The agent that started this one, when it was not the session itself.
    pub parent_agent: Option<String>,
    pub desc: String,
    pub model: String,
    /// `working · 12m`, `quiet · 4m`, `finished · 8m ago`.
    pub state: String,
    pub act: Act,
    pub finished: bool,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapNode {
    /// The bare session id; a node with no session (the dreamer) has its own word.
    pub key: String,
    /// `claude`, `codex`, `agy` or `neon`.
    pub provider: String,
    pub name: String,
    /// `Lead`, `You`, `Dreamer`, `Observer`, `Duck`, `Run`.
    pub chips: Vec<&'static str>,
    pub model: String,
    pub state: String,
    pub act: Act,
    /// Only a real reading; never a guess.
    pub ctx: Option<u8>,
    pub agents: Vec<MapAgent>,
    pub lead: bool,
    pub you: bool,
    /// What it works on: a run and its milestone, or the open task of its team.
    pub work: Option<String>,
    pub note: Option<String>,
    pub muted: bool,
    /// The routing line the old map drew: `next: …`, `2nd`, or why it is not picked.
    pub route: Option<String>,
    /// Background shells and monitors.
    pub background: usize,
    pub worktree: String,
    /// The peer that gave it its work, when that was not the lead: it hangs under that peer.
    pub giver: Option<String>,
    /// The bridge run it is the worker of.
    pub run: Option<MapRun>,
    /// The open task it is bound to.
    pub task: Option<MapTask>,
    /// It asked this session something that still waits.
    pub asks: bool,
}

/// A bridge worker's run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapRun {
    pub lane: String,
    /// The milestone it is on, and how many of all are reported done.
    pub step: Option<String>,
    pub done: Option<(usize, usize)>,
}

/// An open task of the room.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapTask {
    pub title: String,
    /// This session gave the task; otherwise it was given it.
    pub gave: bool,
    /// The names on the other side: who gave it, or who has it.
    pub with: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapData {
    pub nodes: Vec<MapNode>,
    pub room: MapRoom,
}

impl MapData {
    pub fn lead(&self) -> Option<usize> {
        self.nodes.iter().position(|n| n.lead)
    }
    pub fn node(&self, key: &str) -> Option<&MapNode> {
        self.nodes.iter().find(|n| n.key == key)
    }
    /// The working subagents of one session.
    pub fn working_agents(&self, key: &str) -> usize {
        self.node(team::bare(key)).map_or(0, |n| {
            n.agents.iter().filter(|a| a.act == Act::Working).count()
        })
    }
}

fn holds<'a>(nodes: &'a [BridgeNode], session: &str) -> Option<&'a BridgeNode> {
    nodes
        .iter()
        .find(|n| n.sessions.iter().any(|s| team::bare(s) == session))
}

fn model_of(node: Option<&BridgeNode>) -> String {
    node.and_then(|n| n.model.as_deref())
        .map(team::model_word)
        .unwrap_or_default()
}

/// The node's state in words with its age, and what that means for its line.
fn words(node: &BridgeNode, busy: bool, now: f64) -> (String, Act) {
    let age = |at: f64| age_words(now - at);
    if node.lane == BridgeLane::Neon
        || (node.role.as_deref() == Some("dreamer") && node.sessions.is_empty())
    {
        let act = if node.working_since.is_some() {
            Act::Working
        } else {
            Act::Idle
        };
        return (node.state.clone(), act);
    }
    // Who stopped it is part of the words, as the old map had it.
    if node.state.starts_with("stopped by ") {
        return (node.state.clone(), Act::Idle);
    }
    let working = || match (node.compacting_seconds, node.working_since) {
        (Some(s), _) => Some(format!("compacting · {s}s")),
        (None, Some(at)) => Some(format!("working · {}", age(at))),
        _ => None,
    };
    if node.is_self {
        return match working() {
            Some(line) => (line, Act::Working),
            None if busy => ("working".into(), Act::Working),
            None => ("idle".into(), Act::Idle),
        };
    }
    let (state, time) = node_status::lines(node, now);
    let act = if state.starts_with("working")
        || state.starts_with("running")
        || state.starts_with("compacting")
    {
        Act::Working
    } else if busy && (state == "away" || state == "ready") {
        return ("working".into(), Act::Working);
    } else if state == "away" || state == "lost" {
        Act::Away
    } else {
        Act::Idle
    };
    let state = if state == "ready" {
        "idle".into()
    } else {
        state
    };
    let line = match time {
        Some(time) if act == Act::Working => format!("{state} · {time}"),
        Some(time) => format!("{state}, {time}"),
        None => state,
    };
    (line, act)
}

fn agent(child: &BridgeChild, now: f64) -> MapAgent {
    let (state, since) = child.state(now);
    let age = age_words(now - since);
    let (state_words, act, finished) = match state {
        AgentState::Working => (format!("working · {age}"), Act::Working, false),
        AgentState::Quiet => (format!("quiet · {age}"), Act::Idle, false),
        AgentState::Done => (format!("finished · {age} ago"), Act::Idle, true),
    };
    MapAgent {
        id: child.id.clone(),
        parent_agent: child.parent_agent.clone(),
        desc: if child.desc.is_empty() {
            "Subagent".into()
        } else {
            child.desc.clone()
        },
        model: child
            .model
            .as_deref()
            .map(team::model_word)
            .unwrap_or_default(),
        state: state_words,
        act,
        finished,
        note: child.note.clone(),
    }
}

fn session_node(b: &BridgeSnapshot, m: &TeamMember, now: f64) -> MapNode {
    let key = team::bare(&m.session).to_owned();
    let found = holds(&b.card.unfolded, &key).or_else(|| holds(&b.card.nodes, &key));
    let busy = matches!(m.state.as_str(), "busy" | "running");
    // A lane's live run is said of every session of that lane. It is the work of one: the
    // others say what they do themselves.
    let alone = found
        .filter(|n| n.run.is_none() && n.availability.running.is_some())
        .map(|n| {
            let mut own = n.clone();
            own.availability.running = None;
            own
        });
    let (state, act) = match alone.as_ref().or(found) {
        Some(node) => words(node, busy, now),
        None if busy => ("working".into(), Act::Working),
        None if m.state == "ended" => ("ended".into(), Act::Away),
        None => ("idle".into(), Act::Idle),
    };
    let role = found.and_then(|n| n.role.as_deref());
    let mut chips = Vec::new();
    if m.is_lead() {
        chips.push("Lead");
    }
    if m.you {
        chips.push("You");
    }
    match role {
        Some("dreamer") => chips.push("Dreamer"),
        Some("observer") => chips.push("Observer"),
        Some("duck") => chips.push("Duck"),
        _ => {}
    }
    if m.run.is_some() {
        chips.push("Worker");
    }
    let single = holds(&b.card.nodes, &key).filter(|n| n.sessions.len() == 1);
    if single.is_some_and(|n| n.routing_role == Some(Job::Browser)) {
        chips.push("Browser");
    }
    let run = found.and_then(|n| n.run.as_ref());
    let work = run
        .map(|r| match &r.current_milestone {
            Some(step) => match r.done_count {
                Some(done) => format!("{} · {step} ({done}/{})", r.label, r.milestones.len()),
                None => format!("{} · {step}", r.label),
            },
            None => format!("{} · {}", r.label, r.state),
        })
        .or_else(|| {
            b.card
                .teams
                .iter()
                .find(|t| t.members.iter().any(|s| team::bare(s) == key))
                .map(|t| t.title.clone())
        });
    MapNode {
        provider: m.provider.clone(),
        name: m.name.clone(),
        chips,
        model: if m.model.is_empty() {
            model_of(found)
        } else {
            m.model.clone()
        },
        state,
        act,
        ctx: m.ctx_percent.map(|n| n.min(100) as u8),
        agents: b
            .card
            .map_children
            .iter()
            .filter(|c| c.parent == key)
            .map(|c| agent(c, now))
            .collect(),
        lead: m.is_lead(),
        you: m.you,
        work,
        note: found.and_then(|n| {
            n.run
                .as_ref()
                .and_then(|r| r.last_note.clone())
                .or_else(|| n.last_note.clone())
        }),
        muted: b
            .peers
            .iter()
            .any(|p| team::bare(&p.session) == key && p.muted),
        // Routing is bound to `nodes`, after `unfolded` was copied. A folded node speaks for
        // several sessions, so its line is no one session's.
        route: single.and_then(|n| route_line(b, n)),
        background: b.card.bg.get(&key).map_or(0, |(n, _)| *n),
        worktree: m.worktree.clone(),
        giver: None,
        run: run.map(|r| MapRun {
            lane: r.lane.clone(),
            step: r.current_milestone.clone(),
            done: r
                .done_count
                .map(|done| (done.min(r.milestones.len()), r.milestones.len()))
                .filter(|(_, all)| *all > 0),
        }),
        task: task_of(b, &key),
        asks: b
            .card
            .waiting_rows
            .iter()
            .filter_map(|&i| b.rows.get(i))
            .any(|row| team::bare(&row.origin_session) == key),
        key,
    }
}

/// The newest open task `key` gave or was given, and the names on its other side.
fn task_of(b: &BridgeSnapshot, key: &str) -> Option<MapTask> {
    let of = |s: &String| team::bare(s).to_owned();
    let name = |sid: &str| {
        b.team
            .iter()
            .find(|m| team::bare(&m.session) == sid)
            .map_or_else(|| sid.chars().take(8).collect(), |m| m.name.clone())
    };
    let task = b
        .card
        .teams
        .iter()
        .find(|t| t.members.iter().any(|s| of(s) == key))?;
    let giver = of(&task.lead);
    let gave = giver == key;
    let with = if gave {
        let others = task.members.iter().map(of).filter(|s| s != key);
        others.map(|s| name(&s)).collect::<Vec<_>>().join(", ")
    } else {
        name(&giver)
    };
    Some(MapTask {
        title: task.title.clone(),
        gave,
        with,
    })
}

/// Every (session, who gave it its work): a run's starter, else the giver of its open task.
fn givers(b: &BridgeSnapshot) -> Vec<(String, String)> {
    let nodes = if b.card.unfolded.is_empty() {
        &b.card.nodes
    } else {
        &b.card.unfolded
    };
    let runs = nodes.iter().filter_map(|n| {
        let giver = n.run.as_ref()?.started_by.as_deref()?;
        let worker = n.sessions.first()?;
        Some((team::bare(worker).to_owned(), team::bare(giver).to_owned()))
    });
    let tasks = b.card.teams.iter().flat_map(|t| {
        let giver = team::bare(&t.lead);
        t.members
            .iter()
            .map(|m| team::bare(m))
            .filter(move |m| *m != giver)
            .map(move |m| (m.to_owned(), giver.to_owned()))
    });
    runs.chain(tasks).collect()
}

/// A node the roster does not name: the dreamer, or a run that was stopped.
fn loose_node(b: &BridgeSnapshot, node: &BridgeNode, n: usize, now: f64) -> MapNode {
    let dreamer = node.lane == BridgeLane::Neon || node.role.as_deref() == Some("dreamer");
    let (state, act) = words(node, false, now);
    let provider = match node.lane {
        BridgeLane::Claude => "claude",
        BridgeLane::Codex => "codex",
        BridgeLane::Agy => "agy",
        BridgeLane::Pi => "pi",
        BridgeLane::Neon => "neon",
    };
    let session = node.sessions.first().map(|s| team::bare(s).to_owned());
    MapNode {
        key: session.unwrap_or_else(|| format!("loose-{n}")),
        provider: provider.into(),
        // The chip already says "Dreamer"; the name says which.
        name: if node.lane == BridgeLane::Neon {
            "Neon".into()
        } else if dreamer && !node.name.is_empty() {
            node.name.clone()
        } else {
            node.full_label()
        },
        chips: if dreamer { vec!["Dreamer"] } else { vec![] },
        model: if node.lane == BridgeLane::Neon {
            "Neon".into()
        } else {
            model_of(Some(node))
        },
        state,
        act,
        work: node.run.as_ref().map(|r| r.label.clone()),
        note: node.last_note.clone(),
        route: route_line(b, node),
        ..Default::default()
    }
}

/// The old map's routing words: the job where no chip says it, then the next task, else the
/// rank, else why it is not picked.
fn route_line(b: &BridgeSnapshot, node: &BridgeNode) -> Option<String> {
    let job = node
        .routing_role
        .map(|job| job.label())
        // A chip or the worker's lane already says these.
        .filter(|job| !matches!(*job, "lead" | "dreamer" | "browser" | "builder"));
    let words: Vec<String> = job
        .map(str::to_owned)
        .into_iter()
        .chain(choice_words(b, node))
        .collect();
    (!words.is_empty()).then(|| words.join(" · "))
}

fn choice_words(b: &BridgeSnapshot, node: &BridgeNode) -> Option<String> {
    if let Some(task) = b.card.next_for(node) {
        return Some(format!("next: {task}"));
    }
    if let Some(rank) = node.routing_rank {
        let suffix = match (rank % 100, rank % 10) {
            (11..=13, _) => "th",
            (_, 1) => "st",
            (_, 2) => "nd",
            (_, 3) => "rd",
            _ => "th",
        };
        return Some(format!("choice {rank}{suffix}"));
    }
    node.routing_reason.clone()
}

/// The map of the room. Empty while the bridge is off.
pub fn build(b: &BridgeSnapshot, now: f64) -> MapData {
    let mut nodes: Vec<MapNode> = b.team.iter().map(|m| session_node(b, m, now)).collect();
    if b.enabled {
        let named = |node: &BridgeNode| {
            node.sessions
                .iter()
                .any(|s| b.team.iter().any(|m| m.session == team::bare(s)))
        };
        let loose = b.card.nodes.iter().filter(|node| {
            let dreamer = node.lane == BridgeLane::Neon
                || (node.role.as_deref() == Some("dreamer") && node.sessions.is_empty());
            dreamer || (!node.sessions.is_empty() && !named(node))
        });
        for (n, node) in loose.enumerate() {
            nodes.push(loose_node(b, node, n, now));
        }
    }
    let mut data = MapData {
        room: room::build(b, &nodes, now),
        nodes,
    };
    room::hang(&mut data, &givers(b));
    data
}
