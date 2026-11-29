//! Reads run metadata, lane models, duck subscriptions, milestones, and outbox
//! notes for Bridge nodes without estimating progress or guessing roles.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::bridge::item::Provider;
use crate::bridge::run_state::{self, Run};
use crate::bridge::schema::Model;
use crate::bridge::{config, scope, store};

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
}

#[derive(Clone, Debug)]
pub(super) struct WorkerRunInfo {
    pub provider: Provider,
    pub recent_stop: bool,
    pub model: Option<String>,
    pub role: &'static str,
    pub working_since: Option<f64>,
    pub detail: BridgeRunDetail,
}

#[derive(Default)]
pub(super) struct RoomContext {
    pub has_live_run: bool,
    pub workers: HashMap<String, WorkerRunInfo>,
    pub ducks: HashSet<String>,
    pub session_models: HashMap<String, String>,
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

fn observed_run_state(r: &Run) -> String {
    if let Some(actor) = r.stopped_by.as_ref().filter(|_| r.state == "stopped") {
        actor.description()
    } else if matches!(r.state.as_str(), "running" | "waiting on lead") && !is_run_live(r) {
        "stopped".into()
    } else {
        r.state.clone()
    }
}

fn recently_stopped(r: &Run) -> bool {
    match r.state.as_str() {
        "stopped" => r
            .stopped_by
            .as_ref()
            .is_some_and(|actor| (0. ..600.).contains(&(store::now_secs() - actor.at))),
        "looping, stopped" => fs::metadata(r.directory.join("state.json"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age.as_secs() < 600),
        _ => false,
    }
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

pub(super) fn load_room_context(keep: &Path, repo: &Path, room: &str) -> RoomContext {
    let mut ctx = RoomContext::default();
    let lane_models: HashMap<String, String> = config::load(keep, repo)
        .map(|cfg| {
            cfg.config
                .lanes
                .into_iter()
                .filter_map(|(name, lane)| match lane.model {
                    Model::Literal(m) if !m.trim().is_empty() => Some((name, m)),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();

    if let Ok(runs) = run_state::list(keep) {
        let mut newest: HashMap<String, Run> = HashMap::new();
        for r in runs.into_iter().filter(|r| r.room == room) {
            if is_run_live(&r) {
                ctx.has_live_run = true;
            }
            if let Some(sid) = r.conversation.clone().filter(|s| !s.is_empty()) {
                match newest.get(&sid) {
                    Some(prev) if prev.created > r.created => {}
                    _ => {
                        newest.insert(sid, r);
                    }
                }
            }
        }
        for (sid, r) in newest {
            let role = if r.lane == "orch" { "orch" } else { "worker" };
            let model = (!r.model.trim().is_empty())
                .then(|| r.model.clone())
                .or_else(|| lane_models.get(&r.lane).cloned());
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
            let live = is_run_live(&r);
            let state = observed_run_state(&r);
            ctx.workers.insert(
                sid,
                WorkerRunInfo {
                    provider: r.provider,
                    recent_stop: recently_stopped(&r),
                    model,
                    role,
                    working_since: live.then_some(r.created),
                    detail: BridgeRunDetail {
                        run_id: r.id,
                        lane: r.lane,
                        label: r.label,
                        state,
                        last_note,
                        milestones,
                        done_count,
                        current_milestone,
                    },
                },
            );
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
