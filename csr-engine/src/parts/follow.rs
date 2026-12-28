//! The daemon's side of the message-part index.
//!
//! It answers for the question models (`serve`) and notices when the store has
//! moved on: a session that is new or grew, a conversation that left, an index
//! that was never finished. Then it runs a builder child (`background`) and
//! waits for it. The daemon itself reads no transcript and loads no passage
//! model, so their memory goes back when the child exits. A search server with
//! no daemon behind it does the second half itself (`stand_in`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};

use super::background::{self, Outcome};

/// The key in the main store that says when sessions were last filed under
/// another project. A rename changes no row count, file or time of import.
pub(crate) const SESSIONS_FILED_AT: &str = "sessions_filed_at";

/// How the loop is timed.
#[derive(Clone, Copy)]
struct Timing {
    /// Between two looks at the store.
    tick: Duration,
    /// Before the first look, so a daemon that starts does its own work first.
    first: Duration,
    /// Between two passes, however fast the store moves.
    gap: Duration,
    /// A pass after this long even if nothing seems to have moved.
    anyway: Duration,
    /// Between two counts of the chunks. The change log names the deleted ones; the
    /// count is for a deletion it does not name, and goes through an index of all.
    recount: Duration,
    /// The longest wait after passes that failed.
    longest: Duration,
}

const TIMING: Timing = Timing {
    tick: Duration::from_secs(10),
    first: Duration::from_secs(30),
    gap: Duration::from_secs(30),
    anyway: Duration::from_secs(30 * 60),
    recount: Duration::from_secs(8 * 60 * 60),
    longest: Duration::from_secs(60 * 60),
};

/// What keeping up may read and write, on average. A pass that used more of the
/// disk is followed by a longer rest, up to `LONGEST_REST`. Two live sessions of
/// 370 and 620 MB make a pass of 1,140 MB, which needs 23 minutes.
const DISK_MB_A_MINUTE: u64 = 50;
const LONGEST_REST: Duration = Duration::from_secs(30 * 60);
/// When only large sources wait for their next read and nothing else moved, the
/// next look at them. After this long without a change such a source is read.
const LARGE_SOURCES: Duration = Duration::from_secs(120);

/// What tells that the store moved on: its newest chunk, its imported files,
/// when sessions were filed elsewhere and (for deletions) how many chunks it
/// held when they were counted, less those that were deleted since.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Mark {
    newest_row: i64,
    files: i64,
    imported: String,
    filed: String,
    chunks: i64,
}

/// A connection of its own that only reads, and what it last saw.
struct Watch {
    db: Connection,
    /// SQLite changes it when another connection commits.
    version: i64,
    mark: Mark,
    /// The last change of the store's log that was looked at.
    logged: i64,
    counted: Instant,
}

impl Watch {
    fn open(db_path: &Path, timing: Timing) -> Result<Self> {
        let db = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| format!("open {}", db_path.display()))?;
        db.busy_timeout(Duration::from_secs(5))?;
        Ok(Self {
            db,
            version: -1,
            mark: Mark::default(),
            logged: i64::MAX,
            counted: Instant::now()
                .checked_sub(timing.recount)
                .unwrap_or_else(Instant::now),
        })
    }

    fn look(&mut self, timing: Timing) -> Result<Mark> {
        let version: i64 = self.db.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let recount = self.counted.elapsed() >= timing.recount;
        if version == self.version && !recount {
            return Ok(self.mark.clone());
        }
        let one = |sql: &str| -> Result<i64> { Ok(self.db.query_row(sql, [], |r| r.get(0))?) };
        let latest = one("SELECT coalesce(max(seq), 0) FROM embedding_changes")?;
        let deleted: i64 = self.db.query_row(
            "SELECT count(*) FROM embedding_changes d WHERE d.seq > ?1 AND d.seq <= ?2
               AND d.kind = 0 AND NOT EXISTS (SELECT 1 FROM chunks c WHERE c.id = d.id)",
            [self.logged, latest],
            |r| r.get(0),
        )?;
        let mut mark = Mark {
            newest_row: one("SELECT coalesce(max(rowid), 0) FROM chunks")?,
            files: one("SELECT count(*) FROM import_state")?,
            imported: self.db.query_row(
                "SELECT coalesce(max(imported_at), '') FROM import_state",
                [],
                |r| r.get(0),
            )?,
            filed: self.db.query_row(
                "SELECT coalesce((SELECT value FROM meta WHERE key = ?1), '')",
                [SESSIONS_FILED_AT],
                |r| r.get(0),
            )?,
            chunks: self.mark.chunks - deleted,
        };
        if recount || (mark.newest_row > 0 && self.mark.chunks == 0) {
            mark.chunks = one("SELECT count(*) FROM chunks")?;
            self.counted = Instant::now();
        }
        self.version = version;
        self.logged = latest;
        self.mark = mark.clone();
        Ok(mark)
    }
}

/// When the next builder runs.
struct Schedule {
    timing: Timing,
    /// The mark the last good pass started from, and when it ended.
    done: Option<(Mark, Instant)>,
    not_before: Instant,
    failures: u32,
    /// The last pass left vectors for mains power.
    waits_for_power: bool,
    /// The last pass left nothing but large sources that are not due yet.
    sources_wait: bool,
}

impl Schedule {
    fn new(timing: Timing, now: Instant) -> Self {
        Self {
            timing,
            done: None,
            not_before: now,
            failures: 0,
            waits_for_power: false,
            sources_wait: false,
        }
    }

    /// `power_back`: asked only while the last pass waits for it.
    fn due(&self, now: Instant, mark: &Mark, complete: bool, power_back: bool) -> bool {
        // An empty store needs no index and no model.
        if now < self.not_before || mark.newest_row == 0 {
            return false;
        }
        match &self.done {
            None => true,
            // On battery only a store that moved is worth a pass.
            Some((seen, _)) if self.waits_for_power => seen != mark || power_back,
            Some((seen, at)) => {
                let since = now.duration_since(*at);
                let unfinished = !complete && !(self.sources_wait && since < LARGE_SOURCES);
                seen != mark || unfinished || since >= self.timing.anyway
            }
        }
    }

    /// Take in how the pass went that started from `mark`.
    fn after(&mut self, now: Instant, mark: Mark, ran: Option<Outcome>) {
        match ran {
            Some(Outcome {
                busy: false,
                waiting_for_power,
                sources_wait,
                disk_mb,
                ..
            }) => {
                self.waits_for_power = waiting_for_power;
                self.sources_wait = sources_wait;
                self.failures = 0;
                self.done = Some((mark, now));
                let rest = Duration::from_secs(disk_mb.saturating_mul(60) / DISK_MB_A_MINUTE);
                self.not_before = now + self.timing.gap.max(rest.min(LONGEST_REST));
            }
            Some(_) => self.not_before = now + self.timing.gap,
            None => {
                self.failures = self.failures.saturating_add(1);
                let wait = self.timing.gap * 2u32.saturating_pow(self.failures.min(16));
                self.not_before = now + wait.min(self.timing.longest);
            }
        }
    }
}

/// Runs one builder to its end. `None`: it failed.
type Launch = Arc<dyn Fn(&Path, &AtomicBool) -> Option<Outcome> + Send + Sync>;

/// Start a builder child at low priority and wait for it, or for `shutdown`.
fn run_builder(mut command: Command, shutdown: &AtomicBool) -> Result<Outcome> {
    background::as_child(&mut command);
    let mut child = command
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("ANTHROPIC_AUTH_TOKEN")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("start the builder")?;
    while child.try_wait()?.is_none() {
        if shutdown.load(Ordering::SeqCst) {
            // The index is safe to stop at any point.
            let _ = child.kill();
            child.wait()?;
            anyhow::bail!("stopped with the daemon");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let output = child.wait_with_output()?;
    anyhow::ensure!(
        output.status.success(),
        "the builder exited with {}",
        output.status
    );
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .rev()
        .find(|line| line.starts_with('{'))
        .context("the builder said nothing")?;
    Ok(serde_json::from_str(line)?)
}

/// `csr-engine vindex parts` of this binary, niced and, on a Mac, held to a
/// utility priority (`nice` alone does not lower a thread that has a class).
fn builder(db_path: &Path) -> Result<Command> {
    const TASKPOLICY: &str = "/usr/sbin/taskpolicy";
    let mut command = if cfg!(target_os = "macos") && Path::new(TASKPOLICY).exists() {
        let mut command = Command::new(TASKPOLICY);
        command.args(["-c", "utility", "nice"]);
        command
    } else {
        Command::new("nice")
    };
    let threads = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 4));
    command
        .args(["-n", "10"])
        .arg(std::env::current_exe().context("this program's path")?)
        .arg("--db-path")
        .arg(db_path)
        .args(["vindex", "parts", "--threads"])
        .arg(threads.to_string());
    Ok(command)
}

fn launch(db_path: &Path, shutdown: &AtomicBool) -> Option<Outcome> {
    // A test binary has no `vindex parts`.
    if cfg!(test) {
        return None;
    }
    let ran = builder(db_path).and_then(|command| run_builder(command, shutdown));
    match ran {
        Ok(outcome) => Some(outcome),
        Err(error) => {
            if !shutdown.load(Ordering::SeqCst) {
                tracing::warn!("message parts, a pass failed: {error:#}");
            }
            None
        }
    }
}

/// Sleep for `time`, or less if `shutdown` is set. Says whether to go on.
async fn rest(time: Duration, shutdown: &AtomicBool) -> bool {
    let until = Instant::now() + time;
    while !shutdown.load(Ordering::SeqCst) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return true;
        }
        tokio::time::sleep(left.min(Duration::from_millis(200))).await;
    }
    false
}

async fn follow(
    db_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    timing: Timing,
    launch: Launch,
    on_battery: fn() -> bool,
) {
    let data_dir = data_dir(&db_path);
    if !rest(timing.first, &shutdown).await {
        return;
    }
    let mut watch = None;
    let mut schedule = Schedule::new(timing, Instant::now());
    loop {
        let (db, held) = (db_path.clone(), watch.take());
        let looked = tokio::task::spawn_blocking(move || {
            let mut watch = match held {
                Some(watch) => watch,
                None => Watch::open(&db, timing)?,
            };
            let mark = watch.look(timing)?;
            anyhow::Ok((watch, mark))
        })
        .await;
        match looked {
            Ok(Ok((held, mark))) => {
                watch = Some(held);
                let power_back = schedule.waits_for_power
                    && tokio::task::spawn_blocking(move || !on_battery())
                        .await
                        .unwrap_or(true);
                let complete = background::finished(&data_dir);
                if schedule.due(Instant::now(), &mark, complete, power_back) {
                    let (db, stop) = (db_path.clone(), Arc::clone(&shutdown));
                    let launch = Arc::clone(&launch);
                    let ran = tokio::task::spawn_blocking(move || launch(&db, &stop))
                        .await
                        .ok()
                        .flatten();
                    schedule.after(Instant::now(), mark, ran);
                }
            }
            Ok(Err(error)) => tracing::debug!("message parts, the store was not read: {error:#}"),
            Err(error) => tracing::warn!("message parts stopped looking: {error}"),
        }
        if !rest(timing.tick, &shutdown).await {
            return;
        }
    }
}

fn data_dir(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// What the daemon runs for the index of the store at `db_path`. With
/// `CSR_MESSAGE_PARTS=0` nothing: no socket, no builder, no model, no download.
pub fn spawn(db_path: PathBuf, shutdown: Arc<AtomicBool>) -> tokio::task::JoinHandle<()> {
    let serving = super::serve::spawn_for_daemon(data_dir(&db_path), Arc::clone(&shutdown));
    let enabled = super::enabled();
    tokio::spawn(async move {
        if enabled {
            let on_battery = super::power::on_battery;
            follow(db_path, shutdown, TIMING, Arc::new(launch), on_battery).await;
        }
        let _ = serving.await;
    })
}

/// Sets the flag when the task that holds it ends or is aborted, so a builder
/// it started does not keep the closing server waiting.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What a search server runs for the index while it has no daemon. Setup
/// starts no daemon where there is no launchd, so on Linux nothing else would
/// ever build it. No socket: such a server answers with models of its own. Of
/// several servers one builds, because the builder takes the index's lock.
pub(crate) fn stand_in(storage: &crate::storage::Storage) -> tokio::task::JoinHandle<()> {
    // An in-memory store has an empty path, or none.
    let db_path = crate::engine::storage_db_path(storage).filter(|path| path.parent().is_some());
    let lock = dirs::home_dir().map(|home| home.join(".claude-self-reflect/daemon.lock"));
    let enabled = super::enabled();
    tokio::spawn(async move {
        let (true, Some(db_path)) = (enabled, db_path) else {
            return;
        };
        let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
        let launch = unless_daemon(lock, Arc::new(launch));
        let on_battery = super::power::on_battery;
        follow(db_path, Arc::clone(&stop.0), TIMING, launch, on_battery).await;
    })
}

/// `launch`, but not while a daemon holds `lock`: the index is its work, also
/// when it started after this server.
fn unless_daemon(lock: Option<PathBuf>, launch: Launch) -> Launch {
    Arc::new(move |db_path, shutdown| {
        if lock.as_deref().is_some_and(crate::daemon::lock_file_held) {
            return Some(Outcome {
                busy: true,
                ..Outcome::default()
            });
        }
        launch(db_path, shutdown)
    })
}

#[cfg(test)]
#[path = "follow_tests.rs"]
mod tests;
