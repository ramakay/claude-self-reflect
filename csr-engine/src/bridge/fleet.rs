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
    routing,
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

/// Total time budget across all read-only `bridge.db` queries in one snapshot.
const DB_TOTAL_BUDGET: Duration = Duration::from_millis(100);

/// Per-step SQLite busy wait (clamped to remaining `DB_TOTAL_BUDGET`).
const DB_QUERY_BUSY: Duration = Duration::from_millis(10);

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
    pub routing_lines: Vec<String>,
}

pub(super) fn schema_provider(p: &SchemaProvider) -> Provider {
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

fn scrub_text(raw: &str) -> Option<String> {
    sanitize::sanitize_body(raw, false)
        .ok()
        .map(|(cleaned, _)| cleaned)
}

pub(super) fn open_bridge_db_readonly(keep: &Path) -> Option<Connection> {
    let db_path = store::default_path(keep);
    if !std::fs::symlink_metadata(&db_path)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    let parent = db_path.parent()?.canonicalize().ok()?;
    let canonical = parent.join(store::DB_FILE);
    if !std::fs::symlink_metadata(&canonical)
        .ok()?
        .file_type()
        .is_file()
    {
        return None;
    }
    // Always open with normal SQLite read locking so concurrent writers and
    // WAL checkpoints stay consistent (never use `immutable=1`).
    Connection::open_with_flags(
        &canonical,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .ok()
}

pub(super) struct DbBudget<'a> {
    conn: &'a mut Connection,
    deadline: Instant,
    tripped: bool,
}

impl<'a> DbBudget<'a> {
    pub(super) fn new(conn: &'a mut Connection, budget: Duration) -> Self {
        let deadline = Instant::now() + budget;
        // Enforce the total deadline inside SQLite's bytecode VM so a slow
        // unlocked scan is interrupted cleanly even without lock contention.
        let _ = conn.progress_handler(1_000, Some(move || Instant::now() >= deadline));
        Self {
            conn,
            deadline,
            tripped: false,
        }
    }

    pub(super) fn connection(&mut self) -> Option<&Connection> {
        self.prepare().then_some(&*self.conn)
    }

    fn prepare(&mut self) -> bool {
        if self.tripped {
            return false;
        }
        let Some(rem) = self.deadline.checked_duration_since(Instant::now()) else {
            self.tripped = true;
            return false;
        };
        if rem.is_zero() {
            self.tripped = true;
            return false;
        }
        let _ = self.conn.busy_timeout(rem.min(DB_QUERY_BUSY));
        true
    }

    fn note_error(&mut self, err: &rusqlite::Error) {
        let stop = matches!(
            err,
            rusqlite::Error::SqliteFailure(f, _)
                if matches!(
                    f.code,
                    rusqlite::ErrorCode::DatabaseBusy
                        | rusqlite::ErrorCode::DatabaseLocked
                        | rusqlite::ErrorCode::OperationInterrupted
                )
        );
        if stop || Instant::now() >= self.deadline {
            self.tripped = true;
        }
    }
}

impl Drop for DbBudget<'_> {
    fn drop(&mut self) {
        let _ = self.conn.progress_handler(0, None::<fn() -> bool>);
    }
}

fn lookup_session_provider(db: &mut DbBudget<'_>, session: &str) -> Option<Provider> {
    if session.is_empty() || !db.prepare() {
        return None;
    }
    match db
        .conn
        .query_row(
            "SELECT provider FROM bridge_sessions WHERE session = ?1",
            params![session],
            |r| r.get::<_, String>(0),
        )
        .optional()
    {
        Ok(Some(raw)) => Provider::parse(&raw),
        Ok(None) => None,
        Err(e) => {
            db.note_error(&e);
            None
        }
    }
}

fn touched_files_for_run(
    db: &mut DbBudget<'_>,
    run: &Run,
    room: &str,
    viewer: &str,
) -> Vec<String> {
    let Some(sid) = run.conversation.as_deref().filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let since = (run.created - 5.0).max(0.0);
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    if db.prepare() {
        let res: rusqlite::Result<()> = (|| {
            let mut stmt = db.conn.prepare(
                "SELECT data, summary FROM bridge_items
                 WHERE kind = 'file_changed'
                   AND origin_session = ?1
                   AND room = ?2
                   AND observed_at >= ?3
                   AND (
                       to_session IS NULL
                       OR (?4 != '' AND (to_session = ?4 OR origin_session = ?4))
                   )
                 ORDER BY seq DESC
                 LIMIT 32",
            )?;
            let rows = stmt.query_map(params![sid, room, since, viewer], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (data_raw, summary) = row?;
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
            Ok(())
        })();
        if let Err(e) = res {
            db.note_error(&e);
        }
    }

    if out.is_empty() && db.prepare() {
        let res: rusqlite::Result<()> = (|| {
            let mut stmt = db.conn.prepare(
                "SELECT path FROM bridge_session_files
                 WHERE session = ?1 AND edited_at >= ?2
                 ORDER BY edited_at DESC
                 LIMIT 32",
            )?;
            let rows = stmt.query_map(params![sid, since], |r| r.get::<_, String>(0))?;
            for row in rows {
                let p = row?;
                if !p.is_empty() && seen.insert(p.clone()) {
                    out.push(p);
                }
            }
            Ok(())
        })();
        if let Err(e) = res {
            db.note_error(&e);
        }
    }

    out
}

fn last_note_for_run(
    db: Option<&mut DbBudget<'_>>,
    run: &Run,
    room: &str,
    viewer: &str,
    now: f64,
) -> Option<(String, Option<f64>)> {
    if let Some(db) = db {
        if !run.last_item.is_empty() && db.prepare() {
            match db
                .conn
                .query_row(
                    "SELECT summary, observed_at FROM bridge_items
                     WHERE id = ?1
                       AND room = ?2
                       AND (
                           to_session IS NULL
                           OR (?3 != '' AND (to_session = ?3 OR origin_session = ?3))
                       )",
                    params![&run.last_item, room, viewer],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
                )
                .optional()
            {
                Ok(Some((summary, at))) => {
                    let trimmed = summary.trim();
                    if !trimmed.is_empty() {
                        return Some((trimmed.to_string(), Some((now - at).max(0.0))));
                    }
                }
                Ok(None) => {}
                Err(e) => db.note_error(&e),
            }
        }
        if let Some(sid) = run.conversation.as_deref().filter(|s| !s.is_empty()) {
            if db.prepare() {
                match db
                    .conn
                    .query_row(
                        "SELECT summary, observed_at FROM bridge_items
                         WHERE origin_session = ?1
                           AND room = ?2
                           AND kind IN ('decision', 'ask', 'answer', 'blocker', 'waiting_on')
                           AND (
                               to_session IS NULL
                               OR (?3 != '' AND (to_session = ?3 OR origin_session = ?3))
                           )
                         ORDER BY seq DESC
                         LIMIT 1",
                        params![sid, room, viewer],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
                    )
                    .optional()
                {
                    Ok(Some((summary, at))) => {
                        let trimmed = summary.trim();
                        if !trimmed.is_empty() {
                            return Some((trimmed.to_string(), Some((now - at).max(0.0))));
                        }
                    }
                    Ok(None) => {}
                    Err(e) => db.note_error(&e),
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

fn tz_offset_secs(tz: &str) -> Option<i64> {
    match tz {
        "UTC" | "GMT" | "Z" => Some(0),
        "PST" => Some(-8 * 3600),
        "PDT" | "MST" => Some(-7 * 3600),
        "MDT" | "CST" => Some(-6 * 3600),
        "CDT" | "EST" => Some(-5 * 3600),
        "EDT" => Some(-4 * 3600),
        _ => {
            let (sign, rest) = if let Some(r) = tz.strip_prefix('+') {
                (1i64, r)
            } else {
                let r = tz.strip_prefix('-')?;
                (-1i64, r)
            };
            let digits: String = rest.chars().filter(|c| *c != ':').collect();
            if digits.len() != 4 {
                return None;
            }
            let hours: i64 = digits[..2].parse().ok()?;
            let mins: i64 = digits[2..].parse().ok()?;
            Some(sign * (hours * 3600 + mins * 60))
        }
    }
}

pub(crate) fn parse_reading_at(at: &str) -> Option<i64> {
    let trimmed = at.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp());
    }
    if let Some((dt_part, tz_part)) = trimmed.rsplit_once(' ') {
        if let (Ok(naive), Some(offset)) = (
            chrono::NaiveDateTime::parse_from_str(dt_part.trim(), "%Y-%m-%d %H:%M:%S"),
            tz_offset_secs(tz_part.trim()),
        ) {
            return Some(naive.and_utc().timestamp() - offset);
        }
    }
    chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%d %H:%M:%S")
        .ok()
        .map(|naive| naive.and_utc().timestamp())
}

pub(crate) fn latest_stored_reading<'a>(
    room_runs: &[&'a Run],
    name: &str,
) -> Option<&'a gates::Reading> {
    let mut best = None;
    for run in room_runs {
        let created_ms = (run.created * 1_000.0).round() as i64;
        for (phase_rank, list) in [(0u8, &run.before), (1u8, &run.after)] {
            for (idx, r) in list.iter().enumerate() {
                if r.name != name {
                    continue;
                }
                let key = (parse_reading_at(&r.at), created_ms, phase_rank, idx);
                if best.as_ref().is_none_or(|(best_key, _)| key > *best_key) {
                    best = Some((key, r));
                }
            }
        }
    }
    best.map(|(_, r)| r)
}

fn read_gate_readonly(cfg: &Config, keep: &Path, name: &str, room_runs: &[&Run]) -> GateInfo {
    match cfg.gates.get(name) {
        Some(Gate::Command { on_unknown, .. }) => {
            // Never execute an owner command gate during a snapshot: read the
            // latest stored reading from this room's runs, or report unknown.
            if let Some(r) = latest_stored_reading(room_runs, name) {
                let detail = if r.at.is_empty() {
                    r.message.clone()
                } else {
                    format!("{} (at {})", r.message, r.at)
                };
                GateInfo {
                    name: name.to_owned(),
                    detail,
                    blocked: r.blocked,
                }
            } else {
                GateInfo {
                    name: name.to_owned(),
                    detail: "unknown".to_string(),
                    blocked: *on_unknown == Unknown::Block,
                }
            }
        }
        Some(Gate::Reading { min_left_pct, .. }) => {
            match gates::readings(cfg, keep, &[name.to_owned()], "fleet", "now") {
                Ok(mut readings) if !readings.is_empty() => {
                    let r = readings.remove(0);
                    let detail = if !r.message.contains("floor") {
                        format!("{} (floor {:.0}%)", r.message, min_left_pct)
                    } else {
                        r.message
                    };
                    GateInfo {
                        name: name.to_owned(),
                        detail,
                        blocked: r.blocked,
                    }
                }
                _ => GateInfo {
                    name: name.to_owned(),
                    detail: "unknown".to_string(),
                    blocked: true,
                },
            }
        }
        Some(Gate::BuilderFree { .. } | Gate::Credit { .. }) => {
            match gates::readings(cfg, keep, &[name.to_owned()], "fleet", "now") {
                Ok(mut readings) if !readings.is_empty() => {
                    let r = readings.remove(0);
                    GateInfo {
                        name: name.to_owned(),
                        detail: r.message,
                        blocked: r.blocked,
                    }
                }
                _ => GateInfo {
                    name: name.to_owned(),
                    detail: "unknown".to_string(),
                    blocked: true,
                },
            }
        }
        None => GateInfo {
            name: name.to_owned(),
            detail: "unknown".to_string(),
            blocked: true,
        },
    }
}

/// Build scrubbed `FleetSnapshotData` from on-disk config, runs, gates, and
/// read-only `bridge.db`. Returns `None` if `room` is empty or scrubbing fails
/// closed (e.g., `CSR_NO_SECRET_SCRUB=1`). Injectable `is_alive` and `read_gate`
/// allow deterministic tests over real disk fixtures.
#[allow(clippy::too_many_arguments)]
pub fn load_data_with<FAlive, FGate>(
    keep: &Path,
    repo: &Path,
    cfg: &Config,
    room: &str,
    lead_hint: Option<(Provider, &str)>,
    now: f64,
    is_alive: FAlive,
    read_gate: FGate,
) -> Option<FleetSnapshotData>
where
    FAlive: Fn(&Run) -> bool,
    FGate: Fn(&Config, &Path, &str, &[&Run]) -> GateInfo,
{
    if room.trim().is_empty() {
        return None;
    }
    // Fail closed immediately when scrubbing is disabled, even if there are no runs or gates.
    scrub_text("")?;

    let raw_runs = run_state::list(keep).unwrap_or_default();

    let mut lane_live: BTreeMap<String, usize> = BTreeMap::new();
    let mut lane_last_model: BTreeMap<String, String> = BTreeMap::new();
    let mut live_total = 0usize;
    let mut room_runs: Vec<&Run> = Vec::new();
    let mut live_runs = Vec::new();
    let mut live_entries: Vec<(&Run, f64)> = Vec::new();
    let mut recent_entries: Vec<(&Run, f64)> = Vec::new();
    let mut fallback_lead: Option<LeadInfo> = None;

    // Pass 1: count whole-registry capacity (matching `launch.rs`) and select
    // room-scoped runs before opening `bridge.db`.
    for run in &raw_runs {
        let live = is_alive(run);
        if live {
            live_runs.push(run);
            live_total += 1;
            *lane_live.entry(run.lane.clone()).or_insert(0) += 1;
        }
        if run.room != room {
            continue;
        }
        room_runs.push(run);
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
        if live {
            live_entries.push((run, age_secs));
        } else {
            recent_entries.push((run, age_secs));
        }
    }

    // Newest first for stored gate lookup and rendered run lists. Truncate
    // recent runs before touching SQLite so busy waits stay bounded.
    room_runs.sort_by(|a, b| b.created.total_cmp(&a.created));
    live_entries.sort_by(|a, b| a.1.total_cmp(&b.1));
    recent_entries.sort_by(|a, b| a.1.total_cmp(&b.1));
    recent_entries.truncate(MAX_RECENT_RUNS);

    let mut conn = open_bridge_db_readonly(keep);
    let mut db_budget = conn.as_mut().map(|c| DbBudget::new(c, DB_TOTAL_BUDGET));
    let viewer = lead_hint.map(|(_, s)| s).unwrap_or("");

    let lead = match lead_hint {
        Some((fallback_provider, session)) if !session.is_empty() => {
            let provider = db_budget
                .as_mut()
                .and_then(|db| lookup_session_provider(db, session))
                .unwrap_or(fallback_provider);
            Some(LeadInfo {
                provider,
                session: scrub_text(session)?,
            })
        }
        _ => match fallback_lead {
            Some(l) => Some(LeadInfo {
                provider: l.provider,
                session: scrub_text(&l.session)?,
            }),
            None => None,
        },
    };

    let mut runs: Vec<RunInfo> = Vec::with_capacity(live_entries.len() + recent_entries.len());
    for (run, age_secs, live) in live_entries
        .into_iter()
        .map(|(r, a)| (r, a, true))
        .chain(recent_entries.into_iter().map(|(r, a)| (r, a, false)))
    {
        let raw_files = db_budget
            .as_mut()
            .map(|db| touched_files_for_run(db, run, room, viewer))
            .unwrap_or_default();
        let mut files = Vec::with_capacity(raw_files.len());
        for f in raw_files {
            files.push(scrub_text(&f)?);
        }
        let raw_note = last_note_for_run(db_budget.as_mut(), run, room, viewer, now);
        let last_note = match raw_note {
            Some((text, age)) => {
                let cleaned = scrub_text(&text)?;
                let trimmed = cleaned.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some((trimmed.to_string(), age))
                }
            }
            None => None,
        };
        let id = match uuid::Uuid::parse_str(&run.id) {
            Ok(u) => u.to_string(),
            Err(_) => {
                let _ = scrub_text(&run.id)?;
                "invalid".to_string()
            }
        };
        let scrubbed_wt = scrub_text(&run.worktree.to_string_lossy())?;
        let worktree = short_worktree(Path::new(&scrubbed_wt), repo);
        runs.push(RunInfo {
            id,
            label: scrub_text(&run.label)?,
            lane: scrub_text(&run.lane)?,
            provider: run.provider,
            model: scrub_text(&run.model)?,
            state: scrub_text(&observed_state(run, live))?,
            live,
            age_secs,
            worktree,
            files,
            last_note,
        });
    }

    // Give the existing overlap evidence first use of the shared SQLite budget.
    let routing = db_budget.as_mut().and_then(|db| {
        routing::Inputs {
            keep,
            cfg,
            room,
            viewer,
            room_runs: &room_runs,
            live_runs: &live_runs,
            codex_week: None,
            now,
        }
        .read(db)
    });
    let routing_lines = match routing {
        Some(mut routing) => {
            if let Some(label) = &mut routing.next_label {
                *label = collapse_one_line(&scrub_text(label)?, 80);
            }
            routing
                .prompt_lines()
                .map(|line| Some(collapse_one_line(&scrub_text(&line)?, 180)))
                .collect::<Option<Vec<_>>>()?
        }
        None => vec![],
    };

    let mut gate_map: BTreeMap<String, GateInfo> = BTreeMap::new();
    for name in cfg.gates.keys() {
        let mut info = read_gate(cfg, keep, name, &room_runs);
        info.name = scrub_text(&info.name)?;
        info.detail = scrub_text(&info.detail)?;
        gate_map.insert(name.clone(), info);
    }

    let mut lanes = Vec::with_capacity(cfg.lanes.len());
    for (name, lane) in &cfg.lanes {
        let model = match &lane.model {
            Model::Literal(s) => super::api_lane::literal_model(lane, s),
            Model::Resolve { .. } => lane_last_model.get(name).cloned().unwrap_or_else(|| {
                lane.effort
                    .as_deref()
                    .map_or_else(|| "auto".to_string(), |e| format!("auto({e})"))
            }),
        };
        let mut gates = Vec::with_capacity(lane.gates.len());
        let mut blocked_gates = Vec::new();
        for g in &lane.gates {
            let cleaned_g = scrub_text(g)?;
            if gate_map.get(g).is_some_and(|info| info.blocked) {
                blocked_gates.push(cleaned_g.clone());
            }
            gates.push(cleaned_g);
        }
        lanes.push(LaneInfo {
            name: scrub_text(name)?,
            provider: schema_provider(&lane.provider),
            model: scrub_text(&model)?,
            live: lane_live.get(name).copied().unwrap_or(0),
            max_live: lane.max_live,
            gates,
            blocked_gates,
        });
    }

    Some(FleetSnapshotData {
        lead,
        live_total,
        max_live_runs: cfg.safety.max_live_runs,
        lanes,
        gates: gate_map.into_values().collect(),
        runs,
        routing_lines,
    })
}

fn format_run_line(run: &RunInfo) -> Option<String> {
    let tag = if run.live { "LIVE" } else { "recent" };
    let short_id = match uuid::Uuid::parse_str(&run.id) {
        Ok(u) => item::short_sid(&u.to_string()),
        Err(_) => {
            let _ = scrub_text(&run.id)?;
            "invalid".to_string()
        }
    };
    let label_src = if run.label.is_empty() {
        short_id.as_str()
    } else {
        run.label.as_str()
    };
    let label = scrub_text(label_src)?;
    let lane = scrub_text(&run.lane)?;
    let model = scrub_text(&run.model)?;
    let state = scrub_text(&run.state)?;
    let worktree = scrub_text(&run.worktree)?;
    let files = if run.files.is_empty() {
        "none".to_string()
    } else {
        let mut shown = Vec::with_capacity(run.files.len().min(MAX_FILES_PER_RUN));
        for f in run.files.iter().take(MAX_FILES_PER_RUN) {
            shown.push(scrub_text(f)?);
        }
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
        Some((text, Some(age))) => {
            let scrubbed = scrub_text(text)?;
            let flat = collapse_one_line(&scrubbed, MAX_NOTE_CHARS);
            if flat.is_empty() {
                String::new()
            } else {
                format!(" last_note=\"{flat}\" ({} ago)", format_age(*age))
            }
        }
        Some((text, None)) => {
            let scrubbed = scrub_text(text)?;
            let flat = collapse_one_line(&scrubbed, MAX_NOTE_CHARS);
            if flat.is_empty() {
                String::new()
            } else {
                format!(" last_note=\"{flat}\"")
            }
        }
        None => String::new(),
    };
    Some(format!(
        "- {tag} {lane} label={label} id={short_id} ({}/{model}) state={state} age={} wt={worktree} files=[{files}]{note}",
        run.provider.as_str(),
        format_age(run.age_secs),
    ))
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

/// Render a compact plain-text fleet snapshot, scrubbing every field BEFORE any
/// per-field cap or truncation and running a final pass through the shared
/// fail-closed bridge sanitizer before enforcing `max_chars`. Returns `None` if
/// sanitization fails closed (e.g., `CSR_NO_SECRET_SCRUB=1`).
pub fn render_snapshot(data: &FleetSnapshotData, max_chars: usize) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    if let Some(lead) = &data.lead {
        let session = scrub_text(&lead.session)?;
        lines.push(format!("Lead: {} {session}", lead.provider.as_str()));
    }
    if !data.routing_lines.is_empty() {
        lines.push("Routing:".to_string());
        for line in &data.routing_lines {
            lines.push(format!("- {}", collapse_one_line(&scrub_text(line)?, 180)));
        }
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
                scrub_text(&lane.name)?,
                lane.provider.as_str(),
                scrub_text(&lane.model)?,
                lane.live,
                lane.max_live,
            ));
        }
    }

    if !data.gates.is_empty() {
        lines.push("Gates:".to_string());
        for gate in &data.gates {
            let status = if gate.blocked { "BLOCKED" } else { "OK" };
            let detail = scrub_text(&gate.detail)?;
            lines.push(format!(
                "- {}: {} [{status}]",
                scrub_text(&gate.name)?,
                collapse_one_line(&detail, 120)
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
            let line = format_run_line(run)?;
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
    let cleaned = scrub_text(&raw)?;
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(cap_chars(trimmed, max_chars))
}

fn snapshot_for_session_with_room<FRoom>(
    keep: &Path,
    cwd: &Path,
    session: &str,
    fallback_provider: Provider,
    now: f64,
    resolve_room: FRoom,
) -> Option<String>
where
    FRoom: FnOnce(&Path) -> Option<String>,
{
    if !scope::is_enabled(keep) {
        return None;
    }
    let repo = config::repo_root(cwd).ok()?;
    let cfg = config::load(keep, &repo).ok()?.config;
    let room = resolve_room(cwd)?;
    let data = load_data_with(
        keep,
        &repo,
        &cfg,
        &room,
        (!session.is_empty()).then_some((fallback_provider, session)),
        now,
        run_state::alive,
        read_gate_readonly,
    )?;
    render_snapshot(&data, SNAPSHOT_MAX_CHARS)
}

/// Build the read-only fleet snapshot for `session` working in `cwd`, or `None`
/// when the bridge is off, unconfigured, room resolution fails, or scrubbing fails.
pub fn snapshot_for_session(
    keep: &Path,
    cwd: &Path,
    session: &str,
    fallback_provider: Provider,
    now: f64,
) -> Option<String> {
    snapshot_for_session_with_room(keep, cwd, session, fallback_provider, now, |c| {
        scope::resolve_room(c, Instant::now() + ROOM_BUDGET).map(|(r, _)| r)
    })
}

#[cfg(test)]
#[path = "fleet_tests.rs"]
mod tests;
