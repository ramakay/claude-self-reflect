//! The provider owns the terminal. Hook stdin always carries the JSON event.
use super::{item::Provider, pane_seat, scope};
use crate::companion::{
    app::pane_cmd,
    paths::{self, Paths},
    private,
};
use crate::process::CommandDeadline;
use fs2::FileExt;
use std::{path::Path, process::Command, time::Duration};

/// Whether the agent process is a headless run (`codex exec`, `agy -p`); `None` when `ps`
/// cannot say.
fn headless(provider: Provider, pid: u32) -> Option<bool> {
    let output = Command::new("ps")
        .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
        .output_with_deadline(Duration::from_millis(400))
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let args = String::from_utf8(output.stdout).ok()?;
    Some(args.split_whitespace().skip(1).any(|arg| match provider {
        Provider::Codex => arg == "exec",
        Provider::Agy => matches!(arg.split('=').next(), Some("-p" | "--print" | "--prompt")),
        _ => true,
    }))
}

/// The file that `pid` has open as stdin; `None` when it is no file (a pipe) or not ours to see.
/// Asked of the kernel: `lsof` took longer than its half second on a busy Mac, and then no pane
/// opened at a session's start.
#[cfg(target_os = "macos")]
fn stdin_path(pid: u32) -> Option<String> {
    // `PROC_PIDFDVNODEPATHINFO` and `struct vnode_fdinfowithpath` of <sys/proc_info.h>; the libc
    // crate has only the second half of the struct.
    const VNODE_PATH: libc::c_int = 2;
    #[repr(C)]
    struct Fd {
        openflags: u32,
        status: u32,
        offset: libc::off_t,
        kind: i32,
        guardflags: u32,
        vnode: libc::vnode_info_path,
    }
    let size = libc::c_int::try_from(std::mem::size_of::<Fd>()).ok()?;
    // SAFETY: plain old data, for which all zeros is a value.
    let mut fd: Fd = unsafe { std::mem::zeroed() };
    // SAFETY: the kernel writes at most `size` bytes into `fd`.
    let got = unsafe {
        libc::proc_pidfdinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::STDIN_FILENO,
            VNODE_PATH,
            std::ptr::from_mut(&mut fd).cast(),
            size,
        )
    };
    if got < size {
        return None;
    }
    let bytes: Vec<u8> = fd
        .vnode
        .vip_path
        .iter()
        .flatten()
        .map(|c| c.to_ne_bytes()[0])
        .take_while(|b| *b != 0)
        .collect();
    String::from_utf8(bytes).ok()
}

/// Whether the agent process holds a terminal on stdin. A Codex 0.172.0 TUI on the shared
/// app-server daemon does not: the daemon runs its hooks (CODEX-FACTS C1). That is no longer a
/// stop; the seat finder then asks herdr instead of trusting the inherited `HERDR_*`.
pub(super) fn owns_tty(pid: u32) -> Option<bool> {
    #[cfg(target_os = "macos")]
    let path = stdin_path(pid)?;
    #[cfg(not(target_os = "macos"))]
    let path = std::fs::read_link(format!("/proc/{pid}/fd/0"))
        .ok()?
        .to_str()?
        .to_owned();
    Some(path.starts_with("/dev/tty") || path.starts_with("/dev/pts/"))
}

pub(super) fn start(keep: &Path, provider: Provider, sid: Option<&str>, cwd: Option<&str>) {
    let Some(sid) = sid.filter(|s| paths::valid_id(s)) else {
        return;
    };
    let Some(cwd) = cwd.filter(|s| Path::new(s).is_absolute()) else {
        return;
    };
    if std::env::var_os("CSR_BRIDGE_RUN").is_some()
        || std::env::var("CSR_NO_PANE").as_deref() == Ok("1")
        || paths::realpath(Path::new(cwd)).starts_with(paths::realpath(&keep.join("neon/work")))
    {
        return;
    }
    let (done, result) = std::sync::mpsc::channel();
    let (keep, sid, cwd) = (keep.to_owned(), sid.to_owned(), cwd.to_owned());
    let _ = std::thread::Builder::new()
        .name("csr-pane-start".into())
        .spawn(move || {
            let _ = std::panic::catch_unwind(|| {
                let (pid, started) = scope::agent_process_for_join(provider)?;
                if headless(provider, pid)? || !scope::is_agent_process_alive(pid, Some(started)) {
                    return None;
                }
                let own_tty = owns_tty(pid).unwrap_or(false);
                let paths = Paths::from_env();
                let db = crate::storage::Storage::open_read_only(&paths.db).ok()?;
                if !crate::import::agent_transcripts::indexed(&db, &paths.projects, Path::new(&cwd))
                    .ok()?
                {
                    return None;
                }
                let seat = pane_seat::find(provider, &sid, &cwd, own_tty, &pane_seat::RealHerdr);
                let sid = format!("{}:{sid}", provider.as_str());
                if let Some(seat) = seat {
                    // Serialize simultaneous starts through lookup, split and rename.
                    let mut id = seat.socket.as_os_str().as_encoded_bytes().to_vec();
                    id.extend_from_slice(seat.pane.as_bytes());
                    let key = blake3::hash(&id);
                    let lock = private::open_private(
                        &keep.join(format!("pane-start/{key}.lock")),
                        true,
                        &keep,
                    )
                    .ok()?;
                    lock.try_lock_exclusive().ok()?;
                    let _lock = super::HeldFlock::new(lock);
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .ok()?;
                    if runtime
                        .block_on(async {
                            tokio::time::timeout(
                                Duration::from_secs(2),
                                pane_cmd::open_herdr_pane(
                                    &sid,
                                    &pane_seat::Seated(seat),
                                    &cwd,
                                    true,
                                ),
                            )
                            .await
                        })
                        .unwrap_or(false)
                    {
                        return Some(());
                    }
                }
                eprintln!("Open the CSR pane with csr-engine companion pane --watch --sid {sid}");
                Some(())
            });
            let _ = done.send(());
        });
    if result.recv_timeout(Duration::from_secs(3)).is_err() {
        eprintln!("CSR pane lookup did not finish during session start");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::process::Stdio;

    /// A terminal as stdin is the case of `tests/bridge_pane.rs`.
    #[test]
    fn the_kernel_says_what_a_process_reads_from() {
        let sleeper = |stdin: Stdio| {
            let mut child = Command::new("/bin/sleep")
                .arg("30")
                .stdin(stdin)
                .spawn()
                .unwrap();
            let seen = (stdin_path(child.id()), owns_tty(child.id()));
            child.kill().unwrap();
            child.wait().unwrap();
            seen
        };
        let file = Some("/dev/null".to_owned());
        assert_eq!(sleeper(Stdio::null()), (file, Some(false)));
        assert_eq!(sleeper(Stdio::piped()), (None, None), "a pipe is no file");
    }
}
