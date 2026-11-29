use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const POLL_SECS: u64 = 60;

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
            let _ = tokio::task::spawn_blocking(move || poll(&keep, &projects, store::now_secs()))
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

fn poll(keep: &Path, projects: &Path, now: f64) {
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
    !state.ended
        && (now - state.checked_at >= POLL_SECS as f64 || (state.automatic && !state.announced))
}

fn refresh(keep: &Path, projects: &Path, room: &str, now: f64) -> Result<()> {
    let Some(state) = record(keep, room)?.filter(|s| due(s, now)) else {
        return Ok(());
    };
    let db = BridgeStore::open_for_hook(&store::default_path(keep))?;
    if db.session_by_id(&state.lead.session)?.is_some_and(|s| {
        s.left_at.is_some()
            || s.agent_pid
                .zip(s.agent_started_at)
                .is_some_and(|(pid, start)| !scope::is_agent_process_alive(pid, Some(start)))
    }) {
        return ended(keep, room, &state.lead.session);
    }
    let root = config::repo_root(Path::new(&state.lead.worktree))?;
    let info = identity::load_with_keep(keep, &db, Some(projects), &state.lead)?;
    let mut labels = state.labels.clone();
    labels.insert(state.lead.provider.as_str().into(), info.label.clone());
    let cfg = config::load(keep, &root)?.config;
    let quota = report::quotas_at(&cfg, keep, None, &labels, now)?;
    let _take = take_lock(keep, room, false)?;
    let guard = room_lock(keep, room, true)?;
    let Some(mut state) = record(keep, room)?.filter(|latest| {
        due(latest, now)
            && latest.lead == state.lead
            && latest.since == state.since
            && latest.checked_at == state.checked_at
            && scope::is_enabled(keep)
    }) else {
        return Ok(());
    };
    state.labels = labels;
    state.info = Some(info);
    if state.automatic && !state.announced {
        let runs = run_state::list(keep)?;
        let caller = BoundCaller {
            room: room.into(),
            origin: state.lead.clone(),
        };
        announce(keep, &db, &caller, &mut state, &runs)?;
        drop(guard);
        return sync_states(keep, &runs, &state);
    }
    notify_recovery(keep, &db, &mut state, &quota, now)?;
    let provider = state.lead.provider;
    let margin = cfg.defaults.auto_handoff_margin_pct;
    let headroom = quota.headroom.get(provider.as_str());
    if headroom.is_some_and(|left| *left >= margin)
        && quota.available.get(provider.as_str()) == Some(&true)
    {
        state.force_hold = false;
        state.blocked_since = None;
    }
    if cfg.defaults.auto_handoff && !state.force_hold && headroom.is_some_and(|left| *left < margin)
    {
        let runs = run_state::list(keep)?;
        if let Some(candidate) = best_candidate(keep, &state, &quota, &runs, now)? {
            let current_left = display_percent(quota.left[provider.as_str()]);
            let next_left = display_percent(quota.left[candidate.provider.as_str()]);
            let current_name = provider.display_name();
            let next_name = candidate.provider.display_name();
            let message = format!(
                "lead moved from {current_name} ({current_left}% left) to {next_name} ({next_left}% left); {current_name} now observes"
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
            let state = Transfer {
                keep,
                projects,
                db: &db,
                caller: &caller,
                runs: &runs,
                prior: Some(state),
            }
            .record(
                now,
                labels,
                quota,
                &message,
                TakeMode::Automatic {
                    recovery_at: margin,
                },
            )?;
            drop(guard);
            return sync_states(keep, &runs, &state);
        }
        if state.blocked_since.is_none() {
            post_blocker(keep, &db, &state, &quota, now)?;
            state.blocked_since = Some(now);
        }
    }
    state.checked_at = now;
    save(keep, room, &state)
}

fn best_candidate(
    keep: &Path,
    state: &RoomLead,
    quota: &report::Quotas,
    runs: &[Run],
    now: f64,
) -> Result<Option<Origin>> {
    Ok(
        store::read_room_peers(&store::default_path(keep), &state.room, now)?
            .into_iter()
            .filter(|peer| {
                let lane = peer.provider.as_str();
                peer.provider != state.lead.provider
                    && !state.recovering.contains_key(lane)
                    && quota.available.get(lane) == Some(&true)
                    && quota.headroom.get(lane).is_some_and(|left| *left > 0.)
                    && peer
                        .agent_pid
                        .zip(peer.agent_started_at)
                        .is_some_and(|(pid, start)| {
                            let chain = scope::ancestor_chain(pid);
                            chain
                                .first()
                                .is_some_and(|p| p.pid == pid && p.started_at_us == start)
                                && !worker_session(runs, &peer.session, &chain)
                        })
            })
            .max_by(|a, b| {
                quota.left[a.provider.as_str()]
                    .total_cmp(&quota.left[b.provider.as_str()])
                    .then_with(|| a.last_seen.total_cmp(&b.last_seen))
                    .then_with(|| b.session.cmp(&a.session))
            })
            .map(|p| Origin {
                provider: p.provider,
                session: p.session,
                worktree: p.worktree,
            }),
    )
}

fn post_blocker(
    keep: &Path,
    db: &BridgeStore,
    state: &RoomLead,
    quota: &report::Quotas,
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
    db.publish(
        PublishRequest {
            room: state.room.clone(),
            origin: state.lead.clone(),
            to: None,
            kind: ItemKind::Blocker,
            summary: format!("No live lead candidate. {}", details.join(", ")),
            data: serde_json::json!({"auto_handoff":true}),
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
                    data: serde_json::json!({"local_weekly_gate":true}),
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
        if state.ended || state.lead.session != caller.origin.session {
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
mod tests {
    use super::*;
    use serde_json::json;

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
