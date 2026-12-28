use super::watch_facts::Facts;
use super::{agy, capture, codex_tail};
use crate::engine::Engine;
use notify::{RecursiveMode, Watcher};
use std::{
    cmp::Reverse,
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant, SystemTime},
};

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;

const QUIET: Duration = Duration::from_millis(750);
const MAX_WAIT: Duration = Duration::from_secs(5);
const SWEEP: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_millis(500);
const MAX_CACHED_FILES: usize = 16;

fn discover(dir: &Path, paths: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            discover(&e.path(), paths)
        } else if kind.is_file() {
            if let Some(p) = source(&e.path()) {
                paths.insert(p);
            }
        }
    }
}

fn source(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    if let Some(db) = name.strip_suffix("-wal").filter(|n| n.ends_with(".db")) {
        return Some(path.with_file_name(db));
    }
    (name.ends_with(".db") || super::super::codex_rollout::rollout_stem(path).is_some())
        .then(|| path.to_owned())
}

fn stamp(path: &Path) -> Option<(String, String)> {
    let part = |p: &Path| {
        let m = p.metadata().ok()?;
        let time = m
            .modified()
            .ok()?
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?;
        Some((
            format!("{}:{}", m.len(), time.as_nanos()),
            format!(":{}:{}", m.dev(), m.ino()),
        ))
    };
    let (mut legacy, mut identity) = part(path)?;
    if path.extension().is_some_and(|e| e == "db") {
        if let Some((wal, id)) = part(&path.with_extension("db-wal")) {
            legacy.push_str(&wal);
            identity.push_str(&id);
        }
    }
    Some((legacy, identity))
}

fn roots(home: &Path) -> [PathBuf; 2] {
    [
        crate::hooks::install_codex::codex_home(home).join("sessions"),
        home.join(".gemini/antigravity-cli/conversations"),
    ]
}

fn changed_paths(engine: &Engine, mut paths: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    let facts = match Facts::read(engine) {
        Ok(facts) => facts,
        Err(error) => {
            tracing::warn!(%error, "agent sweep facts unavailable; checking individually");
            return paths;
        }
    };
    let codex_disabled = crate::daemon::codex_import_disabled();
    paths.retain(|path| {
        let agy = path.extension().is_some_and(|e| e == "db");
        if !agy && codex_disabled {
            return false;
        }
        if path.extension().is_some_and(|e| e == "zst") && path.with_extension("").is_file() {
            return false;
        }
        let Some((mut legacy, identity)) = stamp(path) else {
            return true;
        };
        if agy {
            let Some(policy) = facts.policy(path) else {
                return true;
            };
            legacy.push_str(":wire-text-v1:");
            legacy.push_str(policy);
        }
        let version = format!("{legacy}{identity}");
        facts.stored(path) != Some(version.as_str())
    });
    paths
}

enum Cursor {
    Agy(Box<agy::Cursor>),
    Codex(Box<codex_tail::Cursor>),
}

#[derive(Default)]
struct Capture {
    files: HashMap<PathBuf, (Instant, Cursor)>,
}

impl Capture {
    fn process(&mut self, engine: &Engine, path: &Path) -> anyhow::Result<bool> {
        let provider = if path.extension().is_some_and(|e| e == "db") {
            "agy"
        } else {
            "codex"
        };
        if provider == "codex" && crate::daemon::codex_import_disabled() {
            return Ok(false);
        }
        if path.extension().is_some_and(|ext| ext == "zst") && path.with_extension("").is_file() {
            return Ok(false);
        }
        let Some((mut legacy, identity)) = stamp(path) else {
            self.files.remove(path);
            return Ok(false);
        };
        if provider == "agy" {
            // Re-read older mirrors once to recover strings the former decoder skipped.
            legacy.push_str(":wire-text-v1:");
            legacy.push_str(agy::policy(engine, path)?);
        }
        let version = format!("{legacy}{identity}");
        let key = format!("agent_capture:{}", path.display());
        let stored = engine.storage().get_meta(&key)?;
        if stored.as_ref() == Some(&version) {
            return Ok(false);
        }
        if stored.as_ref() == Some(&legacy) {
            // Preserve legacy checkpoints while recording inode identity for
            // subsequent same-size, same-mtime rotations.
            engine.storage().set_meta(&key, &version)?;
            return Ok(false);
        }
        let previous = self.files.remove(path).map(|(_, cursor)| cursor);
        let next = match (provider, path.extension().and_then(|ext| ext.to_str())) {
            ("agy", _) => {
                let mut cursor = match previous {
                    Some(Cursor::Agy(cursor)) => Some(*cursor),
                    _ => None,
                };
                if !agy::capture(engine, path, &mut cursor)? {
                    // A reader's own session: remember the skip, or it is opened again each pass.
                    engine.storage().set_meta(&key, &version)?;
                    return Ok(false);
                }
                cursor.map(|cursor| Cursor::Agy(Box::new(cursor)))
            }
            ("codex", Some("jsonl")) => {
                let cursor = match previous {
                    Some(Cursor::Codex(cursor)) => Some(*cursor),
                    _ => None,
                };
                let Some(cursor) = codex_tail::capture(engine, path, cursor)? else {
                    return Ok(false);
                };
                Some(Cursor::Codex(Box::new(cursor)))
            }
            _ => {
                if !capture(engine, path, provider)? {
                    return Ok(false);
                }
                None
            }
        };
        if !crate::mirror::mirror_disabled() {
            engine.storage().set_meta(&key, &version)?;
        }
        if let Some(cursor) = next {
            if self.files.len() >= MAX_CACHED_FILES {
                if let Some(oldest) = self
                    .files
                    .iter()
                    .min_by_key(|(_, (time, _))| time)
                    .map(|(p, _)| p.clone())
                {
                    self.files.remove(&oldest);
                }
            }
            self.files.insert(path.to_owned(), (Instant::now(), cursor));
        }
        Ok(true)
    }
}

pub(crate) fn sweep(engine: &Engine, home: &Path) -> anyhow::Result<usize> {
    let roots = roots(home);
    let mut pending = BTreeSet::new();
    for root in &roots {
        discover(root, &mut pending);
    }
    let mut count = 0;
    let mut errors = 0;
    let mut capture = Capture::default();
    for path in changed_paths(engine, pending) {
        match capture.process(engine, &path) {
            Ok(true) => count += 1,
            Ok(false) => {}
            Err(error) => {
                errors += 1;
                tracing::warn!(%error,"agent capture failed");
            }
        }
    }
    engine
        .storage()
        .bump_meta_counter_by("agent_capture_failures", errors)?;
    anyhow::ensure!(
        errors == 0,
        "{errors} agent capture failures; {count} imported"
    );
    Ok(count)
}

#[derive(Default)]
struct Queue {
    paths: HashMap<PathBuf, (Instant, Instant)>,
    deadlines: BTreeSet<(Instant, Reverse<PathBuf>)>,
}

impl Queue {
    fn add(&mut self, path: PathBuf, now: Instant, notification: bool) {
        let mut first = now;
        if let Some(&(at, origin)) = self.paths.get(&path) {
            if !notification {
                return;
            }
            self.deadlines.remove(&(at, Reverse(path.clone())));
            first = origin;
        }
        let due = if notification {
            (now + QUIET).min(first + MAX_WAIT)
        } else {
            now
        };
        self.deadlines.insert((due, Reverse(path.clone())));
        self.paths.insert(path, (due, first));
    }

    fn take(&mut self, now: Instant) -> Option<PathBuf> {
        if self.deadlines.first()?.0 > now {
            return None;
        }
        let (_, Reverse(path)) = self.deadlines.pop_first()?;
        self.paths.remove(&path);
        Some(path)
    }

    fn timeout(&self, now: Instant) -> Duration {
        self.deadlines
            .first()
            .map_or(IDLE, |(at, _)| at.saturating_duration_since(now).min(IDLE))
    }
}

pub(crate) fn watch(engine: Arc<Engine>, shutdown: Arc<AtomicBool>) -> tokio::task::JoinHandle<()> {
    let Some(home) = dirs::home_dir() else {
        return tokio::spawn(async {});
    };
    let loop_guard = crate::bridge::loop_watch::watch(
        engine.data_dir().join("csr-companion"),
        home.clone(),
        shutdown.clone(),
    );
    let capture = tokio::task::spawn_blocking(move || {
        run_capture(&engine, &home, &shutdown, true, SWEEP);
    });
    tokio::spawn(async move {
        let _ = tokio::join!(capture, loop_guard);
    })
}

fn run_capture(
    engine: &Engine,
    home: &Path,
    shutdown: &AtomicBool,
    notify: bool,
    interval: Duration,
) {
    let roots = roots(home);
    let (send, recv) = mpsc::sync_channel(4096);
    let mut watcher = notify
        .then(|| {
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    if matches!(event.kind, notify::EventKind::Access(_)) {
                        return;
                    }
                    for path in event.paths {
                        if let Some(path) = source(&path) {
                            let _ = send.try_send(path);
                        }
                    }
                }
            })
            .ok()
        })
        .flatten();
    let mut watching = HashSet::new();
    let mut pending = Queue::default();
    let mut capture = Capture::default();
    let mut sweep = Instant::now();
    while !shutdown.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= sweep {
            let mut discovered = BTreeSet::new();
            for root in &roots {
                if root.is_dir()
                    && !watching.contains(root)
                    && watcher
                        .as_mut()
                        .is_some_and(|w| w.watch(root, RecursiveMode::Recursive).is_ok())
                {
                    watching.insert(root.clone());
                }
                discover(root, &mut discovered);
            }
            for path in changed_paths(engine, discovered) {
                pending.add(path, now, false);
            }
            capture
                .files
                .retain(|_, (seen, _)| now.saturating_duration_since(*seen) < 5 * SWEEP);
            sweep = now + interval;
        }
        for path in recv.try_iter().take(4096) {
            pending.add(path, now, true);
        }
        if let Some(path) = pending.take(now) {
            if let Err(error) = capture.process(engine, &path) {
                let _ = engine
                    .storage()
                    .bump_meta_counter_by("agent_capture_failures", 1);
                tracing::warn!(%error,"agent transcript capture will retry");
            }
        } else {
            let timeout = pending
                .timeout(now)
                .min(sweep.saturating_duration_since(now));
            match recv.recv_timeout(timeout) {
                Ok(path) => pending.add(path, Instant::now(), true),
                Err(mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(timeout),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}
