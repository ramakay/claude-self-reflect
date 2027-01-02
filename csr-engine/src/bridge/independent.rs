use std::path::Path;

use anyhow::{ensure, Context, Result};

use super::{
    item::{Origin, Provider},
    lead, run_state, scope,
    store::{self, BridgeStore, SessionRecord},
};

pub(super) const LEAD_TAKE_GUIDANCE: &str =
    " Open an eligible session in this room and run csr-engine companion bridge lead take.";

pub(super) fn requested() -> bool {
    std::env::var_os("CSR_BRIDGE_INDEPENDENT").is_some_and(|value| value == "1")
}

pub(super) fn require_eligible(db: &BridgeStore, session: &str) -> Result<()> {
    ensure!(
        !db.is_independent(session)?,
        "An independent session cannot take the lead."
    );
    Ok(())
}

pub(super) fn require_eligible_bound(
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    chain: &[scope::ProcInfo],
) -> Result<()> {
    require_eligible(db, &origin.session)?;
    if let Some((host, Provider::Claude)) = nearest_host(chain) {
        ensure!(
            origin.provider != Provider::Claude
                || db.claude_window_mode(room, (host.pid, host.started_at_us))? != Some(true),
            "An independent session cannot take the lead."
        );
    }
    Ok(())
}

pub(super) fn at_path(keep: &Path, session: &str) -> Result<bool> {
    Ok(read_store(keep)?
        .map(|db| db.is_independent(session))
        .transpose()?
        .unwrap_or(false))
}

pub(super) fn read_store(keep: &Path) -> Result<Option<BridgeStore>> {
    let path = store::default_path(keep);
    path.try_exists()?
        .then(|| BridgeStore::open_read_only_for_hook(&path))
        .transpose()
}

pub(super) fn authority_store(keep: &Path) -> Result<Option<BridgeStore>> {
    let path = store::default_path(keep);
    if !keep.try_exists()? {
        return Ok(None);
    }
    // Recovery can move the database aside while it holds the exclusive gate.
    let _gate = super::integrity::lock_shared(&path)?;
    path.try_exists()?
        .then(|| BridgeStore::open_read_only(&path))
        .transpose()
}

#[derive(Debug)]
pub(super) struct CurrentLead;

impl std::fmt::Display for CurrentLead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hand off the lead before enabling independent mode.")
    }
}

impl std::error::Error for CurrentLead {}

pub(super) fn refuse_current_lead(keep: &Path, room: &str, origin: &Origin) -> Result<()> {
    ensure!(
        !lead::record(keep, room)?.is_some_and(|state| {
            !state.ended
                && state.lead.provider == origin.provider
                && state.lead.session == origin.session
        }),
        CurrentLead
    );
    Ok(())
}

pub(super) fn ended_lead_error(keep: &Path, room: &str) -> Result<()> {
    if let Some(db) = authority_store(keep)? {
        require_eligible_caller(&db, room)?;
    }
    ensure!(!requested(), "An independent session cannot act as lead.");
    Ok(())
}

pub(super) fn require_eligible_caller(db: &BridgeStore, room: &str) -> Result<()> {
    let independent = db.independent_in_room(room)?;
    if independent.is_empty() {
        return Ok(());
    }
    let chain = scope::ancestor_chain(scope::current_ppid());
    let Some((host, provider)) = nearest_host(&chain) else {
        return Ok(());
    };
    if provider == Provider::Claude {
        ensure!(
            db.claude_window_mode(room, (host.pid, host.started_at_us))? != Some(true),
            "An independent session cannot act as lead."
        );
    }
    let reported = reported_session(host, provider);
    let rows = process_sessions(db, host, provider)?;
    let verified = reported.filter(|session| {
        provider == Provider::Claude || rows.iter().any(|row| &row.session == session)
    });
    let is_independent = match verified {
        Some(session) => independent.contains(&session),
        None => rows.iter().any(|row| independent.contains(&row.session)),
    };
    ensure!(
        !is_independent,
        "An independent session cannot act as lead."
    );
    Ok(())
}

fn nearest_host(chain: &[scope::ProcInfo]) -> Option<(&scope::ProcInfo, Provider)> {
    chain
        .iter()
        .find_map(|proc| Some((proc, scope::provider_of_comm(&proc.comm)?)))
}

fn reported_session(host: &scope::ProcInfo, provider: Provider) -> Option<String> {
    match provider {
        Provider::Claude => claude_session(host.pid),
        Provider::Codex => super::codex::host::thread_from_env(),
        Provider::Pi => None,
        Provider::Agy => None,
    }
}

fn process_sessions(
    db: &BridgeStore,
    host: &scope::ProcInfo,
    provider: Provider,
) -> Result<Vec<SessionRecord>> {
    let mut rows = db.sessions_for_pid(host.pid)?;
    rows.retain(|row| row.provider == provider && row.agent_started_at == Some(host.started_at_us));
    Ok(rows)
}

fn verify_hook_session(
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    host: &scope::ProcInfo,
) -> Result<()> {
    let reported = reported_session(host, origin.provider);
    if origin.provider == Provider::Claude {
        ensure!(
            reported.as_deref() == Some(origin.session.as_str()),
            "The hook session differs from the live Claude session."
        );
        return Ok(());
    }
    if let Some(session) = &reported {
        ensure!(
            session == &origin.session,
            "The hook session differs from the live session."
        );
        if origin.provider == Provider::Codex {
            let row = db.session_by_id(session)?;
            let verified = match row {
                Some(row) => {
                    row.provider == origin.provider
                        && row.room == room
                        && row.agent_pid.zip(row.agent_started_at)
                            == Some((host.pid, host.started_at_us))
                }
                None => !super::codex::host::shared_host(host.pid),
            };
            ensure!(
                verified,
                "The bridge could not verify the hook session's exact identity."
            );
            return Ok(());
        }
    }
    let rows = process_sessions(db, host, origin.provider)?;
    let matching = |row: &SessionRecord| row.session == origin.session && row.room == room;
    ensure!(
        (origin.provider != Provider::Codex || !super::codex::host::shared_host(host.pid))
            && matches!(rows.as_slice(), [row] if matching(row)),
        "The bridge could not verify the hook session's exact identity."
    );
    Ok(())
}

fn claude_session(pid: u32) -> Option<String> {
    let dir = crate::claude_sessions::sessions_dir()?;
    Some(crate::claude_sessions::session_of(&dir, pid)?.session_id)
}

pub(super) fn verify_cli(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
) -> Result<()> {
    let chain = scope::ancestor_chain(scope::current_ppid());
    verify_cli_identity(keep, db, room, origin, agent, &chain)?;
    ensure!(
        std::env::var_os("CSR_BRIDGE_RUN").is_none()
            && !lead::worker_session(&run_state::list(keep)?, &origin.session, &chain),
        "An independent mode change requires an unmanaged session."
    );
    Ok(())
}

pub(super) fn verify_cli_identity(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    chain: &[scope::ProcInfo],
) -> Result<()> {
    ensure!(
        scope::is_provider_enabled(keep, origin.provider),
        "The bridge is disabled for this provider."
    );
    let (host, provider) = nearest_host(chain)
        .context("Run this command from the session whose bridge mode you want to change.")?;
    ensure!(
        provider == origin.provider && agent == Some((host.pid, host.started_at_us)),
        "Bridge mode changes require the calling session's own process."
    );
    let verified = if provider == Provider::Claude {
        claude_session(host.pid).as_deref() == Some(origin.session.as_str())
            && db
                .session_by_id(&origin.session)?
                .is_none_or(|row| row.provider == provider && row.room == room)
    } else if provider == Provider::Codex {
        matches!(scope::lookup_mcp(db), scope::BindResult::Bound(caller)
            if caller.room == room
                && caller.origin.provider == provider
                && caller.origin.session == origin.session)
            && db
                .session_by_id(&origin.session)?
                .is_some_and(|row| row.agent_pid.zip(row.agent_started_at) == agent)
    } else {
        let rows = db.sessions_for_pid(host.pid)?;
        let mut bound = rows.iter().filter(|row| {
            row.provider == provider
                && row.agent_started_at == Some(host.started_at_us)
                && row.left_at.is_none()
        });
        bound
            .next()
            .is_some_and(|row| row.room == room && row.session == origin.session)
            && bound.next().is_none()
    };
    ensure!(
        verified,
        "The bridge could not verify the calling session's exact identity."
    );
    Ok(())
}

// Hold the same lock as a lead transfer through the enrollment transaction. A busy
// lock aborts the hook before it can enroll as eligible or record an owner prompt.
pub(super) fn with_hook_setting<T>(
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    apply: impl FnOnce(Option<bool>) -> Result<T>,
) -> Result<T> {
    if std::env::var_os("CSR_BRIDGE_RUN").is_some() {
        return apply(None);
    }
    let env = requested();
    if origin.provider == Provider::Claude && agent.is_none() {
        // Without a process identity, a new session could be a relay after /clear.
        // Skip enrollment (and hence presence) until a later hook can disambiguate.
        ensure!(
            !env && !db.has_independent_claude_window(room)?,
            "No bridge host process for independent enrollment."
        );
    }
    let claude_window = if origin.provider == Provider::Claude {
        agent
            .map(|agent| db.claude_window_mode(room, agent))
            .transpose()?
            .flatten()
    } else {
        None
    };
    if !env && claude_window != Some(true) {
        // An exact, previously marked session can resume in a new Claude process.
        // Seed its window only after verifying the session file. An explicit opt-in
        // in this window prevents historical marks from restoring window inheritance.
        if origin.provider != Provider::Claude
            || agent.is_none()
            || claude_window == Some(false)
            || !db.is_independent(&origin.session)?
        {
            return apply(None);
        }
    }
    let chain = scope::ancestor_chain(scope::current_ppid());
    let (host, provider) =
        nearest_host(&chain).context("No bridge host process for independent enrollment.")?;
    ensure!(
        provider == origin.provider && agent == Some((host.pid, host.started_at_us)),
        "Independent enrollment requires the calling session's own process."
    );
    verify_hook_session(db, room, origin, host)?;
    let keep = db
        .path()
        .parent()
        .context("Missing bridge data directory.")?;
    let marked = db.is_independent(&origin.session)?;
    // Hooks for an established mark still check the host's session file.
    if marked && (provider != Provider::Claude || claude_window == Some(true)) {
        return apply(None);
    }
    if lead::worker_session(&run_state::list(keep)?, &origin.session, &chain) {
        return apply(None);
    }
    let _guard = lead::room_lock_fast(keep, room)?;
    verify_hook_session(db, room, origin, host)?;
    ensure!(
        scope::is_agent_process_alive(host.pid, Some(host.started_at_us)),
        "The bridge host process changed during enrollment."
    );
    if !env {
        let window = db.claude_window_mode(room, (host.pid, host.started_at_us))?;
        let marked = db.is_independent(&origin.session)?;
        if !window.unwrap_or(marked) {
            return apply(None);
        }
        if !marked {
            // Enrollment atomically rejects a different live binding and allows a reaped
            // session to return under its newly verified host.
            ensure!(
                db.session_by_id(&origin.session)?
                    .is_none_or(|row| row.provider == provider && row.room == room),
                "The hook session belongs to a different provider or room."
            );
        }
    }
    refuse_current_lead(keep, room, origin).inspect_err(|error| {
        if error.is::<CurrentLead>() {
            eprintln!("{CurrentLead}");
        }
    })?;
    apply(Some(true))
}

pub(super) fn enroll_hook(
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
    parent_root: Option<&str>,
) -> Result<bool> {
    with_hook_setting(db, room, origin, agent, |setting| {
        store::ensure_enrolled_with_mode(db, room, origin, agent, now, parent_root, setting)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_claude_process_skips_enrollment_only_in_a_relay_room() {
        let tmp = tempfile::tempdir().unwrap();
        let db = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();
        let origin = |session: &str| Origin {
            provider: Provider::Claude,
            session: session.into(),
            worktree: "fixture".into(),
        };
        let now = store::now_secs();
        store::explicit_join_with_mode(
            &db,
            "relay-room",
            &origin("relay"),
            Some((12345, 1)),
            now,
            Some(true),
        )
        .unwrap();

        let cleared = origin("cleared");
        assert!(enroll_hook(&db, "relay-room", &cleared, None, now, None).is_err());
        assert!(db.session_by_id(&cleared.session).unwrap().is_none());

        let ordinary = origin("ordinary");
        assert!(enroll_hook(&db, "ordinary-room", &ordinary, None, now, None).unwrap());
        assert!(!db.is_independent(&ordinary.session).unwrap());

        store::explicit_join_with_mode(
            &db,
            "relay-room",
            &origin("relay"),
            Some((12345, 1)),
            now,
            Some(false),
        )
        .unwrap();
        assert!(enroll_hook(&db, "relay-room", &cleared, None, now, None).unwrap());
        assert!(!db.is_independent(&cleared.session).unwrap());
    }
}
