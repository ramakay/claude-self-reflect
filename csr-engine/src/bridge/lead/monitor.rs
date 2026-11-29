use super::*;

// The pane relay runs outside model calls. Serialize meter transitions across
// panes and persist an idempotency key before advancing the observed state.
pub(in crate::bridge) fn poll(keep: &Path, now: f64) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    let Ok(mut last) = LAST.try_lock() else {
        return;
    };
    if last.is_some_and(|at| at.elapsed().as_secs() < 60) {
        return;
    }
    *last = Some(std::time::Instant::now());
    drop(last);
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
        if state.room.is_empty() || state.ended || now - state.checked_at < 60. {
            continue;
        }
        if let Err(e) = refresh(keep, &state.room, now) {
            eprintln!("bridge: checking lead: {e}");
        }
    }
}

fn refresh(keep: &Path, room: &str, now: f64) -> Result<()> {
    let Some(mut state) = record(keep, room)?.filter(|s| !s.ended && now - s.checked_at >= 60.)
    else {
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
    let info = identity::load_with_keep(keep, &db, None, &state.lead)?;
    state
        .labels
        .insert(state.lead.provider.as_str().into(), info.label.clone());
    state.info = Some(info);
    let cfg = config::load(keep, &root)?.config;
    let quota = report::quotas(&cfg, keep, None, &state.labels)?;
    let _guard = room_lock(keep, room, true)?;
    let Some(mut latest) = record(keep, room)?
        .filter(|s| !s.ended && s.since == state.since && s.checked_at == state.checked_at)
    else {
        return Ok(());
    };
    latest.labels = state.labels;
    latest.info = state.info;
    let mut state = latest;
    for (lane, available) in quota.available {
        if available && state.available.get(&lane) == Some(&false) {
            let left = quota.left[&lane];
            let display = state.labels.get(&lane).cloned().unwrap_or_else(|| {
                Provider::parse(&lane).map_or_else(|| lane.clone(), |p| label(p, None))
            });
            db.publish(
                PublishRequest {
                    room: room.into(),
                    origin: state.lead.clone(),
                    to: Some(state.lead.session.clone()),
                    kind: ItemKind::ContextState,
                    summary: format!("{display} lane available again ({left:.1}% left)"),
                    data: serde_json::json!({"local_weekly_gate":true}),
                    trust: Trust::Observed,
                    body: None,
                    event_key: format!("weekly-gate:{room}:{lane}:{}", state.checked_at.to_bits()),
                    caused_by: None,
                    observed_at: now,
                    ttl_secs: None,
                    enforce_body_cap: true,
                },
                Some(keep),
            )?;
        }
        state.available.insert(lane, available);
    }
    state.checked_at = now;
    save(keep, room, &state)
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
            refresh(&keep, &room, at).unwrap();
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
        refresh(&keep, &room, now + 122.).unwrap();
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
