//! Real Anthropic spend for the API credit row, from the Admin cost API, and the state of the
//! admin key that makes it possible.
//!
//! # When to use the admin key
//!
//! * Read-only reporting: the organization cost report and its published usage-tier spend cap.
//! * It lives in the login Keychain (service `csr-anthropic-admin`) and nowhere else. It is read
//!   in this process by `/usr/bin/security` and handed to `curl` on stdin: never in argv, never
//!   in an environment, never in a file, a log, a prompt, a transcript or a worker's env.
//! * The cache (`~/.claude-self-reflect/api-cost.json`) holds dollar figures, times and the key's
//!   state. It never holds the key, nor any text the API sent back.
//! * If the key ever appears in any output, rotate it.
//!
//! One fetch per ten minutes across every pane: a file lock decides who fetches, the rest read
//! the cache. The pane only ever reads the cache; the fetch runs on its own thread.
//!
//! The state comes from what the API answers, never from the key's prefix: a `usr` key can be
//! organization-scoped and valid. Cost buckets are UTC days, and `credit.json`'s `since` is read
//! as a UTC date here, so a run late on a local evening (already tomorrow in UTC) counts.
use super::api_credit::{Credit, KeyNote, Monthly};
use chrono::{DateTime, Datelike, Duration, Months, NaiveDate, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const SERVICE: &str = "csr-anthropic-admin";
/// Seconds between fetches.
pub const TTL: f64 = 600.;
const ENDPOINT: &str = "https://api.anthropic.com/v1/organizations/cost_report";
const SPEND_LIMITS: &str = "https://api.anthropic.com/v1/organizations/spend_limits?limit=1000";
const MAX_PAGES: usize = 12;

/// What the outside world gives: the Keychain and the network. Tests pass fakes.
pub trait Host {
    /// Whether any item of [`SERVICE`] is in a keychain. It asks for the item's existence only:
    /// no password is read and nothing is listed.
    fn keychain_has_item(&self) -> bool;
    /// `security dump-keychain` (attributes only, no secrets).
    fn keychain_dump(&self) -> String;
    /// The password of the item with this account in this keychain (either may be empty).
    fn keychain_password(&self, acct: &str, keychain: &str) -> Option<String>;
    /// GET with the key as `x-api-key`: the status and the body.
    fn http_get(&self, key: &str, url: &str) -> Result<(u16, String), String>;
    fn monthly_tier_cap(&self, _key: &str) -> Option<f64> {
        None
    }
}

pub struct Real;

impl Host for Real {
    fn keychain_has_item(&self) -> bool {
        // No `-w` and no `-g`: the answer is the exit status, and all output is dropped.
        std::process::Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", SERVICE])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    fn keychain_dump(&self) -> String {
        std::process::Command::new("/usr/bin/security")
            .arg("dump-keychain")
            .stderr(std::process::Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    }
    fn keychain_password(&self, acct: &str, keychain: &str) -> Option<String> {
        let mut cmd = std::process::Command::new("/usr/bin/security");
        cmd.args(["find-generic-password", "-s", SERVICE]);
        if !acct.is_empty() {
            cmd.args(["-a", acct]);
        }
        cmd.arg("-w");
        if !keychain.is_empty() {
            cmd.arg(keychain);
        }
        let out = cmd.stderr(std::process::Stdio::null()).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .filter(|k| !k.is_empty())
    }
    fn http_get(&self, key: &str, url: &str) -> Result<(u16, String), String> {
        use std::io::Write;
        let mut curl = std::process::Command::new("curl");
        curl.args(["-s", "--connect-timeout", "8", "-m", "20"])
            .args(["-w", "\n%{http_code}", "-H", "@-"])
            .args(["-A", concat!("csr-engine/", env!("CARGO_PKG_VERSION"))]);
        if url == SPEND_LIMITS {
            curl.args([
                "-H",
                "anthropic-version: 2026-10-21",
                "-H",
                "anthropic-beta: spend-limit-reads-2026-09-26",
            ]);
        } else {
            curl.args(["-H", "anthropic-version: 2023-06-01"]);
        }
        let mut child = curl
            .arg(url)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| "curl did not start".to_owned())?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "x-api-key: {key}");
        }
        let out = child
            .wait_with_output()
            .map_err(|_| "curl failed".to_owned())?;
        let text = String::from_utf8_lossy(&out.stdout);
        let (body, code) = text.rsplit_once('\n').ok_or("no answer")?;
        match code.trim().parse::<u16>() {
            Ok(c) if c != 0 => Ok((c, body.to_owned())),
            _ => Err("no answer".into()),
        }
    }
    fn monthly_tier_cap(&self, key: &str) -> Option<f64> {
        let (200, body) = self.http_get(key, SPEND_LIMITS).ok()? else {
            return None;
        };
        parse_monthly_tier_cap(&body)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum State {
    Connected,
    Missing,
    /// The key's type tag (`usr`, `admin`, ...), never the key.
    Rejected(String),
    Individual,
    Offline,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cache {
    pub attempted_at: f64,
    pub fetched_at: f64,
    /// First day (UTC, `YYYY-MM-DD`) the figures cover.
    pub from: String,
    pub state: State,
    /// Two keychain entries that differ.
    pub dup: bool,
    /// The last fetch failed on the network: these are the figures of `fetched_at`.
    pub stale: bool,
    /// Dollars by UTC day.
    pub days: BTreeMap<String, f64>,
    /// Account's usage-tier cap, when the read-only endpoint exposes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier_cap: Option<f64>,
}

/// `usr`, `admin`, ...: the letters between `sk-ant-` and the version digits. Anything else is
/// "unknown". The tag is all of a key the pane ever says.
pub fn tag_of(key: &str) -> String {
    let rest = key.strip_prefix("sk-ant-").unwrap_or("");
    let tag: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let digit_follows = rest[tag.len()..].starts_with(|c: char| c.is_ascii_digit());
    if (1..=12).contains(&tag.len()) && digit_follows {
        tag
    } else {
        "unknown".into()
    }
}

/// The (account, keychain) of every generic-password item of [`SERVICE`] in a
/// `security dump-keychain` listing.
pub fn keychain_items(dump: &str) -> Vec<(String, String)> {
    fn value(line: &str) -> Option<String> {
        let (_, v) = line.split_once("<blob>=")?;
        Some(v.trim().trim_matches('"').to_owned()).filter(|v| v != "<NULL>")
    }
    let mut out = Vec::new();
    let (mut keychain, mut acct, mut svce) = (String::new(), None::<String>, None::<String>);
    let mut flush = |keychain: &str, acct: &mut Option<String>, svce: &mut Option<String>| {
        if svce.take().as_deref() == Some(SERVICE) {
            out.push((acct.take().unwrap_or_default(), keychain.to_owned()));
        }
        *acct = None;
    };
    for line in dump.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("keychain:") {
            flush(&keychain, &mut acct, &mut svce);
            keychain = rest.trim().trim_matches('"').to_owned();
        } else if t.starts_with("version:") {
            flush(&keychain, &mut acct, &mut svce);
        } else if t.starts_with("\"acct\"<blob>=") {
            acct = value(t);
        } else if t.starts_with("\"svce\"<blob>=") {
            svce = value(t);
        }
    }
    flush(&keychain, &mut acct, &mut svce);
    out
}

/// Every distinct key stored under [`SERVICE`] (the admin one first), and whether there are two
/// that differ. Two copies of one key are not a difference.
pub fn read_keys(h: &dyn Host) -> (Vec<String>, bool) {
    let mut keys: Vec<String> = Vec::new();
    for (acct, keychain) in keychain_items(&h.keychain_dump()) {
        if let Some(k) = h.keychain_password(&acct, &keychain) {
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
    }
    keys.sort_by_key(|k| tag_of(k) != "admin");
    let dup = keys.len() > 1;
    (keys, dup)
}

fn cents(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|c| c.is_finite())
}

/// An amount as the API gives it, USD cents in a decimal string, in dollars.
pub fn dollars(cents_text: &str) -> Option<f64> {
    cents(cents_text).map(|c| c / 100.)
}

fn parse_monthly_tier_cap(body: &str) -> Option<f64> {
    let response: serde_json::Value = serde_json::from_str(body).ok()?;
    let mut caps = response["data"].as_array()?.iter().filter(|limit| {
        limit["scope"]["type"] == "usage_tier"
            && limit["period"] == "monthly"
            && limit["currency"] == "USD"
            && limit["is_enabled"] == true
    });
    let cap = dollars(caps.next()?["amount"].as_str()?)?;
    (cap >= 0. && caps.next().is_none() && response["next_page"].is_null()).then_some(cap)
}

/// One page of the cost report: dollars by UTC day, and the token of the next page.
pub fn parse_page(body: &str) -> Option<(BTreeMap<String, f64>, Option<String>)> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let mut days = BTreeMap::new();
    for bucket in v["data"].as_array()? {
        let date = bucket["starting_at"].as_str()?.get(..10)?.to_owned();
        let mut total = 0.;
        for r in bucket["results"].as_array().into_iter().flatten() {
            total += match &r["amount"] {
                serde_json::Value::String(s) => cents(s).unwrap_or(0.),
                serde_json::Value::Number(n) => n.as_f64().unwrap_or(0.),
                _ => 0.,
            };
        }
        *days.entry(date).or_insert(0.) += total / 100.;
    }
    let next = v["has_more"]
        .as_bool()
        .filter(|m| *m)
        .and_then(|_| v["next_page"].as_str())
        .map(str::to_owned);
    Some((days, next))
}

/// What a non-200 answer says about the key. The words of the body decide the individual-account
/// case; a 401/403 is a rejected key; anything else is the network's trouble.
pub fn classify_error(status: u16, body: &str, tag: &str) -> State {
    if body.to_ascii_lowercase().contains("individual account") {
        State::Individual
    } else if status == 401 || status == 403 {
        State::Rejected(tag.to_owned())
    } else {
        State::Offline
    }
}

/// `credit.json`'s `since` as a UTC date: a date, a naive date-time (its date), or an
/// offset date-time (its UTC date).
pub fn since_date(text: &str) -> Option<NaiveDate> {
    if let Ok(t) = DateTime::parse_from_rfc3339(text) {
        return Some(t.with_timezone(&Utc).date_naive());
    }
    NaiveDate::parse_from_str(text.get(..10)?, "%Y-%m-%d").ok()
}

fn day_of(now: f64) -> NaiveDate {
    DateTime::<Utc>::from_timestamp(now as i64, 0)
        .map(|t| t.date_naive())
        .unwrap_or_default()
}

pub fn month_start(now: f64) -> NaiveDate {
    day_of(now)
        .with_day(1)
        .expect("every month has a first day")
}

/// Month-to-date for the current UTC calendar month. Prefer each reported day to that day's
/// ledger, and label the result when it includes local estimates.
pub fn monthly(
    cache: Option<&Cache>,
    now: f64,
    ledger: Option<&BTreeMap<String, f64>>,
) -> Option<Monthly> {
    let month = month_start(now);
    let reset = month.checked_add_months(Months::new(1))?;
    let first = month.to_string();
    let today = day_of(now).to_string();
    let report = cache.filter(|c| {
        c.state == State::Connected
            && c.from <= first
            && c.fetched_at <= now
            && day_of(c.fetched_at) >= month
    });
    let in_month = first.as_str()..=today.as_str();
    let (mut spend, mut has_data) = (0., report.is_some());
    if let Some(report) = report {
        spend = report
            .days
            .iter()
            .filter(|(day, _)| in_month.contains(&day.as_str()))
            .map(|(_, dollars)| dollars)
            .sum();
    }
    let mut ledger_estimate = false;
    if let Some(ledger) = ledger {
        for (day, cost) in ledger {
            if in_month.contains(&day.as_str()) && report.is_none_or(|r| !r.days.contains_key(day))
            {
                spend += cost;
                has_data = true;
                ledger_estimate = true;
            }
        }
    }
    Some(Monthly {
        spend: has_data.then_some(spend),
        tier_cap: report.and_then(|r| r.tier_cap),
        configured_cap: false,
        configured_tier: None,
        configured_auto_reload: None,
        reset,
        has_report: report.is_some(),
        ledger_estimate,
        stale: report
            .filter(|r| r.stale || !fresh(r, &first, now))
            .map(|r| now - r.fetched_at),
    })
}

/// The first day to fetch: `since`, or six days back when that is earlier (the pace needs seven).
pub fn wanted_from(since: NaiveDate, now: f64) -> String {
    since
        .min(day_of(now) - Duration::days(6))
        .format("%Y-%m-%d")
        .to_string()
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Ask for the cost report from `from` to the end of today (UTC), page by page.
pub fn fetch(h: &dyn Host, from: &str, now: f64, prev: Option<&Cache>) -> Cache {
    // A user with no admin key never lists the Keychain: one existence check, then done.
    let (keys, dup) = if h.keychain_has_item() {
        read_keys(h)
    } else {
        (vec![], false)
    };
    let base = |state: State| Cache {
        attempted_at: now,
        fetched_at: now,
        from: from.to_owned(),
        state,
        dup,
        stale: false,
        days: BTreeMap::new(),
        tier_cap: None,
    };
    // The network failed: keep what an earlier fetch found, if it reaches back far enough.
    let offline = || match prev {
        Some(p) if p.state == State::Connected && p.from.as_str() <= from => Cache {
            attempted_at: now,
            dup,
            stale: true,
            ..p.clone()
        },
        _ => base(State::Offline),
    };
    let Some(key) = keys.first() else {
        return base(State::Missing);
    };
    let tag = tag_of(key);
    let to = (day_of(now) + Duration::days(1)).format("%Y-%m-%d");
    let mut days: BTreeMap<String, f64> = BTreeMap::new();
    let mut token: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let mut url =
            format!("{ENDPOINT}?starting_at={from}T00:00:00Z&ending_at={to}T00:00:00Z&limit=31");
        if let Some(t) = &token {
            url.push_str(&format!("&page={}", encode(t)));
        }
        match h.http_get(key, &url) {
            Err(_) => return offline(),
            Ok((200, body)) => {
                let Some((page, next)) = parse_page(&body) else {
                    return offline();
                };
                for (d, v) in page {
                    *days.entry(d).or_insert(0.) += v;
                }
                match next {
                    Some(n) => token = Some(n),
                    None => {
                        let mut c = base(State::Connected);
                        c.days = days;
                        c.tier_cap = h.monthly_tier_cap(key);
                        return c;
                    }
                }
            }
            Ok((status, body)) => {
                return match classify_error(status, &body, &tag) {
                    State::Offline => offline(),
                    state => base(state),
                }
            }
        }
    }
    offline()
}

pub fn cache_path(home: &Path) -> PathBuf {
    home.join(".claude-self-reflect/api-cost.json")
}

pub fn load(path: &Path) -> Option<Cache> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Asked within [`TTL`], and for a start no earlier than the cache covers.
pub fn fresh(c: &Cache, from: &str, now: f64) -> bool {
    now >= c.attempted_at
        && now - c.attempted_at < TTL
        && day_of(c.attempted_at) >= month_start(now)
        && c.from.as_str() <= from
}

fn write(path: &Path, c: &Cache) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(serde_json::to_string(c)?.as_bytes())?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// Fetch and cache, unless the cache is fresh or another pane holds the lock. True when this call
/// fetched.
pub fn refresh(h: &dyn Host, home: &Path, from: &str, now: f64) -> bool {
    let path = cache_path(home);
    let Some(dir) = path.parent() else {
        return false;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let Ok(file) = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))
    else {
        return false;
    };
    if file.try_lock_exclusive().is_err() {
        return false;
    }
    let _lock = PaneLock(file);
    let prev = load(&path);
    if prev.as_ref().is_some_and(|c| fresh(c, from, now)) {
        return false;
    }
    let c = fetch(h, from, now, prev.as_ref());
    write(&path, &c).is_ok()
}

/// The fetch lock, held until this goes out of scope by any path (the fresh-cache return
/// included). It unlocks the flock itself instead of leaning on the close: a flock belongs to
/// the open file description, so closing our descriptor frees it only if no other process holds
/// a copy, and a child being spawned beside us holds one until its exec.
struct PaneLock(std::fs::File);

impl Drop for PaneLock {
    fn drop(&mut self) {
        let _ = FileExt::unlock(&self.0);
    }
}

/// Off in this crate's own unit tests, and with `CSR_ADMIN_COST=off`.
pub fn enabled() -> bool {
    !cfg!(test) && std::env::var("CSR_ADMIN_COST").map_or(true, |v| v != "off" && v != "0")
}

static BUSY: AtomicBool = AtomicBool::new(false);

/// [`refresh`] with the real Keychain and network, on its own thread, one at a time.
pub fn spawn_refresh(home: PathBuf, from: String, now: f64) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("admin-cost".into())
        .spawn(move || {
            struct Done;
            impl Drop for Done {
                fn drop(&mut self) {
                    BUSY.store(false, Ordering::SeqCst);
                }
            }
            let _done = Done;
            refresh(&Real, &home, &from, now);
        });
    if spawned.is_err() {
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// The api-lanes ledger's spend by UTC day (`YYYY-MM-DD`): rows with no `runner` or `runner ==
/// "claude"` only; Pi rows bill another provider.
pub fn ledger_by_day(text: &str) -> BTreeMap<String, f64> {
    let mut days = BTreeMap::new();
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if row["runner"].as_str().is_some_and(|r| r != "claude") {
            continue;
        }
        let (Some(ts), Some(cost)) = (row["ts"].as_f64(), row["cost"].as_f64()) else {
            continue;
        };
        *days
            .entry(day_of(ts).format("%Y-%m-%d").to_string())
            .or_insert(0.) += cost;
    }
    days
}

/// Put the cache's real spend into `credit`: `left` is `amount` less the spend since `since`
/// (UTC days), `week` the last seven UTC days; and say the key's state. With no cache yet the
/// credit stays the ledger's.
pub fn apply(
    credit: &mut Credit,
    c: Option<&Cache>,
    amount: f64,
    since: NaiveDate,
    now: f64,
    ledger: &BTreeMap<String, f64>,
) {
    let Some(c) = c else {
        return;
    };
    credit.dup = c.dup;
    credit.stale = None;
    credit.ledger_added.clear();
    credit.key = match &c.state {
        State::Missing => KeyNote::Missing,
        State::Rejected(tag) => KeyNote::Rejected(tag.clone()),
        State::Individual => KeyNote::Individual,
        State::Offline => KeyNote::Offline,
        State::Connected if c.from.as_str() > wanted_from(since, now).as_str() => KeyNote::Offline,
        State::Connected => {
            let (since_s, week_s) = (
                since.format("%Y-%m-%d").to_string(),
                (day_of(now) - Duration::days(6))
                    .format("%Y-%m-%d")
                    .to_string(),
            );
            // The API publishes a day late: for each UTC day from `since` to today it did not
            // return, the ledger's Claude spend stands in. A day it did return is the API's alone.
            let today = day_of(now).format("%Y-%m-%d").to_string();
            let sum = |from: &str| -> f64 {
                c.days
                    .iter()
                    .filter(|(day, _)| (from..=today.as_str()).contains(&day.as_str()))
                    .map(|(_, cost)| cost)
                    .sum()
            };
            let (mut left, mut week) = (sum(&since_s), sum(&week_s));
            credit.ledger_added.clear();
            for (day, cost) in ledger {
                if !(since_s.as_str()..=today.as_str()).contains(&day.as_str())
                    || c.days.contains_key(day)
                    || *cost <= 0.
                {
                    continue;
                }
                left += cost;
                if day.as_str() >= week_s.as_str() {
                    week += cost;
                }
                let label = if *day == today {
                    "today".to_owned()
                } else {
                    format!("on {}", day.get(5..).unwrap_or(day))
                };
                credit.ledger_added.push((label, *cost));
            }
            credit.left = amount - left;
            credit.week = week;
            credit.stale = c.stale.then(|| (now - c.fetched_at).max(0.));
            KeyNote::Connected
        }
    };
}
