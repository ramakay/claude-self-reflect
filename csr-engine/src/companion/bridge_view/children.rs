//! Subagents on the pane (SUBAGENTS1 S2). A child is a worker row under its parent session,
//! never an entry in `card.nodes`, so it cannot fold the viewer or the Neon reader and a room
//! with no children draws exactly the nodes it drew before.
//!
//! The visible set is fixed when the snapshot loads (a done child is dropped 2 minutes after
//! it finished, working children come first), so row counts never depend on the draw clock.
//! Only the state words and ages use the draw-time `now`; `deadlines` wakes the pane at every
//! edge of those words so the snapshot reloads when a child changes state or leaves.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bridge::agents::{
    self, AgentKey, AgentRecord, AgentState, PANE_DONE_SECS, STALE_SECS, WORKING_SECS,
};
use crate::bridge::item::Provider;
use crate::bridge::store;

use super::{bg_tasks, BridgeLane, BridgeNode, BridgeSnapshot};

/// Rows drawn under one lead; the rest read `+N more subagents`.
pub(crate) const MAX_ROWS: usize = 3;
/// Subagent branch rows drawn under one parent on the router map; the rest read `+N more`.
pub(crate) const MAP_MAX_ROWS: usize = 2;

/// One child as the pane keeps it: the vendor ids, the label split in two so only the
/// description is ever cut, and the three times the state is derived from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BridgeChild {
    pub provider: Provider,
    pub parent: String,
    pub id: String,
    /// `Claude Code (Opus) · subagent`
    pub prefix: String,
    pub desc: String,
    pub depth: u32,
    pub started_at: f64,
    pub last_seen: f64,
    pub finished_at: Option<f64>,
    /// Filled by `load_for_map` only: the old pane's rows stay as they were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// What the draw key hashes instead of the raw times (see `quantize`).
    #[serde(skip)]
    drawn: String,
}

/// What the Bridge page draws for one child: label parts on the left, state on the right.
#[derive(Clone, Debug)]
pub(crate) struct ChildRow {
    pub prefix: String,
    pub desc: String,
    pub status: String,
}

impl ChildRow {
    pub(crate) fn label(&self) -> String {
        if self.desc.is_empty() {
            self.prefix.clone()
        } else {
            format!("{} · {}", self.prefix, self.desc)
        }
    }
}

impl BridgeChild {
    pub(crate) fn from_record(rec: &AgentRecord) -> Self {
        let bare = AgentRecord {
            description: None,
            agent_type: None,
            ..rec.clone()
        };
        let desc = rec
            .description
            .as_deref()
            .or(rec.agent_type.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
            .to_owned();
        Self {
            provider: rec.provider,
            parent: rec.key.parent_session.clone(),
            id: rec.key.agent_id.clone(),
            prefix: agents::label(&bare),
            desc,
            depth: rec.depth,
            started_at: rec.started_at,
            last_seen: rec.last_seen,
            finished_at: rec.finished_at,
            parent_agent: None,
            model: None,
            note: None,
            drawn: String::new(),
        }
    }

    fn record(&self) -> AgentRecord {
        let mut rec = AgentRecord::new(
            AgentKey {
                parent_session: self.parent.clone(),
                agent_id: self.id.clone(),
            },
            self.provider,
            "",
            self.started_at,
        );
        rec.started_at = self.started_at;
        rec.last_seen = self.last_seen;
        rec.finished_at = self.finished_at;
        rec
    }

    /// The state at `now` and when it began.
    pub(crate) fn state(&self, now: f64) -> (AgentState, f64) {
        agents::state(&self.record(), now)
    }

    /// `working · 12m`, `quiet · 4m`, `done · 40s`.
    pub(crate) fn status(&self, now: f64) -> String {
        let (state, since) = self.state(now);
        format!("{} · {}", state.as_str(), age_words(now - since))
    }

    fn model_word(&self) -> &str {
        let head = self.prefix.split(" · ").next().unwrap_or(&self.prefix);
        head.strip_suffix(')')
            .and_then(|s| s.rsplit_once(" ("))
            .map(|(_, m)| m.trim())
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| self.provider.display_name())
    }

    fn row(&self, now: f64) -> ChildRow {
        ChildRow {
            prefix: self.prefix.clone(),
            desc: self.desc.clone(),
            status: self.status(now),
        }
    }

    fn branch(&self, now: f64) -> MapBranch {
        let (_, since) = self.state(now);
        MapBranch::Child {
            model: self.model_word().to_owned(),
            desc: self.desc.clone(),
            age: age_words(now - since),
        }
    }

    /// Replace the raw times with the words they draw, so the draw key moves when the picture
    /// does and not on every write the child makes.
    pub(crate) fn quantize(&mut self, now: f64) {
        self.drawn = self.status(now);
        self.started_at = 0.;
        self.last_seen = 0.;
        self.finished_at = None;
    }

    /// The next moments the drawn words change: the age's edge, the end of `Working`, the
    /// stale mark, and the end of a done child's two minutes.
    fn deadlines(&self, now: f64, due: &mut Vec<f64>) {
        let (state, since) = self.state(now);
        let age = (now - since).max(0.);
        let unit = if age < 60. {
            10.
        } else if age < 3600. {
            60.
        } else {
            3600.
        };
        due.push(since + unit * ((age / unit).floor() + 1.));
        match state {
            AgentState::Working => due.push(self.last_seen + WORKING_SECS),
            AgentState::Quiet => due.push(self.last_seen + STALE_SECS),
            AgentState::Done => due.extend(self.finished_at.map(|at| at + PANE_DONE_SECS)),
        }
    }
}

/// `40s` in ten-second steps under a minute, then `12m`, then `2h`.
pub(crate) fn age_words(secs: f64) -> String {
    let secs = secs.max(0.);
    if secs < 60. {
        format!("{}s", (secs / 10.).floor() as u64 * 10)
    } else if secs < 3600. {
        format!("{}m", (secs / 60.).floor() as u64)
    } else {
        format!("{}h", (secs / 3600.).floor() as u64)
    }
}

/// The children to show for `room`: live ones and ones done in the last 2 minutes, working
/// first, then quiet, then done, newest first inside each. Reads only; a missing database or
/// table reads as no children.
pub(crate) fn load(keep: &Path, room: &str, now: f64) -> Vec<BridgeChild> {
    let Ok(records) = store::read_room_agents(&store::default_path(keep), room, now) else {
        return Vec::new();
    };
    let mut children: Vec<(u8, BridgeChild)> = records
        .iter()
        .filter_map(|rec| {
            let (state, since) = agents::state(rec, now);
            let rank = match state {
                AgentState::Working => 0,
                AgentState::Quiet => 1,
                AgentState::Done if now - since <= PANE_DONE_SECS => 2,
                AgentState::Done => return None,
            };
            Some((rank, BridgeChild::from_record(rec)))
        })
        .collect();
    children.sort_by_key(|(rank, _)| *rank);
    children.into_iter().map(|(_, child)| child).collect()
}

/// The node map's children: as `load`, but a finished one stays as long as the store keeps it
/// (`KEEP_DONE_SECS`), oldest start first, with its parent agent, model and last note.
pub(crate) fn load_for_map(keep: &Path, room: &str, now: f64) -> Vec<BridgeChild> {
    let Ok(mut records) = store::read_room_agents(&store::default_path(keep), room, now) else {
        return Vec::new();
    };
    records.sort_by(|a, b| {
        a.started_at
            .total_cmp(&b.started_at)
            .then_with(|| a.key.agent_id.cmp(&b.key.agent_id))
    });
    records
        .iter()
        .map(|rec| BridgeChild {
            parent_agent: rec.parent_agent.clone(),
            model: rec.model.clone(),
            note: rec.last_note.clone(),
            ..BridgeChild::from_record(rec)
        })
        .collect()
}

fn bare(session: &str) -> &str {
    crate::companion::paths::vendor_session(session).map_or(session, |(_, id)| id)
}

/// The children whose parent session is one of this node's sessions.
pub(crate) fn of_node<'a>(
    b: &'a BridgeSnapshot,
    node: &'a BridgeNode,
) -> impl Iterator<Item = &'a BridgeChild> {
    b.card
        .children
        .iter()
        .filter(move |c| node.sessions.iter().any(|s| bare(s) == c.parent))
}

pub(crate) fn count(b: &BridgeSnapshot, node: &BridgeNode) -> usize {
    of_node(b, node).count()
}

/// Whether any drawn node holds a child or a background task. A lead with one is not alone,
/// and its count has a line to be drawn on.
pub(crate) fn any_attached(b: &BridgeSnapshot) -> bool {
    (!b.card.children.is_empty() || !b.card.bg.is_empty())
        && b.card
            .nodes
            .iter()
            .any(|n| count(b, n) > 0 || bg_count(b, n) > 0)
}

/// Background shells and monitors each Claude session holds, by bare session id: the count and
/// the moment it stops being valid. Counts only; see `bg_tasks`.
pub(crate) fn bg(
    paths: &crate::companion::paths::Paths,
    nodes: &[BridgeNode],
    viewer: &str,
    now: f64,
) -> BTreeMap<String, (usize, f64)> {
    let mut seen: BTreeSet<&str> = nodes
        .iter()
        .filter(|n| n.lane == BridgeLane::Claude)
        .flat_map(|n| n.sessions.iter().map(|s| bare(s)))
        .collect();
    if !viewer.is_empty() {
        seen.insert(viewer);
    }
    seen.into_iter()
        .filter_map(|sid| {
            let found = bg_tasks::open_tasks(&paths.transcript(sid)?, now)?;
            (found.0 > 0).then(|| (sid.to_owned(), found))
        })
        .collect()
}

/// The background tasks a node's sessions hold.
pub(crate) fn bg_count(b: &BridgeSnapshot, node: &BridgeNode) -> usize {
    if node.lane != BridgeLane::Claude {
        return 0;
    }
    node.sessions
        .iter()
        .filter_map(|s| b.card.bg.get(bare(s)))
        .map(|(n, _)| n)
        .sum()
}

/// `lead` becomes `lead · 3 sub · 9 bg`; nothing to count leaves the line as it was.
pub(crate) fn with_count(b: &BridgeSnapshot, node: &BridgeNode, line: String) -> String {
    let words = [(count(b, node), "sub"), (bg_count(b, node), "bg")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"));
    std::iter::once(line)
        .filter(|l| !l.is_empty())
        .chain(words)
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Up to `MAX_ROWS` rows for the node's detail block, and how many are left out.
pub(crate) fn rows(b: &BridgeSnapshot, node: &BridgeNode, now: f64) -> (Vec<ChildRow>, usize) {
    let all: Vec<&BridgeChild> = of_node(b, node).collect();
    let rows = all.iter().take(MAX_ROWS).map(|c| c.row(now)).collect();
    (rows, all.len().saturating_sub(MAX_ROWS))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MapBranch {
    Child {
        model: String,
        desc: String,
        age: String,
    },
    Summary(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BranchMode {
    Full,
    Folded,
    Hidden,
}

/// How many map branch lines draw directly under `node`. Folding collapses multi-child nodes
/// to a single line; `Hidden` drops branch lines to protect page-1 turns.
pub(crate) fn branch_line_count(b: &BridgeSnapshot, node: &BridgeNode, mode: BranchMode) -> usize {
    let n = count(b, node);
    if n == 0 {
        return 0;
    }
    match mode {
        BranchMode::Hidden => 0,
        BranchMode::Folded => 1,
        BranchMode::Full => n.min(MAP_MAX_ROWS) + usize::from(n > MAP_MAX_ROWS),
    }
}

/// Map branch lines for `node` under `draw_router_map`.
pub(crate) fn branch_rows(
    b: &BridgeSnapshot,
    node: &BridgeNode,
    now: f64,
    mode: BranchMode,
) -> Vec<MapBranch> {
    if mode == BranchMode::Hidden {
        return Vec::new();
    }
    let mut iter = of_node(b, node);
    let Some(first) = iter.next() else {
        return Vec::new();
    };
    let second = iter.next();
    let rest = iter.count();
    let total = 1 + usize::from(second.is_some()) + rest;
    if mode == BranchMode::Folded && total > 1 {
        return vec![MapBranch::Summary(format!("└ {total} subs"))];
    }
    let mut out = Vec::with_capacity(MAP_MAX_ROWS + usize::from(rest > 0));
    out.push(first.branch(now));
    if let Some(child) = second {
        out.push(child.branch(now));
    }
    if rest > 0 {
        out.push(MapBranch::Summary(format!("└ +{rest} more")));
    }
    out
}

pub(crate) fn quantize(b: &mut BridgeSnapshot, now: f64) {
    for child in &mut b.card.children {
        child.quantize(now);
    }
    // The count is drawn; the moment it expires is not.
    for (_, until) in b.card.bg.values_mut() {
        *until = 0.;
    }
}

pub(crate) fn deadlines(b: &BridgeSnapshot, now: f64, due: &mut Vec<f64>) {
    for child in &b.card.children {
        child.deadlines(now, due);
    }
    due.extend(b.card.bg.values().map(|(_, until)| *until));
}

/// The `bridge ps` object for one child: `"kind":"subagent"` and every key a run row has, with
/// the same value types, so an old reader of the array does not fail.
pub(crate) fn ps_row(rec: &AgentRecord, now: f64) -> Value {
    let (state, since) = agents::state(rec, now);
    let provider = rec.provider;
    json!({
        "kind": "subagent",
        "lane": "subagent",
        "run": rec.key.agent_id,
        "assignment": {
            "task": rec.description,
            "offered": Value::Null,
            "reason": "Parent session started the subagent directly",
            "chosen": provider.as_str(),
            "provider": provider,
            "chooser": { "provider": provider, "session": rec.key.parent_session, "agent": rec.parent_agent },
            "run": rec.key.agent_id,
            "started_at": rec.started_at,
            "end_result": (state == AgentState::Done).then_some("finished (outcome unverified)"),
        },
        "lead": {
            "provider": provider,
            "session": rec.key.parent_session,
            "worktree": "",
        },
        "lead_label": crate::bridge::lead::format_node_label(provider, None, Some("lead")),
        "launcher": {
            "provider": provider,
            "session": rec.key.parent_session,
            "worktree": "",
        },
        "launcher_label": crate::bridge::lead::format_node_label(provider, None, None),
        "worker": provider,
        "worker_label": agents::label(rec),
        "pid": Value::Null,
        "live": state != AgentState::Done,
        "state": state.as_str(),
        "unguarded": false,
        "reason": rec.last_note,
        "stopped_by": Value::Null,
        "sandbox_bypasses": 0,
        // A subagent is never a lead seat; run rows carry `seat` since S12 WP3.
        "seat": false,
        "age_secs": (now - since).max(0.) as u64,
        "last_item": "",
        "before": [],
        "after": [],
        "gate_delta": [],
        "budget_points": Value::Null,
        "room": rec.room,
        "parent_session": rec.key.parent_session,
        "agent_id": rec.key.agent_id,
        "agent_type": rec.agent_type,
        "description": rec.description,
        "model": rec.model,
        "depth": rec.depth,
    })
}

/// The `sub` line `bridge ps` prints after the run lines.
pub(crate) fn ps_line(row: &Value) -> String {
    format!(
        "sub {} parent={} {} ({}s) {}",
        row["agent_id"].as_str().unwrap_or(""),
        row["parent_session"].as_str().unwrap_or(""),
        row["state"].as_str().unwrap_or(""),
        row["age_secs"],
        row["worker_label"].as_str().unwrap_or(""),
    )
}

/// Every room's children for `bridge ps`, or none when there is no database. Never creates
/// `bridge.db`.
pub(crate) fn ps_rows(keep: &Path, now: f64) -> anyhow::Result<Vec<Value>> {
    let db = store::default_path(keep);
    if !db.try_exists()? {
        return Ok(Vec::new());
    }
    // Without a scan source this command only lists existing rows. Opening a
    // writer would run all schema migrations before every listing.
    if agents::claude_scan_projects(keep).is_none() {
        match store::BridgeStore::open_read_only(&db) {
            Ok(store) => {
                let records = store.room_agents(None, now)?;
                return Ok(records.iter().map(|rec| ps_row(rec, now)).collect());
            }
            Err(err) if store::is_bridge_io_error(&err) => return Err(err),
            Err(_) => {} // A writable open can upgrade an older schema.
        }
    }
    // A CLI, not a hook: wait the normal 500 ms for a busy lock rather than print no children.
    if let Ok(store) = store::BridgeStore::open(&db) {
        if !store.is_read_only() && agents::scan_claude_for_ps(keep, &store, now)? {
            let records = store.room_agents(None, now)?;
            return Ok(records.iter().map(|rec| ps_row(rec, now)).collect());
        }
    }
    let store = store::BridgeStore::open_read_only(&db)?;
    let scanned = agents::discover_claude(keep, &store, None, now)?;
    let merged = store.merge_scanned_agents(scanned, now)?;
    Ok(merged.iter().map(|rec| ps_row(rec, now)).collect())
}
