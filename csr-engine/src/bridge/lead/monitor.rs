use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const POLL_SECS: u64 = 60;

pub(super) fn check_term_fence(
    hook_db: Option<&BridgeStore>,
    room: &str,
    state: Option<&RoomLead>,
) -> Result<()> {
    if let Some(raw_term) = lead_term_env().filter(|s| !s.trim().is_empty()) {
        let env_term: u64 = raw_term.trim().parse().context("invalid CSR_LEAD_TERM")?;
        let room_term = latest_room_term(hook_db, room, state);
        if room_term > 0 && env_term != room_term {
            bail!("This turn belongs to lead term {env_term}. The room is at term {room_term}.");
        }
    }
    Ok(())
}

pub(super) fn demoted_notice(keep: &Path, state: &RoomLead) -> String {
    let tz = config::repo_root(Path::new(&state.lead.worktree))
        .ok()
        .and_then(|root| config::load(keep, &root).ok())
        .map(|loaded| loaded.config.defaults.timezone)
        .unwrap_or_else(|| "America/Los_Angeles".to_owned());
    let since_str = gates::short_clock_at(&tz, state.since);
    let current_name = published_pane_name(keep, state.lead.provider, &state.lead.session);
    let current_sid = item::short_sid(&state.lead.session);
    let fallback = format!("{} {current_sid}", state.lead.provider.display_name());
    let who = if current_name == fallback {
        current_name
    } else {
        format!("{current_name} ({current_sid})")
    };
    format!("You no longer lead this room: {who} leads since {since_str}\n[[CSR:BRIDGE]]")
}

/// An enrolled interactive provider hook can reopen the same term after a resume.
/// A session superseded while it was away is still an observer.
pub(crate) fn resume_interactive(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
) -> Result<bool> {
    let matches_origin = |s: &RoomLead| {
        s.ended && s.lead.session == origin.session && s.lead.provider == origin.provider
    };
    let Some(prior) = record(keep, room)?.filter(matches_origin) else {
        return Ok(false);
    };
    reopen_interactive(keep, db, room, &prior, None)
}

// App-hosted turns can resume without a prompt hook. A shared host PID alone
// says nothing about which conversation returned. Verify the newest turn of
// this exact term under the same lock used by hook-driven recovery.
fn reopen_interactive(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    prior: &RoomLead,
    poll_at: Option<f64>,
) -> Result<bool> {
    let origin = &prior.lead;
    let _guard = room_lock_fast(keep, room)?;
    let Some(mut state) = record(keep, room)?
        .filter(|s| s.ended && s.lead == *origin && s.term == prior.term && s.since == prior.since)
    else {
        return Ok(false);
    };
    if db.is_independent(&origin.session)?
        || !scope::is_provider_enabled(keep, origin.provider)
        || seat::seat_conversation_match(keep, room, &origin.session) != seat::SeatMatch::No
        || !db
            .session_by_id(&origin.session)?
            .is_some_and(|s| s.left_at.is_none() && s.room == room && s.provider == origin.provider)
    {
        return Ok(false);
    }
    if let Some(now) = poll_at {
        if state.mode == Some(store::Mode::Headless)
            || super::super::standing::presence_mode(db, &origin.session)?
                != Some(store::Mode::Interactive)
        {
            return Ok(false);
        }
        let Some((pid, start)) = db
            .session_by_id(&origin.session)?
            .and_then(|s| s.agent_pid.zip(s.agent_started_at))
        else {
            return Ok(false);
        };
        if !scope::is_agent_process_alive(pid, Some(start)) {
            return Ok(false);
        }
        // A short turn can finish between polls. For legacy records require a
        // turn newer than the last poll, rather than trusting an old open turn.
        let boundary = state.ended_at.unwrap_or(state.checked_at).max(state.since);
        let returned: bool = db.with_conn(|c| {
            Ok(c.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_turns t
                 JOIN bridge_sessions s ON s.session = t.session AND s.room = t.room
                 WHERE t.room = ?1 AND t.session = ?2 AND t.provider = ?3
                   AND t.started_at > ?4 AND t.started_at <= ?6
                   AND t.updated_at BETWEEN ?5 AND ?6
                   AND s.provider = ?3 AND s.left_at IS NULL
                   AND s.agent_pid = ?7 AND s.agent_started_at = ?8)",
                rusqlite::params![
                    room,
                    origin.session,
                    origin.provider.as_str(),
                    boundary,
                    now - 2. * POLL_SECS as f64,
                    now,
                    pid,
                    start
                ],
                |r| r.get(0),
            )?)
        })?;
        if !returned {
            return Ok(false);
        }
    }
    state.mode = Some(store::Mode::Interactive);
    state.ended = false;
    state.ended_at = None;
    state.lease_until = None;
    state.lease_source = None;
    state.blocked_since = None;
    save(keep, room, &state)?;
    Ok(true)
}

pub(crate) fn spawn_for_daemon(
    keep: PathBuf,
    projects: PathBuf,
    shutdown: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if shutdown.load(Ordering::SeqCst) {
                return;
            }
            let (keep, projects) = (keep.clone(), projects.clone());
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(error) = crate::bridge::integrity::backup_if_due(&keep, false) {
                    tracing::error!(%error, "hourly bridge backup failed");
                }
                if let Err(error) = crate::bridge::integrity::retry_recovery_notice(&keep) {
                    tracing::warn!(%error, "could not deliver pending bridge recovery notice");
                }
                poll(&keep, &projects, store::now_secs());
            })
            .await;
            for _ in 0..POLL_SECS {
                if shutdown.load(Ordering::SeqCst) {
                    return;
                }
                tokio::time::sleep(crate::runtime::loop_tick(1)).await;
            }
        }
    })
}

pub(super) fn poll(keep: &Path, projects: &Path, now: f64) {
    crate::bridge::edit_spool::file_pending_at(keep, now);
    if !scope::is_enabled(keep) {
        return;
    }
    super::super::maintain_retention(keep, now);
    let Ok(entries) = fs::read_dir(keep.join("bridge-leads")) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().is_some() || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Some(state) = fs::read(&p)
            .ok()
            .and_then(|b| serde_json::from_slice::<RoomLead>(&b).ok())
        else {
            continue;
        };
        if state.room.is_empty() || !due(&state, now) {
            continue;
        }
        if let Err(e) = refresh(keep, projects, &state.room, now) {
            eprintln!("bridge: checking lead: {e}");
        }
    }
}

fn due(state: &RoomLead, now: f64) -> bool {
    now - state.checked_at >= POLL_SECS as f64 || (!state.announced && !state.handoff.is_empty())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TriggerKind {
    T1GoneWaitingWork,
    PickupTimeout,
    T3NotEligible,
    T2QuotaOrSeatFailed,
    T4Challenge,
}

impl TriggerKind {
    fn how(self) -> &'static str {
        match self {
            Self::T1GoneWaitingWork | Self::PickupTimeout => "succession",
            Self::T2QuotaOrSeatFailed => "quota",
            Self::T3NotEligible | Self::T4Challenge => "election",
        }
    }
}

fn has_waiting_work(
    db: &BridgeStore,
    room: &str,
    state: &RoomLead,
    runs: &[Run],
    role_asks: &[RoleAsk],
    now: f64,
) -> Result<usize> {
    let live_runs = runs
        .iter()
        .filter(|r| !r.seat && r.room == room && in_progress(r))
        .count();
    let independent = db.independent_in_room(room)?;
    let wanted = state
        .wanted
        .iter()
        .filter(|(sid, ts)| !independent.contains(*sid) && (now - **ts).max(0.0) <= 900.0)
        .count();
    let addressed: i64 = db.with_conn(|conn| {
        conn.query_row(
            "SELECT COUNT(*) FROM bridge_items i
             LEFT JOIN bridge_inbox b ON b.item_id = i.id AND b.recipient = ?2
             WHERE i.room = ?1
               AND i.to_session = ?2
               AND i.origin_session != ?2
               AND i.expires_at > ?3
               AND i.kind NOT IN ('turn', 'context_state')
               AND NOT (i.trust = 'observed' AND i.kind = 'ask'
                        AND json_type(i.data, '$.lead_role_ask_id') IS 'text')
               AND CASE WHEN i.kind = 'ask' THEN NOT EXISTS (
                   SELECT 1 FROM bridge_run_questions q
                   WHERE q.item = i.id AND q.answered_at BETWEEN i.observed_at AND ?3
               ) AND NOT EXISTS (
                   SELECT 1 FROM bridge_items a
                   WHERE a.room = i.room AND a.origin_session = i.to_session
                     AND a.kind IN ('answer', 'decision')
                     AND (a.to_session IS NULL OR a.to_session = i.origin_session)
                     AND a.seq > i.seq AND a.observed_at >= i.observed_at
                     AND a.observed_at <= ?3
                     AND (a.caused_by = i.id OR json_extract(a.data, '$.in_reply_to') = i.id)
               ) ELSE COALESCE(b.state, 'unread') != 'acked' END",
            rusqlite::params![room, state.lead.session, now],
            |r| r.get(0),
        )
        .map_err(Into::into)
    })?;
    Ok(live_runs + wanted + role_asks.len() + usize::try_from(addressed.max(0)).unwrap_or(0))
}

pub(super) fn mark_wanted_caller(keep: &Path, room: &str, db: Option<&BridgeStore>) {
    let Some(db) = db else { return };
    let scope::BindResult::Bound(caller) = scope::bind_mcp(db) else {
        return;
    };
    if caller.room != room {
        return;
    }
    let now = store::now_secs();
    let Ok(_guard) = room_lock(keep, room, true) else {
        return;
    };
    if let Ok(Some(mut state)) = record(keep, room) {
        if state.lead.session != caller.origin.session
            && matches!(db.is_independent(&caller.origin.session), Ok(false))
        {
            state.wanted.retain(|_, ts| now - *ts <= 900.0);
            state.wanted.insert(caller.origin.session, now);
            let _ = save(keep, room, &state);
        }
    }
}

struct RoleAsk {
    id: String,
    origin: Origin,
    expires_at: f64,
    notified: bool,
}

// Only an explicitly room-visible ask opts into succession. An addressed ask
// stays with its session even if its payload also happens to mention the role.
fn open_role_asks(db: &BridgeStore, state: &RoomLead, now: f64) -> Result<Vec<RoleAsk>> {
    if !db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bridge_items
             WHERE room = ?1 AND kind = 'ask' AND to_session IS NULL
               AND expires_at > ?2 AND json_extract(data, '$.to_role') = 'lead')",
            rusqlite::params![state.room, now],
            |r| r.get::<_, bool>(0),
        )?)
    })? {
        return Ok(Vec::new());
    }
    db.ensure_lead_terms_table()?;
    let term = i64::try_from(state.term).context("lead term exceeds SQLite integer range")?;
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "WITH notices AS MATERIALIZED (
                 SELECT DISTINCT json_extract(data, '$.lead_role_ask_id') AS ask_id
                 FROM bridge_items
                 WHERE room = ?1 AND kind = 'ask' AND trust = 'observed' AND to_session = ?3
                   AND json_extract(data, '$.lead_term') = ?5
             ), answers AS MATERIALIZED (
                 SELECT seq, origin_session, to_session, observed_at, caused_by,
                        json_extract(data, '$.in_reply_to') AS in_reply_to
                 FROM bridge_items a
                 WHERE room = ?1 AND kind IN ('answer', 'decision') AND observed_at <= ?2
                   AND origin_session = CASE WHEN observed_at >= ?4 THEN ?3 ELSE (
                       SELECT t.session FROM bridge_lead_terms t
                       WHERE t.room = a.room AND t.term < ?5 AND t.at <= a.observed_at
                       ORDER BY t.term DESC LIMIT 1
                   ) END
             ), links AS MATERIALIZED (
                 SELECT caused_by AS ask_id, seq, origin_session, to_session, observed_at
                 FROM answers WHERE caused_by IS NOT NULL
                 UNION ALL
                 SELECT in_reply_to, seq, origin_session, to_session, observed_at
                 FROM answers WHERE in_reply_to IS NOT NULL AND in_reply_to IS NOT caused_by
             )
             SELECT i.id, i.origin_session, i.origin_provider, i.origin_worktree, i.expires_at,
                    n.ask_id IS NOT NULL
             FROM bridge_items i
             LEFT JOIN notices n ON n.ask_id = i.id
             WHERE i.room = ?1 AND i.kind = 'ask' AND i.to_session IS NULL AND i.expires_at > ?2
               AND i.observed_at <= ?2 AND json_extract(i.data, '$.to_role') = 'lead'
               AND NOT EXISTS (
                   SELECT 1 FROM links a
                   WHERE a.ask_id = i.id
                     AND (a.to_session IS NULL OR a.to_session = i.origin_session)
                     AND a.seq > i.seq AND a.observed_at >= i.observed_at
                     AND a.origin_session != i.origin_session
               )
             ORDER BY i.seq",
        )?;
        let rows = stmt
            .query_map(
                rusqlite::params![state.room, now, state.lead.session, state.since, term],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, f64>(4)?,
                        r.get::<_, bool>(5)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(id, session, provider, worktree, expires_at, notified)| {
                Ok(RoleAsk {
                    id,
                    origin: Origin {
                        provider: Provider::parse(&provider).context("unknown bridge provider")?,
                        session,
                        worktree,
                    },
                    expires_at,
                    notified,
                })
            })
            .collect()
    })
}

fn notify_role_asks(
    keep: &Path,
    db: &BridgeStore,
    state: &RoomLead,
    asks: &[RoleAsk],
    now: f64,
) -> Result<()> {
    // Publishing without a reachable inbox would use up this term's notice.
    let enrolled = db
        .session_by_id(&state.lead.session)?
        .is_some_and(|session| {
            session.room == state.room
                && session.provider == state.lead.provider
                && session.left_at.is_none()
                && session.muted_until.is_none_or(|until| until <= now)
                && session
                    .agent_pid
                    .map_or(session.last_seen >= now - store::PIDLESS_IDLE_SECS, |pid| {
                        scope::is_agent_process_alive(pid, session.agent_started_at)
                    })
        });
    if !enrolled {
        return Ok(());
    }
    for ask in asks
        .iter()
        .filter(|ask| !ask.notified && ask.origin.session != state.lead.session)
    {
        // Keep the request in its original thread. The targeted reminder
        // carries the ID alone and expires with the original.
        db.publish(
            PublishRequest {
                room: state.room.clone(),
                origin: ask.origin.clone(),
                to: Some(state.lead.session.clone()),
                kind: ItemKind::Ask,
                summary: format!(
                    "CSR lead reminder. Pull {} and link your answer to that ask.",
                    ask.id
                ),
                data: serde_json::json!({"lead_role_ask_id": ask.id, "lead_term": state.term}),
                trust: Trust::Observed,
                body: None,
                event_key: format!(
                    "lead-role-ask:{}:{}:{}",
                    ask.id,
                    state.term,
                    state.since.to_bits()
                ),
                caused_by: None,
                observed_at: now,
                ttl_secs: ask.expires_at.is_finite().then_some(ask.expires_at - now),
                enforce_body_cap: true,
            },
            Some(keep),
        )?;
    }
    Ok(())
}

fn prefer_previous_live_lead(
    keep: &Path,
    db: &BridgeStore,
    state: &RoomLead,
    candidates: &[election::Candidate],
    outcome: &mut election::Outcome,
    now: f64,
) -> Result<()> {
    let terms = db.list_lead_terms(&state.room)?;
    let previous = terms
        .iter()
        .rev()
        .map(|term| term.session.as_str())
        .chain(state.previous.iter().rev().map(String::as_str));
    for session in previous.filter(|session| *session != state.lead.session) {
        let Some(index) = candidates.iter().position(|candidate| {
            candidate
                .origin
                .as_ref()
                .is_some_and(|origin| origin.session == session)
                && candidate.mode == store::Mode::Interactive
                && candidate.filters.live.is_ok()
        }) else {
            continue;
        };
        if candidates[index].origin.as_ref().is_some_and(|origin| {
            super::super::pane_seat::confirmed_gone_at(
                keep,
                db,
                origin,
                &super::super::pane_seat::RealHerdr,
                now,
            )
        }) {
            if let Some(rank) = outcome.ranked.iter_mut().find(|rank| rank.index == index) {
                rank.scores = None;
                rank.rejected
                    .push("previous lead's verified pane is gone".into());
            }
            if outcome.winner == Some(index) {
                outcome.winner = outcome
                    .ranked
                    .iter()
                    .find(|rank| rank.scores.is_some())
                    .map(|rank| rank.index);
                outcome.reason = "highest-ranked remaining live candidate".into();
            }
            continue;
        }
        if outcome
            .ranked
            .iter()
            .any(|rank| rank.index == index && rank.scores.is_some())
        {
            outcome.winner = Some(index);
            outcome.reason = "last eligible live lead returned to the seat".into();
            return Ok(());
        }
    }
    Ok(())
}

fn refresh(keep: &Path, projects: &Path, room: &str, now: f64) -> Result<()> {
    let Some(state) = record(keep, room)?.filter(|s| due(s, now)) else {
        return Ok(());
    };
    let db = BridgeStore::open_for_hook(&store::default_path(keep))?;
    if state.ended && state.mode != Some(store::Mode::Headless) {
        reopen_interactive(keep, &db, room, &state, Some(now))?;
    }
    let interactive = state.mode.or(super::super::standing::presence_mode(
        &db,
        &state.lead.session,
    )?) == Some(store::Mode::Interactive);
    let process_gone = db.session_by_id(&state.lead.session)?.is_some_and(|s| {
        s.left_at.is_some()
            || s.agent_pid
                .zip(s.agent_started_at)
                .is_some_and(|(pid, start)| !scope::is_agent_process_alive(pid, Some(start)))
    });
    let pane_gone = !state.ended
        && !process_gone
        && interactive
        && super::super::pane_seat::confirmed_gone_at(
            keep,
            &db,
            &state.lead,
            &super::super::pane_seat::RealHerdr,
            now,
        );
    if pane_gone {
        db.mark_session_left(&state.lead.session, now)?;
    }
    let confirmed_gone = pane_gone || process_gone;
    if !state.ended && confirmed_gone {
        ended(keep, room, &state.lead.session)?;
    }
    let Some(state) = record(keep, room)?.filter(|s| due(s, now)) else {
        return Ok(());
    };

    let existing_seat = seat::read(keep, room).ok().flatten();
    let mut seat_gate_refused = false;
    let mut seat_failed = false;
    if seat::seat_enabled() && existing_seat.is_some() {
        match drive::tick(keep, projects, room, now) {
            Ok(drive::Outcome::Woke | drive::Outcome::LostConversationRestarted) => {
                let _take = take_lock(keep, room, false)?;
                let _guard = room_lock(keep, room, true)?;
                if let Some(mut latest) = record(keep, room)? {
                    latest.checked_at = now;
                    save(keep, room, &latest)?;
                }
                return Ok(());
            }
            Ok(drive::Outcome::GateRefused { .. }) => {
                seat_gate_refused = true;
            }
            Ok(_) => {}
            Err(e) => {
                eprintln!("bridge: seat driver tick: {e}");
            }
        }
        if let Some(s) = seat::read(keep, room).ok().flatten() {
            seat_failed = s.needs_election;
        }
    }

    let view = super::super::standing::of_record_in(keep, &db, room, &state, now)?;
    let root = config::repo_root(Path::new(&state.lead.worktree))?;
    let info = identity::load_with_keep(keep, &db, Some(projects), &state.lead)?;
    let mut labels = state.labels.clone();
    labels.insert(state.lead.provider.as_str().into(), info.label.clone());
    let cfg = config::load(keep, &root)?.config;
    let policy = policy::Policy::load(keep)?;
    let quota = report::quotas_at(&cfg, keep, None, &labels, now)?;
    // The companion already recorded this reading. Share one bounded cache read
    // across the election before taking the room lock.
    let codex_weekly = report::cached_codex_weekly(Some(&cfg), keep, now);
    let at_str = gates::short_clock_at(&cfg.defaults.timezone, now);

    let take_guard = take_lock(keep, room, false)?;
    let guard = room_lock(keep, room, true)?;
    let Some(mut state) = record(keep, room)?.filter(|latest| {
        due(latest, now)
            && latest.lead == state.lead
            && latest.since == state.since
            && latest.term == state.term
            && latest.ended == state.ended
            && latest.checked_at == state.checked_at
            && scope::is_enabled(keep)
    }) else {
        return Ok(());
    };
    // Run registration takes the same room lock.
    let runs = run_state::list(keep)?;
    let independent_incumbent = db.is_independent(&state.lead.session)?;
    state.labels = labels;
    state.info = Some(info.clone());
    if !independent_incumbent && !state.announced && !state.handoff.is_empty() {
        let caller = BoundCaller {
            room: room.into(),
            origin: state.lead.clone(),
        };
        announce(keep, &db, &caller, &mut state, &runs)?;
        drop(guard);
        drop(take_guard);
        return sync_states(keep, &runs, &state);
    }
    if !independent_incumbent {
        notify_recovery(keep, &db, &mut state, &quota, now)?;
    }

    let provider = state.lead.provider;
    let margin = cfg.defaults.auto_handoff_margin_pct;
    let seat_run_model = existing_seat
        .as_ref()
        .filter(|s| s.conversation.as_deref() == Some(state.lead.session.as_str()))
        .and_then(|s| runs.iter().find(|r| r.id == s.run))
        .map(|r| r.model.as_str());
    let lead_facts = eligible::facts(keep, &db, &state.lead, seat_run_model);
    let lead_judgment = eligible::judge(&policy, &lead_facts);
    let lead_reading =
        report::reading_for_model(Some(&cfg), keep, provider, lead_facts.model.as_deref(), now);
    let lead_headroom = lead_reading
        .weekly_left_pct
        .map(|left| left - lead_reading.weekly_floor_pct)
        .or_else(|| quota.headroom.get(provider.as_str()).copied());
    let lead_available = lead_reading.weekly_left_pct.map_or_else(
        || {
            quota
                .available
                .get(provider.as_str())
                .copied()
                .unwrap_or(false)
        },
        |left| left > lead_reading.weekly_floor_pct,
    );
    if lead_headroom.is_some_and(|left| left >= margin) && lead_available {
        state.force_hold = false;
    }

    let role_asks = open_role_asks(&db, &state, now)?;
    let waiting_count = has_waiting_work(&db, room, &state, &runs, &role_asks, now)?;
    let waiting_work = waiting_count > 0;
    let trigger = if independent_incumbent {
        Some(TriggerKind::T3NotEligible)
    } else if view.standing == Standing::Gone
        && (confirmed_gone || state.ended || waiting_work)
        && (confirmed_gone
            || !super::super::standing::active_turns(&db, room, now)?.contains(&state.lead.session))
    {
        Some(TriggerKind::T1GoneWaitingWork)
    } else if view.standing != Standing::Gone
        && state.pending
        && view.mode == store::Mode::Interactive
        && (now - state.since >= policy.election.pickup_secs as f64)
        && waiting_work
    {
        Some(TriggerKind::PickupTimeout)
    } else if view.standing != Standing::Gone
        && (!lead_judgment.eligible || lead_judgment.class != Some(eligible::Class::Lead))
    {
        Some(TriggerKind::T3NotEligible)
    } else if view.standing != Standing::Gone
        && !state.force_hold
        && (seat_gate_refused || seat_failed || lead_headroom.is_some_and(|left| left < margin))
    {
        Some(TriggerKind::T2QuotaOrSeatFailed)
    } else if view.standing != Standing::Gone
        && !state.force_hold
        && policy.election.challenge
        && (now - state.since >= policy.election.min_term_secs as f64)
        && !(view.mode == store::Mode::Interactive
            && candidates::factory_lead_can_turn(Some(&state), &runs, room, &state.lead.session))
    {
        Some(TriggerKind::T4Challenge)
    } else {
        None
    };
    // One blocker per blocked episode: clear the mark only when nothing blocks any more. Clearing
    // it on healthy quota re-posted a T3 or pickup blocker on every poll (CodeRabbit O09).
    if !matches!(
        trigger,
        Some(
            TriggerKind::T1GoneWaitingWork
                | TriggerKind::T2QuotaOrSeatFailed
                | TriggerKind::T3NotEligible
                | TriggerKind::PickupTimeout
        )
    ) {
        state.blocked_since = None;
    }

    if let Some(kind) = trigger {
        let include_incumbent = matches!(kind, TriggerKind::T4Challenge);
        let exclude_sessions = if include_incumbent {
            Vec::new()
        } else {
            vec![state.lead.session.clone()]
        };
        let exclude_seat_lanes = if (seat_gate_refused || seat_failed) && !include_incumbent {
            existing_seat
                .as_ref()
                .map(|s| vec![s.lane.clone()])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let next_term = next_room_term(keep, &db, room, Some(&state))?;
        let mut cands = candidates::gather(
            keep,
            &db,
            room,
            Some(&cfg),
            &policy,
            &candidates::GatherOpts {
                now,
                automatic: !matches!(kind, TriggerKind::T1GoneWaitingWork),
                include_incumbent,
                exclude_sessions: &exclude_sessions,
                exclude_seat_lanes: &exclude_seat_lanes,
            },
        )?;
        if include_incumbent {
            candidates::apply_cached_codex_weekly(&mut cands, Some(&cfg), codex_weekly);
        }
        let seed = election::seed(room, next_term);
        let mut outcome = if include_incumbent {
            election::elect_challenge(&cands, &policy, seed, margin)
        } else {
            election::elect(&cands, &policy, seed)
        };
        if kind == TriggerKind::T1GoneWaitingWork {
            prefer_previous_live_lead(keep, &db, &state, &cands, &mut outcome, now)?;
        }
        if let Some(winner_idx) = outcome.winner {
            let winner = &cands[winner_idx];
            let winner_is_incumbent = include_incumbent
                && (winner.incumbent
                    || winner
                        .origin
                        .as_ref()
                        .is_some_and(|o| o.session == state.lead.session));
            if !winner_is_incumbent {
                let from_name = super::published_pane_name(keep, provider, &state.lead.session);
                let to_name = winner
                    .origin
                    .as_ref()
                    .map(|o| super::published_pane_name(keep, o.provider, &o.session))
                    .unwrap_or_else(|| winner.label.clone());
                let reason = explain_transfer_reason(
                    kind,
                    &from_name,
                    &to_name,
                    waiting_count,
                    seat_gate_refused || seat_failed,
                    &state.lead.session,
                    winner,
                    &outcome,
                );
                // A low plan names the next Claude source with room (agy, an API lane) first.
                let advice = (matches!(kind, TriggerKind::T2QuotaOrSeatFailed)
                    && !(seat_gate_refused || seat_failed))
                    .then(|| crate::bridge::capacity::read(Some(&cfg), keep, now).advice())
                    .flatten();
                let reason = match advice {
                    Some(a) => format!("{reason}. {}", a.trim_end_matches('.')),
                    None => reason,
                };
                if !cfg.defaults.auto_handoff {
                    let recipient = winner
                        .origin
                        .as_ref()
                        .map(|o| o.session.clone())
                        .or_else(|| db.human_window(room).ok().flatten().map(|(sid, _)| sid));
                    if let Some(to_sid) = recipient {
                        let status_word = if view.standing == Standing::Gone {
                            "gone"
                        } else {
                            "due for hand-off"
                        };
                        let from_tag =
                            super::session_tag(keep, provider, &state.lead.session, None);
                        let winner_tag = match &winner.origin {
                            Some(o) => super::session_tag(keep, o.provider, &o.session, None),
                            None => winner.label.clone(),
                        };
                        let summary = format!(
                            "Lead {from_tag} is {status_word} and {waiting_count} items wait. Take the lead: {winner_tag} ranks first ({reason})."
                        );
                        let key = format!(
                            "auto-handoff-notice:{room}:{next_term}:{}",
                            state.since.to_bits()
                        );
                        db.publish(
                            PublishRequest {
                                room: room.into(),
                                origin: state.lead.clone(),
                                to: Some(to_sid),
                                kind: ItemKind::ContextState,
                                summary,
                                data: serde_json::json!({"lead_election_notice": true, "monitor": true, "term": next_term}),
                                trust: Trust::Observed,
                                body: None,
                                event_key: key,
                                caused_by: None,
                                observed_at: now,
                                ttl_secs: None,
                                enforce_body_cap: true,
                            },
                            Some(keep),
                        )?;
                    }
                    state.checked_at = now;
                    return save(keep, room, &state);
                }

                let scores_json = election::scores_json(&outcome).ok();
                let runner_up = outcome
                    .ranked
                    .iter()
                    .filter(|r| r.scores.is_some() && Some(r.index) != outcome.winner)
                    .map(|r| r.label.clone())
                    .next();
                let gap_secs = if view.standing == Standing::Gone {
                    let acting_until = state
                        .lease_until
                        .map_or(view.last_active, |u| u.max(view.last_active));
                    Some((now - acting_until).max(0.0))
                } else {
                    None
                };

                if let Some(lane_name) = &winner.seat_lane {
                    let current_left = lead_reading
                        .weekly_left_pct
                        .map(display_percent)
                        .unwrap_or_else(|| "unknown".into());
                    let next_left = winner
                        .inputs
                        .quota_left_pct
                        .map(display_percent)
                        .unwrap_or_else(|| "unknown".into());
                    let from_tag = super::session_tag(
                        keep,
                        provider,
                        &state.lead.session,
                        Some(&current_left),
                    );
                    let to_tag = match &winner.origin {
                        Some(o) => {
                            super::session_tag(keep, o.provider, &o.session, Some(&next_left))
                        }
                        None => format!("{} ({next_left}% left)", winner.label),
                    };
                    let notice = format!(
                        "Lead moved from {from_tag} to {to_tag} at {at_str}, term {next_term}: {reason}."
                    );
                    let winner_notice = format!(
                        "You are now the lead of this room (term {next_term}, since {at_str}): {reason}\n{notice}"
                    );
                    let handoff_brief = report::render(
                        report::Trigger::TakeLead {
                            notice: &winner_notice,
                            weekly: &quota.summary,
                            provider: winner.provider,
                        },
                        room,
                        keep,
                        projects,
                    )?;
                    let seat_worktree = existing_seat
                        .as_ref()
                        .filter(|s| &s.lane == lane_name)
                        .and_then(|s| runs.iter().find(|r| r.id == s.run))
                        .map(|r| r.worktree.clone())
                        .unwrap_or_else(|| PathBuf::from(&state.lead.worktree));
                    state.checked_at = now;
                    save(keep, room, &state)?;
                    drop(guard);
                    drop(take_guard);
                    let seat_run = super::super::launch::create_seat_for_election(
                        keep,
                        room,
                        &seat_worktree,
                        lane_name,
                        &state.lead,
                        &handoff_brief,
                        next_term,
                        seat::PendingSeatElection {
                            how: kind.how().to_owned(),
                            reason,
                            runner_up,
                            scores_json,
                            gap_secs,
                        },
                    )?;
                    super::super::launch::detached(keep, &seat_run, None)?;
                    return Ok(());
                }

                if let Some(candidate) = winner.origin.clone() {
                    let current_left = lead_reading
                        .weekly_left_pct
                        .or_else(|| quota.left.get(provider.as_str()).copied())
                        .map(display_percent)
                        .unwrap_or_else(|| "unknown".into());
                    let next_left = winner
                        .inputs
                        .quota_left_pct
                        .or_else(|| quota.left.get(candidate.provider.as_str()).copied())
                        .map(display_percent)
                        .unwrap_or_else(|| "unknown".into());
                    let from_tag = super::session_tag(
                        keep,
                        provider,
                        &state.lead.session,
                        Some(&current_left),
                    );
                    let to_tag = super::session_tag(
                        keep,
                        candidate.provider,
                        &candidate.session,
                        Some(&next_left),
                    );
                    let message = format_auto_move(
                        &from_tag, &to_tag, &at_str, next_term, &reason, &from_name,
                    );
                    let caller = BoundCaller {
                        room: room.into(),
                        origin: candidate,
                    };
                    let mut labels = state.labels.clone();
                    labels.insert(
                        caller.origin.provider.as_str().into(),
                        identity::load(&db, &caller.origin)?.label,
                    );
                    let new_state = Transfer {
                        keep,
                        projects,
                        db: &db,
                        caller: &caller,
                        runs: &runs,
                        prior: Some(state),
                    }
                    .record(
                        now,
                        &at_str,
                        labels,
                        quota,
                        &message,
                        TakeMode::Automatic {
                            recovery_at: margin,
                            meta: ElectionMeta {
                                how: kind.how(),
                                reason,
                                runner_up,
                                scores_json,
                                gap_secs,
                            },
                        },
                    )?;
                    drop(guard);
                    drop(take_guard);
                    return sync_states(keep, &runs, &new_state);
                }
            }
        } else if matches!(
            kind,
            TriggerKind::T1GoneWaitingWork
                | TriggerKind::T2QuotaOrSeatFailed
                | TriggerKind::T3NotEligible
                | TriggerKind::PickupTimeout
        ) && state.blocked_since.is_none()
            && (kind != TriggerKind::T1GoneWaitingWork || waiting_work)
        {
            post_blocker(keep, &db, &state, &quota, waiting_count, kind, now)?;
            state.blocked_since = Some(now);
        }
    }
    if !role_asks.is_empty()
        && view.standing != Standing::Gone
        && lead_judgment.eligible
        && lead_judgment.class == Some(eligible::Class::Lead)
        && !super::super::standing::active_turns(&db, room, now)?.contains(&state.lead.session)
    {
        notify_role_asks(keep, &db, &state, &role_asks, now)?;
    }
    state.checked_at = now;
    save(keep, room, &state)
}

fn post_blocker(
    keep: &Path,
    db: &BridgeStore,
    state: &RoomLead,
    quota: &report::Quotas,
    waiting_count: usize,
    trigger: TriggerKind,
    now: f64,
) -> Result<()> {
    let details: Vec<_> = [Provider::Claude, Provider::Codex, Provider::Agy]
        .into_iter()
        .map(|provider| {
            let lane = provider.as_str();
            let left = quota.left.get(lane).map_or_else(
                || "unknown quota".into(),
                |left| format!("{}% left", display_percent(*left)),
            );
            let reset = quota
                .resets
                .get(lane)
                .map(String::as_str)
                .unwrap_or("unknown");
            format!("{} ({left}, resets {reset})", provider.display_name())
        })
        .collect();
    let summary = if trigger == TriggerKind::T1GoneWaitingWork {
        let guidance = crate::bridge::independent::LEAD_TAKE_GUIDANCE;
        format!("No live lead candidate for {waiting_count} waiting items.{guidance}")
    } else {
        match crate::bridge::capacity::read(None, keep, now).words() {
            Some(c) => format!("No live lead candidate. {}. {c}", details.join(", ")),
            None => format!("No live lead candidate. {}", details.join(", ")),
        }
    };
    db.publish(
        PublishRequest {
            room: state.room.clone(),
            origin: state.lead.clone(),
            to: None,
            kind: ItemKind::Blocker,
            summary,
            data: serde_json::json!({"auto_handoff": true, "monitor": true}),
            trust: Trust::Observed,
            body: None,
            event_key: format!(
                "auto-lead-blocked:{}:{}",
                state.since.to_bits(),
                state.checked_at.to_bits()
            ),
            caused_by: None,
            observed_at: now,
            ttl_secs: None,
            enforce_body_cap: true,
        },
        Some(keep),
    )?;
    Ok(())
}

fn display_percent(value: f64) -> String {
    format!("{value:.1}").trim_end_matches(".0").to_owned()
}

fn unattended_phrase(rejected: &[String]) -> Option<String> {
    rejected.iter().find_map(|r| {
        let (word, rest) = r
            .strip_prefix("unattended for ")
            .map(|rest| ("unattended", rest))
            .or_else(|| r.strip_prefix("idle for ").map(|rest| ("idle", rest)))?;
        let mins = rest.split(" (").next()?.trim();
        (!mins.is_empty()).then(|| format!("{word} {mins}"))
    })
}

#[allow(clippy::too_many_arguments)]
fn explain_transfer_reason(
    kind: TriggerKind,
    from_name: &str,
    to_name: &str,
    waiting_count: usize,
    seat_failed: bool,
    incumbent_session: &str,
    winner: &election::Candidate,
    outcome: &election::Outcome,
) -> String {
    match kind {
        TriggerKind::PickupTimeout => {
            format!(
                "{from_name} did not pick up the hand-off in 10 min ({})",
                outcome.reason
            )
        }
        TriggerKind::T1GoneWaitingWork => {
            format!(
                "{from_name} is gone and {waiting_count} items wait ({})",
                outcome.reason
            )
        }
        TriggerKind::T3NotEligible => {
            format!("{from_name} is not eligible to lead ({})", outcome.reason)
        }
        TriggerKind::T2QuotaOrSeatFailed => {
            if seat_failed {
                format!("{from_name} seat failed ({})", outcome.reason)
            } else {
                format!("{from_name} low on weekly quota ({})", outcome.reason)
            }
        }
        TriggerKind::T4Challenge => {
            let unattended = outcome
                .ranked
                .iter()
                .find(|r| r.session.as_deref() == Some(incumbent_session))
                .and_then(|r| unattended_phrase(&r.rejected));
            match (winner.inputs.owner_window, unattended) {
                (true, Some(u)) => {
                    format!("the owner is typing in {to_name} and {from_name} was {u}")
                }
                (false, Some(u)) => format!("{from_name} was {u}"),
                (true, None) => {
                    format!("the owner is typing in {to_name} ({})", outcome.reason)
                }
                (false, None) => outcome.reason.clone(),
            }
        }
    }
}

fn format_auto_move(
    from_tag: &str,
    to_tag: &str,
    at_str: &str,
    term: u64,
    reason: &str,
    from_name: &str,
) -> String {
    let prefix = format!("lead moved from {from_tag} to {to_tag} at {at_str}, term {term}: ");
    let suffix = format!("; {from_name} now observes");
    let budget = super::super::MAX_SUMMARY_BYTES.saturating_sub(prefix.len() + suffix.len());
    let capped_reason = if budget > 0 {
        item::truncate_utf8(reason, budget)
    } else {
        ""
    };
    let out = format!("{prefix}{capped_reason}{suffix}");
    item::truncate_utf8(&out, super::super::MAX_SUMMARY_BYTES).to_owned()
}

fn notify_recovery(
    keep: &Path,
    db: &BridgeStore,
    state: &mut RoomLead,
    quota: &report::Quotas,
    now: f64,
) -> Result<()> {
    for (lane, available) in &quota.available {
        let Some(left) = quota.left.get(lane) else {
            continue;
        };
        let pending = state.recovering.get(lane);
        let recovered = pending.map_or(state.available.get(lane) == Some(&false), |margin| {
            quota.headroom.get(lane).is_some_and(|left| left >= margin)
        });
        if *available && recovered {
            let display = state.labels.get(lane).cloned().unwrap_or_else(|| {
                Provider::parse(lane).map_or_else(|| lane.clone(), |p| label(p, None))
            });
            db.publish(
                PublishRequest {
                    room: state.room.clone(),
                    origin: state.lead.clone(),
                    to: Some(state.lead.session.clone()),
                    kind: ItemKind::ContextState,
                    summary: format!("{display} lane available again ({left:.1}% left)"),
                    data: serde_json::json!({"local_weekly_gate": true, "monitor": true}),
                    trust: Trust::Observed,
                    body: None,
                    event_key: format!(
                        "weekly-gate:{}:{lane}:{}",
                        state.room,
                        state.checked_at.to_bits()
                    ),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                    enforce_body_cap: true,
                },
                Some(keep),
            )?;
            state.recovering.remove(lane);
        }
        state.available.insert(lane.clone(), *available);
    }
    Ok(())
}

pub(in crate::bridge) struct Duty {
    keep: PathBuf,
    room: String,
    session: String,
    key: String,
}

impl Duty {
    pub(in crate::bridge) fn start(keep: &Path, label: String) -> Option<Self> {
        if !scope::is_enabled(keep) {
            return None;
        }
        let db = BridgeStore::open_for_hook(&store::default_path(keep)).ok()?;
        let scope::BindResult::Bound(caller) = scope::bind_mcp(&db) else {
            return None;
        };
        let _guard = room_lock(keep, &caller.room, true).ok()?;
        let mut state = record(keep, &caller.room).ok()??;
        if state.ended
            || state.lead.session != caller.origin.session
            || db.is_independent(&caller.origin.session).ok()?
        {
            return None;
        }
        let key = uuid::Uuid::new_v4().to_string();
        let (label, _) = super::super::sanitize::sanitize_summary(&label).ok()?;
        state.duties.insert(key.clone(), label);
        save(keep, &caller.room, &state).ok()?;
        Some(Self {
            keep: keep.into(),
            room: caller.room,
            session: caller.origin.session,
            key,
        })
    }
}

impl Drop for Duty {
    fn drop(&mut self) {
        let Ok(_guard) = room_lock(&self.keep, &self.room, false) else {
            return;
        };
        if let Ok(Some(mut state)) = record(&self.keep, &self.room) {
            if !state.ended
                && state.lead.session == self.session
                && state.duties.remove(&self.key).is_some()
            {
                let _ = save(&self.keep, &self.room, &state);
            }
        }
    }
}

#[cfg(test)]
#[path = "auto_tests.rs"]
mod auto_tests;

#[cfg(test)]
#[path = "monitor_role_tests.rs"]
mod role_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ordinary_seat_poll_waits_sixty_seconds() {
        let mut state = new_record(
            Origin {
                provider: Provider::Claude,
                session: "fixture".into(),
                worktree: "/fixture".into(),
            },
            100.,
        );
        state.checked_at = 100.;
        assert!(!due(&state, 130.));
        assert!(!due(&state, 159.));
        assert!(due(&state, 160.));
    }

    #[test]
    fn session_end_closes_only_the_verbatim_lead_id() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo = tmp.path().join("repo");
        scope::tests::init_git_repo(&repo);
        scope::set_enabled(&keep, true, "test", &[Provider::Claude]).unwrap();
        let (room, worktree) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        )
        .unwrap();
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        for (sid, other) in [("abc", "claude:abc"), ("claude:abc", "abc")] {
            let owner = Origin {
                provider: Provider::Claude,
                session: sid.into(),
                worktree: worktree.clone(),
            };
            let now = store::now_secs();
            store::explicit_join(&db, &room, &owner, None, now).unwrap();
            let mut state = new_record(owner, now);
            state.room = room.clone();
            save(&keep, &room, &state).unwrap();
            crate::hooks::session_end::close_room_lead(&keep, &repo, Some(other));
            assert!(!record(&keep, &room).unwrap().unwrap().ended);
            crate::hooks::session_end::close_room_lead(&keep, &repo, Some(sid));
            assert!(record(&keep, &room).unwrap().unwrap().ended);
        }
    }

    #[test]
    fn recovery_notifies_once_and_process_exit_preserves_closing_duties() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep");
        let repo = tmp.path().join("repo");
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&repo)
            .status()
            .unwrap()
            .success());
        scope::set_enabled(&keep, true, "test", &[Provider::Agy, Provider::Claude]).unwrap();
        let (room, worktree) = scope::resolve_room(
            &repo,
            std::time::Instant::now() + std::time::Duration::from_secs(2),
        )
        .unwrap();
        let owner = Origin {
            provider: Provider::Claude,
            session: uuid::Uuid::new_v4().to_string(),
            worktree,
        };
        let db = BridgeStore::open(&store::default_path(&keep)).unwrap();
        let now = store::now_secs();
        store::explicit_join(&db, &room, &owner, None, now).unwrap();
        observe_model(&db, &owner, Some("claude-opus-4")).unwrap();
        fs::write(
            keep.join("bridge.toml"),
            include_str!("../../../tests/fixtures/bridge/lead.toml"),
        )
        .unwrap();
        fs::write(keep.join("agy-usage.json"),json!({"at":now,"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","left":0.96}]}]}).to_string()).unwrap();
        let mut state = new_record(owner.clone(), now);
        state.room = room.clone();
        state.info = Some(identity::load(&db, &owner).unwrap());
        fs::create_dir_all(keep.join("usage")).unwrap();
        fs::write(
            keep.join("usage").join(format!("{}.json", owner.session)),
            json!({"at": now, "model": {"id": "claude-opus-5-5"}}).to_string(),
        )
        .unwrap();
        state.labels.insert("agy".into(), "AGY (Neon)".into());
        state.available.insert("claude".into(), false);
        fs::write(
            keep.join("usage-history.jsonl"),
            json!({"kind":"seven_day","at":now,"used":5,"resets":now+3600.}).to_string(),
        )
        .unwrap();
        state
            .duties
            .insert("process".into(), "Verify running on 33554092".into());
        save(&keep, &room, &state).unwrap();
        let projects = tmp.path().join("projects");
        fs::create_dir_all(projects.join("fixture")).unwrap();
        let log = projects
            .join("fixture")
            .join(format!("{}.jsonl", owner.session));
        let owner_turn = |s: &str| {
            json!({"cwd":owner.worktree,"type":"user","message":{"role":"user","content":s}})
                .to_string()
        };
        fs::write(&log, owner_turn("Always check the export.")).unwrap();
        let compact = || report::render(report::Trigger::Compact, &room, &keep, &projects).unwrap();
        assert!(compact()
            .contains("Owner's standing rules (quoted history):\n“Always check the export.”"));
        fs::write(&log, owner_turn("Read the updated manifest.")).unwrap();
        let refreshed = compact();
        assert!(refreshed.contains("Read the updated manifest."));
        assert!(!refreshed.contains("Always check the export."));
        for at in [now, now + 61.] {
            refresh(&keep, &projects, &room, at).unwrap();
        }
        let rows = db
            .pull_list(&owner.session, &room, None, None, 20, now)
            .unwrap();
        let updates: Vec<_> = rows
            .iter()
            .filter(|r| r.item.summary.contains("lane available again"))
            .collect();
        assert_eq!(updates.len(), 1);
        assert!(updates[0]
            .item
            .summary
            .contains("Claude Code (Opus) lane available again (95.0% left)"));
        assert!(updates[0]
            .deliveries
            .iter()
            .any(|d| d.recipient == owner.session));
        let identity = current(&keep, &room).unwrap();
        assert_eq!(identity.label, "Claude Code (Opus)");
        assert_eq!(identity.origin, owner);
        // A delayed session-end from a different lead cannot close the room.
        ended(&keep, &room, "other").unwrap();
        assert!(current(&keep, &room).is_some());
        let active = record(&keep, &room).unwrap().unwrap();
        crate::hooks::session_end::close_room_lead(&keep, &repo, Some(&owner.session));
        let ended_by_hook = record(&keep, &room).unwrap().unwrap();
        assert!(
            ended_by_hook.ended
                && ended_by_hook
                    .closing_note
                    .contains("Verify running on 33554092")
        );
        save(&keep, &room, &active).unwrap();
        store::explicit_join(&db, &room, &owner, Some((u32::MAX, 1)), now).unwrap();
        refresh(&keep, &projects, &room, now + 122.).unwrap();
        assert!(current(&keep, &room).is_none());
        let closed = record(&keep, &room).unwrap().unwrap();
        assert!(closed.ended && closed.closing_note.contains("Verify running on 33554092"));
        ended(&keep, &room, &owner.session).unwrap();
        assert_eq!(
            closed.closing_note,
            record(&keep, &room).unwrap().unwrap().closing_note
        );
    }
}
