//! Whether the Antigravity CLI (`agy`) is signed in, asked so that no browser ever opens.
//!
//! `agy -p` run signed out starts a Google sign-in and opens a browser page before it does
//! anything else, with or without a terminal, so nothing CSR starts may reach `-p` signed out.
//! Two calls answer without a sign-in (checked on agy 1.6.4 with no login, a revoked one and no
//! network): `agy usage` (from 1.5.22) and `agy login --status`. The second also tells "not
//! signed in" from "could not verify", which is a machine with no network.
//!
//! Behind them stands [`no_browser`]: agy opens its page with a bare `open` or `xdg-open`, found
//! on `PATH`, so every agy CSR starts sees a folder first on `PATH` where both do nothing.
//!
//! A refusal is kept in `<keep>/agy-login.json` and holds the next question back ([`waits`]).
use super::paths::{read_json, Paths};
use super::private;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant, UNIX_EPOCH};

const FILE: &str = "agy-login.json";
/// The first agy with `agy usage`.
const NEEDED: [u32; 3] = [1, 5, 22];
const STATUS_LIMIT: Duration = Duration::from_secs(20);

/// Signed out and nothing below has moved: the wait for a sign-in that left no trace.
const SIGNED_OUT_WAIT: f64 = 6. * 3600.;
/// After agy's own login file moved.
const SIGNED_IN_WAIT: f64 = 60.;
/// After a file moved that a sign-in moves, but other things do too (any program can write to
/// the login store): no more often than a signed-in agy is asked.
const IN_USE_WAIT: f64 = 300.;
/// No network, or an agy that is too old: half the hour a reading stays on the panel, so one
/// miss never empties the meter.
const FAILED_WAIT: f64 = 1800.;

/// agy's login files. Only the times of these and the next are ever read.
const LOGIN_FILES: [&str; 2] = [
    ".gemini/antigravity-cli/antigravity-oauth-token",
    ".gemini/antigravity-cli/antigravity-oauth-token-unified",
];
/// Files that move when agy runs or a login is stored elsewhere.
const USE_FILES: [&str; 5] = [
    ".gemini/antigravity-cli/cli.log",
    ".gemini/antigravity-cli/log",
    ".gemini/antigravity-cli/cache/onboarding.json",
    "Library/Keychains/login.keychain-db",
    ".local/share/keyrings/login.keyring",
];

/// Why agy gave no quota.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Trouble {
    SignedOut,
    TooOld,
    Failed,
}

impl Trouble {
    fn slug(self) -> &'static str {
        match self {
            Self::SignedOut => "signed-out",
            Self::TooOld => "too-old",
            Self::Failed => "failed",
        }
    }
}

/// What the panel says and how to put it right; nothing for a failure that passes by itself.
pub(crate) fn words(keep: &Path) -> Option<[&'static str; 2]> {
    match read_json(&keep.join(FILE))["state"].as_str()? {
        "signed-out" => Some(["signed out", "run agy to sign in"]),
        "too-old" => Some(["agy is too old", "run agy update"]),
        _ => None,
    }
}

/// Whether a person has ever run agy in `home`. CSR's own setup makes this folder for its
/// `settings.json`, so the folder alone proves nothing.
pub(super) fn used(home: &Path) -> bool {
    std::fs::read_dir(home.join(".gemini/antigravity-cli")).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && !name.starts_with("settings.json")
        })
    })
}

/// When the newest of `files` was last written, in milliseconds.
fn moved(home: &Path, files: &[&str]) -> u64 {
    files
        .iter()
        .filter_map(|p| std::fs::metadata(home.join(p)).ok()?.modified().ok())
        .filter_map(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .max()
        .unwrap_or(0)
}

/// Keeps a refusal, with the files' times as they stand after the question that got it.
pub(super) fn remember(paths: &Paths, trouble: Trouble, now: f64) {
    let kept = json!({"state": trouble.slug(), "at": now,
        "login": moved(&paths.home, &LOGIN_FILES), "use": moved(&paths.home, &USE_FILES)});
    if let Err(e) = private::write_atomic(&paths.keep.join(FILE), &kept.to_string(), &paths.keep) {
        tracing::warn!("writing agy sign-in state: {e}");
    }
}

pub(super) fn forget(keep: &Path) {
    let _ = std::fs::remove_file(keep.join(FILE));
}

/// Whether the last refusal still holds the next question back.
pub(super) fn waits(paths: &Paths, now: f64) -> bool {
    let kept = read_json(&paths.keep.join(FILE));
    let Some(age) = kept["at"].as_f64().map(|at| now - at).filter(|a| *a >= 0.) else {
        return false;
    };
    if kept["state"] != Trouble::SignedOut.slug() {
        return age < FAILED_WAIT;
    }
    let since = |key: &str, files: &[&str]| kept[key].as_u64() != Some(moved(&paths.home, files));
    age < if since("login", &LOGIN_FILES) {
        SIGNED_IN_WAIT
    } else if since("use", &USE_FILES) {
        IN_USE_WAIT
    } else {
        SIGNED_OUT_WAIT
    }
}

/// The environment that leaves an agy child no browser to open.
pub(crate) fn no_browser(keep: &Path) -> io::Result<Vec<(&'static str, OsString)>> {
    #[cfg(unix)]
    {
        let nothing = ["/usr/bin/false", "/bin/false"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .ok_or_else(|| io::Error::other("no `false` command"))?;
        // Absolute: agy runs in another folder.
        let dir = std::path::absolute(keep)?.join("no-browser");
        private::ensure_dir(&dir, keep)?;
        for name in ["open", "xdg-open"] {
            let link = dir.join(name);
            if let Err(e) = std::os::unix::fs::symlink(nothing, &link) {
                if e.kind() != io::ErrorKind::AlreadyExists || !link.is_file() {
                    return Err(e);
                }
            }
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(std::iter::once(dir).chain(std::env::split_paths(&path)))
            .map_err(io::Error::other)?;
        Ok(vec![("PATH", path), ("BROWSER", nothing.into())])
    }
    #[cfg(not(unix))]
    {
        let _ = keep;
        Ok(vec![])
    }
}

pub(super) struct Reply {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// Runs `cmd` with nothing to read, for at most `limit`; nothing when it did not end by itself.
pub(super) fn reply(mut cmd: Command, limit: Duration) -> Option<Reply> {
    fn drain(mut from: impl Read + Send + 'static) -> Receiver<String> {
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let mut bytes = vec![];
            let _ = from.read_to_end(&mut bytes);
            let _ = tx.send(String::from_utf8_lossy(&bytes).into_owned());
        });
        rx
    }
    // A background quota/login probe must not join the panel's foreground job
    // or inherit its herdr reporter identity. Herdr detects agents by foreground
    // process group, including children of the foreground process.
    #[cfg(unix)]
    cmd.process_group(0);
    for name in [
        "HERDR_PANE_ID",
        "HERDR_SOCKET_PATH",
        "HERDR_TAB_ID",
        "HERDR_WORKSPACE_ID",
    ] {
        cmd.env_remove(name);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let (out, err) = (drain(child.stdout.take()?), drain(child.stderr.take()?));
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    };
    // A process agy left behind can hold the pipes open.
    let text = |rx: Receiver<String>| rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    Some(Reply {
        ok,
        out: text(out),
        err: text(err),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Login {
    Out,
    Offline,
    /// Signed in, or an agy that cannot say.
    Other,
}

/// `ask` is the agy binary with the environment its real run will have.
fn login(mut ask: Command) -> Login {
    ask.args(["login", "--status"]);
    match reply(ask, STATUS_LIMIT) {
        Some(r) if !r.ok && r.err.contains("not signed in") => Login::Out,
        Some(r) if !r.ok && r.err.contains("could not verify") => Login::Offline,
        _ => Login::Other,
    }
}

/// Why a run that needs agy did not start.
#[derive(Debug)]
pub(crate) enum NotStarted {
    SignedOut,
    Offline,
    Browser(io::Error),
}

impl std::fmt::Display for NotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SignedOut => f.write_str(
                "agy is signed out, so nothing was started. Run `agy` in a terminal and sign in, \
                 then start this again.",
            ),
            Self::Offline => f.write_str(
                "agy could not reach Google to check its sign-in, so nothing was started. Check \
                 the network, then start this again.",
            ),
            Self::Browser(e) => write!(
                f,
                "could not keep agy from opening a browser, so nothing was started: {e}"
            ),
        }
    }
}

impl std::error::Error for NotStarted {}

/// Asks before an agy run starts. `ask` is the agy binary with the environment the run will have;
/// the answer is the extra environment the run must get.
pub(crate) fn before_run(
    mut ask: Command,
    keep: &Path,
) -> Result<Vec<(&'static str, OsString)>, NotStarted> {
    let quiet = no_browser(keep).map_err(NotStarted::Browser)?;
    ask.envs(quiet.iter().cloned());
    match login(ask) {
        Login::Out => Err(NotStarted::SignedOut),
        Login::Offline => Err(NotStarted::Offline),
        Login::Other => Ok(quiet),
    }
}

/// Automatic readers require a positive sign-in reply before starting a model call.
pub(crate) fn before_reader(
    mut ask: Command,
    keep: &Path,
) -> Result<Vec<(&'static str, OsString)>, NotStarted> {
    let quiet = no_browser(keep).map_err(NotStarted::Browser)?;
    ask.envs(quiet.iter().cloned()).args(["login", "--status"]);
    match reply(ask, STATUS_LIMIT) {
        Some(r) if r.ok => Ok(quiet),
        Some(r) if r.err.contains("not signed in") => Err(NotStarted::SignedOut),
        _ => Err(NotStarted::Offline),
    }
}

/// `1.6.4` from what `agy --version` prints.
fn version(text: &str) -> Option<[u32; 3]> {
    text.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches('v');
        let word = word.split(['-', '+']).next()?;
        let parts: Vec<u32> = word.split('.').map_while(|n| n.parse().ok()).collect();
        parts.try_into().ok()
    })
}

/// The account's quota and credit answers (`command.data` of each), or why there is none.
/// `-p` runs only straight after `usage` proved the sign-in.
pub(super) fn quota(
    bin: &Path,
    keep: &Path,
    log: &Path,
    limit: Duration,
) -> Result<(Value, Option<Value>), Trouble> {
    let quiet = no_browser(keep).map_err(|_| Trouble::Failed)?;
    let agy = || {
        let mut cmd = Command::new(bin);
        cmd.current_dir(keep).envs(quiet.iter().cloned());
        cmd
    };
    let data = |r: &Reply| {
        let body: Value = serde_json::from_str(&r.out).ok()?;
        (r.ok && body["status"] == "SUCCESS").then(|| body["command"]["data"].clone())
    };

    let mut ask = agy();
    ask.arg("--version");
    let found = reply(ask, STATUS_LIMIT).ok_or(Trouble::Failed)?;
    if version(&found.out).ok_or(Trouble::Failed)? < NEEDED {
        return Err(Trouble::TooOld);
    }

    let mut ask = agy();
    ask.arg("--log-file").arg(log).args(["usage", "--json"]);
    let said = reply(ask, limit).ok_or(Trouble::Failed)?;
    let Some(usage) = data(&said) else {
        // With no network a login that needs renewing also reads "Please sign in" here.
        return Err(match login(agy()) {
            Login::Out => Trouble::SignedOut,
            Login::Offline | Login::Other => Trouble::Failed,
        });
    };

    let mut ask = agy();
    ask.args(["-p", "/credits", "--output-format", "json", "--log-file"])
        .arg(log);
    Ok((usage, reply(ask, limit).as_ref().and_then(data)))
}

#[cfg(all(test, unix))]
#[path = "agy_login_tests.rs"]
mod tests;
