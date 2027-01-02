//! Pi is an opt-in independent receiver. Never launch another CLI or type into a terminal.
use super::{
    herdr_wake,
    item::{Origin, Provider},
    scope,
    store::{self, BridgeStore, PublishOutcome},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

// The Homebrew Pi CLI runs as Node. On Darwin pbi_name stays "node" even
// after Pi sets process.title. Never treat Node itself as a provider.
pub(super) fn is_pi_process(host: &scope::ProcInfo) -> bool {
    if scope::provider_of_comm(&host.comm) == Some(Provider::Pi) {
        return true;
    }
    #[cfg(target_os = "macos")]
    if host.comm == "node" && host.pid > 1 {
        use crate::process::CommandDeadline;
        let Ok(out) = std::process::Command::new("/bin/ps")
            .args(["-p", &host.pid.to_string(), "-o", "comm="])
            .output_with_deadline(Duration::from_millis(180))
        else {
            return false;
        };
        return out.status.success()
            && matches!(
                String::from_utf8_lossy(&out.stdout).trim(),
                "pi" | "pi-coding-agent"
            )
            && scope::is_agent_process_alive(host.pid, Some(host.started_at_us));
    }
    false
}

pub(super) fn pi_environment() -> bool {
    std::env::var("PI_CODING_AGENT").as_deref() == Ok("true")
        && std::env::var("AI_AGENT").as_deref() == Ok("pi")
}

fn detach(db: &BridgeStore, sid: &str, room: &str, process: (u32, i64), now: f64) -> Result<bool> {
    db.with_conn(|conn|{
        let tx=conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let active:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM bridge_sessions WHERE session=?1 AND room=?2 AND provider='pi'
             AND agent_pid=?3 AND agent_started_at=?4 AND left_at IS NULL)",
            rusqlite::params![sid,room,process.0,process.1],|r|r.get(0))?;
        if active {store::mark_sessions_left_tx(&tx,&[sid.to_string()],now)?;}
        tx.commit()?;
        Ok(active)
    })
}
fn valid_session(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id && !u.is_nil())
}

fn socket_path(directory: &Path, id: &str) -> PathBuf {
    let mut name = String::with_capacity(69);
    use std::fmt::Write;
    for b in Sha256::digest(id.as_bytes()) {
        write!(name, "{b:02x}").expect("write to String");
    }
    name.push_str(".sock");
    directory.join(name)
}

#[cfg(unix)]
fn endpoint(directory: &Path, id: &str) -> Result<PathBuf> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let uid = unsafe { libc::geteuid() };
    let dir = std::fs::symlink_metadata(directory)?;
    ensure!(
        dir.is_dir() && dir.uid() == uid && dir.mode() & 0o077 == 0,
        "private directory required"
    );
    let path = socket_path(directory, id);
    let socket = std::fs::symlink_metadata(&path)?;
    ensure!(
        socket.file_type().is_socket() && socket.uid() == uid,
        "missing local Pi receiver"
    );
    Ok(path)
}

fn allowed(
    db: &BridgeStore,
    session: &str,
    room: &str,
    process: (u32, i64),
    item: &str,
    now: f64,
) -> Result<bool> {
    let valid = db.with_conn(|conn| {
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bridge_herdr_wakes w
       JOIN bridge_sessions s ON s.session=w.recipient AND s.room=w.room AND s.provider=w.provider
       JOIN bridge_items i ON i.id=w.item_id AND i.room=w.room AND i.to_session=s.session
       JOIN bridge_inbox b ON b.recipient=s.session AND b.item_id=i.id
       WHERE w.room=?1 AND w.recipient=?2 AND w.item_id=?3 AND w.provider='pi'
        AND s.agent_pid=?4 AND s.agent_started_at=?5 AND s.left_at IS NULL
        AND (s.muted_until IS NULL OR s.muted_until<=?6)
        AND w.sent_at BETWEEN ?6-8 AND ?6 AND i.expires_at>?6 AND b.state='pending')",
            rusqlite::params![room, session, item, process.0, process.1, now],
            |row| row.get::<_, bool>(0),
        )?)
    })?;
    Ok(valid && db.is_independent(session)?)
}

pub(super) fn receiver(
    keep: &Path,
    session: &str,
    check: Option<&str>,
    disconnect: bool,
) -> Result<()> {
    ensure!(
        std::env::var("CSR_PI_WAKE_ENABLE").as_deref() == Ok("1")
            && valid_session(session)
            && pi_environment()
            && (disconnect || scope::is_provider_enabled(keep, Provider::Pi)),
        "Pi extension and vendor consent required"
    );
    let host = scope::proc_info(scope::current_ppid()).context("no parent")?;
    ensure!(is_pi_process(&host), "requires a verified Pi process");
    let process = (host.pid, host.started_at_us);
    let (room, worktree) = scope::resolve_room_in(
        keep,
        &std::env::current_dir()?,
        Instant::now() + crate::process::GIT_TIMEOUT,
    )
    .context("missing room")?;
    let db = BridgeStore::open(&store::default_path(keep))?;
    if disconnect {
        let stopped = detach(&db, session, &room, process, store::now_secs())?;
        println!("{}", json!({"detached":stopped,"sessionId":session}));
    } else if let Some(item) = check {
        ensure!(
            allowed(&db, session, &room, process, item, store::now_secs())?,
            "not pending"
        );
        println!(
            "{}",
            json!({"sessionId":session,"itemId":item,"requestId":item,"authorized":true})
        );
    } else {
        let origin = Origin {
            provider: Provider::Pi,
            session: session.into(),
            worktree,
        };
        let _guard = super::lead::room_lock_fast(keep, &room)?;
        db.reap_dead_sessions(Some(&room), store::now_secs())?;
        let resumable = db.with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM bridge_sessions WHERE session=?1 AND room=?2
              AND provider='pi' AND reaped=1 AND left_at IS NOT NULL)",
                rusqlite::params![session, room],
                |r| r.get::<_, bool>(0),
            )?)
        })?;
        ensure!(
            resumable
                || db
                    .session_by_id(session)?
                    .is_none_or(|r| r.provider == Provider::Pi
                        && r.room == room
                        && r.agent_pid.zip(r.agent_started_at) == Some(process)
                        && r.left_at.is_none()),
            "session is already bound or has left"
        );
        ensure!(
            db.sessions_for_pid(host.pid)?
                .iter()
                .all(|r| r.left_at.is_some() || r.session == session),
            "another active session bound to Pi process"
        );
        super::independent::refuse_current_lead(keep, &room, &origin)?;
        store::explicit_join_with_mode(
            &db,
            &room,
            &origin,
            Some(process),
            store::now_secs(),
            Some(true),
        )?;
        println!("{}", json!({"joined":true,"sessionId":session,"room":room}));
    }
    Ok(())
}

#[cfg(unix)]
fn push(path: &Path, session: &str, item: &str) -> Result<&'static str> {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        os::unix::net::UnixStream,
    };
    let mut socket = UnixStream::connect(path)?;
    socket.set_read_timeout(Some(Duration::from_millis(2400)))?;
    socket.set_write_timeout(Some(Duration::from_millis(400)))?;
    writeln!(
        socket,
        "{}",
        json!({"session_id":session,"request_id":item,"item_id":item,"version":1})
    )?;
    let mut line = String::new();
    BufReader::new(socket.take(1025)).read_line(&mut line)?;
    ensure!(
        line.len() <= 1024 && line.ends_with('\n'),
        "truncated response"
    );
    let reply: Value = serde_json::from_str(&line)?;
    Ok(match reply["status"].as_str() {
        Some("handoff_attempted") if reply["request_id"] == item => "pi_handoff_attempted",
        Some("refused") => "pi_not_ready",
        _ => "submission_unconfirmed",
    })
}

pub(super) fn submit(
    keep: &Path,
    db: &BridgeStore,
    sent: &PublishOutcome,
    session: &str,
    now: f64,
    automatic: bool,
) -> &'static str {
    #[cfg(not(unix))]
    {
        let _ = (keep, db, sent, session, now, automatic);
        "wake_unavailable"
    }
    #[cfg(unix)]
    {
        if !valid_session(session) || !super::native_wake::automatic_candidate(sent) {
            return "no_verified_target";
        }
        let Ok(Some(row)) = db.session_by_id(session) else {
            return "no_verified_target";
        };
        let Some((pid, start)) = row.agent_pid.zip(row.agent_started_at) else {
            return "no_verified_target";
        };
        if !db.is_independent(session).unwrap_or(false)
            || !scope::proc_info(pid).is_some_and(|p| p.started_at_us == start && is_pi_process(&p))
        {
            return "no_verified_target";
        }
        let directory = PathBuf::from(format!("/tmp/csrpi-{}", unsafe { libc::geteuid() }));
        let Ok(path) = endpoint(&directory, session) else {
            return "pi_receiver_unavailable";
        };
        let claim = if automatic {
            herdr_wake::Claim::AutomaticOwnProcess
        } else {
            herdr_wake::Claim::ManualQueue
        };
        if let Err(why) = herdr_wake::register(keep, db, sent, session, Provider::Pi, now, claim) {
            return why;
        }
        if !allowed(
            db,
            session,
            &sent.item.room,
            (pid, start),
            &sent.item.id,
            now,
        )
        .unwrap_or(false)
        {
            return "no_pending_delivery";
        }
        push(&path, session, &sent.item.id).unwrap_or("submission_unconfirmed")
    }
}
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn pi_does_not_enroll_a_generic_node_process() {
        let mut host = scope::proc_info(std::process::id()).unwrap();
        host.comm = "node".to_string();
        assert!(!is_pi_process(&host));
        host.comm = "pi".to_string();
        assert!(is_pi_process(&host));
        host.comm = "pi-helper".to_string();
        assert!(!is_pi_process(&host));
    }
    #[test]
    fn pi_socket_scopes_one_item_and_does_not_promise_delivery() {
        use std::{
            io::{BufRead, BufReader, Write},
            os::unix::{fs::PermissionsExt, net::UnixListener},
        };
        let session = "12345678-1234-4567-8123-123456789abc";
        let item = "b1_aabbccdd11223344";
        assert!(valid_session(session));
        assert!(!valid_session("other"));
        let root = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = socket_path(root.path(), session);
        let listener = UnixListener::bind(&path).unwrap();
        assert_eq!(endpoint(root.path(), session).unwrap(), path);
        assert!(endpoint(root.path(), "other").is_err());
        let worker = std::thread::spawn(move || {
            let (mut chan, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&chan).read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(
                v,
                json!({"session_id":session,"request_id":item,"item_id":item,"version":1})
            );
            writeln!(
                chan,
                "{}",
                json!({"request_id":item,"status":"handoff_attempted"})
            )
            .unwrap();
        });
        assert_eq!(push(&path, session, item).unwrap(), "pi_handoff_attempted");
        worker.join().unwrap();
    }

    #[test]
    fn pi_requires_matching_room_pid_pending_claim_and_consent() {
        use crate::bridge::item::{ItemKind, Trust};
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path();
        let sid = "12345678-1234-4567-8123-123456789abc";
        let db = BridgeStore::open(&keep.join("bridge.db")).unwrap();
        let room = "r_a970a1e00001";
        let pi = Origin {
            provider: Provider::Pi,
            session: sid.into(),
            worktree: "/tmp".into(),
        };
        let origin = Origin {
            provider: Provider::Codex,
            session: "sender".into(),
            worktree: "/tmp".into(),
        };
        let info = scope::proc_info(std::process::id()).unwrap();
        let host = (info.pid, info.started_at_us);
        scope::set_enabled(keep, true, "test", &[Provider::Codex]).unwrap();
        store::explicit_join(&db, room, &origin, None, 100.).unwrap();
        store::explicit_join_with_mode(&db, room, &pi, Some(host), 100., Some(true)).unwrap();
        let sent = db
            .publish(
                store::PublishRequest {
                    room: room.into(),
                    origin,
                    kind: ItemKind::Ask,
                    summary: "Pi test".into(),
                    data: json!({}),
                    to: Some(sid.into()),
                    body: None,
                    enforce_body_cap: true,
                    trust: Trust::AgentReported,
                    event_key: "pi-test-1".into(),
                    caused_by: None,
                    observed_at: 101.,
                    ttl_secs: None,
                },
                None,
            )
            .unwrap();
        let check =
            |room: &str, process, at| allowed(&db, sid, room, process, &sent.item.id, at).unwrap();
        let claim = || {
            herdr_wake::register(
                keep,
                &db,
                &sent,
                sid,
                Provider::Pi,
                102.,
                herdr_wake::Claim::ManualQueue,
            )
        };
        assert!(claim().is_err());
        assert!(!check(room, host, 102.));
        scope::set_enabled(keep, true, "test", &[Provider::Codex, Provider::Pi]).unwrap();
        assert!(claim().is_ok());
        assert!(check(room, host, 103.));
        assert!(!check("r_000000000002", host, 103.));
        assert!(!check(room, (host.0, host.1 + 1), 103.));
        assert!(!check(room, host, 111.));
        assert!(claim().is_err());
        db.ack(sid, std::slice::from_ref(&sent.item.id), 104.)
            .unwrap();
        assert!(!check(room, host, 105.));
        assert!(!detach(&db, sid, room, (host.0, host.1 + 1), 105.).unwrap());
        assert!(detach(&db, sid, room, host, 105.).unwrap());
        assert!(db.session_by_id(sid).unwrap().unwrap().left_at.is_some());
        assert!(!detach(&db, sid, room, host, 106.).unwrap());
    }
}
