//! Read-only fleet snapshot for Self-Reflect suggestion producers.
//!
//! Reads existing bridge state (effective `bridge.toml`, run registry, read-only
//! `bridge.db` `file_changed` items and notes, and configured gates), formats a
//! compact plain-text snapshot capped to `SNAPSHOT_MAX_CHARS`, and scrubs it
//! through the shared fail-closed bridge sanitizer (`sanitize::sanitize_body`).
//!
//! Never mutates bridge state or touches `run_state.rs`, `runs.rs`, `launch.rs`,
//! or `recipe.rs`. When the bridge is off, unconfigured, or scrubbing is
//! disabled, returns `None` so callers behave identically to today.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};

use super::{
    config, gates,
    item::{self, Provider},
    run_state::{self, Run},
    sanitize,
    schema::{Config, Gate, Model, Provider as SchemaProvider, Unknown},
    scope, store,
};

/// Default character ceiling for the rendered fleet snapshot.
pub const SNAPSHOT_MAX_CHARS: usize = 1_500;

/// How far back finished/stopped runs stay visible as "recent" context.
const RECENT_WINDOW_SECS: f64 = 7_200.0;

/// Maximum number of non-live recent runs appended after live runs.
const MAX_RECENT_RUNS: usize = 3;

/// Maximum touched file paths rendered per run before folding with `(+N more)`.
const MAX_FILES_PER_RUN: usize = 5;

/// Maximum characters of a run's last note shown in the snapshot.
const MAX_NOTE_CHARS: usize = 80;

/// Deadline for git room resolution when building a snapshot.
const ROOM_BUDGET: Duration = Duration::from_millis(250);

/// Lead session owning the current bridge room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadInfo {
    pub provider: Provider,
    pub session: String,
}

/// Configured lane plus its live occupancy and gate status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneInfo {
    pub name: String,
    pub provider: Provider,
    pub model: String,
    pub live: usize,
    pub max_live: usize,
    pub gates: Vec<String>,
    pub blocked_gates: Vec<String>,
}

/// One configured gate reading (quota or builder disk).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateInfo {
    pub name: String,
    pub detail: String,
    pub blocked: bool,
}

/// One live or recent bridge worker run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunInfo {
    pub id: String,
    pub label: String,
    pub lane: String,
    pub provider: Provider,
    pub model: String,
    pub state: String,
    pub live: bool,
    pub age_secs: f64,
    pub worktree: String,
    pub files: Vec<String>,
    pub last_note: Option<(String, Option<f64>)>,
}

/// Complete read-only view of the bridge fleet ready for formatting.
#[derive(Debug, Clone, PartialEq)]
pub struct FleetSnapshotData {
    pub lead: Option<LeadInfo>,
    pub live_total: usize,
    pub max_live_runs: usize,
    pub lanes: Vec<LaneInfo>,
    pub gates: Vec<GateInfo>,
    pub runs: Vec<RunInfo>,
}

fn schema_provider(p: &SchemaProvider) -> Provider {
    match p {
        SchemaProvider::Claude => Provider::Claude,
        SchemaProvider::Codex => Provider::Codex,
        SchemaProvider::Agy => Provider::Agy,
    }
}

/// Format an elapsed duration in compact human units (`45s`, `18m`, `2h10m`).
pub fn format_age(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0s".to_string();
    }
    let total = secs.round() as u64;
    if total < 60 {
        format!("{total}s")
    } else if total < 3_600 {
        format!("{}m", (secs / 60.0).round() as u64)
    } else {
        let h = total / 3_600;
        let m = (total % 3_600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h{m}m")
        }
    }
}

fn collapse_one_line(raw: &str, max_chars: usize) -> String {
    let flat: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if flat.chars().count() <= max_chars {
        flat
    } else if max_chars <= 1 {
        "…".to_string()
    } else {
        let kept: String = flat.chars().take(max_chars - 1).collect();
        format!("{}…", kept.trim_end())
    }
}

fn short_worktree(worktree: &Path, repo: &Path) -> String {
    if let Ok(rel) = worktree.strip_prefix(repo) {
        let s = rel.to_string_lossy();
        if s.is_empty() {
            return ".".to_string();
        }
        return s.into_owned();
    }
    let parts: Vec<String> = worktree
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        worktree.to_string_lossy().into_owned()
    }
}

fn open_bridge_db_readonly(keep: &Path) -> Option<Connection> {
    let db_path = store::default_path(keep);
    if !db_path.is_file() {
        return None;
    }
    let parent = db_path.parent()?.canonicalize().ok()?;
    let canonical = parent.join(store::DB_FILE);
    let conn = Connection::open_with_flags(
        canonical,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()?;
    let _ = conn.busy_timeout(store::HOOK_BUSY);
    Some(conn)
}

fn lookup_session_provider(conn: &Connection, session: &str) -> Option<Provider> {
    if session.is_empty() {
        return None;
    }
    let raw: String = conn
        .query_row(
            "SELECT provider FROM bridge_sessions WHERE session = ?1",
            params![session],
            |r| r.get(0),
        )
        .optional()
        .ok()??;
    Provider::parse(&raw)
}

fn touched_files_for_run(conn: &Connection, run: &Run) -> Vec<String> {
    let Some(sid) = run.conversation.as_deref().filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let since = (run.created - 5.0).max(0.0);
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    if let Ok(mut stmt) = conn.prepare(
        "SELECT data, summary FROM bridge_items
         WHERE kind = 'file_changed'
           AND origin_session = ?1
           AND observed_at >= ?2
         ORDER BY seq DESC
         LIMIT 32",
    ) {
        if let Ok(rows) = stmt.query_map(params![sid, since], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for row in rows.flatten() {
                let (data_raw, summary) = row;
                let from_data = serde_json::from_str::<serde_json::Value>(&data_raw)
                    .ok()
                    .and_then(|v| v["path"].as_str().map(str::to_owned));
                let path = from_data.or_else(|| {
                    summary
                        .strip_prefix("Edited ")
                        .or_else(|| summary.strip_prefix("Wrote "))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                });
                if let Some(p) = path.filter(|s| !s.is_empty()) {
                    if seen.insert(p.clone()) {
                        out.push(p);
                    }
                }
            }
        }
    }

    if out.is_empty() {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT path FROM bridge_session_files
             WHERE session = ?1 AND edited_at >= ?2
             ORDER BY edited_at DESC
             LIMIT 32",
        ) {
            if let Ok(rows) = stmt.query_map(params![sid, since], |r| r.get::<_, String>(0)) {
                for p in rows.flatten() {
                    if !p.is_empty() && seen.insert(p.clone()) {
                        out.push(p);
                    }
                }
            }
        }
    }

    out
}

fn last_note_for_run(
    conn: Option<&Connection>,
    run: &Run,
    now: f64,
) -> Option<(String, Option<f64>)> {
    if let Some(conn) = conn {
        if !run.last_item.is_empty() {
            if let Ok(Some((summary, at))) = conn
                .query_row(
                    "SELECT summary, observed_at FROM bridge_items WHERE id = ?1",
                    params![&run.last_item],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
                )
                .optional()
            {
                let trimmed = summary.trim();
                if !trimmed.is_empty() {
                    return Some((trimmed.to_string(), Some((now - at).max(0.0))));
                }
            }
        }
        if let Some(sid) = run.conversation.as_deref().filter(|s| !s.is_empty()) {
            if let Ok(Some((summary, at))) = conn
                .query_row(
                    "SELECT summary, observed_at FROM bridge_items
                     WHERE origin_session = ?1
                       AND kind IN ('decision', 'ask', 'answer', 'blocker', 'waiting_on')
                     ORDER BY seq DESC
                     LIMIT 1",
                    params![sid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
                )
                .optional()
            {
                let trimmed = summary.trim();
                if !trimmed.is_empty() {
                    return Some((trimmed.to_string(), Some((now - at).max(0.0))));
                }
            }
        }
    }
    let detail = run.detail.trim();
    if !detail.is_empty() {
        Some((detail.to_string(), None))
    } else {
        None
    }
}

fn observed_state(run: &Run, live: bool) -> String {
    if matches!(run.state.as_str(), "running" | "waiting on lead")
        && !live
        && !run
            .supervisor
            .is_some_and(|(pid, start)| scope::is_agent_process_alive(pid, Some(start)))
    {
        "error".to_string()
    } else {
        run.state.clone()
    }
}

fn read_gate_live(cfg: &Config, keep: &Path, name: &str) -> GateInfo {
    let gate = cfg.gates.get(name);
    match gates::readings(cfg, keep, &[name.to_owned()], "fleet", "now") {
        Ok(mut readings) if !readings.is_empty() => {
            let r = readings.remove(0);
            let detail = match gate {
                Some(Gate::Reading { min_left_pct, .. }) if !r.message.contains("floor") => {
                    format!("{} (floor {:.0}%)", r.message, min_left_pct)
                }
                _ => r.message,
            };
            GateInfo {
                name: name.to_owned(),
                detail,
                blocked: r.blocked,
            }
        }
        _ => {
            let blocked = matches!(
                gate,
                Some(
                    Gate::Command {
                        on_unknown: Unknown::Block,
                        ..
                    } | Gate::Reading { .. }
                )
            );
            GateInfo {
                name: name.to_owned(),
                detail: "unknown".to_string(),
                blocked,
            }
        }
    }
}

/// Build `FleetSnapshotData` from on-disk config, runs, gates, and read-only `bridge.db`.
/// Injectable `is_alive` and `read_gate` allow deterministic tests over real disk fixtures.
#[allow(clippy::too_many_arguments)]
pub fn load_data_with<FAlive, FGate>(
    keep: &Path,
    repo: &Path,
    cfg: &Config,
    room: Option<&str>,
    lead_hint: Option<(Provider, &str)>,
    now: f64,
    is_alive: FAlive,
    read_gate: FGate,
) -> FleetSnapshotData
where
    FAlive: Fn(&Run) -> bool,
    FGate: Fn(&Config, &Path, &str) -> GateInfo,
{
    let conn = open_bridge_db_readonly(keep);
    let raw_runs = run_state::list(keep).unwrap_or_default();

    let mut lane_live: BTreeMap<String, usize> = BTreeMap::new();
    let mut lane_last_model: BTreeMap<String, String> = BTreeMap::new();
    let mut live_total = 0usize;
    let mut live_runs: Vec<RunInfo> = Vec::new();
    let mut recent_runs: Vec<RunInfo> = Vec::new();
    let mut fallback_lead: Option<LeadInfo> = None;

    for run in &raw_runs {
        if let Some(target_room) = room {
            if !run.room.is_empty() && run.room != target_room {
                continue;
            }
        }
        let live = is_alive(run);
        if live {
            live_total += 1;
            *lane_live.entry(run.lane.clone()).or_insert(0) += 1;
        }
        if !run.model.is_empty() {
            lane_last_model.insert(run.lane.clone(), run.model.clone());
        }
        if fallback_lead.is_none() || live {
            fallback_lead = Some(LeadInfo {
                provider: run.lead.provider,
                session: run.lead.session.clone(),
            });
        }

        let age_secs = (now - run.created).max(0.0);
        if !live && age_secs > RECENT_WINDOW_SECS {
            continue;
        }

        let files = conn
            .as_ref()
            .map(|c| touched_files_for_run(c, run))
            .unwrap_or_default();
        let last_note = last_note_for_run(conn.as_ref(), run, now);
        let info = RunInfo {
            id: run.id.clone(),
            label: run.label.clone(),
            lane: run.lane.clone(),
            provider: run.provider,
            model: run.model.clone(),
            state: observed_state(run, live),
            live,
            age_secs,
            worktree: short_worktree(&run.worktree, repo),
            files,
            last_note,
        };
        if live {
            live_runs.push(info);
        } else {
            recent_runs.push(info);
        }
    }

    // Newest first within live and recent buckets.
    live_runs.sort_by(|a, b| a.age_secs.total_cmp(&b.age_secs));
    recent_runs.sort_by(|a, b| a.age_secs.total_cmp(&b.age_secs));
    recent_runs.truncate(MAX_RECENT_RUNS);
    live_runs.extend(recent_runs);

    let mut gate_map: BTreeMap<String, GateInfo> = BTreeMap::new();
    for name in cfg.gates.keys() {
        gate_map.insert(name.clone(), read_gate(cfg, keep, name));
    }

    let lanes = cfg
        .lanes
        .iter()
        .map(|(name, lane)| {
            let model = match &lane.model {
                Model::Literal(s) => s.clone(),
                Model::Resolve { .. } => lane_last_model.get(name).cloned().unwrap_or_else(|| {
                    lane.effort
                        .as_deref()
                        .map_or_else(|| "auto".to_string(), |e| format!("auto({e})"))
                }),
            };
            let blocked_gates = lane
                .gates
                .iter()
                .filter(|g| gate_map.get(*g).is_some_and(|info| info.blocked))
                .cloned()
                .collect();
            LaneInfo {
                name: name.clone(),
                provider: schema_provider(&lane.provider),
                model,
                live: lane_live.get(name).copied().unwrap_or(0),
                max_live: lane.max_live,
                gates: lane.gates.clone(),
                blocked_gates,
            }
        })
        .collect();

    let lead = match lead_hint {
        Some((fallback_provider, session)) if !session.is_empty() => {
            let provider = conn
                .as_ref()
                .and_then(|c| lookup_session_provider(c, session))
                .unwrap_or(fallback_provider);
            Some(LeadInfo {
                provider,
                session: session.to_string(),
            })
        }
        _ => fallback_lead,
    };

    FleetSnapshotData {
        lead,
        live_total,
        max_live_runs: cfg.safety.max_live_runs,
        lanes,
        gates: gate_map.into_values().collect(),
        runs: live_runs,
    }
}

fn format_run_line(run: &RunInfo) -> String {
    let tag = if run.live { "LIVE" } else { "recent" };
    let short_id = item::short_sid(&run.id);
    let label = if run.label.is_empty() {
        short_id.as_str()
    } else {
        run.label.as_str()
    };
    let files = if run.files.is_empty() {
        "none".to_string()
    } else {
        let shown: Vec<&str> = run
            .files
            .iter()
            .take(MAX_FILES_PER_RUN)
            .map(String::as_str)
            .collect();
        if run.files.len() > MAX_FILES_PER_RUN {
            format!(
                "{} (+{} more)",
                shown.join(", "),
                run.files.len() - MAX_FILES_PER_RUN
            )
        } else {
            shown.join(", ")
        }
    };
    let note = match &run.last_note {
        Some((text, Some(age))) => format!(
            " last_note=\"{}\" ({} ago)",
            collapse_one_line(text, MAX_NOTE_CHARS),
            format_age(*age)
        ),
        Some((text, None)) => format!(" last_note=\"{}\"", collapse_one_line(text, MAX_NOTE_CHARS)),
        None => String::new(),
    };
    format!(
        "- {tag} {} label={label} id={short_id} ({}/{}) state={} age={} wt={} files=[{files}]{note}",
        run.lane,
        run.provider.as_str(),
        run.model,
        run.state,
        format_age(run.age_secs),
        run.worktree,
    )
}

fn cap_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    if max_chars <= 1 {
        return "…".to_string();
    }
    let kept: String = text.chars().take(max_chars - 1).collect();
    format!("{}…", kept.trim_end())
}

/// Render a compact plain-text fleet snapshot, scrub it through the shared
/// bridge sanitizer, and enforce `max_chars`. Returns `None` if sanitization
/// fails closed (e.g., `CSR_NO_SECRET_SCRUB=1`).
pub fn render_snapshot(data: &FleetSnapshotData, max_chars: usize) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    if let Some(lead) = &data.lead {
        lines.push(format!("Lead: {} {}", lead.provider.as_str(), lead.session));
    }

    let global_cap = if data.max_live_runs > 0 && data.live_total >= data.max_live_runs {
        ", AT GLOBAL CAP"
    } else {
        ""
    };
    lines.push(format!(
        "Lanes (live {}/{}{global_cap}):",
        data.live_total, data.max_live_runs
    ));
    if data.lanes.is_empty() {
        lines.push("- (none)".to_string());
    } else {
        for lane in &data.lanes {
            let full = if lane.max_live == 0 || lane.live >= lane.max_live {
                " FULL"
            } else {
                ""
            };
            let gate_tag = if !lane.blocked_gates.is_empty() {
                format!(" [BLOCKED: {}]", lane.blocked_gates.join(", "))
            } else if lane.gates.is_empty() {
                String::new()
            } else {
                format!(" [gates: {}]", lane.gates.join(", "))
            };
            lines.push(format!(
                "- {} ({}, model={}): {}/{} live{full}{gate_tag}",
                lane.name,
                lane.provider.as_str(),
                lane.model,
                lane.live,
                lane.max_live,
            ));
        }
    }

    if !data.gates.is_empty() {
        lines.push("Gates:".to_string());
        for gate in &data.gates {
            let status = if gate.blocked { "BLOCKED" } else { "OK" };
            lines.push(format!(
                "- {}: {} [{status}]",
                gate.name,
                collapse_one_line(&gate.detail, 120)
            ));
        }
    }

    lines.push("Runs:".to_string());
    if data.runs.is_empty() {
        lines.push("- (none)".to_string());
    } else {
        // Always add live runs first; append recent runs only while under budget.
        let mut current_len: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
        let mut included = 0usize;
        for run in &data.runs {
            let line = format_run_line(run);
            let add = line.chars().count() + 1;
            if !run.live && current_len + add > max_chars {
                continue;
            }
            lines.push(line);
            current_len += add;
            included += 1;
        }
        if included == 0 {
            lines.push("- (none)".to_string());
        }
    }

    let raw = lines.join("\n");
    let (cleaned, _) = sanitize::sanitize_body(&raw, false).ok()?;
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cap_chars(trimmed, max_chars))
}

/// Build the read-only fleet snapshot for `session` working in `cwd`, or `None`
/// when the bridge is off, unconfigured, outside a git repo, or scrubbing fails.
pub fn snapshot_for_session(
    keep: &Path,
    cwd: &Path,
    session: &str,
    fallback_provider: Provider,
    now: f64,
) -> Option<String> {
    if !scope::is_enabled(keep) {
        return None;
    }
    let repo = config::repo_root(cwd).ok()?;
    let cfg = config::load(keep, &repo).ok()?.config;
    let room = scope::resolve_room(cwd, Instant::now() + ROOM_BUDGET).map(|(r, _)| r);
    let data = load_data_with(
        keep,
        &repo,
        &cfg,
        room.as_deref(),
        (!session.is_empty()).then_some((fallback_provider, session)),
        now,
        run_state::alive,
        read_gate_live,
    );
    render_snapshot(&data, SNAPSHOT_MAX_CHARS)
}

#[cfg(test)]
#[path = "fleet_tests.rs"]
mod tests;
