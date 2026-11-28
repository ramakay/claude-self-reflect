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
    (name.ends_with(".db") || (name.starts_with("rollout-") && name.ends_with(".jsonl")))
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

pub(crate) fn watch(engine: Arc<Engine>, shutdown: Arc<AtomicBool>) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let Some(home) = dirs::home_dir() else { return };
        let roots = [
            home.join(".codex/sessions"),
            home.join(".gemini/antigravity-cli/conversations"),
        ];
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
                let provider = if path.extension().is_some_and(|e| e == "db") {
                    "agy"
                } else {
                    "codex"
                };
                if provider == "codex" && crate::daemon::codex_import_disabled() {
                    continue;
                }
                if provider == "codex" && crate::mirror::mirror_disabled() {
                    continue;
                }
                let Some(version) = stamp(&path) else {
                    continue;
                };
                let key = format!("agent_capture:{}", path.display());
                if engine.storage().get_meta(&key).ok().flatten().as_ref() == Some(&version) {
                    continue;
                }
                match capture(&engine, &path, provider) {
                    Ok(true) => {
                        let _ = engine.storage().set_meta(&key, &version);
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(%error,provider,"agent transcript capture will retry");
                    }
                }
            } else if let Ok(path) = recv.recv_timeout(Duration::from_millis(500)) {
                pending.insert(path);
            }
            pending.extend(recv.try_iter().take(4096));
        }
    })
}
