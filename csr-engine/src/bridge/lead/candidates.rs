//! S12 part 3: gather real candidates for lead election (WP4).
//! See `.plans/release-10.1.4/s12/DESIGN.md` sections 8.2, 8.3, 8.4, and 16.

use super::{
    election::{Candidate, Filters, Inputs},
    eligible::{self, ModelFacts},
    identity::{self, TranscriptLookup},
    lease::{self, CacheClass},
    policy::Policy,
    report, seat,
};
use crate::bridge::{
    config, gates,
    item::{Origin, Provider},
    routing::Job,
    run_state::{self, Run},
    scope,
    standing::{self, Standing},
    store::{self, BridgeStore, Mode, SessionRecord},
    team,
};
use anyhow::Result;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    process::Command,
};

#[derive(Debug, Clone, Default)]
pub(crate) struct GatherOpts<'a> {
    pub now: f64,
    pub automatic: bool,
    pub include_incumbent: bool,
    pub exclude_sessions: &'a [String],
    pub exclude_seat_lanes: &'a [String],
}

pub(in crate::bridge) fn apply_cached_codex_weekly(
    candidates: &mut [Candidate],
    cfg: Option<&crate::bridge::schema::Config>,
    cached: Option<f64>,
) {
    let Some(left) = cached else { return };
    for candidate in candidates
        .iter_mut()
        .filter(|candidate| candidate.incumbent && candidate.provider == Provider::Codex)
    {
        let paid_seat = candidate
            .seat_lane
            .as_ref()
            .and_then(|name| cfg?.lanes.get(name))
            .is_some_and(crate::bridge::api_lane::is_api);
        if !paid_seat {
            candidate.inputs.quota_left_pct.get_or_insert(left);
        }
    }
}

pub(super) fn check_live_process(
    provider: Provider,
    pid: Option<u32>,
    started_at: Option<i64>,
    has_presence: bool,
) -> std::result::Result<(), String> {
    if !has_presence {
        return Err("missing bridge_presence row".to_owned());
    }
    let Some((pid, start)) = pid.zip(started_at) else {
        return Err("missing agent process id".to_owned());
    };
    let Some(info) = scope::proc_info(pid) else {
        return Err(format!("process {pid} is not running"));
    };
    if info.started_at_us != start {
        return Err(format!("process {pid} start time mismatch"));
    }
    let comm_ok = scope::provider_of_comm(&info.comm) == Some(provider)
        || (cfg!(test) && pid == std::process::id());
    if !comm_ok {
        return Err(format!(
            "process {pid} ({}) is not {}",
            info.comm,
            provider.as_str()
        ));
    }
    Ok(())
}

fn to_item_provider(p: &crate::bridge::schema::Provider) -> Provider {
    match p {
        crate::bridge::schema::Provider::Claude => Provider::Claude,
        crate::bridge::schema::Provider::Codex => Provider::Codex,
        crate::bridge::schema::Provider::Agy => Provider::Agy,
    }
}

fn resolve_lane_model(lane: &crate::bridge::schema::Lane) -> Option<String> {
    match &lane.model {
        crate::bridge::schema::Model::Literal(s) => Some(s.clone()),
        crate::bridge::schema::Model::Resolve { resolve } => {
            let cmd_args: Vec<String> = resolve
                .iter()
                .map(|a| a.replace("{effort}", lane.effort.as_deref().unwrap_or("")))
                .collect();
            let first = cmd_args.first()?;
            gates::output(Command::new(first).args(&cmd_args[1..])).ok()
        }
    }
}

fn load_room_sessions(db: &BridgeStore, room: &str) -> Result<Vec<SessionRecord>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT session, provider, worktree, agent_pid, agent_started_at,
                    last_seen, muted_until, left_at, room
             FROM bridge_sessions
             WHERE room = ?1 AND left_at IS NULL
             ORDER BY last_seen DESC, session ASC",
        )?;
        let rows = stmt
            .query_map([room], |row| {
                let prov_raw: String = row.get(1)?;
                let provider = Provider::parse(&prov_raw).ok_or(rusqlite::Error::InvalidQuery)?;
                Ok(SessionRecord {
                    session: row.get(0)?,
                    provider,
                    worktree: row.get(2)?,
                    agent_pid: row.get::<_, Option<i64>>(3)?.map(|v| v as u32),
                    agent_started_at: row.get(4)?,
                    last_seen: row.get(5)?,
                    muted_until: row.get(6)?,
                    left_at: row.get(7)?,
                    room: row.get(8)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    })
}

fn last_turn_times(db: &BridgeStore, room: &str) -> Result<HashMap<String, f64>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT session, MAX(updated_at) FROM bridge_turns
             WHERE room = ?1 GROUP BY session",
        )?;
        let rows = stmt
            .query_map([room], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        Ok(rows)
    })
}

fn launched_by(run: &Run, lead_rec: Option<&super::RoomLead>, session: &str) -> bool {
    // A handoff can reroute run.lead while preserving the original launcher.
    lead_rec
        .and_then(|rec| rec.launchers.get(&run.id))
        .map_or(run.lead.session == session, |o| o.session == session)
}

fn launched_by_session(runs: &[&Run], lead_rec: Option<&super::RoomLead>, session: &str) -> u32 {
    runs.iter()
        .filter(|r| launched_by(r, lead_rec, session))
        .count() as u32
}

pub(super) fn factory_lead_can_turn(
    lead_rec: Option<&super::RoomLead>,
    runs: &[Run],
    room: &str,
    session: &str,
) -> bool {
    lead_rec.is_some_and(|rec| {
        !rec.ended
            && rec.lead.session == session
            && std::env::var("CSR_NO_FACTORY_LEAD_HOLD").as_deref() != Ok("1")
            && runs.iter().any(|run| {
                run.room == room && launched_by(run, Some(rec), session) && run_state::alive(run)
            })
    })
}

pub(crate) fn gather(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    cfg: Option<&crate::bridge::schema::Config>,
    policy: &Policy,
    opts: &GatherOpts<'_>,
) -> Result<Vec<Candidate>> {
    gather_with_lookup(
        keep,
        db,
        room,
        cfg,
        policy,
        opts,
        TranscriptLookup::Discover,
    )
}

pub(in crate::bridge) fn gather_with_lookup(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    cfg: Option<&crate::bridge::schema::Config>,
    policy: &Policy,
    opts: &GatherOpts<'_>,
    lookup: TranscriptLookup,
) -> Result<Vec<Candidate>> {
    let sessions = load_room_sessions(db, room)?;
    let independent = db.independent_in_room(room)?;
    let presence_map: HashMap<String, store::Presence> = db
        .with_conn(|c| store::read_presence_conn(c, room))
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.session.clone(), p))
        .collect();
    let lead_rec = super::record(keep, room)?;
    let seat_enabled = seat::seat_enabled();
    let seat_rec = if seat_enabled {
        seat::read(keep, room).ok().flatten()
    } else {
        None
    };
    let all_runs = run_state::list(keep).unwrap_or_default();
    let live_non_seat_runs: Vec<&Run> = all_runs
        .iter()
        .filter(|r| r.room == room && !r.seat && super::in_progress(r))
        .collect();
    let total_live_runs = live_non_seat_runs.len() as u32;
    let max_live_runs = cfg.map_or(4, |c| c.safety.max_live_runs as u32);
    let human_window_sid = db
        .verified_human_window(room)
        .ok()
        .flatten()
        .map(|(sid, _)| sid);
    let active = standing::active_turns(db, room, opts.now).unwrap_or_default();
    let turn_times = last_turn_times(db, room).unwrap_or_default();
    let standing_view = lead_rec.as_ref().and_then(|rec| {
        standing::of_record_with_lookup(keep, db, room, rec, opts.now, lookup).ok()
    });
    let roster_ctx: HashMap<String, Option<u32>> =
        team::roster_cached(keep, db, room, team::Viewer::default(), opts.now)
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.session, m.ctx_percent))
            .collect();

    let standing_lead_session = standing_view
        .as_ref()
        .filter(|v| v.standing != Standing::Gone)
        .map(|v| v.origin.session.clone());
    let last_lead_session = lead_rec.as_ref().map(|r| r.lead.session.clone());

    let configured_seat_lanes: HashSet<&str> = cfg
        .filter(|_| seat_enabled)
        .map(|c| {
            c.lanes
                .iter()
                .filter(|(_, l)| l.job == Some(Job::Lead))
                .map(|(name, _)| name.as_str())
                .collect()
        })
        .unwrap_or_default();

    let seated_conv_handled_by_lane: Option<(String, String)> = seat_rec.as_ref().and_then(|s| {
        let conv = s.conversation.as_ref()?;
        configured_seat_lanes
            .contains(s.lane.as_str())
            .then(|| (s.lane.clone(), conv.clone()))
    });

    let session_by_id: HashMap<String, &SessionRecord> =
        sessions.iter().map(|s| (s.session.clone(), s)).collect();

    let mut out = Vec::new();

    for row in &sessions {
        if independent.contains(&row.session)
            || opts.exclude_sessions.iter().any(|s| s == &row.session)
        {
            continue;
        }
        if seated_conv_handled_by_lane
            .as_ref()
            .is_some_and(|(_, conv)| conv == &row.session)
        {
            continue;
        }
        let is_standing_lead = standing_lead_session
            .as_deref()
            .is_some_and(|sid| sid == row.session);
        if is_standing_lead && !opts.include_incumbent {
            continue;
        }

        let origin = Origin {
            provider: row.provider,
            session: row.session.clone(),
            worktree: row.worktree.clone(),
        };
        let presence = presence_map.get(&row.session);
        let mode = presence.map_or(Mode::Headless, |p| p.mode);

        let is_seated_conv = seat_rec
            .as_ref()
            .and_then(|s| s.conversation.as_deref())
            .is_some_and(|c| c == row.session);

        let between_turns_with_driver = is_standing_lead
            && standing_view
                .as_ref()
                .is_some_and(|v| v.standing == Standing::BetweenTurns && v.driver.is_some());

        let live = if between_turns_with_driver {
            Ok(())
        } else {
            check_live_process(
                row.provider,
                row.agent_pid,
                row.agent_started_at,
                presence.is_some(),
            )
        };
        // Unlike the ordinary active-turn check, the T4 hold must have a verified
        // process identity. Reuse the live filter and exclude driver/seat paths.
        let active_interactive_incumbent = opts.automatic
            && is_standing_lead
            && mode == Mode::Interactive
            && !is_seated_conv
            && live.is_ok()
            && !between_turns_with_driver
            && active.contains(&row.session)
            && standing_view.as_ref().is_some_and(|v| {
                v.origin.session == origin.session
                    && v.origin.provider == origin.provider
                    && v.standing == Standing::Live
                    && v.mode == Mode::Interactive
            });

        let proc_chain = row.agent_pid.map(scope::ancestor_chain).unwrap_or_default();
        let last_active = turn_times
            .get(&row.session)
            .copied()
            .unwrap_or(row.last_seen)
            .max(row.last_seen);

        let can_turn = match mode {
            Mode::Interactive => {
                if !opts.automatic
                    || active.contains(&row.session)
                    || factory_lead_can_turn(lead_rec.as_ref(), &all_runs, room, &row.session)
                {
                    Ok(())
                } else if standing::session_idle_gone(last_active, opts.now) {
                    Err(format!(
                        "idle for {:.0} min (limit {:.0} min)",
                        (opts.now - last_active).max(0.0) / 60.0,
                        standing::IDLE_SECS / 60.0
                    ))
                } else {
                    let attended_limit = policy.election.attended_secs as f64;
                    let human_at = presence.and_then(|p| p.human_at);
                    match human_at {
                        Some(at) if (opts.now - at).max(0.0) <= attended_limit => Ok(()),
                        Some(at) => Err(format!(
                            "unattended for {:.0} min (limit {:.0} min)",
                            (opts.now - at).max(0.0) / 60.0,
                            attended_limit / 60.0
                        )),
                        // A live interactive agent can be a better challenger even when no
                        // prompt was typed. Its recent activity proves availability, not owner intent.
                        None if opts.include_incumbent
                            && live.is_ok()
                            && (opts.now - last_active).max(0.0) <= attended_limit =>
                        {
                            Ok(())
                        }
                        None => Err("no human prompt recorded in interactive session".to_owned()),
                    }
                }
            }
            Mode::Headless => {
                let has_live_driver = lead_rec
                    .as_ref()
                    .filter(|rec| rec.lead.session == row.session)
                    .and(standing_view.as_ref())
                    .is_some_and(|v| v.driver.is_some());
                if is_seated_conv || has_live_driver {
                    Ok(())
                } else {
                    Err("headless session has no seat or live driver".to_owned())
                }
            }
        };

        let can_command = if super::worker_session(&all_runs, &row.session, &proc_chain) {
            Err("session is a managed worker run".to_owned())
        } else {
            Ok(())
        };

        let facts = eligible::facts_with_lookup(keep, db, &origin, None, lookup);
        let judgment = eligible::judge(policy, &facts);
        let model_filter = judgment.as_result().map(|_| ()).map_err(str::to_owned);

        let quota =
            report::reading_for_model(cfg, keep, row.provider, facts.model.as_deref(), opts.now);
        let quota_filter = Ok(());

        let cache_class = if row.provider == Provider::Claude {
            identity::transcript_facts(keep, &row.session, lookup).cache_class
        } else {
            CacheClass::Unknown
        };
        let lease_secs = lease::length(policy, row.provider, cache_class).secs;
        let quiet_secs = if active.contains(&row.session) {
            Some(0.0)
        } else {
            Some((opts.now - last_active).max(0.0))
        };

        let ctx_used = roster_ctx
            .get(&row.session)
            .copied()
            .flatten()
            .map(|pct| f64::from(pct) / 100.0);

        let label = super::label(row.provider, facts.model.as_deref());
        let holds_lead = last_lead_session
            .as_deref()
            .is_some_and(|sid| sid == row.session);
        let incumbent_age_secs = if is_standing_lead {
            lead_rec.as_ref().map(|rec| (opts.now - rec.since).max(0.0))
        } else {
            None
        };

        out.push(Candidate {
            origin: Some(origin),
            seat_lane: is_seated_conv
                .then(|| seat_rec.as_ref().map(|s| s.lane.clone()))
                .flatten(),
            label,
            provider: row.provider,
            mode,
            model: judgment,
            filters: Filters {
                live,
                can_turn,
                can_command,
                model: model_filter,
                quota: quota_filter,
            },
            inputs: Inputs {
                quota_left_pct: quota.weekly_left_pct,
                quota_floor_pct: quota.weekly_floor_pct,
                quota_5h_left_pct: quota.five_hour_left_pct,
                quiet_secs,
                lease_secs,
                holds_lead,
                live_runs_launched: launched_by_session(
                    &live_non_seat_runs,
                    lead_rec.as_ref(),
                    &row.session,
                ),
                total_live_runs,
                max_live_runs,
                owner_window: human_window_sid
                    .as_deref()
                    .is_some_and(|sid| sid == row.session),
                context_used: ctx_used,
            },
            incumbent: is_standing_lead,
            incumbent_age_secs,
            active_interactive_incumbent,
        });
    }

    if let Some(c) = cfg.filter(|_| seat_enabled) {
        for (lane_name, lane) in &c.lanes {
            if lane.job != Some(Job::Lead) {
                continue;
            }
            if opts.exclude_seat_lanes.iter().any(|l| l == lane_name) {
                continue;
            }
            let matching_seat = seat_rec.as_ref().filter(|s| &s.lane == lane_name);
            let matching_conv = matching_seat.and_then(|s| s.conversation.clone());
            if let Some(conv) = &matching_conv {
                if independent.contains(conv) || opts.exclude_sessions.iter().any(|s| s == conv) {
                    continue;
                }
            }
            let is_standing_lead = matching_conv
                .as_deref()
                .zip(standing_lead_session.as_deref())
                .is_some_and(|(conv, standing)| conv == standing);
            if is_standing_lead && !opts.include_incumbent {
                continue;
            }

            let provider = to_item_provider(&lane.provider);
            let live_on_lane = all_runs
                .iter()
                .filter(|r| r.room == room && r.lane == *lane_name && super::in_progress(r))
                .count();
            let seat_run = matching_seat.and_then(|s| all_runs.iter().find(|r| r.id == s.run));

            let live = if let Some(s) = matching_seat.filter(|s| s.paused || s.needs_election) {
                Err(s
                    .pause_reason
                    .clone()
                    .unwrap_or_else(|| "seat paused".to_owned()))
            } else if !config::executable(&lane.binary) {
                Err(format!("seat binary {} is not executable", lane.binary))
            } else if !is_standing_lead && live_on_lane >= lane.max_live {
                Err(format!(
                    "seat lane {lane_name} at max_live ({live_on_lane}/{})",
                    lane.max_live
                ))
            } else {
                Ok(())
            };

            let can_command = if lane.grants.command.is_empty()
                || lane.grants.command.iter().any(|g| g.contains("bridge run"))
            {
                Ok(())
            } else {
                Err("seat lane grants do not include bridge run".to_owned())
            };

            let model_name = seat_run
                .map(|r| r.model.clone())
                .filter(|m| !m.is_empty())
                .or_else(|| resolve_lane_model(lane));
            let facts = ModelFacts {
                model: model_name.clone(),
                effort: lane.effort.clone(),
                source: "lane config",
            };
            let judgment = eligible::judge(policy, &facts);
            let model_filter = judgment.as_result().map(|_| ()).map_err(str::to_owned);

            let quota = report::reading_for_lane(
                cfg,
                keep,
                lane,
                provider,
                facts.model.as_deref(),
                opts.now,
            );

            let conv_session = matching_conv
                .as_deref()
                .and_then(|conv| session_by_id.get(conv).copied());
            let origin = conv_session.map(|r| Origin {
                provider: r.provider,
                session: r.session.clone(),
                worktree: r.worktree.clone(),
            });
            let (quiet_secs, lease_secs, ctx_used, launched) = if let Some(conv) = &matching_conv {
                let last_active = turn_times
                    .get(conv)
                    .copied()
                    .or_else(|| conv_session.map(|r| r.last_seen))
                    .unwrap_or(opts.now);
                let q = if active.contains(conv) {
                    Some(0.0)
                } else {
                    Some((opts.now - last_active).max(0.0))
                };
                let l = lease::length(policy, provider, CacheClass::Unknown).secs;
                let ctx = roster_ctx
                    .get(conv)
                    .copied()
                    .flatten()
                    .map(|pct| f64::from(pct) / 100.0);
                let launched = launched_by_session(&live_non_seat_runs, lead_rec.as_ref(), conv);
                (q, l, ctx, launched)
            } else {
                (
                    None,
                    lease::length(policy, provider, CacheClass::Unknown).secs,
                    None,
                    0,
                )
            };

            let holds_lead = matching_conv
                .as_deref()
                .zip(last_lead_session.as_deref())
                .is_some_and(|(conv, last)| conv == last);
            let incumbent_age_secs = if is_standing_lead {
                lead_rec.as_ref().map(|rec| (opts.now - rec.since).max(0.0))
            } else {
                None
            };

            out.push(Candidate {
                origin,
                seat_lane: Some(lane_name.clone()),
                label: lane_name.clone(),
                provider,
                mode: Mode::Headless,
                model: judgment,
                filters: Filters {
                    live,
                    can_turn: Ok(()),
                    can_command,
                    model: model_filter,
                    quota: Ok(()),
                },
                inputs: Inputs {
                    quota_left_pct: quota.weekly_left_pct,
                    quota_floor_pct: quota.weekly_floor_pct,
                    quota_5h_left_pct: quota.five_hour_left_pct,
                    quiet_secs,
                    lease_secs,
                    holds_lead,
                    live_runs_launched: launched,
                    total_live_runs,
                    max_live_runs,
                    owner_window: false,
                    context_used: ctx_used,
                },
                incumbent: is_standing_lead,
                incumbent_age_secs,
                active_interactive_incumbent: false,
            });
        }
    }

    Ok(out)
}
