//! The API wallet as the Claude Console shows it ("Console balance"): the prepaid credit left,
//! read with a Console `sessionKey` kept in the Keychain (service `csr-anthropic-console`).
//!
//! Method (a port of the logic, not the files): `GET /api/organizations` lists the organizations
//! of the session; those whose `capabilities` hold `"api"` are API organizations. `GET
//! /api/organizations/{uuid}/prepaid/credits` gives `amount` in signed minor units, scaled by
//! `balance.credits.exponent` (default 2). Reference: slkiser/opencode-quota
//! `src/lib/anthropic-console.ts` at 7af4a67a (MIT).
//!
//! The cookie goes to `curl` as a header file on stdin (`-H @-`). It is never in argv, the
//! environment, a file this module writes, a log, or an error. The cache holds figures, times and
//! a state only. Errors say a status code and a fixed phrase, never a response body.
//!
//! The daemon calls [`spawn_poller`]; a fetch happens at most once per [`TTL`] (10 minutes) across
//! every process, by a file lock and the cache's `attempted_at`. The pane only calls [`read`].
use super::api_setup::Tools;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The Keychain service that holds the Console `sessionKey`.
pub const SERVICE: &str = "csr-anthropic-console";
pub const SETUP: &str = "csr-engine companion api setup --console";
/// The word on the API block when the wallet figure comes from the Console.
pub const LABEL: &str = "Console balance";
/// The word on the API block when it does not.
pub const BY_LEDGER: &str = "by ledger";
/// Seconds between fetches.
pub const TTL: f64 = 600.;
/// A figure older than this is not shown as the balance.
pub const STALE_AFTER: f64 = 3. * TTL;
pub const ORGS_URL: &str = "https://platform.claude.com/api/organizations";

/// What the setup text and the docs say about whose cookie to use.
pub const BILLING_ADVICE: &str = "Use a separate Console member with the Billing role for this \
cookie, not your Admin login. The Billing role can see billing but cannot manage API keys or \
users. (The Console has no read-only billing role.)";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Org {
    pub uuid: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// Not set up, or not asked yet.
    #[default]
    Unchecked,
    Connected,
    /// The Console refused the session (401, or 403 on the organization list).
    Expired,
    /// The session works but its member cannot see billing (403 on `prepaid/credits`).
    NoBilling,
    /// The pinned organization is not in the session's API organizations.
    OrgMissing,
    /// The last ask failed on the network or got an answer that was not the wallet.
    Offline,
}

/// The wallet in signed integer minor units. `promo_minor` is the part that is promotional credit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Balance {
    pub minor: i64,
    pub exponent: u8,
    pub currency: String,
    #[serde(default)]
    pub promo_minor: i64,
}

fn money(minor: i64, exponent: u8, currency: &str) -> String {
    let digits = minor.unsigned_abs().to_string();
    let e = usize::from(exponent);
    let digits = format!("{digits:0>width$}", width = e + 1);
    let (whole, frac) = digits.split_at(digits.len() - e);
    let number = if e == 0 {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    };
    let sign = if minor < 0 { "-" } else { "" };
    if currency == "USD" {
        format!("{sign}${number}")
    } else {
        format!("{sign}{number} {currency}")
    }
}

impl Balance {
    /// `$18.42`, `-$3.20`, `18.42 EUR`.
    pub fn text(&self) -> String {
        money(self.minor, self.exponent, &self.currency)
    }

    /// `incl. promo $5.00`, when part of the wallet is promotional credit.
    pub fn promo_text(&self) -> Option<String> {
        (self.promo_minor > 0).then(|| {
            format!(
                "incl. promo {}",
                money(self.promo_minor, self.exponent, &self.currency)
            )
        })
    }

    /// The wallet in major units, for the gate and the capacity view; none for another currency.
    pub fn dollars(&self) -> Option<f64> {
        (self.currency == "USD").then(|| self.minor as f64 / 10f64.powi(i32::from(self.exponent)))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cache {
    pub attempted_at: f64,
    /// When `balance` was read; it stays while later asks fail.
    pub fetched_at: f64,
    pub state: State,
    /// The UUID this cache is for. A different pin makes it void.
    pub org_uuid: String,
    pub org_name: String,
    pub balance: Option<Balance>,
}

/// The organization the user picked at setup. Saved in `~/.claude-self-reflect/console-org.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub uuid: String,
    pub name: String,
}

fn dir(home: &Path) -> PathBuf {
    home.join(".claude-self-reflect")
}

pub fn pin_path(home: &Path) -> PathBuf {
    dir(home).join("console-org.json")
}

pub fn cache_path(home: &Path) -> PathBuf {
    dir(home).join("console-balance.json")
}

pub fn load_pin(home: &Path) -> Option<Pin> {
    serde_json::from_str(&std::fs::read_to_string(pin_path(home)).ok()?).ok()
}

pub fn load(home: &Path) -> Option<Cache> {
    serde_json::from_str(&std::fs::read_to_string(cache_path(home)).ok()?).ok()
}

fn write_private<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(serde_json::to_string(value)?.as_bytes())?;
    drop(f);
    std::fs::rename(&tmp, path)
}

pub fn write_cache(home: &Path, c: &Cache) -> std::io::Result<()> {
    write_private(&cache_path(home), c)
}

pub fn save_pin(home: &Path, pin: &Pin) -> std::io::Result<()> {
    write_private(&pin_path(home), pin)
}

/// A session key is opaque: letters, digits and `-_=+/.~`. Nothing a header line, a cookie or
/// `security -i` could read as a separator.
pub fn cookie_shape(s: &str) -> bool {
    (16..=800).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_=+/.~".contains(&b))
}

/// The key from what the user pasted: the bare value, or `sessionKey=value` inside a cookie line.
pub fn extract_cookie(pasted: &str) -> Option<String> {
    let text = pasted.trim();
    let value = match text.find("sessionKey=") {
        Some(at) => text[at + "sessionKey=".len()..]
            .split(';')
            .next()
            .unwrap_or_default(),
        None => text,
    };
    let value = value.trim().trim_matches('"');
    cookie_shape(value).then(|| value.to_owned())
}

/// The key in the Keychain, if any.
pub fn from_keychain(security: &Path) -> Option<String> {
    let out = Command::new(security)
        .args(["find-generic-password", "-s", SERVICE, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|k| cookie_shape(k))
}

/// The programs the real run uses: an absolute `curl` and the usual `security`.
pub fn real_tools() -> Tools {
    Tools {
        curl: "/usr/bin/curl".into(),
        security: crate::bridge::api_source::security_bin(),
    }
}

/// GET with the cookie as a header file on curl's stdin: the status and the body. The error is a
/// fixed phrase, never curl's own words.
pub fn get(t: &Tools, cookie: &str, url: &str) -> Result<(u16, String), &'static str> {
    let mut child = Command::new(&t.curl)
        .args(["-q", "-s", "--proto", "=https", "--connect-timeout", "8"])
        .args(["--max-time", "15", "-w", "\n%{http_code}", "-H", "@-"])
        .args(["-A", concat!("csr-engine/", env!("CARGO_PKG_VERSION"))])
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "curl did not start")?;
    if let Some(mut stdin) = child.stdin.take() {
        let headers = format!(
            "Accept: application/json\nOrigin: https://platform.claude.com\n\
Referer: https://platform.claude.com/settings/billing\nCookie: sessionKey={cookie}\n"
        );
        let _ = stdin.write_all(headers.as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|_| "curl did not finish")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').ok_or("no answer")?;
    match code.trim().parse::<u16>() {
        Ok(c) if c != 0 => Ok((c, body.to_owned())),
        _ => Err("no answer"),
    }
}

/// The API organizations of an `/api/organizations` answer. None when it is not an array of
/// objects, or an API organization has no usable UUID.
pub fn parse_orgs(body: &str) -> Option<Vec<Org>> {
    let v: Value = serde_json::from_str(body).ok()?;
    let mut found = Vec::new();
    for org in v.as_array()? {
        let org = org.as_object()?;
        let api = org
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|c| c.iter().any(|x| x.as_str() == Some("api")));
        if !api {
            continue;
        }
        let uuid = org.get("uuid")?.as_str()?;
        if uuid.is_empty()
            || uuid.len() > 64
            || !uuid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return None;
        }
        let name = org.get("name").and_then(Value::as_str).unwrap_or("");
        found.push(Org {
            uuid: uuid.to_owned(),
            name: if name.is_empty() {
                uuid.to_owned()
            } else {
                name.to_owned()
            },
        });
    }
    Some(found)
}

fn minor_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => {
            let digits = s.strip_prefix('-').unwrap_or(s);
            let plain = !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && (digits == "0" || !digits.starts_with('0'));
            plain.then(|| s.parse().ok()).flatten()
        }
        _ => None,
    }
}

fn exponent_of(v: &Value) -> Option<u8> {
    let credits = match v.get("balance") {
        None | Some(Value::Null) => return Some(2),
        Some(b) => match b.as_object()?.get("credits") {
            None | Some(Value::Null) => return Some(2),
            Some(c) => c.as_object()?,
        },
    };
    match credits.get("exponent") {
        None | Some(Value::Null) => Some(2),
        Some(e) => u8::try_from(e.as_i64()?).ok().filter(|e| *e <= 4),
    }
}

/// The wallet from a `prepaid/credits` answer. None when `amount`, `currency` or the exponent is
/// missing or malformed. An explicit zero and a negative amount are both real.
/// Promotional credit: `promo_tranches[].remaining_amount_minor_units`, leaving out tranches whose
/// `expires_at` has passed, never more than the wallet.
pub fn parse_credits(body: &str, now: f64) -> Option<Balance> {
    let v: Value = serde_json::from_str(body).ok()?;
    v.as_object()?;
    let currency = v.get("currency")?.as_str()?.trim().to_ascii_uppercase();
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return None;
    }
    let exponent = exponent_of(&v)?;
    let minor = minor_of(v.get("amount")?)?;
    let promo: i64 = v
        .get("promo_tranches")
        .and_then(Value::as_array)
        .map(|tranches| {
            tranches
                .iter()
                .filter(|t| {
                    t.get("expires_at")
                        .and_then(Value::as_str)
                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                        .is_none_or(|at| at.timestamp() as f64 > now)
                })
                .filter_map(|t| t.get("remaining_amount_minor_units").and_then(minor_of))
                .filter(|m| *m > 0)
                .sum()
        })
        .unwrap_or(0);
    Some(Balance {
        minor,
        exponent,
        currency,
        promo_minor: promo.min(minor.max(0)),
    })
}

/// Ask the Console about the pinned organization and say what came back. On a failed ask the
/// last figure stays (`prev`, when it is for the same organization); on a refusal it goes.
pub fn fetch(t: &Tools, cookie: &str, pin: &Pin, now: f64, prev: Option<&Cache>) -> Cache {
    let kept = prev.filter(|c| c.org_uuid == pin.uuid);
    let base = Cache {
        attempted_at: now,
        org_uuid: pin.uuid.clone(),
        org_name: pin.name.clone(),
        ..Default::default()
    };
    let offline = || Cache {
        state: State::Offline,
        fetched_at: kept.map_or(0., |c| c.fetched_at),
        balance: kept.and_then(|c| c.balance.clone()),
        ..base.clone()
    };
    let refused = |state| Cache {
        state,
        ..base.clone()
    };
    let listed = match get(t, cookie, ORGS_URL) {
        Ok((200, body)) => parse_orgs(&body),
        Ok((401 | 403, _)) => return refused(State::Expired),
        _ => return offline(),
    };
    let Some(orgs) = listed else {
        return offline();
    };
    let Some(org) = orgs.iter().find(|o| o.uuid == pin.uuid) else {
        return refused(State::OrgMissing);
    };
    let url = format!("{ORGS_URL}/{}/prepaid/credits", pin.uuid);
    match get(t, cookie, &url) {
        Ok((200, body)) => match parse_credits(&body, now) {
            Some(balance) => Cache {
                state: State::Connected,
                fetched_at: now,
                org_name: org.name.clone(),
                balance: Some(balance),
                ..base
            },
            None => offline(),
        },
        Ok((401, _)) => refused(State::Expired),
        Ok((403, _)) => refused(State::NoBilling),
        _ => offline(),
    }
}

/// Fetch and cache, unless the cache is within [`TTL`] or another process holds the lock. True
/// when this call asked the Console. Nothing is asked without a pin and a Keychain item.
pub fn refresh(t: &Tools, home: &Path, now: f64) -> bool {
    let Some(pin) = load_pin(home) else {
        return false;
    };
    let path = cache_path(home);
    if std::fs::create_dir_all(dir(home)).is_err() {
        return false;
    }
    let Ok(lock) = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))
    else {
        return false;
    };
    if lock.try_lock_exclusive().is_err() {
        return false;
    }
    let prev = load(home);
    let fresh = prev.as_ref().is_some_and(|c| {
        c.org_uuid == pin.uuid && now >= c.attempted_at && now - c.attempted_at < TTL
    });
    let asked = !fresh
        && match from_keychain(&t.security) {
            Some(cookie) => {
                let c = fetch(t, &cookie, &pin, now, prev.as_ref());
                write_private(&path, &c).is_ok()
            }
            None => false,
        };
    let _ = FileExt::unlock(&lock);
    asked
}

/// Off in this crate's own unit tests, and with `CSR_CONSOLE_BALANCE=off`.
pub fn enabled() -> bool {
    !cfg!(test) && std::env::var("CSR_CONSOLE_BALANCE").map_or(true, |v| v != "off" && v != "0")
}

static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The daemon's poll: one thread that wakes every minute and lets [`refresh`] decide whether ten
/// minutes have passed. Once per process.
pub fn spawn_poller() {
    if !enabled() || STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let _ = std::thread::Builder::new()
        .name("console-balance".into())
        .spawn(move || loop {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0., |d| d.as_secs_f64());
            refresh(&real_tools(), &home, now);
            std::thread::sleep(std::time::Duration::from_secs(60));
        });
}

/// What the pane reads. It never asks the network.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub state: State,
    pub org: String,
    pub balance: Option<Balance>,
    /// Seconds since the figure was read.
    pub age: Option<f64>,
}

/// The cache, as the pane should treat it at `now`. A cache for another organization than the
/// pinned one, or with no pin, reads as [`State::Unchecked`].
pub fn read(home: &Path, now: f64) -> Reading {
    let (Some(pin), Some(c)) = (load_pin(home), load(home)) else {
        return Reading::default();
    };
    if c.org_uuid != pin.uuid {
        return Reading::default();
    }
    Reading {
        state: c.state,
        org: c.org_name,
        age: c.balance.as_ref().map(|_| (now - c.fetched_at).max(0.)),
        balance: c.balance,
    }
}

impl Reading {
    /// The wallet to show: Connected, or the last figure while asks fail and it is under
    /// [`STALE_AFTER`] old.
    pub fn figure(&self) -> Option<&Balance> {
        let fresh_enough = self.age.is_some_and(|a| a <= STALE_AFTER);
        match self.state {
            State::Connected | State::Offline if fresh_enough => self.balance.as_ref(),
            _ => None,
        }
    }

    /// The label on the API block: "Console balance" with a figure, else "by ledger".
    pub fn label(&self) -> &'static str {
        if self.figure().is_some() {
            LABEL
        } else {
            BY_LEDGER
        }
    }

    /// The wallet in dollars, when there is a USD figure to show.
    pub fn dollars(&self) -> Option<f64> {
        self.figure().and_then(Balance::dollars)
    }

    /// The figure and its words: `$18.42 · incl. promo $5.00 · Acme`; `(12 min old)` when the
    /// last ask failed.
    pub fn words(&self) -> Option<String> {
        let b = self.figure()?;
        let mut parts = vec![b.text()];
        parts.extend(b.promo_text());
        if !self.org.is_empty() {
            parts.push(self.org.clone());
        }
        if self.state == State::Offline {
            let mins = (self.age.unwrap_or(0.) / 60.).round() as i64;
            parts.push(format!("{mins} min old"));
        }
        Some(parts.join(" · "))
    }

    /// The sentence for a state that needs the user, else none. For the pane's "Needs you".
    pub fn needs_you(&self) -> Option<String> {
        match self.state {
            State::Expired => Some(format!("Console session expired, run {SETUP}")),
            State::NoBilling => {
                Some("this Console member cannot see billing (needs the Billing role)".to_owned())
            }
            State::OrgMissing => Some("Console org not found".to_owned()),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "console_balance_tests.rs"]
mod tests;
