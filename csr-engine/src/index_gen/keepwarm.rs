//! Maintain the daemon's serving files while clients are active. Activations
//! come from the serving swap; the worker never acquires the search lock.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

#[cfg(unix)]
mod io;
#[cfg(all(test, unix))]
#[path = "../../benches/keepwarm/measure.rs"]
mod measure;
#[cfg(all(test, unix))]
mod tests;

const EVERY: Duration = Duration::from_secs(60);
const ACTIVE_FOR: u64 = 1800;

static LAST_REQUEST: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub(crate) fn prompt_contact() {
    *LAST_REQUEST.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

pub(crate) fn prompt_busy() -> bool {
    LAST_REQUEST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
}

/// The file identity seen by the loader. A replaced name must never make the
/// worker warm a different inode. The serving mapping pins the original inode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub(crate) path: PathBuf,
    #[cfg(unix)]
    identity: (u64, u64),
}

impl Source {
    pub(crate) fn loaded(path: PathBuf) -> Option<Self> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let md = std::fs::symlink_metadata(&path).ok()?;
            md.is_file().then(|| Self {
                path,
                identity: (md.dev(), md.ino()),
            })
        }
        #[cfg(not(unix))]
        {
            let _ = path;
            None
        }
    }

    #[cfg(unix)]
    fn open(&self) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)?;
        let md = file.metadata()?;
        if !md.is_file() || self.identity != (md.dev(), md.ino()) {
            return Err(std::io::Error::other("serving file replaced"));
        }
        Ok(file)
    }
}

#[derive(Clone)]
pub(crate) struct Activity {
    activations: mpsc::UnboundedSender<Vec<Source>>,
    contact: watch::Sender<Option<Instant>>,
    bound: Arc<tokio::sync::Notify>,
}

impl Activity {
    /// Drop after the prompt socket has warmed its render lane and attempted
    /// bind. An early error releases the worker for the vector socket too.
    pub(crate) fn after_bind(&self) -> impl Drop + '_ {
        struct Startup<'a>(&'a tokio::sync::Notify);
        impl Drop for Startup<'_> {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }
        Startup(&self.bound)
    }

    pub(crate) fn activate(&self, files: Vec<Source>) {
        let _ = self.activations.send(files);
    }

    pub(crate) fn contact(&self) {
        tracing::trace!("index keep-warm contact");
        self.contact.send_replace(Some(Instant::now()));
    }
}

pub(crate) struct Worker {
    pub(crate) activity: Activity,
    stop: Arc<AtomicBool>,
    shutdown: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl Worker {
    pub(crate) fn start() -> Option<Self> {
        if !cfg!(unix) || std::env::var("CSR_NO_INDEX_KEEPWARM").as_deref() == Ok("1") {
            return None;
        }
        let window = std::env::var("CSR_INDEX_KEEPWARM_SECS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(ACTIVE_FOR);
        Some(Self::with_pass(
            Duration::from_secs(window),
            |files, stop| {
                pass(files, stop);
            },
        ))
    }

    fn with_pass(
        window: Duration,
        pass: impl Fn(&[Source], &AtomicBool) + Send + Sync + 'static,
    ) -> Self {
        let (activations, mut events) = mpsc::unbounded_channel();
        let (contact, mut contacts) = watch::channel(None::<Instant>);
        let (shutdown, mut stopping) = watch::channel(false);
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let pass = Arc::new(pass);
        let bound = Arc::new(tokio::sync::Notify::new());
        let startup = bound.clone();
        let task = tokio::spawn(async move {
            tracing::debug!("index keep-warm worker started");
            tokio::select! {
                _ = stopping.changed() => return,
                _ = startup.notified() => {}
            }
            let mut files = Arc::new(Vec::new());
            let mut last = None::<Instant>;
            loop {
                let now = Instant::now();
                let next = contacts.borrow_and_update().and_then(|contact| {
                    let due = last.map_or(now, |at| at + EVERY).max(now);
                    (!files.is_empty() && due.duration_since(contact) <= window).then_some(due)
                });
                tokio::select! {
                    biased;
                    _ = stopping.changed() => break,
                    event = events.recv() => {
                        let Some(set) = event else { break };
                        files = Arc::new(set);
                        if files.is_empty() { continue; }
                    }
                    _ = async { tokio::time::sleep_until(next.unwrap()).await }, if next.is_some() => {
                        // A suspended machine can wake long after the timer was due.
                        if contacts.borrow().is_none_or(|at| at.elapsed() > window) { continue; }
                    }
                    _ = contacts.changed() => continue,
                }
                last = Some(Instant::now());
                let (set, cancelled, pass) = (files.clone(), cancelled.clone(), pass.clone());
                if tokio::task::spawn_blocking(move || {
                    let _qos = crate::runtime::raise_thread_qos(crate::runtime::Qos::Utility);
                    pass(&set, &cancelled);
                })
                .await
                .is_err()
                {
                    break;
                }
            }
        });
        Self {
            activity: Activity {
                activations,
                contact,
                bound,
            },
            stop,
            shutdown,
            task,
        }
    }

    pub(crate) async fn finish(mut self) {
        self.cancel();
        let _ = (&mut self.task).await;
        tracing::debug!("index keep-warm worker stopped");
    }

    fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
        self.shutdown.send_replace(true);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn pass(files: &[Source], stop: &AtomicBool) -> u64 {
    let mut bytes = 0;
    #[cfg(unix)]
    for source in files {
        if stop.load(Ordering::Acquire) {
            break;
        }
        tracing::trace!(path = %source.path.display(), "index keep-warm scan");
        match source.open().and_then(|file| io::warm(&file, stop)) {
            Ok(n) => bytes += n,
            Err(error) => {
                tracing::warn!(path = %source.path.display(), %error, "index keep-warm read stopped")
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (files, stop);
    bytes
}
