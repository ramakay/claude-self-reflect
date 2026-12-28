//! Codex hooks enroll root sessions. Several of them can share one app-server PID.
use super::{read_rollout_meta, CodexHookInput};
use crate::bridge::{
    independent,
    item::{Origin, Provider},
    scope,
    store::{self, BridgeStore, Mode, SessionRecord},
};
use anyhow::Result;
use rmcp::model::RequestMetaObject;
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use std::{
    fs,
    future::Future,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) fn mode(input: &CodexHookInput) -> Mode {
    if let Some(path) = input.transcript_path.as_deref() {
        let header = read_rollout_meta(Path::new(path));
        if !header.subagent
            && header.session_id.is_some()
            && header.session_id == input.session_id
            && header.originator.as_deref() == Some("codex-tui")
        {
            return Mode::Interactive;
        }
    }
    Mode::Headless
}

pub(in crate::bridge) fn shared_host(pid: u32) -> bool {
    crate::bridge::agy::process_argv(pid)
        .and_then(|argv| is_app_server(argv.iter().map(String::as_str)))
        .unwrap_or(true)
}

pub(in crate::bridge) fn is_shared_host_proc(proc: &scope::ProcInfo) -> bool {
    if scope::provider_of_comm(&proc.comm) == Some(Provider::Codex) {
        return shared_host(proc.pid);
    }
    crate::bridge::agy::process_argv(proc.pid)
        .and_then(|argv| is_app_server(argv.iter().map(String::as_str)))
        .unwrap_or(false)
}

fn is_app_server<'a>(mut words: impl Iterator<Item = &'a str>) -> Option<bool> {
    let first = words.next()?;
    if scope::provider_of_comm(first) != Some(Provider::Codex) {
        let wrapper = Path::new(first).file_name().and_then(|name| name.to_str());
        if !matches!(wrapper, Some("node" | "nodejs" | "bun" | "env"))
            || words.next().and_then(scope::provider_of_comm) != Some(Provider::Codex)
        {
            return Some(false);
        }
    }
    while let Some(word) = words.next() {
        match word {
            "-c"
            | "--config"
            | "--enable"
            | "--disable"
            | "-m"
            | "--model"
            | "-p"
            | "--profile"
            | "-s"
            | "--sandbox"
            | "-a"
            | "--ask-for-approval"
            | "-C"
            | "--cd"
            | "--add-dir"
            | "--local-provider"
            | "-i"
            | "--image"
            | "--remote"
            | "--remote-auth-token-env" => {
                let _ = words.next();
            }
            "-" | "--" => return Some(false),
            // Skip switch words, including newer global flags and inline values.
            _ if word.starts_with('-') => {}
            _ => return Some(word == "app-server"),
        }
    }
    Some(false)
}

pub(crate) fn thread_from_env() -> Option<String> {
    std::env::var("CODEX_THREAD_ID")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn shell_caller() -> Caller {
    // Only the one-shot bridge CLI inherits the shell tool's current thread.
    // Even an explicitly forwarded stdio-server environment is a startup snapshot.
    let mut argv = std::env::args_os().skip(1);
    if argv.any(|arg| arg == "companion") && argv.next().is_some_and(|arg| arg == "bridge") {
        return thread_from_env().map_or(Caller::Unknown, Caller::Root);
    }
    Caller::Unknown
}

/// The root's sessionId equals its threadId. A child thread carries the parent's
/// sessionId too (Codex 0.172.0, core/src/agent/control.rs:95).
#[derive(Clone)]
enum Caller {
    Root(String),
    Unknown,
    ChildOrInvalid,
}

tokio::task_local! { static MCP_CALLER: Caller; }
tokio::task_local! { static REQUEST_THREAD: Option<String>; }

/// Wrap the tool router future in the scope of this *request*, including requests
/// without Codex metadata. A stdio server's startup environment can outlive a thread.
pub(crate) fn with_request_meta<F: Future>(
    meta: &RequestMetaObject,
    call: F,
) -> impl Future<Output = F::Output> {
    let caller = match meta.get("threadId") {
        Some(id) => match id.as_str().filter(|s| !s.trim().is_empty()) {
            Some(thread)
                if meta
                    .get("sessionId")
                    .is_none_or(|s| s.as_str() == Some(thread)) =>
            {
                Caller::Root(thread.to_owned())
            }
            _ => Caller::ChildOrInvalid,
        },
        None if meta.contains_key("sessionId") => Caller::ChildOrInvalid,
        None => Caller::Unknown,
    };
    let thread = meta
        .get("threadId")
        .and_then(|id| id.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);
    MCP_CALLER.scope(caller, REQUEST_THREAD.scope(thread, call))
}

/// The thread this request names, root or child: a label for logs, never an identity to act on.
pub(crate) fn request_thread_label() -> Option<String> {
    REQUEST_THREAD.try_with(Clone::clone).ok().flatten()
}

/// Only request metadata may initiate enrollment on a shared Codex host.
pub(in crate::bridge) fn request_thread() -> Option<String> {
    MCP_CALLER
        .try_with(|caller| match caller {
            Caller::Root(thread) => Some(thread.clone()),
            _ => None,
        })
        .ok()
        .flatten()
}

fn codex_state_db(codex_home: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(codex_home).ok()?;
    let mut best: Option<(u32, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some(stem) = name
            .strip_prefix("state_")
            .and_then(|s| s.strip_suffix(".sqlite"))
        else {
            continue;
        };
        if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(ver) = stem.parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        if path.is_file() && best.as_ref().is_none_or(|(b, _)| ver > *b) {
            best = Some((ver, path));
        }
    }
    best.map(|(_, path)| path)
}

/// Look up this exact thread in Codex's local state. The rollout header verifies
/// that it is the root thread, including when the request has no `sessionId`.
pub(in crate::bridge) fn thread_cwd(codex_home: &Path, thread: &str) -> Option<PathBuf> {
    exact_root_thread_paths(codex_home, thread).map(|(cwd, _)| cwd)
}

fn exact_root_thread_paths(codex_home: &Path, thread: &str) -> Option<(PathBuf, PathBuf)> {
    if !super::super::agents::valid_id(thread) {
        return None;
    }
    let db_path = codex_state_db(codex_home)?;
    let db = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    db.busy_timeout(Duration::from_millis(50)).ok()?;
    let (cwd, rollout): (String, String) = db
        .query_row(
            "SELECT cwd, rollout_path FROM threads WHERE id = ?1 AND archived = 0",
            [thread],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok()?;
    let rollout = Path::new(&rollout);
    if !rollout.is_absolute() {
        return None;
    }
    let codex_home_canon = codex_home.canonicalize().ok()?;
    let rollout_canon = rollout.canonicalize().ok()?;
    if !rollout_canon.starts_with(&codex_home_canon) {
        return None;
    }
    let header = read_rollout_meta(&rollout_canon);
    if header.session_id.as_deref() != Some(thread) || header.subagent {
        return None;
    }
    let cwd = PathBuf::from(cwd);
    (cwd.is_absolute() && cwd.is_dir()).then_some((cwd, rollout_canon))
}

pub(in crate::bridge) fn caller_rows(
    mut rows: Vec<SessionRecord>,
    proc: &scope::ProcInfo,
    provider: Option<Provider>,
) -> Vec<SessionRecord> {
    if provider.is_some_and(|p| p != Provider::Codex) {
        return rows;
    }
    let live = |row: &SessionRecord| {
        row.provider == Provider::Codex
            && row.left_at.is_none()
            && row.agent_started_at == Some(proc.started_at_us)
    };
    let caller = MCP_CALLER
        .try_with(Clone::clone)
        .unwrap_or_else(|_| shell_caller());
    let unique_host = matches!(caller, Caller::Unknown)
        && rows.iter().filter(|row| live(row)).count() == 1
        && !shared_host(proc.pid);
    rows.retain(|row| {
        !live(row)
            || match &caller {
                Caller::Root(thread) => row.session == *thread,
                Caller::Unknown => unique_host,
                Caller::ChildOrInvalid => false,
            }
    });
    rows
}

/// A hook is direct evidence of a resume even when Codex reused the daemon PID.
pub(super) fn enroll_hook(
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
    parent_root: Option<&str>,
) -> Result<bool> {
    independent::with_hook_setting(db, room, me, agent, |setting| {
        enroll_hook_with_mode(db, room, me, agent, now, parent_root, setting)
    })
}

fn enroll_hook_with_mode(
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
    parent_root: Option<&str>,
    independent: Option<bool>,
) -> Result<bool> {
    if store::ensure_enrolled_with_mode(db, room, me, agent, now, parent_root, independent)? {
        return Ok(true);
    }
    let Some((pid, start)) =
        agent.filter(|(pid, start)| scope::is_agent_process_alive(*pid, Some(*start)))
    else {
        return Ok(false);
    };
    let (resumed, replayed) = db.with_conn(|conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let prior = store::replay::before_return(&tx, &me.session, now)?;
        let count = tx.execute(
            "UPDATE bridge_sessions SET left_at = NULL, reaped = 0,
                    last_seen = ?1, room = ?2, worktree = ?3, parent_root = ?7
             WHERE session = ?4 AND provider = 'codex' AND reaped = 1
               AND agent_pid = ?5 AND agent_started_at = ?6
               AND NOT EXISTS (SELECT 1 FROM bridge_session_opt_outs WHERE session = ?4)",
            rusqlite::params![now, room, me.worktree, me.session, pid, start, parent_root],
        )?;
        let resumed = count == 1;
        if let Some(value) = independent.filter(|_| resumed) {
            store::set_independent_conn(&tx, &me.session, value)?;
        }
        let replayed = resumed
            && store::replay::restore(
                &tx,
                prior.as_ref(),
                &me.session,
                me.provider.as_str(),
                room,
                now,
            )?;
        tx.commit()?;
        Ok((resumed, replayed))
    })?;
    db.signal_replay(&me.session, replayed);
    if resumed {
        if let Some(keep) = db.path().parent() {
            store::touch_enrolled_marker(keep, &me.session);
        }
    }
    Ok(resumed)
}

/// A new task in the exact root rollout can restore enrollment if the recorded
/// host still has this thread's writer open. Other rollout records never revive it.
pub(super) fn enroll_rollout_resume(
    db: &BridgeStore,
    room: &str,
    origin: &Origin,
    codex_home: &Path,
    rollout: (&Path, &fs::Metadata),
    started_at: f64,
    writer_is_open: impl FnOnce(&SessionRecord, &Path, Instant) -> bool,
) -> Result<bool> {
    let Some(session) = db.session_by_id(&origin.session)?.filter(|session| {
        session.provider == Provider::Codex
            && session.room == room
            && session.worktree == origin.worktree
            && session.left_at.is_some_and(|left_at| started_at > left_at)
            && started_at > session.last_seen
    }) else {
        return Ok(false);
    };
    let Some((pid, start)) = session.agent_pid.zip(session.agent_started_at) else {
        return Ok(false);
    };
    if !scope::is_agent_process_alive(pid, Some(start))
        || db.opted_out_before_enrollment(&origin.session)
    {
        return Ok(false);
    }
    let Some((cwd, exact_rollout)) = exact_root_thread_paths(codex_home, &origin.session) else {
        return Ok(false);
    };
    let Some(keep) = db.path().parent() else {
        return Ok(false);
    };
    let deadline = Instant::now() + Duration::from_millis(400);
    let (rollout_path, read_metadata) = rollout;
    let same_rollout = || {
        rollout_path
            .canonicalize()
            .is_ok_and(|path| path == exact_rollout)
            && fs::metadata(&exact_rollout).is_ok_and(|current| {
                current.ino() == read_metadata.ino() && current.dev() == read_metadata.dev()
            })
    };
    if !same_rollout()
        || !scope::resolve_room_in(keep, &cwd, deadline)
            .is_some_and(|(key, worktree)| key == room && worktree == origin.worktree)
        || !writer_is_open(&session, codex_home, deadline)
        || !same_rollout()
    {
        return Ok(false);
    }
    let (resumed, replayed) = db.with_conn(|conn| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior = store::replay::before_return(&tx, &origin.session, started_at)?;
        let resumed = tx.execute(
            "UPDATE bridge_sessions SET left_at = NULL, reaped = 0, last_seen = ?1
             WHERE session = ?2 AND provider = 'codex' AND room = ?3 AND worktree = ?4
                AND parent_root IS NULL AND reaped = 1 AND left_at < ?1 AND last_seen < ?1
                AND agent_pid = ?5 AND agent_started_at = ?6
                AND NOT EXISTS (SELECT 1 FROM bridge_session_opt_outs WHERE session = ?2)",
            rusqlite::params![
                started_at,
                origin.session,
                room,
                origin.worktree,
                pid,
                start
            ],
        )? != 0;
        let replayed = resumed
            && store::replay::restore(
                &tx,
                prior.as_ref(),
                &origin.session,
                origin.provider.as_str(),
                room,
                started_at,
            )?;
        tx.commit()?;
        Ok((resumed, replayed))
    })?;
    db.signal_replay(&origin.session, replayed);
    if resumed {
        store::touch_enrolled_marker(keep, &origin.session);
    }
    Ok(resumed)
}

/// Match reap semantics without converting a prior explicit leave into a revivable row.
pub(in crate::bridge) fn end_session(
    db: &BridgeStore,
    keep: &Path,
    sid: &str,
    now: f64,
) -> Result<()> {
    end_session_with_unbind(db, keep, sid, now, true)
}

/// Like [`end_session`], optionally skipping pane unbinding (for `CSR_NO_CODEX_PANE_BINDING=1`).
pub(in crate::bridge) fn end_session_with_unbind(
    db: &BridgeStore,
    keep: &Path,
    sid: &str,
    now: f64,
    unbind: bool,
) -> Result<()> {
    let changed = db.with_conn(|conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE bridge_sessions SET left_at = ?2, reaped = 1
             WHERE session = ?1 AND provider = 'codex' AND left_at IS NULL",
            (sid, now),
        )? != 0;
        if changed {
            store::suspend_session_inbox(&tx, sid, now)?;
        }
        if unbind {
            crate::bridge::pane_binding::unbind_conn(&tx, sid)?;
        }
        tx.commit()?;
        Ok(changed)
    })?;
    if changed {
        store::clear_enrolled_marker(keep, sid);
        store::clear_addressed_signal(keep, sid);
    }
    Ok(())
}

#[cfg(test)]
#[path = "codex_host_r4_tests.rs"]
mod review4_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_host_recognizes_the_daemon_subcommand() {
        let check = |args: &[&str]| is_app_server(args.iter().copied());
        assert_eq!(
            check(&[
                "/bin/codex",
                "app-server",
                "--listen",
                "unix://",
                "--managed-daemon"
            ]),
            Some(true)
        );
        assert_eq!(
            check(&[
                "/Applications/Chat GPT.app/bin/codex",
                "-c",
                "features.code_mode_host=true",
                "app-server",
                "--analytics-default-enabled"
            ]),
            Some(true)
        );
        assert_eq!(
            check(&["codex", "-c", "foo = 'bar baz'", "app-server"]),
            Some(true)
        );
        assert_eq!(check(&["codex", "--no-daemon"]), Some(false));
        assert_eq!(
            check(&["codex", "-m", "o3", "--full-auto", "-C", "/repo"]),
            Some(false)
        );
        assert_eq!(check(&["codex", "--", "app-server"]), Some(false));
        assert_eq!(check(&["codex", "exec", "explain app-server"]), Some(false));
        assert_eq!(
            check(&["codex", "--unknown-future-flag", "app-server"]),
            Some(true)
        );
        assert_eq!(check(&["node", "/path/codex", "app-server"]), Some(true));
        assert_eq!(check(&["sleep", "60"]), Some(false));
        assert_eq!(check(&[]), None);
    }

    #[test]
    fn cwd_lookup_requires_the_exact_unarchived_root_rollout() {
        let tmp = tempfile::tempdir().unwrap();
        let codex_home = tmp.path().join("codex-home");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let db_path = codex_home.join("state_5.sqlite");
        assert_eq!(thread_cwd(&codex_home, "root"), None);
        assert!(!db_path.exists());
        let db = Connection::open(db_path).unwrap();
        db.execute_batch(
            "CREATE TABLE threads (id TEXT, cwd TEXT, rollout_path TEXT, archived INTEGER);",
        )
        .unwrap();
        let rollout = codex_home.join("rollout.jsonl");
        let outside_rollout = outside.join("rollout.jsonl");
        std::fs::write(
            &outside_rollout,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"outside\",\"source\":\"vscode\"}}\n",
        )
        .unwrap();
        for (id, rpath, archived) in [
            ("root", rollout.to_str().unwrap(), 0),
            ("wrong", rollout.to_str().unwrap(), 0),
            ("archived", rollout.to_str().unwrap(), 1),
            ("outside", outside_rollout.to_str().unwrap(), 0),
        ] {
            db.execute(
                "INSERT INTO threads VALUES (?1, ?2, ?3, ?4)",
                (id, tmp.path().to_str().unwrap(), rpath, archived),
            )
            .unwrap();
        }
        std::fs::write(
            &rollout,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"root\",\"source\":\"vscode\"}}\n",
        )
        .unwrap();
        assert_eq!(thread_cwd(&codex_home, "root").as_deref(), Some(tmp.path()));
        assert_eq!(thread_cwd(&codex_home, "wrong"), None);
        assert_eq!(thread_cwd(&codex_home, "missing"), None);
        assert_eq!(thread_cwd(&codex_home, "outside"), None);
        std::fs::write(
            &rollout,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"archived\"}}\n",
        )
        .unwrap();
        assert_eq!(thread_cwd(&codex_home, "archived"), None);
        std::fs::write(&rollout, "{\"type\":\"session_meta\",\"payload\":{\"id\":\"root\",\"source\":{\"subagent\":\"review\"}}}\n").unwrap();
        assert_eq!(thread_cwd(&codex_home, "root"), None);

        let newer_db = codex_home.join("state_6.sqlite");
        let db6 = Connection::open(&newer_db).unwrap();
        db6.execute_batch(
            "CREATE TABLE threads (id TEXT, cwd TEXT, rollout_path TEXT, archived INTEGER);",
        )
        .unwrap();
        db6.execute(
            "INSERT INTO threads VALUES (?1, ?2, ?3, 0)",
            (
                "v6-root",
                tmp.path().to_str().unwrap(),
                rollout.to_str().unwrap(),
            ),
        )
        .unwrap();
        std::fs::write(
            &rollout,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"v6-root\",\"source\":\"vscode\"}}\n",
        )
        .unwrap();
        assert_eq!(
            codex_state_db(&codex_home).as_deref(),
            Some(newer_db.as_path())
        );
        assert_eq!(
            thread_cwd(&codex_home, "v6-root").as_deref(),
            Some(tmp.path())
        );
    }

    #[tokio::test]
    async fn concurrent_mcp_requests_bind_their_own_thread_on_one_host() {
        let tmp = tempfile::tempdir().unwrap();
        let db = BridgeStore::open(&tmp.path().join("bridge.db")).unwrap();
        let mut proc = scope::proc_info(std::process::id()).unwrap();
        proc.comm = "codex".into();
        let room = crate::bridge::item::room_id("/repo/.git");
        for (sid, now) in [("older", 10.), ("newer", 20.)] {
            let me = Origin {
                provider: Provider::Codex,
                session: sid.into(),
                worktree: "/repo".into(),
            };
            store::explicit_join(&db, &room, &me, Some((proc.pid, proc.started_at_us)), now)
                .unwrap();
        }
        let bind = || async {
            tokio::task::yield_now().await;
            match scope::bind_mcp_with(&db, std::slice::from_ref(&proc), None, None, None, 30.) {
                scope::BindResult::Bound(c) => Some(c.origin.session),
                scope::BindResult::Unbound { .. } => None,
            }
        };
        let meta = |v| serde_json::from_value::<RequestMetaObject>(v).unwrap();
        let a = meta(json!({"threadId":"older", "sessionId":"older"}));
        let b = meta(json!({"threadId":"newer", "sessionId":"newer"}));
        let (first, second) =
            tokio::join!(with_request_meta(&a, bind()), with_request_meta(&b, bind()));
        assert_eq!(first.as_deref(), Some("older"));
        assert_eq!(second.as_deref(), Some("newer"));
        for invalid in [
            json!({}),
            json!({"threadId":"missing"}),
            json!({"sessionId":"older"}),
            json!({"threadId":"helper","sessionId":"older"}),
        ] {
            assert_eq!(with_request_meta(&meta(invalid), bind()).await, None);
        }
    }
}
