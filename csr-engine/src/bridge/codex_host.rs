//! Codex hooks enroll root sessions. Several of them can share one app-server PID.
use super::{read_rollout_meta, CodexHookInput};
use crate::bridge::{
    item::{Origin, Provider},
    run_state, scope,
    store::{self, BridgeStore, Mode, SessionRecord},
};
use anyhow::Result;
use rmcp::model::RequestMetaObject;
use std::{future::Future, path::Path};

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
    run_state::argv(pid).is_ok_and(|argv| is_app_server(&argv))
}

fn is_app_server(argv: &str) -> bool {
    let mut words = argv.split_whitespace();
    words.next().and_then(scope::provider_of_comm) == Some(Provider::Codex)
        && words.next() == Some("app-server")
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

/// Wrap the tool router future in the scope of this *request*, including requests
/// without Codex metadata. A stdio server's startup environment can outlive a thread.
#[allow(dead_code)] // The MCP dispatcher is owned by the integration lead.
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
    MCP_CALLER.scope(caller, call)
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
/// A tail pass has no such evidence and uses the ordinary enrollment rule.
pub(super) fn enroll_hook(
    db: &BridgeStore,
    room: &str,
    me: &Origin,
    agent: Option<(u32, i64)>,
    now: f64,
) -> Result<bool> {
    if store::ensure_enrolled(db, room, me, agent, now)? {
        return Ok(true);
    }
    let Some((pid, start)) =
        agent.filter(|(pid, start)| scope::is_agent_process_alive(*pid, Some(*start)))
    else {
        return Ok(false);
    };
    let resumed = db.with_conn(|conn| {
        let count = conn.execute(
            "UPDATE bridge_sessions SET left_at = NULL, reaped = 0,
                    last_seen = ?1, room = ?2, worktree = ?3
             WHERE session = ?4 AND provider = 'codex' AND reaped = 1
               AND agent_pid = ?5 AND agent_started_at = ?6",
            rusqlite::params![now, room, me.worktree, me.session, pid, start],
        )?;
        Ok(count == 1)
    })?;
    if resumed {
        if let Some(keep) = db.path().parent() {
            store::touch_enrolled_marker(keep, &me.session);
        }
    }
    Ok(resumed)
}

/// Match reap semantics without converting a prior explicit leave into a revivable row.
pub(super) fn end_session(db: &BridgeStore, keep: &Path, sid: &str, now: f64) -> Result<()> {
    let changed = db.with_conn(|conn| {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE bridge_sessions SET left_at = ?2, reaped = 1
             WHERE session = ?1 AND provider = 'codex' AND left_at IS NULL",
            (sid, now),
        )? != 0;
        if changed {
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                WHERE recipient = ?1 AND state != 'acked'",
                (sid, now),
            )?;
            tx.execute(
                "UPDATE bridge_inbox SET state = 'acked', acked_at = ?2
                WHERE state = 'pending' AND item_id IN
                (SELECT id FROM bridge_items WHERE origin_session = ?1 AND kind = 'context_state')",
                (sid, now),
            )?;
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
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_host_recognizes_the_daemon_subcommand() {
        assert!(is_app_server(
            "/bin/codex app-server --listen unix:// --managed-daemon"
        ));
        assert!(!is_app_server("codex --no-daemon"));
        assert!(!is_app_server("codex exec explain app-server"));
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
