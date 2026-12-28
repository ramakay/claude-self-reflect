//! Read-only, newest-first room signal feed (`csr-engine companion bridge feed`).
//!
//! Shows a room header (team with full session IDs, live runs, unified left-only meters),
//! signal rows (`decision`, `task`, `ask`, `answer`, `blocker`, `waiting_on`, lead changes,
//! and run state changes), per-session folded `file_changed`/`context_state` activity, and
//! an ask-to-answer latency footer. Never enrolls or stamps presence.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Instant, UNIX_EPOCH};

use anyhow::{bail, ensure, Result};
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, TimeZone, Utc};
use rusqlite::{params, Connection};
use serde::Serialize;
use serde_json::Value;

use super::{
    duck_verdict,
    fleet::format_age,
    item::Provider,
    lead::{self, report::clean},
    run_state::{self, Run},
    scope,
    store::{self, BridgeStore},
    team::{self, TeamMember, Titles},
};

const SIGNAL_KINDS: [&str; 6] = ["decision", "task", "ask", "answer", "blocker", "waiting_on"];
const FOLDED_MAX_LINES: usize = 8;
const ASK_OWED_WINDOW_SECS: f64 = 24.0 * 3600.0;
const PARENT_KINDS_SQL: &str =
    "SELECT id, kind FROM bridge_items WHERE id IN (SELECT value FROM json_each(?1))";

const UNKNOWN_METERS: &str =
    "Left: Claude plan ? · agy Claude/GPT ? · agy Gemini ? · Codex ? · API ?";

#[derive(Debug, Clone, Copy)]
pub struct FeedOptions {
    pub limit: usize,
    pub since_mins: Option<f64>,
}

impl Default for FeedOptions {
    fn default() -> Self {
        Self {
            limit: 30,
            since_mins: None,
        }
    }
}

/// One row of the room signal feed. Every JSON key is always present.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FeedRow {
    pub at: String,
    pub who: String,
    pub vendor: String,
    pub model: String,
    pub role: String,
    pub kind: String,
    pub summary: String,
    pub thread: Option<String>,
    pub proof: Option<String>,
    pub state: Option<String>,
    pub latency_secs: Option<f64>,
    #[serde(skip)]
    pub at_secs: f64,
    #[serde(skip)]
    pub sort_seq: i64,
    #[serde(skip)]
    pub ask_age_secs: Option<f64>,
    #[serde(skip)]
    pub answer_id: Option<String>,
    #[serde(skip)]
    pub session: Option<String>,
    #[serde(skip)]
    pub recipient: Option<String>,
    #[serde(skip)]
    pub item_id: Option<String>,
    #[serde(skip)]
    pub agent_name: Option<String>,
    #[serde(skip)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoldedActivity {
    pub who: String,
    pub vendor: String,
    pub files_edited: usize,
    pub ctx_updates: usize,
    pub first_at: f64,
    pub last_at: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AskStats {
    pub answered_count: usize,
    pub median_secs: Option<f64>,
    pub worst_secs: Option<f64>,
    pub owed_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveRunSummary {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub lane: String,
    pub state: String,
}

#[derive(Debug, Clone)]
pub struct RoomFeed {
    pub room: String,
    pub read_at: f64,
    pub since_mins: Option<f64>,
    pub team: Vec<TeamMember>,
    pub live_runs: Vec<LiveRunSummary>,
    pub meters: String,
    pub rows: Vec<FeedRow>,
    pub total_rows: usize,
    pub folded: Vec<FoldedActivity>,
    pub ask_stats: AskStats,
}

#[derive(Clone, Debug)]
struct SessionMeta {
    who: String,
    vendor: String,
    model: String,
    role: String,
}

struct PendingRow {
    session: Option<String>,
    recipient: Option<String>,
    item_id: Option<String>,
    agent_name: Option<String>,
    agent_id: Option<String>,
    provider_raw: String,
    who_override: Option<String>,
    model_override: Option<String>,
    role_override: Option<String>,
    kind: String,
    summary_raw: String,
    thread_raw: Option<String>,
    proof_raw: Option<String>,
    state_raw: Option<String>,
    latency_secs: Option<f64>,
    at_secs: f64,
    sort_seq: i64,
    ask_age_secs: Option<f64>,
    answer_id: Option<String>,
}

struct AnswerRef {
    id: String,
    observed_at: f64,
}

fn nth_sunday_day(year: i32, month: u32, nth: u32) -> Option<u32> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let offset = (7 - first.weekday().num_days_from_sunday()) % 7;
    Some(1 + offset + (nth - 1) * 7)
}

fn pacific_offset_at(ts: i64) -> (FixedOffset, &'static str) {
    let utc = DateTime::<Utc>::from_timestamp(ts, 0).unwrap_or_else(|| {
        DateTime::<Utc>::from_timestamp(0, 0).expect("unix epoch is always valid")
    });
    let year = utc.year();
    let dst_start = nth_sunday_day(year, 3, 2)
        .and_then(|d| NaiveDate::from_ymd_opt(year, 3, d))
        .and_then(|d| d.and_hms_opt(10, 0, 0))
        .map(|dt| dt.and_utc().timestamp());
    let dst_end = nth_sunday_day(year, 11, 1)
        .and_then(|d| NaiveDate::from_ymd_opt(year, 11, d))
        .and_then(|d| d.and_hms_opt(9, 0, 0))
        .map(|dt| dt.and_utc().timestamp());
    let is_pdt = match (dst_start, dst_end) {
        (Some(start), Some(end)) => ts >= start && ts < end,
        _ => false,
    };
    if is_pdt {
        (
            FixedOffset::west_opt(7 * 3600).expect("valid PDT offset"),
            "PDT",
        )
    } else {
        (
            FixedOffset::west_opt(8 * 3600).expect("valid PST offset"),
            "PST",
        )
    }
}

fn pacific_dt(at: f64) -> (DateTime<FixedOffset>, &'static str) {
    let secs = if at.is_finite() { at as i64 } else { 0 };
    let (offset, abbr) = pacific_offset_at(secs);
    let dt = offset
        .timestamp_opt(secs, 0)
        .single()
        .unwrap_or_else(|| offset.timestamp_opt(0, 0).unwrap());
    (dt, abbr)
}

pub(crate) fn pacific_full(at: f64) -> String {
    let (dt, abbr) = pacific_dt(at);
    format!("{} {abbr}", dt.format("%Y-%m-%d %H:%M:%S"))
}

fn pacific_row(at: f64, now: f64) -> String {
    let (dt, abbr) = pacific_dt(at);
    let (now_dt, _) = pacific_dt(now);
    if dt.date_naive() == now_dt.date_naive() {
        format!("{} {abbr}", dt.format("%H:%M:%S"))
    } else {
        format!("{} {abbr}", dt.format("%m-%d %H:%M:%S"))
    }
}

fn pacific_hm(at: f64) -> String {
    let (dt, _) = pacific_dt(at);
    dt.format("%H:%M").to_string()
}

struct RawItem {
    seq: i64,
    id: String,
    origin_session: String,
    origin_provider: String,
    kind: String,
    summary: String,
    data: Value,
    caused_by: Option<String>,
    to_session: Option<String>,
    observed_at: f64,
}

impl RawItem {
    fn addressed_ask(&self) -> bool {
        self.kind == "ask" && (self.to_session.is_some() || self.data["to_role"] == "lead")
    }
}

fn json_str_raw<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| {
        v.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn file_mtime_secs(path: &Path) -> Option<f64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs_f64())
}

fn median(vals: &[f64]) -> Option<f64> {
    let mut clean_vals: Vec<f64> = vals
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .collect();
    if clean_vals.is_empty() {
        return None;
    }
    clean_vals.sort_by(f64::total_cmp);
    let mid = clean_vals.len() / 2;
    Some(if clean_vals.len() % 2 == 1 {
        clean_vals[mid]
    } else {
        (clean_vals[mid - 1] + clean_vals[mid]) / 2.0
    })
}

fn format_duration_secs(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "--".into();
    }
    if secs < 60.0 {
        format!("{}s", secs.round() as u64)
    } else {
        format_age(secs)
    }
}

fn resolve_session_meta(
    keep: &Path,
    cache: &mut HashMap<String, SessionMeta>,
    db_models: &HashMap<String, String>,
    session: &str,
    provider_raw: &str,
) -> SessionMeta {
    if let Some(meta) = cache.get(session) {
        return meta.clone();
    }
    let provider = Provider::parse(provider_raw).unwrap_or(Provider::Claude);
    let (raw_name, _) = team::name_of_in_keep_cached(keep, provider, session, Titles::default());
    let who = if raw_name.trim().is_empty() {
        team::fallback_name(provider, session)
    } else {
        clean(&raw_name)
    };
    let model = db_models
        .get(session)
        .map(|m| team::model_word(m))
        .filter(|m| !m.is_empty())
        .unwrap_or_default();
    let meta = SessionMeta {
        who,
        vendor: provider.as_str().to_owned(),
        model,
        role: team::ROLE_PEER.to_owned(),
    };
    cache.insert(session.to_owned(), meta.clone());
    meta
}

fn build_session_maps(
    keep: &Path,
    db: Option<&BridgeStore>,
    room: &str,
    team_members: &[TeamMember],
    runs: &[&Run],
) -> (HashMap<String, SessionMeta>, HashMap<String, String>) {
    let mut meta = HashMap::new();
    for m in team_members {
        meta.insert(
            m.session.clone(),
            SessionMeta {
                who: clean(&m.name),
                vendor: m.provider.clone(),
                model: m.model.clone(),
                role: m.role.clone(),
            },
        );
    }
    for r in runs {
        if let Some(conv) = r.conversation.as_deref().filter(|s| !s.is_empty()) {
            meta.entry(conv.to_owned()).or_insert_with(|| SessionMeta {
                who: clean(&r.label),
                vendor: r.provider.as_str().to_owned(),
                model: team::model_word(&r.model),
                role: if r.seat {
                    team::ROLE_LEAD.to_owned()
                } else {
                    team::ROLE_WORKER.to_owned()
                },
            });
        }
    }
    if let Ok(Some(lead_rec)) = lead::record(keep, room) {
        let model = lead_rec
            .info
            .as_ref()
            .and_then(|i| i.model.as_deref())
            .map(team::model_word)
            .unwrap_or_default();
        meta.entry(lead_rec.lead.session.clone())
            .or_insert_with(|| SessionMeta {
                who: team::name_of_in_keep_cached(
                    keep,
                    lead_rec.lead.provider,
                    &lead_rec.lead.session,
                    Titles::default(),
                )
                .0,
                vendor: lead_rec.lead.provider.as_str().to_owned(),
                model,
                role: team::ROLE_LEAD.to_owned(),
            });
    }
    let db_models = db
        .and_then(|store| {
            store
                .with_conn(|conn| {
                    let mut stmt =
                        conn.prepare("SELECT session, model FROM bridge_session_models")?;
                    let rows = stmt
                        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
                    let mut out = HashMap::new();
                    for row in rows {
                        let (s, m) = row?;
                        out.insert(s, m);
                    }
                    Ok(out)
                })
                .ok()
        })
        .unwrap_or_default();
    for (session, entry) in &mut meta {
        if entry.model.is_empty() {
            if let Some(m) = db_models.get(session) {
                entry.model = team::model_word(m);
            }
        }
    }
    (meta, db_models)
}

fn thread_ask_parents(conn: &Connection, items: &[RawItem]) -> Result<HashSet<String>> {
    let mut parent_ids: HashSet<&str> = items
        .iter()
        .filter(|item| item.kind == "answer" && json_str_raw(&item.data, &["thread"]).is_some())
        .filter_map(|item| item.caused_by.as_deref())
        .collect();
    let mut ask_parents = HashSet::new();
    if parent_ids.is_empty() {
        return Ok(ask_parents);
    }
    for item in items {
        if parent_ids.remove(item.id.as_str()) && item.kind == "ask" {
            ask_parents.insert(item.id.clone());
        }
    }
    if !parent_ids.is_empty() {
        // One parameter keeps the batched lookup independent of SQLite's bind limit.
        let mut stmt = conn.prepare(PARENT_KINDS_SQL)?;
        let mut rows = stmt.query([serde_json::to_string(&parent_ids)?])?;
        while let Some(row) = rows.next()? {
            if row.get_ref(1)?.as_str()? == "ask" {
                ask_parents.insert(row.get(0)?);
            }
        }
    }
    Ok(ask_parents)
}

fn find_answer<'a>(
    item: &RawItem,
    by_caused: &'a HashMap<String, Vec<AnswerRef>>,
    by_thread: &'a HashMap<String, Vec<AnswerRef>>,
    by_question: &'a HashMap<(String, i64), Vec<AnswerRef>>,
) -> Option<&'a AnswerRef> {
    let first_after = |list: Option<&'a Vec<AnswerRef>>| {
        list.and_then(|v| v.iter().find(|a| a.observed_at >= item.observed_at))
    };
    if let Some(ans) = first_after(by_caused.get(&item.id)) {
        return Some(ans);
    }
    if let Some(thread) = json_str_raw(&item.data, &["thread"]) {
        if let Some(ans) = first_after(by_thread.get(thread)) {
            return Some(ans);
        }
    }
    if let (Some(run_id), Some(q)) = (
        item.data.get("bridge_run").and_then(Value::as_str),
        item.data.get("question").and_then(Value::as_i64),
    ) {
        if let Some(ans) = first_after(by_question.get(&(run_id.to_owned(), q))) {
            return Some(ans);
        }
    }
    None
}

fn linked_lead_answers(
    items: &[RawItem],
    current: Option<&lead::RoomLead>,
    terms: &[super::store_lead::LeadTermRow],
    now: f64,
) -> HashMap<String, AnswerRef> {
    let asks: HashMap<_, _> = items
        .iter()
        .filter(|item| item.addressed_ask())
        .map(|item| (item.id.as_str(), item))
        .collect();
    let mut answers = HashMap::new();
    for answer in items.iter().filter(|item| {
        matches!(item.kind.as_str(), "answer" | "decision") && item.observed_at <= now
    }) {
        let parent = answer.caused_by.as_deref();
        let reply = answer.data["in_reply_to"].as_str();
        for link in [parent, reply.filter(|reply| Some(*reply) != parent)]
            .into_iter()
            .flatten()
        {
            let Some(ask) = asks.get(link) else {
                continue;
            };
            if answer.seq <= ask.seq
                || answer.observed_at < ask.observed_at
                || answer.origin_session == ask.origin_session
                || answer
                    .to_session
                    .as_ref()
                    .is_some_and(|recipient| recipient != &ask.origin_session)
            {
                continue;
            }
            let expected = ask.to_session.as_deref().or_else(|| {
                if let Some(lead) = current.filter(|lead| answer.observed_at >= lead.since) {
                    Some(lead.lead.session.as_str())
                } else {
                    terms
                        .iter()
                        .rev()
                        .find(|term| {
                            term.at <= answer.observed_at
                                && current.is_none_or(|lead| term.term < lead.term)
                        })
                        .map(|term| term.session.as_str())
                }
            });
            if expected == Some(answer.origin_session.as_str()) {
                answers.entry(ask.id.clone()).or_insert_with(|| AnswerRef {
                    id: answer.id.clone(),
                    observed_at: answer.observed_at,
                });
            }
        }
    }
    answers
}

fn numbered_replies(conn: &Connection, room: &str, now: f64) -> Result<HashMap<String, AnswerRef>> {
    // The worker protocol records a receipt keyed by run and question. The
    // reply can come from the new lead and link to the task instead of the ask.
    let mut stmt = conn.prepare(
        "SELECT q.item, reply.id, reply.observed_at
         FROM bridge_run_questions q
         JOIN bridge_items ask ON ask.id = q.item
         JOIN bridge_run_items r ON r.run = q.run AND r.kind = 'answer' AND r.seq > ask.seq
         JOIN bridge_items reply ON reply.id = r.item AND reply.observed_at = q.answered_at
         JOIN bridge_participants p ON p.run = q.run AND p.session = reply.origin_session
                                  AND p.role = 'lead'
         WHERE ask.room = ?1 AND reply.room = ?1 AND ask.expires_at > ?2 AND reply.expires_at > ?2
           AND reply.observed_at BETWEEN ask.observed_at AND ?2
           AND reply.origin_session != ask.origin_session AND reply.to_session = ask.origin_session
           AND json_extract(reply.data, '$.question') = q.number
         ORDER BY reply.seq DESC",
    )?;
    let rows = stmt.query_map(params![room, now], |row| {
        Ok((
            row.get(0)?,
            AnswerRef {
                id: row.get(1)?,
                observed_at: row.get(2)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn push_run_events(
    keep: &Path,
    runs: &[&Run],
    since_ts: Option<f64>,
    rows: &mut Vec<PendingRow>,
    sort_seq: &mut i64,
) {
    let mut next_seq = || {
        *sort_seq -= 1;
        *sort_seq
    };
    for r in runs {
        let who = if !r.label.trim().is_empty() {
            r.label.clone()
        } else {
            r.lane.clone()
        };
        let vendor = r.provider.as_str().to_owned();
        let model = team::model_word(&r.model);
        let role = if r.seat {
            team::ROLE_LEAD.to_owned()
        } else {
            team::ROLE_WORKER.to_owned()
        };
        let thread = if !r.task_key.trim().is_empty() {
            Some(r.task_key.clone())
        } else {
            Some(r.id.clone())
        };
        let proof = Some(r.id.clone());

        if r.created > 0.0 && since_ts.is_none_or(|s| r.created >= s) {
            rows.push(PendingRow {
                session: r.conversation.clone(),
                recipient: None,
                item_id: None,
                agent_name: None,
                agent_id: None,
                provider_raw: vendor.clone(),
                who_override: Some(who.clone()),
                model_override: Some(model.clone()),
                role_override: Some(role.clone()),
                kind: "run_state".into(),
                summary_raw: format!("run {} ({}) started", r.label, r.lane),
                thread_raw: thread.clone(),
                proof_raw: proof.clone(),
                state_raw: Some("started".into()),
                latency_secs: None,
                at_secs: r.created,
                sort_seq: next_seq(),
                ask_age_secs: None,
                answer_id: None,
            });
        }

        let ready_file = r.directory.join("outbox/ready-for-review.md");
        if ready_file.is_file() {
            let ready_at = file_mtime_secs(&ready_file)
                .or_else(|| r.window.as_ref().and_then(|w| w.ended_at))
                .unwrap_or(r.created + 0.001);
            if since_ts.is_none_or(|s| ready_at >= s) {
                rows.push(PendingRow {
                    session: r.conversation.clone(),
                    recipient: None,
                    item_id: None,
                    agent_name: None,
                    agent_id: None,
                    provider_raw: vendor.clone(),
                    who_override: Some(who.clone()),
                    model_override: Some(model.clone()),
                    role_override: Some(role.clone()),
                    kind: "run_state".into(),
                    summary_raw: format!("run {} ({}) ready-for-review", r.label, r.lane),
                    thread_raw: thread.clone(),
                    proof_raw: proof.clone(),
                    state_raw: Some("ready-for-review".into()),
                    latency_secs: None,
                    at_secs: ready_at,
                    sort_seq: next_seq(),
                    ask_age_secs: None,
                    answer_id: None,
                });
            }
        }

        let mapped_state = match r.state.as_str() {
            "denied" => Some("denied"),
            s if s == "stalled-background" || s.starts_with("stalled") => Some("stalled"),
            "done" => Some("done"),
            "stopped" => Some("stopped"),
            s if run_state::supervisor_terminal(s) => Some(s),
            _ => None,
        };
        if let Some(state_name) = mapped_state {
            let state_at = r
                .stopped_by
                .as_ref()
                .map(|s| s.at)
                .or_else(|| r.window.as_ref().and_then(|w| w.ended_at))
                .or_else(|| {
                    run_state::control(keep, &r.id)
                        .ok()
                        .and_then(|dir| file_mtime_secs(&dir.join("state.json")))
                })
                .unwrap_or(r.created + 0.002);
            if since_ts.is_none_or(|s| state_at >= s) {
                let summary_raw = if r.detail.trim().is_empty() {
                    format!("run {} ({}) {state_name}", r.label, r.lane)
                } else {
                    format!("run {} ({}) {state_name}: {}", r.label, r.lane, r.detail)
                };
                rows.push(PendingRow {
                    session: r.conversation.clone(),
                    recipient: None,
                    item_id: None,
                    agent_name: None,
                    agent_id: None,
                    provider_raw: vendor,
                    who_override: Some(who),
                    model_override: Some(model),
                    role_override: Some(role),
                    kind: "run_state".into(),
                    summary_raw,
                    thread_raw: thread,
                    proof_raw: proof,
                    state_raw: Some(state_name.to_owned()),
                    latency_secs: None,
                    at_secs: state_at,
                    sort_seq: next_seq(),
                    ask_age_secs: None,
                    answer_id: None,
                });
            }
        }
    }
}

/// Collect the read-only room feed without enrolling or stamping any session.
pub fn collect(
    keep: &Path,
    db: Option<&BridgeStore>,
    room: &str,
    opts: FeedOptions,
    now: f64,
) -> Result<RoomFeed> {
    if let Some(mins) = opts.since_mins {
        ensure!(
            mins.is_finite() && mins >= 0.0,
            "--since must be a non-negative number of minutes"
        );
    }
    let since_ts = opts.since_mins.map(|m| now - m * 60.0);

    let team_members = match db {
        Some(store) => {
            team::roster_cached(keep, store, room, team::Viewer::default(), now).unwrap_or_default()
        }
        None => Vec::new(),
    };
    let all_runs = run_state::list(keep).unwrap_or_default();
    let room_runs: Vec<&Run> = all_runs.iter().filter(|r| r.room == room).collect();
    let live_runs: Vec<LiveRunSummary> = room_runs
        .iter()
        .filter(|r| lead::in_progress(r))
        .map(|r| LiveRunSummary {
            id: r.id.clone(),
            label: clean(&r.label),
            provider: r.provider.as_str().to_owned(),
            lane: r.lane.clone(),
            state: clean(&r.state),
        })
        .collect();
    let meters = super::capacity::read(None, keep, now)
        .line()
        .unwrap_or_else(|| UNKNOWN_METERS.to_owned());

    let (mut meta_map, db_models) = build_session_maps(keep, db, room, &team_members, &room_runs);

    let mut pending: Vec<PendingRow> = Vec::new();
    let mut folded: Vec<FoldedActivity> = Vec::new();
    let mut ask_latencies: Vec<f64> = Vec::new();
    let mut owed_count: usize = 0;

    if let Some(store) = db {
        let (items, folded_raw, ask_parents, numbered) = store.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT seq, id, origin_session, origin_provider, kind, summary, data, caused_by,
                        observed_at, to_session
                 FROM bridge_items
                 WHERE room = ?1 AND expires_at > ?2
                   AND kind IN ('decision', 'task', 'ask', 'answer', 'blocker', 'waiting_on')
                   AND NOT (kind = 'ask' AND trust = 'observed'
                            AND json_type(data, '$.lead_role_ask_id') IS 'text')
                   AND origin_session NOT IN (?4, ?5)
                   AND (?3 IS NULL OR observed_at >= ?3)
                 ORDER BY observed_at ASC, seq ASC",
            )?;
            // A dream is between the Duck and one agent, and its words are for that agent.
            let (duck, pane) = (duck_verdict::SENDER, duck_verdict::PANE_SENDER);
            let items = stmt
                .query_map(params![room, now, since_ts, duck, pane], |r| {
                    let raw_data: String = r.get(6)?;
                    let data: Value = serde_json::from_str(&raw_data).unwrap_or(Value::Null);
                    Ok(RawItem {
                        seq: r.get(0)?,
                        id: r.get(1)?,
                        origin_session: r.get(2)?,
                        origin_provider: r.get(3)?,
                        kind: r.get(4)?,
                        summary: r.get(5)?,
                        data,
                        caused_by: r.get(7)?,
                        observed_at: r.get(8)?,
                        to_session: r.get(9)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let mut fstmt = conn.prepare(
                "SELECT origin_session, origin_provider,
                        SUM(CASE WHEN kind = 'file_changed' THEN 1 ELSE 0 END) AS files_edited,
                        SUM(CASE WHEN kind = 'context_state' THEN 1 ELSE 0 END) AS ctx_updates,
                        MIN(observed_at) AS first_at,
                        MAX(observed_at) AS last_at
                 FROM bridge_items
                 WHERE room = ?1 AND expires_at > ?2
                   AND kind IN ('file_changed', 'context_state')
                   AND (?3 IS NULL OR observed_at >= ?3)
                 GROUP BY origin_session, origin_provider",
            )?;
            let folded_rows = fstmt
                .query_map(params![room, now, since_ts], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, f64>(4)?,
                        r.get::<_, f64>(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let ask_parents = thread_ask_parents(conn, &items)?;
            Ok((
                items,
                folded_rows,
                ask_parents,
                numbered_replies(conn, room, now)?,
            ))
        })?;

        let mut folded_by_session: HashMap<String, (String, usize, usize, f64, f64)> =
            HashMap::new();
        for (sess, prov, files_i, ctx_i, first_at, last_at) in folded_raw {
            let files = usize::try_from(files_i.max(0)).unwrap_or(0);
            let ctx = usize::try_from(ctx_i.max(0)).unwrap_or(0);
            folded_by_session
                .entry(sess)
                .and_modify(|e| {
                    e.1 += files;
                    e.2 += ctx;
                    e.3 = e.3.min(first_at);
                    e.4 = e.4.max(last_at);
                })
                .or_insert((prov, files, ctx, first_at, last_at));
        }
        let mut folded_sorted: Vec<_> = folded_by_session.into_iter().collect();
        folded_sorted.sort_by(|a, b| {
            b.1 .1
                .cmp(&a.1 .1)
                .then_with(|| b.1 .2.cmp(&a.1 .2))
                .then_with(|| b.1 .4.total_cmp(&a.1 .4))
                .then_with(|| a.0.cmp(&b.0))
        });
        for (idx, (sess, (prov, files_edited, ctx_updates, first_at, last_at))) in
            folded_sorted.into_iter().enumerate()
        {
            let (who, vendor) = if idx < FOLDED_MAX_LINES {
                let meta = resolve_session_meta(keep, &mut meta_map, &db_models, &sess, &prov);
                (meta.who, meta.vendor)
            } else {
                (sess, prov)
            };
            folded.push(FoldedActivity {
                who,
                vendor,
                files_edited,
                ctx_updates,
                first_at,
                last_at,
            });
        }

        let lead_terms = store.list_lead_terms(room).unwrap_or_default();
        let current_lead = lead::record(keep, room).ok().flatten();
        let linked = linked_lead_answers(&items, current_lead.as_ref(), &lead_terms, now);
        let mut ans_by_caused: HashMap<String, Vec<AnswerRef>> = HashMap::new();
        let mut ans_by_thread: HashMap<String, Vec<AnswerRef>> = HashMap::new();
        let mut ans_by_question: HashMap<(String, i64), Vec<AnswerRef>> = HashMap::new();

        for item in &items {
            if item.kind != "answer" {
                continue;
            }
            if let Some(parent) = &item.caused_by {
                ans_by_caused
                    .entry(parent.clone())
                    .or_default()
                    .push(AnswerRef {
                        id: item.id.clone(),
                        observed_at: item.observed_at,
                    });
            }
            if let Some(thread) = json_str_raw(&item.data, &["thread"]).filter(|_| {
                item.caused_by
                    .as_deref()
                    .is_none_or(|parent| !ask_parents.contains(parent))
            }) {
                ans_by_thread
                    .entry(thread.to_owned())
                    .or_default()
                    .push(AnswerRef {
                        id: item.id.clone(),
                        observed_at: item.observed_at,
                    });
            }
            if let (Some(run_id), Some(q)) = (
                item.data.get("bridge_run").and_then(Value::as_str),
                item.data.get("question").and_then(Value::as_i64),
            ) {
                ans_by_question
                    .entry((run_id.to_owned(), q))
                    .or_default()
                    .push(AnswerRef {
                        id: item.id.clone(),
                        observed_at: item.observed_at,
                    });
            }
        }

        for item in &items {
            if !SIGNAL_KINDS.contains(&item.kind.as_str()) {
                continue;
            }
            let thread_raw = json_str_raw(&item.data, &["thread"])
                .map(str::to_owned)
                .or_else(|| item.caused_by.clone())
                .or_else(|| {
                    (item.kind == "task")
                        .then(|| json_str_raw(&item.data, &["task"]).map(str::to_owned))
                        .flatten()
                })
                .or_else(|| json_str_raw(&item.data, &["bridge_run"]).map(str::to_owned))
                .or_else(|| Some(item.id.clone()));

            let (state_raw, proof_raw, latency_secs, ask_age_secs, answer_id) =
                if item.kind == "ask" {
                    let answer = if item.addressed_ask() {
                        linked.get(&item.id).or_else(|| numbered.get(&item.id))
                    } else {
                        find_answer(item, &ans_by_caused, &ans_by_thread, &ans_by_question)
                    };
                    if let Some(ans) = answer {
                        let latency = (ans.observed_at - item.observed_at).max(0.0);
                        ask_latencies.push(latency);
                        (
                            Some("answered".to_owned()),
                            Some(ans.id.clone()),
                            Some(latency),
                            None,
                            Some(ans.id.clone()),
                        )
                    } else {
                        let age = (now - item.observed_at).max(0.0);
                        if age > ASK_OWED_WINDOW_SECS {
                            (
                                Some("no linked answer".to_owned()),
                                Some(item.id.clone()),
                                None,
                                None,
                                None,
                            )
                        } else {
                            owed_count += 1;
                            (
                                Some("owed".to_owned()),
                                Some(item.id.clone()),
                                None,
                                Some(age),
                                None,
                            )
                        }
                    }
                } else {
                    let state = json_str_raw(&item.data, &["status", "verb"]).map(str::to_owned);
                    let proof = json_str_raw(&item.data, &["proof", "sha", "commit"])
                        .map(str::to_owned)
                        .or_else(|| Some(item.id.clone()));
                    (state, proof, None, None, None)
                };

            pending.push(PendingRow {
                session: Some(item.origin_session.clone()),
                recipient: item.to_session.clone(),
                item_id: Some(item.id.clone()),
                agent_name: item.data["agent"]["desc"]
                    .as_str()
                    .or_else(|| item.data["agent"]["type"].as_str())
                    .map(str::to_owned),
                agent_id: item.data["agent"]["id"].as_str().map(str::to_owned),
                provider_raw: item.origin_provider.clone(),
                who_override: None,
                model_override: None,
                role_override: None,
                kind: item.kind.clone(),
                summary_raw: item.summary.clone(),
                thread_raw,
                proof_raw,
                state_raw,
                latency_secs,
                at_secs: item.observed_at,
                sort_seq: item.seq,
                ask_age_secs,
                answer_id,
            });
        }

        let mut lead_seq: i64 = -1_000_000;
        for term in lead_terms {
            if since_ts.is_some_and(|s| term.at < s) {
                continue;
            }
            lead_seq -= 1;
            let model_override = term
                .model
                .as_deref()
                .map(team::model_word)
                .filter(|m| !m.is_empty());
            pending.push(PendingRow {
                session: Some(term.session.clone()),
                recipient: None,
                item_id: None,
                agent_name: None,
                agent_id: None,
                provider_raw: term.provider.as_str().to_owned(),
                who_override: None,
                model_override,
                role_override: Some(team::ROLE_LEAD.to_owned()),
                kind: "lead_change".into(),
                summary_raw: format!(
                    "term {} ({}, {}) — {}",
                    term.term,
                    term.how,
                    term.mode.as_str(),
                    term.reason
                ),
                thread_raw: Some(format!("term-{}", term.term)),
                proof_raw: Some(term.session),
                state_raw: Some(term.how),
                latency_secs: None,
                at_secs: term.at,
                sort_seq: lead_seq,
                ask_age_secs: None,
                answer_id: None,
            });
        }
    }

    let mut run_seq: i64 = -2_000_000;
    push_run_events(keep, &room_runs, since_ts, &mut pending, &mut run_seq);

    pending.sort_by(|a, b| {
        b.at_secs
            .total_cmp(&a.at_secs)
            .then_with(|| b.sort_seq.cmp(&a.sort_seq))
    });
    let total_rows = pending.len();
    pending.truncate(opts.limit);

    let mut rows = Vec::with_capacity(pending.len());
    for p in pending {
        let meta = p
            .session
            .as_deref()
            .map(|s| resolve_session_meta(keep, &mut meta_map, &db_models, s, &p.provider_raw));
        let who = match (&p.who_override, &meta) {
            (Some(w), _) => clean(w),
            (None, Some(m)) => m.who.clone(),
            (None, None) => String::new(),
        };
        let vendor = meta.as_ref().map_or(p.provider_raw, |m| m.vendor.clone());
        let model = p
            .model_override
            .or_else(|| meta.as_ref().map(|m| m.model.clone()))
            .unwrap_or_default();
        let role = p
            .role_override
            .or_else(|| meta.as_ref().map(|m| m.role.clone()))
            .unwrap_or_else(|| team::ROLE_PEER.to_owned());
        rows.push(FeedRow {
            at: pacific_full(p.at_secs),
            who,
            vendor,
            model,
            role,
            kind: p.kind,
            summary: clean(&p.summary_raw),
            thread: p.thread_raw.as_deref().map(clean),
            proof: p.proof_raw.as_deref().map(clean),
            state: p.state_raw.as_deref().map(clean),
            latency_secs: p.latency_secs,
            at_secs: p.at_secs,
            sort_seq: p.sort_seq,
            ask_age_secs: p.ask_age_secs,
            answer_id: p.answer_id,
            session: p.session,
            recipient: p.recipient,
            item_id: p.item_id,
            agent_name: p.agent_name,
            agent_id: p.agent_id,
        });
    }

    let worst_secs = ask_latencies
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .reduce(f64::max);
    let ask_stats = AskStats {
        answered_count: ask_latencies.len(),
        median_secs: median(&ask_latencies),
        worst_secs,
        owed_count,
    };

    Ok(RoomFeed {
        room: room.to_owned(),
        read_at: now,
        since_mins: opts.since_mins,
        team: team_members,
        live_runs,
        meters,
        rows,
        total_rows,
        folded,
        ask_stats,
    })
}

pub fn render_json(feed: &RoomFeed) -> Result<String> {
    Ok(serde_json::to_string_pretty(&feed.rows)?)
}

pub fn render_text(feed: &RoomFeed) -> String {
    let mut out = String::new();
    let window_note = feed
        .since_mins
        .map_or_else(String::new, |m| format!(" · window last {m:.0}m"));
    let _ = writeln!(
        out,
        "Room feed: {} (read {}{window_note})",
        feed.room,
        pacific_full(feed.read_at)
    );
    let _ = writeln!(out, "Meters: {}", feed.meters);

    if feed.team.is_empty() {
        let _ = writeln!(out, "Team (0): none");
    } else {
        let _ = writeln!(out, "Team ({}):", feed.team.len());
        for m in &feed.team {
            let model = if m.model.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.model)
            };
            let _ = writeln!(
                out,
                "  {:<22} {}{model:<10} {:<7} {:<7} {:<8} {}",
                m.name,
                m.vendor(),
                m.role_word(),
                m.ctx_label(),
                m.state,
                m.session,
            );
        }
    }

    if feed.live_runs.is_empty() {
        let _ = writeln!(out, "Live runs (0): none");
    } else {
        let summary: Vec<String> = feed
            .live_runs
            .iter()
            .map(|r| format!("{} ({}, {})", r.label, r.provider, r.state))
            .collect();
        let _ = writeln!(
            out,
            "Live runs ({}): {}",
            feed.live_runs.len(),
            summary.join("; ")
        );
    }

    out.push('\n');
    if feed.rows.is_empty() {
        if feed.total_rows > 0 {
            let _ = writeln!(out, "0 of {} rows shown", feed.total_rows);
        } else {
            let _ = writeln!(out, "no items");
        }
    } else {
        for r in &feed.rows {
            let model_part = if r.model.is_empty() {
                String::new()
            } else {
                format!("/{}", r.model)
            };
            let state_part = if r.kind == "ask" {
                match (
                    r.state.as_deref(),
                    &r.answer_id,
                    r.latency_secs,
                    r.ask_age_secs,
                ) {
                    (Some("answered"), Some(ans), Some(lat), _) => {
                        format!(" · answered {ans} in {}", format_duration_secs(lat))
                    }
                    (Some("owed"), _, _, Some(age)) => {
                        format!(" · owed {}", format_duration_secs(age))
                    }
                    (Some(st), _, _, _) => format!(" · {st}"),
                    _ => String::new(),
                }
            } else {
                r.state
                    .as_deref()
                    .map_or_else(String::new, |st| format!(" · {st}"))
            };
            let refs = match (r.thread.as_deref(), r.proof.as_deref()) {
                (Some(t), Some(p)) if t != p => format!("thread {t}, proof {p}"),
                (Some(t), _) => format!("id {t}"),
                (None, Some(p)) => format!("proof {p}"),
                (None, None) => String::new(),
            };
            let ref_suffix = if refs.is_empty() {
                String::new()
            } else {
                format!(" ({refs})")
            };
            let _ = writeln!(
                out,
                "{}  {} ({}{model_part}, {})  [{}{state_part}]  {}{ref_suffix}",
                pacific_row(r.at_secs, feed.read_at),
                r.who,
                r.vendor,
                r.role,
                r.kind,
                r.summary
            );
        }
    }

    if !feed.folded.is_empty() {
        let _ = writeln!(out, "\nActivity (folded):");
        for f in feed.folded.iter().take(FOLDED_MAX_LINES) {
            let mut parts = Vec::new();
            if f.files_edited > 0 {
                let unit = if f.files_edited == 1 { "file" } else { "files" };
                parts.push(format!("{} {unit} edited", f.files_edited));
            }
            if f.ctx_updates > 0 {
                let unit = if f.ctx_updates == 1 {
                    "ctx update"
                } else {
                    "ctx updates"
                };
                parts.push(format!("{} {unit}", f.ctx_updates));
            }
            let span = if pacific_hm(f.first_at) == pacific_hm(f.last_at) {
                pacific_hm(f.last_at)
            } else {
                format!("{} to {}", pacific_hm(f.first_at), pacific_hm(f.last_at))
            };
            let _ = writeln!(
                out,
                "  {} ({}): {}, {span}",
                f.who,
                f.vendor,
                parts.join(", ")
            );
        }
        if feed.folded.len() > FOLDED_MAX_LINES {
            let rest = &feed.folded[FOLDED_MAX_LINES..];
            let more_files: usize = rest.iter().map(|f| f.files_edited).sum();
            let _ = writeln!(
                out,
                "  {} more sessions, {} files edited",
                rest.len(),
                more_files
            );
        }
    }

    let med = feed
        .ask_stats
        .median_secs
        .map_or_else(|| "--".into(), format_duration_secs);
    let worst = feed
        .ask_stats
        .worst_secs
        .map_or_else(|| "--".into(), format_duration_secs);
    let _ = write!(
        out,
        "\nAsks: {} answered (median {med}, worst {worst}) · {} owed",
        feed.ask_stats.answered_count, feed.ask_stats.owed_count
    );
    out
}

pub(crate) fn run_output(
    keep: &Path,
    cwd: &Path,
    opts: FeedOptions,
    as_json: bool,
    now: f64,
) -> Result<String> {
    if !scope::is_enabled(keep) {
        bail!("Bridge off: turn it on with `csr-engine companion bridge on`.");
    }
    let Some((room, _)) =
        scope::resolve_room_in(keep, cwd, Instant::now() + crate::process::GIT_TIMEOUT)
    else {
        bail!("No bridge room for {}.", cwd.display());
    };
    let db_path = store::default_path(keep);
    let db = if db_path.exists() {
        Some(BridgeStore::open_read_only(&db_path)?)
    } else {
        None
    };
    let feed = collect(keep, db.as_ref(), &room, opts, now)?;
    if as_json {
        render_json(&feed)
    } else {
        Ok(render_text(&feed))
    }
}

pub fn run_cli(
    keep: &Path,
    cwd: Option<&Path>,
    limit: usize,
    since: Option<f64>,
    as_json: bool,
) -> Result<()> {
    let dir = match cwd {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir()?,
    };
    let out = run_output(
        keep,
        &dir,
        FeedOptions {
            limit,
            since_mins: since,
        },
        as_json,
        store::now_secs(),
    )?;
    println!("{out}");
    Ok(())
}

#[cfg(test)]
#[path = "feed_tests.rs"]
mod tests;
