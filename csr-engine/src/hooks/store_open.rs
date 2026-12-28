//! Opening the store for a hook, when another program may hold it.
//!
//! At a start Claude Code runs our hooks and our MCP server at the same moment. A store that is
//! new, or that was made by an older version, is written to by whichever opens it first, and the
//! others get "database is locked": SQLite does not wait at all for the switch to WAL, and a long
//! migration outlasts its five seconds. Or both make the same table, and one is told that it
//! "already exists". The hook then ended with an error, which Claude Code shows
//! in red. Now it tries again for a short time, then says nothing and ends well. What it had to
//! write goes to a process of its own that nobody waits for, and which tries for ten minutes.
use super::{precompact, session_start, HookInput};
use crate::engine::Engine;
use anyhow::Result;
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// From here on a hook that a person waits for does not begin another try. One try can take the
/// store's own five seconds.
const PATIENCE: Duration = Duration::from_secs(3);
/// The same for a process that nobody waits for.
const LATE: Duration = Duration::from_secs(600);
const PAUSE: Duration = Duration::from_millis(50);
/// Set for the process that writes what a hook could not.
const LATE_ENV: &str = "CSR_HOOK_LATE";

fn is_set(name: &str) -> bool {
    std::env::var(name).as_deref() == Ok("1")
}

/// Whether another program held the store or the index beside it, as opposed to anything that is
/// wrong with them.
fn is_busy(error: &anyhow::Error) -> bool {
    // `search::lock_index` ends in these words, without a type of its own.
    let index = format!("{error:#}").contains("timed out acquiring index.lock");
    index
        || error.chain().any(|cause| {
            matches!(
                cause.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(e, _)) if matches!(
                    e.code,
                    rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
                )
            )
        })
}

/// Whether another program made a part of the store between our look for it and our making it. The
/// next try finds that part. An error that stays is a fault of the store and is told as one.
fn was_made(error: &anyhow::Error) -> bool {
    let words = format!("{error:#}");
    words.contains("already exists") || words.contains("duplicate column name")
}

/// Try until it is there, or something else is wrong, or `wait` is over: then the last error.
fn patiently<T>(wait: Duration, mut open: impl FnMut() -> Result<T>) -> Result<T> {
    let began = Instant::now();
    loop {
        match open() {
            Err(error)
                if is_busy(&error) && began.elapsed() < wait
                    || was_made(&error) && began.elapsed() < wait.min(PATIENCE) =>
            {
                std::thread::sleep(PAUSE)
            }
            done => return done,
        }
    }
}

fn build(db_path: &Path, projects_dir: &Path, name: &str, input: &HookInput) -> Result<Engine> {
    // Hook stdout is the injection channel. A stale or missing cache makes `Engine::new` rebuild
    // through hnsw_rs, which prints to stdout; keep that off the channel until the handler owns it.
    let _quiet = super::StdoutQuarantine::begin();
    if let Some(proxied) = Engine::new_proxied(db_path, projects_dir)? {
        Ok(proxied)
    } else if super::hook_needs_index(name, input) {
        Engine::new_for_hook(db_path, projects_dir)
    } else {
        Engine::new_import_only(db_path, projects_dir)
    }
}

/// The engine for this hook. None: the hook is over, with nothing said and nothing lost.
pub fn open(
    db_path: &Path,
    projects_dir: &Path,
    name: &str,
    input: &HookInput,
) -> Result<Option<Engine>> {
    // Its budget is 1.5 s, and its edit has a spool of its own.
    if name == "post-tool-use" {
        return Ok(match build(db_path, projects_dir, name, input) {
            Ok(engine) => Some(engine),
            Err(e) => {
                let spooled = super::post_tool_use::spool_without_database(db_path, input);
                eprintln!(
                    "CSR: engine unavailable ({e:#}); {spooled} graph snapshot(s) spooled (non-fatal)"
                );
                None
            }
        });
    }
    let began = Instant::now();
    let detached = is_set("CSR_HOOK_DETACHED");
    let wait = if detached { LATE } else { PATIENCE };
    match patiently(wait, || build(db_path, projects_dir, name, input)) {
        Ok(engine) => Ok(Some(engine)),
        Err(error) if is_busy(&error) => {
            let left = writes_something(name) && leave(db_path, projects_dir, name, input);
            crate::telemetry::append_timing_line(&format!(
                "CSR hook {name}: total={}ms store_busy=1 later={} injected=0",
                began.elapsed().as_millis(),
                u8::from(left),
            ));
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// The hooks whose writes nothing else makes up for. The briefing is made again at the next
/// start, and every import again by the daemon and the Stop worker.
fn writes_something(name: &str) -> bool {
    matches!(name, "session-start" | "precompact")
}

/// Start the process that writes later.
fn leave(db_path: &Path, projects_dir: &Path, name: &str, input: &HookInput) -> bool {
    use std::io::Write;
    let (Ok(program), Ok(said)) = (std::env::current_exe(), serde_json::to_vec(input)) else {
        return false;
    };
    let mut late = Command::new(program);
    late.arg("--db-path")
        .arg(db_path)
        .arg("--projects-dir")
        .arg(projects_dir)
        .args(["hook", name])
        .env(LATE_ENV, "1")
        // The hook's own deadline ends the process long before the store is free.
        .env(
            super::deadline::OVERRIDE_ENV,
            (LATE.as_secs() + 60).to_string(),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        late.process_group(0);
    }
    let Ok(mut late) = late.spawn() else {
        return false;
    };
    let pipe = late.stdin.take();
    pipe.is_some_and(|mut pipe| pipe.write_all(&said).is_ok())
}

pub fn is_late() -> bool {
    is_set(LATE_ENV)
}

/// That process: the hook's writes, without anything it would have said.
pub fn late(db_path: &Path, projects_dir: &Path, name: &str, input: &HookInput) -> Result<()> {
    let cwd = super::resolve_hook_cwd(input.cwd.as_deref());
    // Read before the wait: the compaction goes on, and the transcript with it.
    let snapshot = (name == "precompact")
        .then(|| precompact::snapshot(input, &cwd))
        .flatten();
    let engine = patiently(LATE, || {
        let _quiet = super::StdoutQuarantine::begin();
        Engine::new_import_only(db_path, projects_dir)
    })?;
    match name {
        "session-start" => {
            session_start::writes(input, &engine, &cwd);
        }
        "precompact" => {
            if let Some((key, json)) = snapshot {
                patiently(LATE, || engine.storage().set_meta(&key, &json))?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(code: rusqlite::ffi::ErrorCode, extended: i32) -> anyhow::Error {
        let cause = rusqlite::ffi::Error {
            code,
            extended_code: extended,
        };
        anyhow::Error::from(rusqlite::Error::SqliteFailure(cause, None)).context("opening storage")
    }

    #[test]
    fn a_held_store_is_tried_again_and_a_broken_one_is_not() {
        use rusqlite::ffi::ErrorCode::*;
        let tries = std::cell::Cell::new(0);
        let after = |n: i32, error: fn() -> anyhow::Error| {
            tries.set(0);
            patiently(Duration::from_millis(400), || {
                tries.set(tries.get() + 1);
                (tries.get() > n).then_some(7).ok_or_else(error)
            })
        };
        // 5 is "busy", 517 "busy, and what was read is old".
        assert_eq!(after(2, || failure(DatabaseBusy, 5)).unwrap(), 7);
        assert_eq!(after(2, || failure(DatabaseBusy, 517)).unwrap(), 7);
        assert_eq!(after(2, || failure(DatabaseLocked, 6)).unwrap(), 7);
        let index = || anyhow::anyhow!("timed out acquiring index.lock after 100ms");
        assert_eq!(after(2, index).unwrap(), 7);
        assert_eq!(tries.get(), 3);
        assert!(after(2, || failure(DatabaseCorrupt, 11)).is_err());
        assert_eq!(tries.get(), 1);
        let error = after(1_000, || failure(DatabaseBusy, 5)).unwrap_err();
        assert!(is_busy(&error) && tries.get() > 2);
        // Made by the other program meanwhile: the next try finds it. One that stays is a fault.
        for made in [
            "trigger intent_events_no_delete already exists",
            "duplicate column name: x",
        ] {
            let error = || anyhow::anyhow!("{made}").context("opening storage");
            tries.set(0);
            let opened = patiently(Duration::from_millis(400), || {
                tries.set(tries.get() + 1);
                (tries.get() > 1).then_some(7).ok_or_else(error)
            });
            assert_eq!(opened.unwrap(), 7);
            let stays = patiently(Duration::from_millis(200), || Err::<(), _>(error()));
            assert!(!is_busy(&stays.unwrap_err()));
        }
    }
}
