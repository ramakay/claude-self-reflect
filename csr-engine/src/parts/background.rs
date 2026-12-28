//! The builder the daemon runs, as a child at low priority: one pass that
//! brings the index up to the store, for a first build of hours and for one
//! changed session alike.
//!
//! The words of every conversation go in first, newest first, and the search
//! answers from then on; the vectors follow, newest first. On battery a first
//! build makes no vectors, except those of sessions that are new since its
//! words were in. A first build rests as long as it works.
//!
//! Model files are fetched here and in a build run by hand, nowhere else. A
//! pass stops when its daemon is gone and goes on where it was the next time.

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use super::build::{self, Pace};
use super::models::{self, Embedder};
use super::store::{folder, PartStore};
use super::vectors::VectorFile;
use super::{language, power, PartSettings};
use crate::storage::Storage;

const CHILD_ENV: &str = "CSR_PARTS_BACKGROUND";
const PARENT_ENV: &str = "CSR_PARTS_PARENT_PID";
/// Seconds of rest for a second of work: a first build, and keeping up.
const FIRST_REST: f64 = 1.0;
const LATER_REST: f64 = 0.25;
/// A first build that has made vectors this long starts again if sessions have
/// come in meanwhile, so their words go in.
const SLICE: Duration = Duration::from_secs(10 * 60);
/// Waits before a download is tried again in the same pass. What was fetched in
/// full stays.
const AGAIN: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];
/// Pieces of new sessions given their vectors in one step.
const STEP: usize = 512;
const STATE: &str = "background.json";
/// Where a first build keeps the last piece of its backlog and the last new
/// piece it gave a vector.
const BACKLOG: &str = "backlog.json";

/// What a child reports to the daemon that started it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Outcome {
    /// Another builder holds the index.
    pub busy: bool,
    /// Every source is in and every piece has its vector.
    pub complete: bool,
    /// Vectors are left for when the machine is on mains power.
    #[serde(default)]
    pub waiting_for_power: bool,
    /// All is in but large sources that grew and are not due for a read yet.
    #[serde(default)]
    pub sources_wait: bool,
    /// What the pass read from the disk and wrote to it. 0 for a first build,
    /// which has its own pace.
    #[serde(default)]
    pub disk_mb: u64,
}

/// What `status` can tell of the builder.
#[derive(Debug, Serialize, Deserialize)]
struct State {
    /// `building`, `idle`, `waiting for power`, `download failed` or `failed`.
    state: String,
    detail: String,
    /// Seconds since 1970.
    at: u64,
    pid: u32,
}

/// What a pass gets from outside. Tests put stand-ins here.
pub(crate) struct Models<'a> {
    pub fetch: &'a dyn Fn(&PartSettings) -> Result<()>,
    pub embedder: &'a dyn Fn(&PartSettings) -> Result<Box<dyn Embedder>>,
    pub on_battery: &'a dyn Fn() -> bool,
}

/// Stands where a model would when none is to be loaded: the pass was told to
/// stop before it embeds anything.
struct NoModel;

impl Embedder for NoModel {
    fn passages(&self, _: &[&str]) -> Result<Vec<Vec<f32>>> {
        anyhow::bail!("no model was loaded")
    }

    fn questions(&self, _: &[&str]) -> Result<Vec<Vec<f32>>> {
        anyhow::bail!("no model was loaded")
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Write `value` as JSON to a file of the index folder, whole or not at all.
fn keep(data_dir: &Path, name: &str, value: &impl Serialize) {
    let dir = folder(data_dir);
    let write = || -> Result<()> {
        std::fs::create_dir_all(&dir)?;
        let part = dir.join(format!("{name}.{}", std::process::id()));
        std::fs::write(&part, serde_json::to_vec(value)?)?;
        std::fs::rename(&part, dir.join(name))?;
        Ok(())
    };
    if let Err(error) = write() {
        tracing::debug!("message parts: {name} was not written: {error:#}");
    }
}

fn kept<T: serde::de::DeserializeOwned>(data_dir: &Path, name: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(folder(data_dir).join(name)).ok()?).ok()
}

fn note(data_dir: &Path, state: &str, detail: &str) {
    let state = State {
        state: state.to_owned(),
        detail: detail.to_owned(),
        at: now(),
        pid: std::process::id(),
    };
    keep(data_dir, STATE, &state);
}

/// The builder's last word, for `status`. A builder that says it builds and is
/// no longer there reads as stopped.
pub fn state(data_dir: &Path) -> Option<serde_json::Value> {
    let mut state: State = kept(data_dir, STATE)?;
    if state.state == "building" && !is_running(state.pid) {
        state.state = "stopped; it goes on with the daemon or the next session".to_owned();
    }
    Some(serde_json::json!({
        "state": state.state,
        "detail": state.detail,
        "seconds_ago": now().saturating_sub(state.at),
    }))
}

fn is_running(pid: u32) -> bool {
    // Signal 0 sends nothing and only asks whether the process is there.
    i32::try_from(pid).is_ok_and(|pid| pid > 0 && unsafe { libc::kill(pid, 0) } == 0)
}

/// Do `what`, again after each wait while it fails.
fn retried(waits: &[Duration], stop: &AtomicBool, what: &dyn Fn() -> Result<()>) -> Result<()> {
    let mut waits = waits.iter();
    loop {
        let error = match what() {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let Some(wait) = waits.next() else {
            return Err(error);
        };
        eprintln!("CSR: message parts: a model download failed, trying again: {error:#}");
        let until = Instant::now() + *wait;
        while Instant::now() < until {
            if stop.load(Ordering::Relaxed) {
                return Err(error);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Fetch what `settings` need, and say so before and after.
fn fetch(
    data_dir: &Path,
    settings: &PartSettings,
    models: &Models<'_>,
    stop: &AtomicBool,
    waits: &[Duration],
    failed: &Cell<bool>,
) -> Result<()> {
    retried(waits, stop, &|| (models.fetch)(settings)).inspect_err(|error| {
        failed.set(true);
        // Said once: a machine that stays offline is not told every hour.
        let last: Option<State> = kept(data_dir, STATE);
        if last.is_none_or(|last| last.state != "download failed") {
            eprintln!(
                "CSR: message search has no model files and could not fetch them \
                 ({error:#}). The chunk search answers until they are here."
            );
        }
        note(data_dir, "download failed", &format!("{error:#}"));
    })
}

/// How far an index is that this engine would read.
struct Progress {
    /// Every piece has its vector.
    vectors: bool,
    /// Large sources that grew and are not due for a read yet.
    waiting_sources: usize,
}

/// How far the index in `data_dir` is. `None`: this engine would not read it.
fn progress(data_dir: &Path) -> Option<Progress> {
    let read = || -> Result<Option<Progress>> {
        let settings = PartSettings::for_questions(data_dir)?;
        let Some(store) = PartStore::open_read(&folder(data_dir))? else {
            return Ok(None);
        };
        if !store.serves(&settings)? {
            return Ok(None);
        }
        Ok(Some(Progress {
            vectors: store.vectors_complete()? && store.waiting()? == 0,
            waiting_sources: store.pending_sources()?,
        }))
    };
    read().unwrap_or(None)
}

/// Whether a finished index needs no builder: every source in and every piece
/// with its vector. New sessions are found by the store's own marks.
pub(crate) fn finished(data_dir: &Path) -> bool {
    progress(data_dir).is_some_and(|at| at.vectors && at.waiting_sources == 0)
}

/// What this process has read from the disk and written to it, in megabytes. 0
/// where the system does not say.
fn disk_mb() -> u64 {
    #[cfg(target_os = "macos")]
    let bytes = {
        // SAFETY: the kernel fills this record, which has the size it expects.
        let mut used: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
        let done = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                (&mut used as *mut libc::rusage_info_v2).cast(),
            )
        };
        if done == 0 {
            used.ri_diskio_bytesread + used.ri_diskio_byteswritten
        } else {
            0
        }
    };
    #[cfg(not(target_os = "macos"))]
    let bytes: u64 = std::fs::read_to_string("/proc/self/io").map_or(0, |text| {
        text.lines()
            .filter_map(|line| {
                line.strip_prefix("read_bytes: ")
                    .or_else(|| line.strip_prefix("write_bytes: "))
            })
            .filter_map(|bytes| bytes.trim().parse::<u64>().ok())
            .sum()
    });
    bytes / 1_000_000
}

/// Whether the store has ever had all its vectors. Until then a pass is part of
/// the first build.
fn first_build(data_dir: &Path) -> bool {
    let read = || -> Result<bool> {
        let settings = PartSettings::for_questions(data_dir)?;
        let Some(store) = PartStore::open_read(&folder(data_dir))? else {
            return Ok(true);
        };
        Ok(!(store.serves(&settings)? && store.vectors_complete()?))
    };
    read().unwrap_or(true)
}

/// The pieces of a first build: up to `backlog` those of the sessions it found,
/// above it those of sessions that came in since.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Backlog {
    backlog: i64,
    /// The last of the newer pieces that has its vector.
    done_to: i64,
}

/// Give the sessions that came in during a first build their vectors before the
/// backlog, which is reached in the order it was read, newest first. `model` is
/// not asked for when none waits.
fn newer_first(
    data_dir: &Path,
    model: &dyn Fn() -> Result<Box<dyn Embedder>>,
) -> Result<Option<Box<dyn Embedder>>> {
    let dir = folder(data_dir);
    let Some(store) = PartStore::open_read(&dir)? else {
        return Ok(None);
    };
    let mut mark = match kept::<Backlog>(data_dir, BACKLOG) {
        Some(mark) => mark,
        None => {
            // The words are all in now: what is here is the backlog.
            let db = Connection::open_with_flags(
                dir.join("parts.db"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let last: i64 =
                db.query_row("SELECT coalesce(max(id), 0) FROM pieces", [], |r| r.get(0))?;
            let mark = Backlog {
                backlog: last,
                done_to: last,
            };
            keep(data_dir, BACKLOG, &mark);
            mark
        }
    };
    let mut held: Option<Box<dyn Embedder>> = None;
    let vectors = VectorFile::open(&dir, true)?;
    loop {
        let after = mark.done_to.max(store.embedded_to()?);
        let batch = store.next_waiting(after, STEP)?;
        let Some(last) = batch.last().map(|piece| piece.id) else {
            return Ok(held);
        };
        let embedder = match held.take() {
            Some(embedder) => embedder,
            None => model()?,
        };
        let texts: Vec<&str> = batch.iter().map(|piece| piece.text()).collect();
        let made = embedder.passages(&texts)?;
        anyhow::ensure!(made.len() == batch.len(), "a text has no vector");
        let rows: Vec<(i64, &[f32])> = batch
            .iter()
            .zip(&made)
            .map(|(piece, vector)| (piece.id, vector.as_slice()))
            .collect();
        vectors.embed(&rows)?;
        held = Some(embedder);
        mark.done_to = last;
        keep(data_dir, BACKLOG, &mark);
    }
}

/// The newest import the main database knows of, and when sessions were last
/// filed under another project.
fn newest_import(storage: &Storage) -> String {
    storage
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT coalesce(max(imported_at), '') || ' '
                     || coalesce((SELECT value FROM meta WHERE key = ?1), '')
                 FROM import_state",
                [super::follow::SESSIONS_FILED_AT],
                |r| r.get(0),
            )?)
        })
        .unwrap_or_default()
}

/// What the index holds, in words: how far the words are and the vectors.
fn reached(data_dir: &Path) -> String {
    let read = || -> Result<String> {
        let Some(store) = PartStore::open_read(&folder(data_dir))? else {
            return Ok("no index".to_owned());
        };
        let (conversations, pieces, waiting) = store.reach()?;
        let pending = store.pending_sources()?;
        let words = if pending > 0 {
            "large sources waiting for their next read"
        } else if store.words_complete()? || store.vectors_complete()? {
            "words are in"
        } else {
            "words are being read"
        };
        Ok(format!(
            "{words} ({conversations} conversations); vectors {} of {pieces}",
            pieces.saturating_sub(waiting)
        ))
    };
    read().unwrap_or_else(|error| format!("unknown: {error:#}"))
}

/// One pass over the store.
pub(crate) fn pass(
    storage: &Storage,
    data_dir: &Path,
    settings: &PartSettings,
    models: &Models<'_>,
    stop: &AtomicBool,
    waits: &[Duration],
) -> Result<Outcome> {
    let first = first_build(data_dir);
    // A mark of an index that has since been emptied counts other pieces.
    if progress(data_dir).is_none() {
        let _ = std::fs::remove_file(folder(data_dir).join(BACKLOG));
    }
    let (began, seen) = (Instant::now(), newest_import(storage));
    let download_failed = Cell::new(false);
    let (embedding, waiting_for_power) = (Cell::new(false), Cell::new(false));
    // Asked between steps: whether the vectors of a first build should stop.
    let pause = || {
        if !first || !embedding.get() {
            return;
        }
        if (models.on_battery)() {
            waiting_for_power.set(true);
            stop.store(true, Ordering::Relaxed);
        } else if began.elapsed() >= SLICE && newest_import(storage) != seen {
            stop.store(true, Ordering::Relaxed);
        }
    };
    let say = |line: &str| {
        eprintln!("CSR: {line}");
        note(data_dir, "building", line);
        pause();
    };
    let pace = Pace {
        rest: if first { FIRST_REST } else { LATER_REST },
        stop,
        say: &say,
    };
    let embedder = |settings: &PartSettings| -> Result<Box<dyn Embedder>> {
        note(data_dir, "building", &reached(data_dir));
        let load = || -> Result<Box<dyn Embedder>> {
            fetch(data_dir, settings, models, stop, waits, &download_failed)?;
            (models.embedder)(settings)
        };
        let mut model = None;
        if first {
            model = newer_first(data_dir, &load)?;
            if (models.on_battery)() {
                waiting_for_power.set(true);
                stop.store(true, Ordering::Relaxed);
                return Ok(model.unwrap_or_else(|| Box::new(NoModel)));
            }
        }
        embedding.set(true);
        match model {
            Some(model) => Ok(model),
            None => load(),
        }
    };
    let run = build::run_background(storage, data_dir, settings, &embedder, &pace, first);
    let report = match run {
        Ok(Some(report)) => report,
        Ok(None) => {
            return Ok(Outcome {
                busy: true,
                ..Outcome::default()
            })
        }
        Err(error) => {
            if !download_failed.get() {
                note(data_dir, "failed", &format!("{error:#}"));
            }
            return Err(error);
        }
    };
    // A pass with nothing to embed still leaves every model a question needs.
    let asked = PartSettings::for_questions(data_dir)?;
    if asked.embedder != language::AUTO {
        fetch(data_dir, &asked, models, stop, waits, &download_failed)?;
    }
    let reach = progress(data_dir).filter(|at| at.vectors);
    let complete = reach.as_ref().is_some_and(|at| at.waiting_sources == 0);
    if complete {
        let _ = std::fs::remove_file(folder(data_dir).join(BACKLOG));
    }
    let waiting_for_power = waiting_for_power.get() && !complete;
    note(
        data_dir,
        if waiting_for_power {
            "waiting for power"
        } else {
            "idle"
        },
        &format!(
            "{}; last pass read {} conversations, {} failed",
            reached(data_dir),
            report.read,
            report.failed
        ),
    );
    Ok(Outcome {
        busy: false,
        complete,
        waiting_for_power,
        // A source that could not be read is tried again without this wait.
        sources_wait: !complete && reach.is_some() && report.failed == 0,
        disk_mb: 0,
    })
}

/// Whether this process is the daemon's builder.
pub fn is_child() -> bool {
    std::env::var_os(CHILD_ENV).is_some()
}

/// Mark `command` as the builder of this process.
pub(crate) fn as_child(command: &mut std::process::Command) {
    command
        .env(CHILD_ENV, "1")
        .env(PARENT_ENV, std::process::id().to_string());
}

/// Ask a build to stop once the daemon that started it is gone.
fn watch_parent(stop: Arc<AtomicBool>) {
    let Some(parent) = std::env::var(PARENT_ENV)
        .ok()
        .and_then(|pid| pid.parse::<i32>().ok())
    else {
        return;
    };
    std::thread::spawn(move || loop {
        if unsafe { libc::getppid() } != parent {
            stop.store(true, Ordering::Relaxed);
            return;
        }
        std::thread::sleep(Duration::from_secs(1));
    });
}

/// The whole of a builder child: one pass, and a line that says how it went.
pub fn child(db_path: &Path, threads: usize) -> Result<()> {
    if !super::enabled() {
        return Ok(());
    }
    crate::daemon::apply_daemon_read_cache();
    let stop = Arc::new(AtomicBool::new(false));
    watch_parent(Arc::clone(&stop));
    let data_dir = db_path.parent().context("a database has a folder")?;
    let storage = Storage::open(db_path)?;
    let settings = PartSettings::load()?;
    let fetch = |settings: &PartSettings| {
        let wanted = models::describe(settings);
        if wanted["to_fetch_mb"].as_u64().unwrap_or(0) > 0 {
            eprintln!(
                "CSR: message search fetches {} MB of model files ({}) into {}",
                wanted["to_fetch_mb"],
                wanted["models"],
                wanted["folder"].as_str().unwrap_or("its model folder")
            );
        }
        models::fetch_missing(settings)
    };
    let embedder = |settings: &PartSettings| {
        let (embedder, runs_on) = models::bulk_embedder(settings, threads)?;
        eprintln!("CSR: message parts: vectors by {runs_on}");
        Ok(embedder)
    };
    let models = Models {
        fetch: &fetch,
        embedder: &embedder,
        on_battery: &power::on_battery,
    };
    let first = first_build(data_dir);
    let mut outcome = pass(&storage, data_dir, &settings, &models, &stop, &AGAIN)?;
    if !first {
        outcome.disk_mb = disk_mb();
    }
    println!("{}", serde_json::to_string(&outcome)?);
    Ok(())
}

#[cfg(test)]
#[path = "background_tests.rs"]
mod tests;
