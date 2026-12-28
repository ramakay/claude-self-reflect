//! Opt-in, unsubmitted Codex draft handoff. A terminal receives only the editor shortcut.
//! No receiver, no matching foreground process, or a nonempty buffer means no draft.
use super::*;
#[path = "recovery.rs"]
pub mod recovery;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Outcome {
    Refused,
    Unresolved,
    Verified,
}

#[derive(Debug, PartialEq)]
struct Target {
    pid: i64,
    terminal: String,
}

fn same_terminal(agent: &str, t: &Target, id: &str) -> bool {
    let rec = pane_record(agent, &herdr);
    let p = &rec["result"]["pane"];
    p["terminal_id"] == t.terminal
        && (p["agent_session"].is_null() || reported_id(&rec) == Some(id))
}
fn target(agent: &str, id: &str) -> Option<Target> {
    let rec = pane_record(agent, &herdr);
    let pane = &rec["result"]["pane"];
    if pane["agent"] != "codex"
        || pane["pane_id"] != agent
        || !matches!(pane["agent_status"].as_str(), Some("idle" | "done"))
    {
        return None;
    }
    let shown = &pane["agent_session"];
    if !shown.is_null() && reported_id(&rec) != Some(id) {
        return None;
    }
    let terminal = pane["terminal_id"].as_str()?.to_owned();
    if terminal.is_empty() {
        return None;
    }
    let info = process_info(agent)?;
    let argv = foreground_args(&info)?;
    if Path::new(argv.first()?.as_str()?).file_name()? != "codex"
        || argv.len() < 3
        || argv[argv.len() - 2] != "resume"
        || argv.last()? != id
    {
        return None;
    }
    let pid = info["result"]["process_info"]["foreground_process_group_id"].as_i64()?;
    if pid <= 1 {
        return None;
    }
    let proc = Command::new("/bin/ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .output_with_deadline(Duration::from_secs(1))
        .ok()?;
    let running = std::fs::canonicalize(String::from_utf8_lossy(&proc.stdout).trim()).ok()?;
    if running != std::fs::canonicalize("/opt/homebrew/bin/codex").ok()? {
        return None;
    }
    if Command::new("/opt/homebrew/bin/codex")
        .arg("--version")
        .output_with_deadline(Duration::from_secs(2))
        .ok()
        .is_none_or(|o| {
            !o.status.success() || String::from_utf8_lossy(&o.stdout).trim() != "codex-cli 0.172.0"
        })
    {
        return None;
    }
    let visible = herdr(&[
        "pane", "read", agent, "--source", "visible", "--lines", "10", "--ansi",
    ])?;
    let prompt = visible.lines().rev().find(|line| line.contains('›'))?;
    if !prompt.ends_with("›\x1b[0m \x1b[0m\x1b[2mAsk Codex to do anything\x1b[0m") {
        return None;
    }
    Some(Target { pid, terminal })
}

pub(super) fn enabled() -> bool {
    std::env::var_os("CSR_ASK_SOCKET").is_some()
        || std::env::var("CSR_COMPANION_RENDERER").as_deref() == Ok("rune-v3-test")
}
fn key(sid: &str, dream: &str) -> String {
    blake3::hash(format!("{sid}\0{dream}").as_bytes())
        .to_hex()
        .to_string()
}
pub(in crate::companion) fn protected(paths: &Paths, sid: &str, dream: &str) -> bool {
    enabled()
        || paths
            .keep
            .join("ask-intents")
            .join(key(sid, dream))
            .try_exists()
            .unwrap_or(true)
}
struct Receiver {
    path: PathBuf,
    server: UnixListener,
    _lock: fs::File,
}
impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
impl Receiver {
    fn bind() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("CSR_ASK_SOCKET")?);
        let parent = path.parent()?;
        if !path.is_absolute() || parent.canonicalize().ok()? != parent {
            return None;
        }
        let attrs = fs::symlink_metadata(parent).ok()?;
        if !attrs.is_dir() || attrs.mode() & 0o077 != 0 || attrs.uid() != unsafe { libc::geteuid() }
        {
            return None;
        }
        use std::os::unix::fs::FileTypeExt;
        let lock_path = parent.join(format!(".{}.lock", path.file_name()?.to_str()?));
        let mut lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .mode(0o600)
            .open(lock_path)
            .ok()?;
        let meta = lock.metadata().ok()?;
        if !meta.is_file()
            || meta.uid() != attrs.uid()
            || meta.nlink() != 1
            || meta.mode() & 0o077 != 0
        {
            return None;
        }
        fs2::FileExt::try_lock_exclusive(&lock).ok()?;
        // Reclaim only the previous listener recorded under this exact lock.
        if let Ok(st) = fs::symlink_metadata(&path) {
            let mut prior = String::new();
            (&lock).take(96).read_to_string(&mut prior).ok()?;
            if !st.file_type().is_socket()
                || st.uid() != attrs.uid()
                || prior != format!("{}:{}", st.dev(), st.ino())
            {
                return None;
            }
            fs::remove_file(&path).ok()?;
        }
        let server = UnixListener::bind(&path).ok()?;
        let st = fs::symlink_metadata(&path).ok()?;
        let this = Self {
            server,
            path,
            _lock: lock.try_clone().ok()?,
        };
        lock.rewind().ok()?;
        lock.set_len(0).ok()?;
        write!(lock, "{}:{}", st.dev(), st.ino()).ok()?;
        lock.sync_all().ok()?;
        this.server.set_nonblocking(true).ok()?;
        Some(this)
    }
    fn open(&self, agent: &str, id: &str, expected: &Target) -> Option<UnixStream> {
        if target(agent, id).as_ref() != Some(expected) {
            return None;
        }
        self.reopen(agent, expected)
    }
    fn reopen(&self, agent: &str, expected: &Target) -> Option<UnixStream> {
        herdr(&["pane", "send-keys", agent, "ctrl+g"])?;
        let end = Instant::now() + Duration::from_secs(3);
        while Instant::now() < end {
            match self.server.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).ok()?;
                    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
                    stream
                        .set_write_timeout(Some(Duration::from_secs(2)))
                        .ok()?;
                    if !child_of(&stream, expected.pid) {
                        return None;
                    }
                    return Some(stream);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(15))
                }
                _ => return None,
            }
        }
        None
    }
}

// Do not trust a PID supplied in application data.
#[cfg(target_os = "macos")]
fn child_of(stream: &UnixStream, parent: i64) -> bool {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
    // SAFETY: the live Unix stream supplies an fd, pid is writable for len bytes.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: pointers refer to initialized uid_t and gid_t values for this socket.
    if unsafe {
        libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) != 0 || uid != libc::geteuid()
    } {
        return false;
    }
    rc == 0
        && pid > 1
        && Command::new("/bin/ps")
            .args(["-p", &format!("{pid},{parent}"), "-o", "pid=,ppid=,tty="])
            .output_with_deadline(Duration::from_secs(1))
            .ok()
            .is_some_and(|out| {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let rows: Vec<Vec<_>> = stdout
                    .lines()
                    .map(|s| s.split_whitespace().collect())
                    .collect();
                let Some(editor) = rows.iter().find(|r| {
                    r.len() == 3 && r[0] == pid.to_string() && r[1] == parent.to_string()
                }) else {
                    return false;
                };
                out.status.success()
                    && editor[2] != "??"
                    && rows
                        .iter()
                        .any(|r| r.len() == 3 && r[0] == parent.to_string() && r[2] == editor[2])
            })
}
#[cfg(not(target_os = "macos"))]
fn child_of(_: &UnixStream, _: i64) -> bool {
    false
}

fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn matches_buffer(stream: &UnixStream, pid: i64, text: &str, token: &str) -> bool {
    let mut line = String::new();
    if BufReader::new(stream.take(512))
        .read_line(&mut line)
        .is_err()
    {
        return false;
    }
    let Ok(v) = serde_json::from_str::<Value>(&line) else {
        return false;
    };
    v["token"] == token
        && v["parent"] == pid
        && v["length"] == text.len()
        && v["digest"] == digest(text)
}

pub fn deliver(paths: &Paths, sid: &str, named: Option<&str>, dream: &str, text: &str) -> Outcome {
    deliver_once(paths, sid, named, dream, text, key(sid, dream))
}

// Only an explicit repeat gets a distinct claim. Never unlink an earlier
// receipt, advance past an ambiguous handoff, or change the answer history.
#[cfg(feature = "rune-native")]
pub(in crate::companion) fn repeat_ticket(paths: &Paths, sid: &str, dream: &str) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = paths.keep.join("ask-intents");
    let mut ticket = key(sid, dream);
    for attempt in 0..1024 {
        match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join(&ticket))
        {
            Ok(f) => {
                let meta = f.metadata().ok()?;
                if !meta.is_file()
                    || meta.nlink() != 1
                    || meta.uid() != unsafe { libc::geteuid() }
                    || meta.mode() & 0o7777 != 0o600
                    || meta.len() > 512
                {
                    return None;
                }
                let mut body = String::new();
                f.take(513).read_to_string(&mut body).ok()?;
                if !body.starts_with("pending ") || !body.ends_with("\nverified\n") {
                    return None;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if attempt > 0 {
                    return Some(ticket);
                }
            }
            Err(_) => return None,
        }
        ticket = blake3::hash(format!("csr-repeat-v1\0{ticket}").as_bytes())
            .to_hex()
            .to_string();
    }
    None
}
#[cfg(feature = "rune-native")]
pub(in crate::companion) fn repeat(
    paths: &Paths,
    sid: &str,
    named: Option<&str>,
    dream: &str,
    text: &str,
    ticket: &str,
) -> Outcome {
    if repeat_ticket(paths, sid, dream).as_deref() != Some(ticket) {
        return Outcome::Unresolved;
    }
    deliver_once(paths, sid, named, dream, text, ticket.into())
}
fn deliver_once(
    paths: &Paths,
    sid: &str,
    named: Option<&str>,
    dream: &str,
    text: &str,
    key: String,
) -> Outcome {
    use Outcome::*;
    let Some(agent) = named.filter(|a| !a.is_empty() && !a.starts_with('-')) else {
        return Refused;
    };
    let Some(id) = sid
        .strip_prefix("codex:")
        .filter(|id| super::super::paths::valid_id(id))
    else {
        return Refused;
    };
    // Codex 0.172 strips final line breaks when its editor exits. Never silently alter a draft.
    if dream.is_empty() || !valid_draft(text) || text.ends_with('\n') {
        return Refused;
    }
    let dir = paths.keep.join("ask-intents");
    let path = dir.join(key.as_str());
    if path.try_exists().unwrap_or(true) {
        // Recover our own stale endpoint only. Never send a second key or replay a claim.
        if enabled() {
            let _cleanup = Receiver::bind();
        }
        return Unresolved;
    }
    if herdr(&["--version"]).is_none_or(|v| v.trim() != "herdr 0.9.3") {
        return Refused;
    }
    let Some(receiver) = Receiver::bind() else {
        return Refused;
    };
    let Some(expected) = target(agent, id) else {
        return Refused;
    };
    let Some(mut stream) = receiver.open(agent, id, &expected) else {
        return Unresolved;
    };
    let token = format!("{}:{}:{}", key, id, uuid::Uuid::new_v4());
    if writeln!(stream, "{token}").is_err() || !matches_buffer(&stream, expected.pid, "", &token) {
        return Refused;
    }
    if super::super::private::ensure_dir(&dir, &paths.keep).is_err() {
        return Refused;
    }
    let Ok(guard) = super::super::dreams::history_lock(paths) else {
        return Unresolved;
    };
    let Ok(log) = fs::symlink_metadata(paths.keep.join("dreams.jsonl")) else {
        return Refused;
    };
    if !log.is_file() || log.nlink() != 1 || log.uid() != unsafe { libc::geteuid() } {
        return Refused;
    }
    let Ok(mut claim) = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
    else {
        return Unresolved;
    };
    if writeln!(
        claim,
        "pending {} {} {}:{}",
        digest(text),
        token,
        log.dev(),
        log.ino()
    )
    .is_err()
        || claim.sync_all().is_err()
        || fs::File::open(&dir).and_then(|f| f.sync_all()).is_err()
    {
        return Unresolved;
    }
    drop(guard);
    if !same_terminal(agent, &expected, id)
        || writeln!(stream, "{}", serde_json::json!(text)).is_err()
        || !matches_buffer(&stream, expected.pid, text, &token)
    {
        return Unresolved;
    }
    drop(stream);
    // The first editor has written a file. Only the second callback proves Codex loaded it.
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(60));
        let rec = pane_record(agent, &herdr);
        let pane = &rec["result"]["pane"];
        if pane["terminal_id"] != expected.terminal
            || (!pane["agent_session"].is_null() && reported_id(&rec) != Some(id))
        {
            return Unresolved;
        }
        let Some(info) = process_info(agent) else {
            return Unresolved;
        };
        if info["result"]["process_info"]["foreground_process_group_id"] != expected.pid {
            continue;
        }
        if pane["agent"] != "codex"
            || !matches!(pane["agent_status"].as_str(), Some("idle" | "done"))
        {
            continue;
        }
        let Some(mut check) = receiver.reopen(agent, &expected) else {
            return Unresolved;
        };
        let read_token = format!("{}:{}", token, uuid::Uuid::new_v4());
        if writeln!(check, "{read_token}").is_err()
            || !matches_buffer(&check, expected.pid, text, &read_token)
            || check.write_all(b"null\n").is_err()
        {
            return Unresolved;
        }
        if writeln!(claim, "verified")
            .and_then(|_| claim.sync_all())
            .is_err()
        {
            return Unresolved;
        }
        return Verified;
    }
    Unresolved
}
