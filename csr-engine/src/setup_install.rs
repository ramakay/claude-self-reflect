use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};

use crate::daemon::{lock_file_probe, LockProbe};
use crate::uninstall::{launchd_state, Launchd};

pub(super) fn backup(keep: &Path) -> Result<()> {
    if let Some(path) =
        crate::bridge::integrity::backup_if_due(keep, true).context("pre-install bridge backup")?
    {
        eprintln!("Bridge backup saved to {}", path.display());
    }
    Ok(())
}

pub(crate) struct StoppedDaemon {
    pub job: String,
    pub plist: PathBuf,
}

pub(super) fn real_launchctl(args: &[&str]) -> std::result::Result<String, String> {
    let out = Command::new("launchctl")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("could not run launchctl: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let detail = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "launchctl {} failed ({}): {}",
            args.join(" "),
            out.status,
            detail.trim()
        ))
    }
}

/// Run from the incoming artifact, including when the installed version predates backups.
pub(crate) fn prepare_install(keep: &Path) -> Result<Option<StoppedDaemon>> {
    backup(keep)?;
    let home = dirs::home_dir().context("installer could not resolve the home directory")?;
    let lock = home.join(".claude-self-reflect/daemon.lock");
    let plist = stop_managed(&home, &lock)?;
    if plist.is_some() {
        // An older daemon can checkpoint on its final close. Check the result
        // while its pre-stop snapshot is available and before swapping builds.
        crate::bridge::integrity::repair_on_start(keep)?;
    }
    Ok(plist)
}

fn stop_managed(home: &Path, lock: &Path) -> Result<Option<StoppedDaemon>> {
    let mut loaded = None;
    if cfg!(target_os = "macos") {
        let uid = unsafe { libc::getuid() };
        let mut agents = super::daemon_agents_on_disk(home);
        if !agents.iter().any(|a| a.label == super::DAEMON_LABEL) {
            agents.push(super::DaemonAgentFile {
                label: super::DAEMON_LABEL.to_owned(),
                path: home
                    .join("Library/LaunchAgents")
                    .join(format!("{}.plist", super::DAEMON_LABEL)),
            });
        }
        for agent in agents {
            let job = format!("gui/{uid}/{}", agent.label);
            let here = agent
                .path
                .to_str()
                .context("launch agent path is not UTF-8")?;
            match launchd_state(&job, here) {
                Launchd::LoadedHere(pid) => {
                    ensure!(loaded.is_none(), "multiple bridge daemon jobs loaded");
                    ensure!(
                        agent.path.is_file(),
                        "missing loaded daemon plist {}",
                        agent.path.display()
                    );
                    loaded = Some((job, agent.path, pid));
                }
                Launchd::NotLoaded | Launchd::NoGuiDomain => {}
                Launchd::LoadedElsewhere => bail!("daemon {job} is loaded from a different plist"),
                Launchd::Unknown(why) => bail!("could not verify daemon {job}: {why}"),
            }
        }
    }
    let Some((job, plist, pid)) = loaded else {
        ensure_stopped(lock)?;
        return Ok(None);
    };
    real_launchctl(&["bootout", &job]).map_err(anyhow::Error::msg)?;
    let until = Instant::now() + super::daemon_stop_wait();
    loop {
        if matches!(
            launchd_state(&job, &plist.to_string_lossy()),
            Launchd::NotLoaded | Launchd::NoGuiDomain
        ) && !pid.is_some_and(crate::codemap::session::pid_alive)
            && ensure_stopped(lock).is_ok()
        {
            return Ok(Some(StoppedDaemon { job, plist }));
        }
        ensure!(
            Instant::now() < until,
            "daemon {job} did not exit after bootout"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub(super) fn ensure_stopped(lock: &Path) -> Result<()> {
    match lock_file_probe(lock) {
        LockProbe::Free => Ok(()),
        LockProbe::Held => bail!("daemon still holds {}", lock.display()),
        LockProbe::Unreadable(why) => bail!("cannot verify daemon shutdown: {why}"),
    }
}

pub(super) fn daemon_exited(lock: &Path, pid: Option<u32>) -> bool {
    matches!(lock_file_probe(lock), LockProbe::Free)
        && !pid.is_some_and(crate::codemap::session::pid_alive)
}

pub(super) fn wait_for_exit(
    lock: &Path,
    pid: Option<u32>,
    pause: &dyn Fn(Duration),
    daemon_exited: &dyn Fn(&Path, Option<u32>) -> bool,
) -> Result<()> {
    let gap = Duration::from_millis(200);
    let mut waited = Duration::ZERO;
    loop {
        if daemon_exited(lock, pid) {
            return Ok(());
        }
        ensure!(
            waited < super::daemon_stop_wait(),
            "daemon did not release {} and exit",
            lock.display()
        );
        pause(gap);
        waited += gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_waits_for_daemon_lock_after_launchd_unloads() {
        let home = tempfile::tempdir().unwrap();
        let lock = home.path().join("daemon.lock");
        let holder = std::fs::File::create(&lock).unwrap();
        fs2::FileExt::lock_exclusive(&holder).unwrap();
        assert!(wait_for_exit(&lock, None, &|_| {}, &daemon_exited).is_err());
        fs2::FileExt::unlock(&holder).unwrap();
        wait_for_exit(&lock, None, &|_| {}, &daemon_exited).unwrap();
    }

    #[test]
    fn setup_waits_for_the_recorded_process_even_when_the_lock_is_free() {
        let home = tempfile::tempdir().unwrap();
        let lock = home.path().join("daemon.lock");
        let running_pid = Some(std::process::id());
        assert!(wait_for_exit(&lock, running_pid, &|_| {}, &daemon_exited).is_err());
    }
}
