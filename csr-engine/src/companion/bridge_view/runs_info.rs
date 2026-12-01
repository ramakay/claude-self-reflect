//! Reads run metadata, lane models, duck subscriptions, milestones, and outbox
//! notes for Bridge nodes without estimating progress or guessing roles.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bridge::item::Provider;
use crate::bridge::routing::{self, Job, Routing};
use crate::bridge::run_state::{self, Run};
use crate::bridge::schema::{Model, Provider as LaneProvider};
use crate::bridge::{config, scope, store};

use super::node_status::{lane_quotas, LiveRun, Quota, CEILING_SECS};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BridgeRunDetail {
    pub run_id: String,
    pub lane: String,
    pub label: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub milestones: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_milestone: Option<String>,
    /// Set when the run's process is gone and it left no end record: the last time its state
    /// file was written. The row reads "lost", not "working".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_since: Option<f64>,
    /// Set when the run recorded its end (`done`, `stopped`, `looping, stopped`, ...) but its
    /// session still holds a turn that never closed: the last write of the run's state file.
    /// The row reads the recorded state with its age, not "working".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_since: Option<f64>,
}

#[derive(Clone, Debug)]
pub(super) struct WorkerRunInfo {
    /// Whether the run is live now (`is_run_live`). A run that is not live is never "working".
    pub live: bool,
    /// When a run that is not live last wrote its state file.
    pub ended_at: Option<f64>,
    pub provider: Provider,
    pub manual_stop_until: Option<f64>,
    pub loop_stop_until: Option<f64>,
    pub ceiling_until: Option<f64>,
    pub model: Option<String>,
    pub role: &'static str,
    pub detail: BridgeRunDetail,
}

#[derive(Default)]
pub(super) struct LaneStatus {
    pub running: Option<LiveRun>,
    pub ceiling_until: Option<f64>,
    pub quota: Vec<Option<Quota>>,
}

#[derive(Default)]
pub(super) struct RoomContext {
    pub has_live_run: bool,
    pub workers: HashMap<String, WorkerRunInfo>,
    pub ducks: HashSet<String>,
    pub session_models: HashMap<String, String>,
    pub lanes: HashMap<(Provider, String), LaneStatus>,
    pub routing: Option<Routing>,
    configured: Vec<(Provider, String, Job)>,
}

impl RoomContext {
    pub fn lane(&self, provider: Provider, sid: &str) -> Option<&str> {
        if let Some(worker) = self.workers.get(sid).filter(|w| w.provider == provider) {
            return Some(&worker.detail.lane);
        }
        let mut matches = self.configured.iter().filter(|(p, _, _)| *p == provider);
        let (_, name, _) = matches.next()?;
        matches.next().is_none().then_some(name.as_str())
    }

    pub fn job(&self, provider: Provider, lane: &str) -> Option<Job> {
        self.configured
            .iter()
            .find(|(p, name, _)| *p == provider && name == lane)
            .map(|(_, _, job)| *job)
    }
}

fn is_run_live(r: &Run) -> bool {
    match r.state.as_str() {
        "starting" | "waiting on lead" => true,
        "done" | "error" | "denied" | "stalled-background" | "looping, stopped"
        | "budget, stopped" | "stopped" => false,
        _ => {
            run_state::alive(r)
                || r.supervisor
                    .is_some_and(|(pid, start)| scope::is_agent_process_alive(pid, Some(start)))
        }
    }
}

/// When the run last wrote its state file, unix seconds.
fn state_written_at(r: &Run) -> Option<f64> {
    fs::metadata(r.directory.join("state.json"))
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|t| t.as_secs_f64())
}

/// A run that claims to be going (`running`, `waiting on lead`) whose process is gone: no exit
/// was recorded, so it is lost. Every other state is a recorded one.
fn is_run_lost(r: &Run) -> bool {
    matches!(r.state.as_str(), "running" | "waiting on lead") && !is_run_live(r)
}

fn observed_run_state(r: &Run) -> String {
    if let Some(actor) = r.stopped_by.as_ref().filter(|_| r.state == "stopped") {
        actor.description()
    } else if is_run_lost(r) {
        "stopped".into()
    } else {
        r.state.clone()
    }
}

fn manual_stop_until(r: &Run, now: f64) -> Option<f64> {
    r.stopped_by
        .as_ref()
        .filter(|actor| r.state == "stopped" && (0. ..600.).contains(&(now - actor.at)))
        .map(|actor| actor.at + 600.)
}

pub(super) fn parse_build_milestones(brief: &str) -> Vec<String> {
    let mut in_build = false;
    let mut out = Vec::new();
    for raw in brief.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim();
        if trimmed.starts_with("## ") {
            if in_build {
                break;
            }
            if trimmed.eq_ignore_ascii_case("## Build") {
                in_build = true;
            }
            continue;
        }
        if !in_build || line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let Some((num_part, rest)) = trimmed.split_once(". ") else {
            continue;
        };
        if num_part.is_empty() || !num_part.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let title = if let Some(inner) = rest.strip_prefix("**").and_then(|s| s.split("**").next())
        {
            inner.trim().trim_end_matches(['.', ':']).to_owned()
        } else {
            rest.split(['.', ':'])
                .next()
                .unwrap_or(rest)
                .trim()
                .chars()
                .take(72)
                .collect()
        };
        if !title.is_empty() {
            out.push(title);
        }
    }
    out
}

pub(super) fn parse_reported_done(notes: &[String], total: usize) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let mut explicit_count: Option<usize> = None;
    let mut checked_nums: BTreeSet<usize> = BTreeSet::new();
    for text in notes {
        for raw in text.lines() {
            let trimmed = raw.trim();
            let lower = trimmed.to_ascii_lowercase();
            // Match explicit "done: K/N" or "milestones done: K" or "K/N done"
            if let Some(after) = lower
                .strip_prefix("milestones done:")
                .or_else(|| lower.strip_prefix("done:"))
            {
                let num_str: String = after
                    .trim()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(k) = num_str.parse::<usize>() {
                    explicit_count = Some(explicit_count.map_or(k, |prev| prev.max(k)));
                }
            }
            if let Some(rest) = trimmed
                .strip_prefix("- [x] ")
                .or_else(|| trimmed.strip_prefix("- [X] "))
            {
                let num_str: String = rest
                    .trim()
                    .chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(idx) = num_str.parse::<usize>() {
                    if (1..=total).contains(&idx) {
                        checked_nums.insert(idx);
                    }
                }
            }
            for prefix in ["milestone ", "item "] {
                if let Some(after) = lower.strip_prefix(prefix) {
                    let num_str: String =
                        after.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if let Ok(idx) = num_str.parse::<usize>() {
                        if (1..=total).contains(&idx) && after.contains("done") {
                            checked_nums.insert(idx);
                        }
                    }
                }
            }
        }
    }
    if let Some(k) = explicit_count {
        Some(k.min(total))
    } else if !checked_nums.is_empty() {
        Some(checked_nums.len().min(total))
    } else {
        None
    }
}

fn read_outbox_notes(run_dir: &Path) -> (Option<String>, Vec<String>) {
    let outbox = run_dir.join("outbox");
    let Ok(entries) = fs::read_dir(&outbox) else {
        return (None, Vec::new());
    };
    let mut files: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    let mut texts = Vec::new();
    for p in &files {
        if let Ok(content) = fs::read_to_string(p) {
            if !content.trim().is_empty() {
                texts.push(content);
            }
        }
    }
    let last_note = texts.last().and_then(|content| {
        content
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| {
                l.trim_start_matches('#')
                    .trim_start_matches('-')
                    .trim()
                    .chars()
                    .take(120)
                    .collect()
            })
    });
    (last_note, texts)
}

pub(super) fn load_room_context(
    keep: &Path,
    repo: &Path,
    room: &str,
    viewer: &str,
    data: &Value,
    now: f64,
) -> RoomContext {
    let mut ctx = RoomContext::default();
    let cfg = config::load(keep, repo)
        .ok()
        .map(|resolved| resolved.config);
    let runs = run_state::list(keep).unwrap_or_default();
    let room_runs: Vec<_> = runs.iter().filter(|r| r.room == room).collect();
    if let Some(cfg) = &cfg {
        ctx.routing = routing::load(
            keep,
            cfg,
            room,
            viewer,
            &runs,
            data["codex"].get("week"),
            now,
        );
        for (name, lane) in &cfg.lanes {
            let provider = match lane.provider {
                LaneProvider::Claude => Provider::Claude,
                LaneProvider::Codex => Provider::Codex,
                LaneProvider::Agy => Provider::Agy,
            };
            let key = (provider, name.clone());
            ctx.configured
                .push((provider, name.clone(), routing::lane_job(name, lane)));
            ctx.lanes.entry(key).or_default().quota =
                lane_quotas(cfg, &lane.gates, keep, data, &room_runs, now);
        }
    }
    // The registry is ordered by creation. Keep the newest live run for each lane
    // and the newest run detail for each conversation.
    for r in room_runs.into_iter().rev() {
        let live = is_run_live(r);
        ctx.has_live_run |= live;
        let stopped_at = (r.state == "looping, stopped")
            .then(|| state_written_at(r))
            .flatten()
            .filter(|at| *at <= now);
        let loop_stop_until = stopped_at.map(|at| at + 600.).filter(|until| *until > now);
        let lane = ctx.lanes.entry((r.provider, r.lane.clone())).or_default();
        let ceiling_until = stopped_at
            .filter(|_| {
                r.detail.ends_with("input token ceiling")
                    || r.detail.ends_with("output token ceiling")
            })
            .map(|at| at + CEILING_SECS)
            .filter(|until| *until > now);
        if let Some(until) = ceiling_until {
            lane.ceiling_until = Some(lane.ceiling_until.map_or(until, |old| old.max(until)));
        }
        let sid = r
            .conversation
            .as_ref()
            .filter(|sid| !sid.is_empty() && !ctx.workers.contains_key(*sid));
        if sid.is_some() || (live && lane.running.is_none()) {
            let role = if r.lane == "orch" { "orch" } else { "worker" };
            let model = (!r.model.trim().is_empty())
                .then(|| r.model.clone())
                .or_else(|| match &cfg.as_ref()?.lanes.get(&r.lane)?.model {
                    Model::Literal(model) if !model.trim().is_empty() => Some(model.clone()),
                    _ => None,
                });
            let brief = fs::read_to_string(r.directory.join("brief.md")).unwrap_or_default();
            let milestones = parse_build_milestones(&brief);
            let (outbox_note, outbox_texts) = read_outbox_notes(&r.directory);
            let done_count = parse_reported_done(&outbox_texts, milestones.len());
            let current_milestone = if milestones.is_empty() {
                None
            } else {
                let idx = done_count.unwrap_or(0).min(milestones.len() - 1);
                milestones.get(idx).cloned()
            };
            let last_note = outbox_note.or_else(|| {
                let item = r.last_item.trim();
                (!item.is_empty()).then(|| item.to_owned())
            });
            if live && lane.running.is_none() {
                lane.running = Some(LiveRun {
                    label: r.label.clone(),
                    since: r.created,
                    milestone: current_milestone.clone(),
                });
            }
            let ended_at = (!live).then(|| state_written_at(r).unwrap_or(r.created).min(now));
            if let Some(sid) = sid {
                ctx.workers.insert(
                    sid.clone(),
                    WorkerRunInfo {
                        live,
                        ended_at,
                        provider: r.provider,
                        manual_stop_until: manual_stop_until(r, now),
                        loop_stop_until,
                        ceiling_until,
                        model,
                        role,
                        detail: BridgeRunDetail {
                            run_id: r.id.clone(),
                            lane: r.lane.clone(),
                            label: r.label.clone(),
                            state: observed_run_state(r),
                            last_note,
                            milestones,
                            done_count,
                            current_milestone,
                            lost_since: ended_at.filter(|_| is_run_lost(r)),
                            ended_since: None,
                        },
                    },
                );
            }
        }
    }

    let db_path = store::default_path(keep);
    if db_path.exists() {
        if let Ok(conn) = Connection::open_with_flags(
            db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        ) {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT DISTINCT sub.subscriber_session
                 FROM bridge_subscriptions sub
                 JOIN bridge_sessions s ON s.session = sub.subscriber_session
                 WHERE s.room = ?1 AND s.left_at IS NULL",
            ) {
                if let Ok(rows) = stmt.query_map(params![room], |r| r.get::<_, String>(0)) {
                    for sid in rows.flatten() {
                        ctx.ducks.insert(sid);
                    }
                }
            }
            if let Ok(mut stmt) = conn.prepare("SELECT session, model FROM bridge_session_models") {
                if let Ok(rows) =
                    stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                {
                    for (sid, model) in rows.flatten() {
                        ctx.session_models.insert(sid, model);
                    }
                }
            }
        }
    }

    ctx
}
