//! The daemonless mirror fallback. The importer takes a nonblocking worker
//! lock and transfers its open file to the detached child's stdin. Thus even
//! two imports of the same transcript cannot start two compression workers.
//! A request marker, set before trying the lock and cleared before copying,
//! covers a turn that arrives while the first worker is copying. As in the
//! Stop worker, the child rechecks after releasing its lock.
//!
//! A separate daily single-flight scan catches historical skipped transcripts.
//! Scans use the same per-source worker lock and the normal mirror sync (and
//! therefore the normal scrub, image policy, durability and resume cursor).

use super::*;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::{fs::MetadataExt, process::CommandExt};
use std::process::{Command, Stdio};

const CATCHUP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

fn workers(data: &Path) -> PathBuf {
    mirror_root(data).join(".workers")
}

fn catchup_due(dir: &Path) -> bool {
    !fs::metadata(dir.join("catchup.done"))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.elapsed().ok())
        .is_some_and(|age| age < CATCHUP_INTERVAL)
}

fn session_key(rel: &str) -> String {
    blake3::hash(rel.as_bytes()).to_hex().to_string()
}

fn daemon_absent() -> bool {
    dirs::home_dir().is_none_or(|home| {
        matches!(
            crate::daemon::lock_file_probe(&home.join(".claude-self-reflect/daemon.lock")),
            crate::daemon::LockProbe::Free
        )
    })
}

// No Drop implementation that explicitly unlocks: stdin in the child must
// retain the same open file description after the parent closes its copy.
fn reserve(dir: &Path, key: &str) -> io::Result<Option<File>> {
    ensure_private_dir(dir)?;
    let file = private_file_options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("{key}.lock")))?;
    match FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(error) => Err(error),
    }
}

fn mark(path: &Path) -> io::Result<()> {
    private_file_options()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)?;
    Ok(())
}

fn pending(dir: &Path, key: &str) -> PathBuf {
    dir.join(format!("{key}.pending"))
}

pub(super) fn schedule(mirror: &Mirror<'_>, source: &Path, outcome: SyncOutcome) -> Result<()> {
    // `current_exe` in a unit test is the test harness. The integration test
    // supplies the real binary; ordinary library tests must not launch it.
    #[cfg(test)]
    if std::env::var_os("CSR_MIRROR_WORK_EXE").is_none() {
        return Ok(());
    }
    if mirror.disabled
        || matches!(
            outcome,
            SyncOutcome::Disabled | SyncOutcome::NotMirrored | SyncOutcome::Failed
        )
    {
        return Ok(());
    }
    let deferred = matches!(outcome, SyncOutcome::Deferred | SyncOutcome::Busy);
    let dir = workers(&mirror.data_dir);
    if (!deferred && !catchup_due(&dir)) || !daemon_absent() {
        return Ok(());
    }
    let Some(db) =
        crate::engine::storage_db_path(mirror.storage).filter(|path| !path.as_os_str().is_empty())
    else {
        return Ok(());
    };
    mirror.check_layout()?;
    ensure_private_dir(&mirror_root(&mirror.data_dir))?;
    mirror.harden_root()?;
    ensure_private_dir(&dir)?;
    let (key, source) = if deferred {
        let Some(rel) = mirror.rel_path(source) else {
            return Ok(());
        };
        let key = session_key(&rel);
        mark(&pending(&dir, &key))?;
        (key, Some(rel))
    } else {
        ("catchup".to_owned(), None)
    };
    let Some(lock) = reserve(&dir, &key)? else {
        return Ok(());
    };
    let exe = std::env::var_os("CSR_MIRROR_WORK_EXE")
        .filter(|exe| !exe.is_empty())
        .map(PathBuf::from)
        .map_or_else(std::env::current_exe, Ok)?;
    let mut command = Command::new(exe);
    command
        .arg("--db-path")
        .arg(db)
        .arg("--projects-dir")
        .arg(&mirror.projects_dir)
        .args(["mirror", "copy-worker"]);
    if let Some(rel) = source {
        // Claude project directory names commonly begin with `-`.
        command.arg(format!("--source={rel}"));
    }
    let mut child = command
        .stdin(Stdio::from(lock))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    drop(command);
    // A hook can exit immediately. A long-lived importer reaps its own child.
    let _ = std::thread::Builder::new().spawn(move || {
        let _ = child.wait();
    })?;
    Ok(())
}

/// Accept only the inherited reservation for this particular work item.
fn inherited(dir: &Path, key: &str) -> Result<File> {
    let wanted = fs::metadata(dir.join(format!("{key}.lock")))?;
    // SAFETY: stdin is checked to be open before taking ownership, and the
    // worker never reads stdin through Rust's standard input handle.
    if unsafe { libc::fcntl(0, libc::F_GETFD) } == -1 {
        bail!("missing mirror worker reservation");
    }
    let file = unsafe { File::from_raw_fd(0) };
    let actual = file.metadata()?;
    if wanted.dev() != actual.dev() || wanted.ino() != actual.ino() || !actual.is_file() {
        bail!("invalid mirror worker reservation");
    }
    FileExt::try_lock_exclusive(&file)?;
    // Close on an exec if any future worker code launches a subprocess.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(file)
}

fn drain(mirror: &Mirror<'_>, dir: &Path, rel: &str, mut lock: File) -> Result<()> {
    let key = session_key(rel);
    let request = pending(dir, &key);
    loop {
        if !daemon_absent() {
            return Ok(());
        }
        match fs::remove_file(&request) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if matches!(
            mirror.sync_file(&mirror.projects_dir.join(rel)),
            SyncOutcome::Busy | SyncOutcome::Failed
        ) {
            mark(&request)?;
            return Ok(());
        }
        drop(lock);
        // A request written before release is ours to drain. A request after
        // release can start another child; only one wins the reservation.
        if !request.exists() {
            return Ok(());
        }
        let Some(next) = reserve(dir, &key)? else {
            return Ok(());
        };
        lock = next;
    }
}

fn catchup(mirror: &Mirror<'_>, dir: &Path, _lock: File) -> Result<()> {
    if !catchup_due(dir) {
        return Ok(());
    }
    let mut sources = Vec::new();
    collect_transcripts(&mirror.projects_dir, &mut sources);
    for source in sources {
        if !daemon_absent() {
            return Ok(());
        }
        let Some(rel) = mirror.rel_path(&source) else {
            continue;
        };
        if is_agent_mirror_rel(&rel) {
            continue;
        }
        let key = session_key(&rel);
        let Ok(meta) = fs::metadata(&source) else {
            continue;
        };
        let due = match mirror.storage.mirror_row(&rel)? {
            Some(row) => {
                row.source_bytes != meta.len()
                    || row.source_gone_at.is_some()
                    || !mirror.matches_disk(&rel, &row, meta.len())
            }
            None => meta.len() > 0,
        };
        if !due && !pending(dir, &key).exists() {
            continue;
        }
        if let Some(lock) = reserve(dir, &key)? {
            drain(mirror, dir, &rel, lock)?;
        }
    }
    mark(&dir.join("catchup.done"))?;
    Ok(())
}

pub(crate) fn run_worker(db: &Path, projects: &Path, source: Option<&str>) -> Result<()> {
    if mirror_disabled() || !daemon_absent() {
        return Ok(());
    }
    // Lower priority before opening the database or reading the transcript.
    unsafe { libc::nice(10) };
    let data = db.parent().unwrap_or(Path::new("."));
    let dir = workers(data);
    let key = source.map_or_else(|| "catchup".to_owned(), session_key);
    let lock = inherited(&dir, &key)?;
    let storage = Storage::open(db)?;
    let mirror = Mirror::new(&storage, data, projects);
    if let Some(rel) = source {
        let path = projects.join(rel);
        if mirror.rel_path(&path).as_deref() != Some(rel) || is_agent_mirror_rel(rel) {
            return Ok(());
        }
        drain(&mirror, &dir, rel, lock)?;
        if catchup_due(&dir) {
            if let Some(lock) = reserve(&dir, "catchup")? {
                catchup(&mirror, &dir, lock)?;
            }
        }
    } else {
        catchup(&mirror, &dir, lock)?;
    }
    Ok(())
}
