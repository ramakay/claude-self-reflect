//! Single-use wait for agy's own background run_command completion channel.
//! No child agent, detached daemon, terminal input, or automatic rearming.
use super::*;
use anyhow::{ensure, Context, Result};

type Process = (u32, i64);

fn files(keep: &Path, session: &str, host: Process) -> Files {
    // Disjoint from Claude, and a different generation for a rebound host.
    let mut f = Files::new(keep, &format!("{}:{}:{session}", host.0, host.1));
    f.dir = keep
        .join("bridge-agy-wait")
        .join(f.dir.file_name().expect("session digest"));
    f
}

fn live(keep: &Path, db: &BridgeStore, session: &str, room: &str, host: Process) -> bool {
    if !scope::is_provider_enabled(keep, Provider::Agy)
        || !wake_setting::enabled(keep)
        || !scope::is_agent_process_alive(host.0, Some(host.1))
    {
        return false;
    }
    let Ok(rows) = db.sessions_for_pid(host.0) else {
        return false;
    };
    let mut active = rows
        .iter()
        .filter(|r| r.agent_started_at == Some(host.1) && r.left_at.is_none());
    active.next().is_some_and(|r| {
        r.provider == Provider::Agy
            && r.session == session
            && r.room == room
            && r.muted_until.is_none_or(|until| until <= store::now_secs())
    }) && active.next().is_none()
}

pub(in crate::bridge) fn submit(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    session: &str,
    now: f64,
    automatic: bool,
) -> Option<&'static str> {
    if !super::super::native_wake::automatic_candidate(sent) {
        return None;
    }
    let row = db.session_by_id(session).ok()??;
    let host = row.agent_pid.zip(row.agent_started_at)?;
    let f = files(keep, session, host);
    if !f.live() {
        return None;
    }
    if !live(keep, db, session, &sent.item.room, host) {
        return Some("no_verified_target");
    }
    submit_to(keep, db, sent, session, now, automatic, Provider::Agy, f).map(|result| {
        if result == "submitted" {
            "agy_wait_taken"
        } else {
            result
        }
    })
}

pub(super) fn begin(
    keep: &Path,
    db: &BridgeStore,
    session: &str,
    room: &str,
    host: Process,
) -> Result<(Waiter, Option<String>)> {
    let f = files(keep, session, host);
    let lock = f.lock()?;
    ensure!(
        !f.live() && live(keep, db, session, room, host),
        "agy wait is already armed or not eligible"
    );
    let now = store::now_secs();
    let waiter = Waiter::start(f, now)?.context("cancelled agy wait")?;
    // Cover publish racing startup, preserving --no-wake, mute, TTL and hourly limits.
    let pointer = db
        .with_conn(|c| gap_candidate(c, session, now, false))
        .ok()
        .flatten()
        .and_then(|sent| {
            herdr_wake::register(
                keep,
                db,
                &sent,
                session,
                Provider::Agy,
                now,
                herdr_wake::Claim::Automatic,
            )
            .ok()
        });
    if pointer.is_some() {
        let _ = waiter.files.replace(now, "ended");
    }
    drop(lock);
    Ok((waiter, pointer))
}

pub(super) fn wait(
    waiter: &Waiter,
    db: &BridgeStore,
    session: &str,
    room: &str,
    host: Process,
    deadline: Instant,
) -> Option<String> {
    while Instant::now() < deadline
        && waiter.current()
        && live(&waiter.files.keep, db, session, room, host)
    {
        if waiter.files.wake().is_file() {
            return waiter.take_as(session, store::now_secs(), Provider::Agy);
        }
        std::thread::sleep(POLL.min(deadline.saturating_duration_since(Instant::now())));
    }
    None
}

pub(in crate::bridge) fn run(keep: &Path, seconds: u64) -> Result<()> {
    ensure!(
        (1..=600).contains(&seconds)
            && scope::is_provider_enabled(keep, Provider::Agy)
            && wake_setting::enabled(keep)
            && std::env::var_os("CSR_BRIDGE_RUN").is_none()
            && std::env::var("CSR_DISABLE_RECURSIVE_HOOKS").as_deref() != Ok("1"),
        "agy wait is off or managed"
    );
    let host = scope::agent_process_for_join(Provider::Agy)
        .context("requires an interactive agy parent")?;
    ensure!(
        standing::verified_process_mode(Provider::Agy, host.0) == Some(Mode::Interactive)
            && pane_start::owns_tty(host.0) == Some(true),
        "requires the enrolled interactive agy terminal"
    );
    let db = BridgeStore::open_for_hook(&store::default_path(keep))?;
    let scope::BindResult::Bound(caller) = scope::lookup_mcp(&db) else {
        anyhow::bail!("missing agy enrollment")
    };
    let session = &caller.origin.session;
    let (room, _) = scope::resolve_room_in(
        keep,
        &std::env::current_dir()?,
        Instant::now() + crate::process::GIT_TIMEOUT,
    )
    .context("missing agy room")?;
    ensure!(
        caller.origin.provider == Provider::Agy && caller.room == room,
        "wrong agent or room"
    );
    let (waiter, ready) = begin(keep, &db, session, &room, host)?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let pointer = ready.or_else(|| wait(&waiter, &db, session, &room, host, deadline));
    if let Some(pointer) = pointer.filter(|_| live(keep, &db, session, &room, host)) {
        writeln!(io::stdout().lock(), "{pointer}")?;
    }
    Ok(())
}
