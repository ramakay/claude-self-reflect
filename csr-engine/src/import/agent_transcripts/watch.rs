use super::capture;
use crate::engine::Engine;
use notify::{RecursiveMode, Watcher};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime},
};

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

fn stamp(path: &Path) -> Option<String> {
    let part = |p: &Path| {
        let m = p.metadata().ok()?;
        Some(format!(
            "{}:{}",
            m.len(),
            m.modified()
                .ok()?
                .duration_since(SystemTime::UNIX_EPOCH)
                .ok()?
                .as_nanos()
        ))
    };
    let mut s = part(path)?;
    if path.extension().is_some_and(|e| e == "db") {
        s.push_str(&part(&path.with_extension("db-wal")).unwrap_or_default());
    }
    Some(s)
}

fn roots(home: &Path) -> [PathBuf; 2] {
    [
        home.join(".codex/sessions"),
        home.join(".gemini/antigravity-cli/conversations"),
    ]
}

fn process(engine: &Engine, path: &Path) -> anyhow::Result<bool> {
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
    let Some(mut version) = stamp(path) else {
        return Ok(false);
    };
    if provider == "agy" {
        // Re-read older mirrors once to recover strings the former decoder skipped.
        version.push_str(":wire-text-v1:");
        version.push_str(super::agy::policy(engine, path)?);
    }
    let key = format!("agent_capture:{}", path.display());
    if engine.storage().get_meta(&key)?.as_ref() == Some(&version) {
        return Ok(false);
    }
    if !capture(engine, path, provider)? {
        return Ok(false);
    }
    if !crate::mirror::mirror_disabled() {
        engine.storage().set_meta(&key, &version)?;
    }
    Ok(true)
}

pub(crate) fn sweep(engine: &Engine, home: &Path) -> anyhow::Result<usize> {
    let roots = roots(home);
    let mut pending = BTreeSet::new();
    for root in &roots {
        discover(root, &mut pending);
    }
    let mut count = 0;
    let mut errors = 0;
    for path in pending {
        match process(engine, &path) {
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
        let roots = roots(&home);
        let (send, recv) = std::sync::mpsc::channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    for path in event.paths {
                        if let Some(path) = source(&path) {
                            let _ = send.send(path);
                        }
                    }
                }
            })
            .ok();
        let mut watching = HashSet::new();
        let mut pending = BTreeSet::new();
        let mut sweep = Instant::now();
        while !shutdown.load(Ordering::Relaxed) {
            if Instant::now() >= sweep {
                for root in &roots {
                    if root.is_dir()
                        && !watching.contains(root)
                        && watcher
                            .as_mut()
                            .is_some_and(|w| w.watch(root, RecursiveMode::Recursive).is_ok())
                    {
                        watching.insert(root.clone());
                    }
                    discover(root, &mut pending);
                }
                sweep = Instant::now() + Duration::from_secs(60);
            }
            if let Some(path) = pending.pop_last() {
                if let Err(error) = process(&engine, &path) {
                    let _ = engine
                        .storage()
                        .bump_meta_counter_by("agent_capture_failures", 1);
                    tracing::warn!(%error,"agent transcript capture will retry");
                }
            } else {
                match recv.recv_timeout(Duration::from_millis(500)) {
                    Ok(path) => {
                        pending.insert(path);
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        std::thread::sleep(Duration::from_millis(500))
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            pending.extend(recv.try_iter().take(4096));
        }
    });
    tokio::spawn(async move {
        let _ = tokio::join!(capture, loop_guard);
    })
}
