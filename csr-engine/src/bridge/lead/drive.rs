//! Headless-lead driver tick, safety-net answer, denied pause, and recovery (S12 WP3).

use std::{fs, path::Path};

use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::{json, Value};

use super::super::{
    config, gates,
    item::{self, BodyKind, ItemKind, Origin, Trust},
    launch, run_state, sanitize,
    standing::{self, Standing},
    store::{self, BridgeStore, PublishRequest},
};
use super::record;
use super::seat::{self, PendingAsk, Seat, SeatLimits, WakeDecision, WakeReason};

const HOUR_SECS: f64 = 3600.0;
const SAFETY_NET_CAP_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    NoSeat,
    SeatAlive,
    DeniedPaused,
    LostConversationRestarted,
    NotCurrentLead,
    NotBetweenTurns,
    NoReasons,
    Paused,
    Settling,
    Cooldown,
    HourlyCapPaused,
    GateRefused { reason: String },
    Woke,
    Failed { reason: String },
}

pub(crate) fn tick(keep: &Path, projects: &Path, room: &str, now: f64) -> Result<Outcome> {
    let limits = seat::limits(keep);
    tick_with_limits(keep, projects, room, now, &limits, false)
}

pub(crate) fn tick_with_limits(
    keep: &Path,
    projects: &Path,
    room: &str,
    now: f64,
    limits: &SeatLimits,
    force: bool,
) -> Result<Outcome> {
    tick_with_launcher(keep, projects, room, now, limits, force, launch::detached)
}

pub(super) fn tick_with_launcher<F>(
    keep: &Path,
    _projects: &Path,
    room: &str,
    now: f64,
    limits: &SeatLimits,
    force: bool,
    mut launcher: F,
) -> Result<Outcome>
where
    F: FnMut(&Path, &run_state::Run, Option<String>) -> Result<()>,
{
    if !seat::seat_enabled() {
        return Ok(Outcome::NoSeat);
    }
    let Some(mut seat) = seat::read(keep, room)? else {
        return Ok(Outcome::NoSeat);
    };
    let run = match run_state::read(keep, &seat.run) {
        Ok(r) => r,
        Err(_) => return Ok(Outcome::NoSeat),
    };
    if run_state::alive(&run) {
        return Ok(Outcome::SeatAlive);
    }

    let db = BridgeStore::open(&store::default_path(keep))?;
    let seat_sid = seat
        .conversation
        .clone()
        .or_else(|| run.conversation.clone());

    if !seat.pending_asks.is_empty() && run.attempt >= seat.wake_attempt {
        if let Some(sid) = seat_sid.as_deref() {
            publish_missing_answers(keep, &db, room, &run, sid, &mut seat, now)?;
        }
    }

    if run.state == "denied" && seat.denied_notified_attempt < run.attempt && !force {
        seat.paused = true;
        seat.pause_reason = Some(format!("denied: {}", run.detail));
        seat.denied_notified_attempt = run.attempt;
        seat::write(keep, room, &seat)?;
        let from = seat_sid
            .as_deref()
            .map(|sid| Origin {
                provider: run.provider,
                session: sid.to_string(),
                worktree: run.worktree.to_string_lossy().into_owned(),
            })
            .unwrap_or_else(|| run.lead.clone());
        let to = owner_recipient(&db, room, &run.lead.session);
        let summary = format!(
            "Lead seat {} paused after a denied command on run {}.",
            seat.lane, run.id
        );
        let body = format!(
            "Lead seat {} hit a denied command (attempt {}). Paused instead of ending silently.\n\
            Detail: {}\n\
            Approve and resume with `csr-engine companion bridge grant {} <grant>` or `csr-engine companion bridge lead wake`.",
            seat.lane, run.attempt, run.detail, run.id
        );
        let _ = publish_driver_item(
            keep,
            &db,
            room,
            from,
            ItemKind::Ask,
            summary,
            Some(body),
            to,
            None,
            format!("seat-denied:{}:{}", run.id, run.attempt),
            now,
        );
        return Ok(Outcome::DeniedPaused);
    }

    if run.state == "error" && is_lost_conversation(&run.detail) {
        let new_term = seat::next_term(keep, room);
        let fresh = launch::create_seat_recovery(keep, &run, new_term, "seat conversation lost")?;
        launcher(keep, &fresh, None)?;
        seat.run = fresh.id;
        seat.conversation = None;
        seat.term = new_term;
        seat.last_wake = now;
        seat.wakes.retain(|&ts| ts <= now && now - ts < HOUR_SECS);
        seat.wakes.push(now);
        seat.failures = 0;
        seat.paused = false;
        seat.pause_reason = None;
        seat.needs_election = false;
        seat.wake_attempt = 1;
        seat.denied_notified_attempt = 0;
        seat.pending_asks.clear();
        seat::write(keep, room, &seat)?;
        return Ok(Outcome::LostConversationRestarted);
    }

    let Some(sid) = seat_sid else {
        return Ok(Outcome::NotCurrentLead);
    };
    let Some(rec) = record(keep, room)? else {
        return Ok(Outcome::NotCurrentLead);
    };
    if rec.lead.session != sid {
        return Ok(Outcome::NotCurrentLead);
    }
    if !force {
        let view = standing::standing(keep, &db, room, now)?;
        if !view.is_some_and(|v| v.origin.session == sid && v.standing == Standing::BetweenTurns) {
            return Ok(Outcome::NotBetweenTurns);
        }
    }

    let mut reasons = gather_reasons(keep, &db, room, &sid, &seat, now)?;
    if force && reasons.is_empty() {
        reasons.push(WakeReason {
            id: format!("manual:{:.0}", now),
            kind: "wake".into(),
            sender: "owner".into(),
            summary: "Manual wake via `bridge lead wake`.".into(),
            observed_at: now,
            owner_ask: None,
        });
    }

    if !force {
        match seat::wake_due(&reasons, &seat, limits, now) {
            WakeDecision::NoReasons => return Ok(Outcome::NoReasons),
            WakeDecision::Paused => return Ok(Outcome::Paused),
            WakeDecision::Settling { .. } => return Ok(Outcome::Settling),
            WakeDecision::Cooldown { .. } => return Ok(Outcome::Cooldown),
            WakeDecision::HourlyCap => {
                seat.paused = true;
                seat.pause_reason = Some(format!(
                    "hourly wake cap ({} wakes/hour) reached",
                    limits.max_wakes_per_hour
                ));
                seat::write(keep, room, &seat)?;
                let bucket = (now.max(0.0) as u64) / 3600;
                let from = Origin {
                    provider: run.provider,
                    session: sid.clone(),
                    worktree: run.worktree.to_string_lossy().into_owned(),
                };
                let to = owner_recipient(&db, room, &run.lead.session);
                let msg = format!(
                    "Lead {} was woken {} times in an hour. Paused. Run `bridge lead wake` to continue.",
                    seat.lane, limits.max_wakes_per_hour
                );
                let _ = publish_driver_item(
                    keep,
                    &db,
                    room,
                    from,
                    ItemKind::Blocker,
                    msg.clone(),
                    Some(msg),
                    to,
                    None,
                    format!("seat-cap:{}:{bucket}", seat.run),
                    now,
                );
                return Ok(Outcome::HourlyCapPaused);
            }
            WakeDecision::Wake => {}
        }
    }

    if let Err(reason) = check_lane_gates(keep, &run) {
        return Ok(Outcome::GateRefused { reason });
    }

    let message = seat::wake_message(&reasons, seat.term);
    match launcher(keep, &run, Some(message)) {
        Ok(()) => {
            seat.wakes.retain(|&ts| ts <= now && now - ts < HOUR_SECS);
            seat.wakes.push(now);
            seat.last_wake = now;
            seat.failures = 0;
            seat.paused = false;
            seat.pause_reason = None;
            seat.needs_election = false;
            seat.wake_attempt = run.attempt + 1;
            seat.pending_asks = reasons
                .iter()
                .filter_map(|r| {
                    r.owner_ask.as_ref().map(|asker| PendingAsk {
                        item_id: r.id.clone(),
                        asker: asker.clone(),
                        owner: true,
                    })
                })
                .collect();
            let all_runs = run_state::list(keep)?;
            for reason in &reasons {
                if reason.kind == "run" {
                    if let Some(r) = all_runs.iter().find(|r| r.id == reason.id) {
                        seat.reported_runs
                            .insert(r.id.clone(), format!("{}:{}", r.state, r.attempt));
                    }
                }
            }
            seat::write(keep, room, &seat)?;
            Ok(Outcome::Woke)
        }
        Err(err) => {
            let reason = format!("{err:#}");
            seat.failures = seat.failures.saturating_add(1);
            if seat.failures >= 2 {
                seat.paused = true;
                seat.needs_election = true;
                seat.pause_reason = Some(format!("2 consecutive wake failures: {reason}"));
                let from = Origin {
                    provider: run.provider,
                    session: sid,
                    worktree: run.worktree.to_string_lossy().into_owned(),
                };
                let to = owner_recipient(&db, room, &run.lead.session);
                let msg = format!(
                    "Lead seat {} failed to wake {} times in a row and paused for election: {reason}",
                    seat.lane, seat.failures
                );
                let _ = publish_driver_item(
                    keep,
                    &db,
                    room,
                    from,
                    ItemKind::Blocker,
                    msg.clone(),
                    Some(msg),
                    to,
                    None,
                    format!("seat-failed:{}:{}", seat.run, seat.term),
                    now,
                );
            }
            seat::write(keep, room, &seat)?;
            Ok(Outcome::Failed { reason })
        }
    }
}

fn gather_reasons(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    seat_sid: &str,
    seat: &Seat,
    now: f64,
) -> Result<Vec<WakeReason>> {
    let mut reasons = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT i.id, i.kind, i.origin_provider, i.origin_session, i.summary, i.observed_at,
                    COALESCE(json_extract(i.data, '$.owner'), 0)
             FROM bridge_items i
             LEFT JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = ?2
             WHERE i.room = ?1
               AND i.to_session = ?2
               AND i.origin_session != ?2
               AND i.observed_at > ?3
               AND i.expires_at > ?4
               AND i.kind NOT IN ('turn', 'context_state')
               AND COALESCE(b.state, 'unread') != 'acked'
             ORDER BY i.observed_at ASC, i.seq ASC",
        )?;
        let rows = stmt
            .query_map(params![room, seat_sid, seat.last_wake, now], |row| {
                let id: String = row.get(0)?;
                let kind: String = row.get(1)?;
                let provider: String = row.get(2)?;
                let sender_session: String = row.get(3)?;
                let summary: String = row.get(4)?;
                let observed_at: f64 = row.get(5)?;
                let owner_val = row.get_ref(6)?;
                let is_owner = match owner_val {
                    rusqlite::types::ValueRef::Integer(n) => n != 0,
                    rusqlite::types::ValueRef::Real(n) => n != 0.0,
                    rusqlite::types::ValueRef::Text(bytes) => bytes == b"true" || bytes == b"1",
                    _ => false,
                };
                Ok((
                    id,
                    kind,
                    provider,
                    sender_session,
                    summary,
                    observed_at,
                    is_owner,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for (id, kind, provider, sender_session, summary, observed_at, is_owner) in rows {
            let short_sid = &sender_session[..sender_session.len().min(8)];
            let owner_ask = (kind == "ask" && is_owner).then(|| sender_session.clone());
            out.push(WakeReason {
                id,
                kind,
                sender: format!("{provider}:{short_sid}"),
                summary,
                observed_at,
                owner_ask,
            });
        }
        Ok(out)
    })?;

    for r in run_state::list(keep)? {
        if r.seat || r.room != room || r.lead.session != seat_sid {
            continue;
        }
        if !is_terminal_run_state(&r.state) {
            continue;
        }
        let token = format!("{}:{}", r.state, r.attempt);
        if seat.reported_runs.get(&r.id).map(String::as_str) == Some(token.as_str()) {
            continue;
        }
        let observed_at = r
            .window
            .as_ref()
            .and_then(|w| w.ended_at)
            .unwrap_or(r.created);
        let detail = if r.detail.trim().is_empty() {
            r.state.clone()
        } else {
            format!("{} ({})", r.state, r.detail)
        };
        reasons.push(WakeReason {
            id: r.id.clone(),
            kind: "run".into(),
            sender: r.label.clone(),
            summary: format!("Run {} reached {detail}", r.label),
            observed_at,
            owner_ask: None,
        });
    }

    reasons.sort_by(|a, b| a.observed_at.total_cmp(&b.observed_at));
    Ok(reasons)
}

fn publish_missing_answers(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    run: &run_state::Run,
    seat_sid: &str,
    seat: &mut Seat,
    now: f64,
) -> Result<()> {
    let asks = std::mem::take(&mut seat.pending_asks);
    let mut changed = !asks.is_empty();
    let origin = Origin {
        provider: run.provider,
        session: seat_sid.to_string(),
        worktree: run.worktree.to_string_lossy().into_owned(),
    };
    let reply_text = extract_attempt_reply(&run.directory, run.attempt)
        .unwrap_or_else(|| "(seat turn ended without text reply)".into());
    let (clean_reply, _) = sanitize::scrub_bridge_text(&reply_text)?;
    let trimmed = clean_reply.trim();
    let bounded = if trimmed.is_empty() {
        "(seat turn ended without text reply)"
    } else {
        item::truncate_utf8(trimmed, SAFETY_NET_CAP_BYTES)
    };
    let summary_line = bounded
        .lines()
        .find(|s| !s.trim().is_empty())
        .unwrap_or("answer");
    let summary = item::truncate_utf8(summary_line, super::super::MAX_SUMMARY_BYTES).to_string();

    for ask in asks {
        let answered: bool = db.with_conn(|conn| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_items WHERE room = ?1 AND kind = 'answer' AND caused_by = ?2)",
                params![room, ask.item_id],
                |r| r.get(0),
            )
            .map_err(Into::into)
        })?;
        if !answered {
            publish_driver_item(
                keep,
                db,
                room,
                origin.clone(),
                ItemKind::Answer,
                summary.clone(),
                Some(bounded.to_string()),
                Some(ask.asker),
                Some(ask.item_id.clone()),
                format!("seat-answer:{}", ask.item_id),
                now,
            )?;
            changed = true;
        }
    }
    if changed {
        seat::write(keep, room, seat)?;
    }
    Ok(())
}

fn extract_attempt_reply(dir: &Path, attempt: u32) -> Option<String> {
    if attempt == 0 {
        return None;
    }
    let log_path = dir.join(format!("log/agent-{attempt}.jsonl"));
    let raw = fs::read_to_string(log_path).ok()?;
    let mut final_result: Option<String> = None;
    let mut text_deltas = String::new();
    let mut last_assistant: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if let Some(res) = v.get("result") {
            if let Some(t) = res
                .get("text")
                .or_else(|| res.get("response"))
                .or_else(|| res.get("message"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                final_result = Some(t.to_string());
            }
        }
        if let Some(t) = v.pointer("/step_update/text_delta").and_then(Value::as_str) {
            text_deltas.push_str(t);
        }
        if v.get("type").and_then(Value::as_str) == Some("assistant") {
            if let Some(t) = v
                .pointer("/message/content/0/text")
                .or_else(|| v.get("text"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                last_assistant = Some(t.to_string());
            }
        }
    }

    final_result
        .or_else(|| (!text_deltas.trim().is_empty()).then_some(text_deltas))
        .or(last_assistant)
}

fn check_lane_gates(keep: &Path, run: &run_state::Run) -> std::result::Result<(), String> {
    let root = config::repo_root(&run.worktree).map_err(|e| format!("{e:#}"))?;
    let cfg = config::load(keep, &root)
        .map_err(|e| format!("{e:#}"))?
        .config;
    let lane = cfg
        .lanes
        .get(&run.lane)
        .with_context(|| format!("lane {} missing", run.lane))
        .map_err(|e| format!("{e:#}"))?;
    let readings = gates::readings(&cfg, keep, &lane.gates, &run.label, "wake")
        .map_err(|e| format!("{e:#}"))?;
    gates::passed(&readings).map_err(|e| format!("{e:#}"))
}

fn owner_recipient(db: &BridgeStore, room: &str, fallback_lead: &str) -> Option<String> {
    db.human_window(room)
        .ok()
        .flatten()
        .map(|(sid, _)| sid)
        .or_else(|| (!fallback_lead.trim().is_empty()).then(|| fallback_lead.to_string()))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn publish_driver_item(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    origin: Origin,
    kind: ItemKind,
    summary: String,
    body: Option<String>,
    to: Option<String>,
    caused_by: Option<String>,
    event_key: String,
    now: f64,
) -> Result<()> {
    let req = PublishRequest {
        room: room.to_string(),
        origin,
        kind,
        summary,
        data: if kind == ItemKind::Blocker {
            json!({"monitor": true})
        } else {
            json!({})
        },
        to,
        body: body.map(|b| (BodyKind::Transcript, b)),
        enforce_body_cap: true,
        trust: Trust::Observed,
        event_key,
        caused_by,
        observed_at: now,
        ttl_secs: None,
    };
    db.publish_at(req, Some(keep), None, now)?;
    Ok(())
}

fn is_lost_conversation(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("conversation") && lower.contains("not found")
}

fn is_terminal_run_state(state: &str) -> bool {
    matches!(
        state,
        "done" | "error" | "denied" | "stalled-background" | "stopped"
    ) || state.starts_with("looping, ")
        || state.starts_with("budget, ")
}
