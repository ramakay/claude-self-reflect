//! Silent fault detection for the Usage card's "Needs you" strip.
//!
//! Reads bounded tails of the daemon logs and companion usage state to surface repeated daemon
//! warnings/errors and stale or partial usage feeds. No model calls, no network, no global cache:
//! callers cache the result off the pane's draw path.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Maximum bytes read from the tail of any log or history file.
pub const MAX_LOG_BYTES: u64 = 256 * 1024;
/// Maximum character width for `Fault::words` (the pane is 35 columns wide).
pub const WORDS_MAX: usize = 34;
/// Window in which repeated daemon WARN/ERROR lines trigger a fault (30 min).
pub const DAEMON_WINDOW_SECS: f64 = 30. * 60.;
/// Minimum matching daemon WARN/ERROR lines inside the window to trigger a fault.
pub const DAEMON_MIN_COUNT: usize = 5;
/// Maximum age for Claude's 7-day usage row before flagging stale (30 min).
pub const CLAUDE_STALE_SECS: f64 = 30. * 60.;
/// Maximum age for Codex's weekly reading before flagging stale (2 h).
pub const CODEX_STALE_SECS: f64 = 2. * 3600.;
/// Maximum age for agy's usage reading before flagging stale (2 h).
pub const AGY_STALE_SECS: f64 = 2. * 3600.;

const DAEMON_LOOKBACK_SECS: f64 = 24. * 3600.;
const FUTURE_SLACK_SECS: f64 = 60.;

/// Which silent fault source produced a [`Fault`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FaultKind {
    DaemonLog,
    ClaudeFeed,
    CodexFeed,
    AgyFeed,
}

/// One silent fault surfaced for the "Needs you" strip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fault {
    pub kind: FaultKind,
    pub words: String,
    pub action: String,
    pub since: f64,
    pub count: usize,
}

impl Fault {
    /// Formats this fault as a single "Needs you" strip item with its clearing action.
    pub fn needs_you_line(&self) -> String {
        if self.action.starts_with("csr-engine ") {
            format!("{}. Run: {}", self.words, self.action)
        } else {
            let mut chars = self.action.chars();
            let cap = match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            };
            format!("{}. {cap}.", self.words)
        }
    }
}

/// Reads silent daemon log faults and stale or partial usage feed faults.
pub fn read(keep: &Path, logs: &Path, now: f64) -> Vec<Fault> {
    if !now.is_finite() || now <= 0. {
        return vec![];
    }
    let mut out = daemon_log_faults(logs, now);
    out.extend(usage_feed_faults(keep, now));
    out
}

/// Reads up to `max_bytes` from the end of `path`, discarding any truncated first line.
fn read_tail(path: &Path, max_bytes: u64) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(max_bytes);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity(len.min(max_bytes) as usize);
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        let (_, rest) = text.split_once('\n')?;
        Some(rest.to_owned())
    } else {
        Some(text)
    }
}

/// Strips ANSI CSI escape sequences from a log line.
fn strip_ansi(line: &str) -> Cow<'_, str> {
    if !line.contains('\x1b') {
        return Cow::Borrowed(line);
    }
    let bytes = line.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            if i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                i += 2;
                while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() {
                    i += 1;
                }
            } else {
                i += 1;
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

struct ParsedLogLine<'a> {
    ts: f64,
    is_error: bool,
    target: &'a str,
    msg: &'a str,
}

fn valid_ts(ts: f64, now: f64) -> bool {
    ts.is_finite() && ts > 0. && ts <= now + FUTURE_SLACK_SECS
}

fn parse_log_line(line: &str, now: f64) -> Option<ParsedLogLine<'_>> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (tok1, rest1) = split_first_ws(trimmed)?;
    let (ts, after_ts) = if let Some(ts) = super::paths::epoch(tok1) {
        (ts, rest1)
    } else if looks_like_date(tok1) {
        let (tok2, rest2) = split_first_ws(rest1)?;
        let combined = format!("{tok1}T{tok2}");
        (super::paths::epoch(&combined)?, rest2)
    } else {
        return None;
    };
    if !valid_ts(ts, now) || now - ts > DAEMON_LOOKBACK_SECS {
        return None;
    }
    let (level_tok, after_level) = split_first_ws(after_ts)?;
    let level = level_tok.trim_matches(|c| c == '[' || c == ']');
    let is_error = match level {
        "ERROR" => true,
        "WARN" | "WARNING" => false,
        _ => return None,
    };
    let after_level = after_level.trim_start();
    let (target, msg) = if let Some((tok, rest)) = split_first_ws(after_level) {
        if let Some(stem) = tok.strip_suffix(':') {
            if !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':' || b == b'-')
            {
                (stem, rest.trim())
            } else {
                ("", after_level.trim())
            }
        } else {
            ("", after_level.trim())
        }
    } else {
        ("", after_level.trim())
    };
    if msg.is_empty() {
        return None;
    }
    Some(ParsedLogLine {
        ts,
        is_error,
        target,
        msg,
    })
}

fn split_first_ws(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    match s.find(char::is_whitespace) {
        Some(idx) => Some((&s[..idx], s[idx..].trim_start())),
        None => Some((s, "")),
    }
}

fn looks_like_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn is_hex_id(s: &str) -> bool {
    s.len() >= 8
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && s.bytes().any(|b| b.is_ascii_digit())
}

fn is_prefixed_id(s: &str) -> bool {
    if let Some((prefix, rest)) = s.split_once('_') {
        return matches!(prefix, "b1" | "conv" | "sess" | "item" | "run" | "task")
            && rest.len() >= 6
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    }
    if let Some((prefix, rest)) = s.split_once('-') {
        return matches!(prefix, "sess" | "conv" | "run" | "worker" | "task")
            && rest.len() >= 4
            && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    }
    false
}

fn is_numeric_or_dur(s: &str) -> bool {
    let core = s
        .strip_suffix("ms")
        .or_else(|| s.strip_suffix("us"))
        .or_else(|| s.strip_suffix("ns"))
        .or_else(|| s.strip_suffix('s'))
        .unwrap_or(s);
    !core.is_empty() && core.bytes().all(|b| b.is_ascii_digit())
}

fn looks_like_timestamp_token(s: &str) -> bool {
    if super::paths::epoch(s).is_some() {
        return true;
    }
    let b = s.as_bytes();
    b.len() >= 8
        && b[2] == b':'
        && b[5] == b':'
        && b[..2].iter().all(u8::is_ascii_digit)
        && b[3..5].iter().all(u8::is_ascii_digit)
        && b[6..8].iter().all(u8::is_ascii_digit)
}

fn normalize_token(tok: &str) -> Cow<'_, str> {
    let trimmed = tok.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | '"' | '\''));
    if trimmed.is_empty() {
        return Cow::Borrowed(tok);
    }
    if looks_like_timestamp_token(trimmed) {
        return Cow::Borrowed("<ts>");
    }
    if is_uuid(trimmed) || is_prefixed_id(trimmed) || is_hex_id(trimmed) {
        return Cow::Borrowed("<id>");
    }
    if is_numeric_or_dur(trimmed) {
        return Cow::Borrowed("<n>");
    }
    Cow::Borrowed(trimmed)
}

/// Normalizes a daemon log message by stripping variable timestamps, IDs, and numbers.
fn normalize_message(msg: &str) -> String {
    msg.split_whitespace()
        .map(|tok| {
            if let Some((k, v)) = tok.split_once('=') {
                let k_low = k.to_ascii_lowercase();
                if matches!(
                    k_low.as_str(),
                    "id" | "sid"
                        | "session"
                        | "session_id"
                        | "conv"
                        | "conversation_id"
                        | "pid"
                        | "tid"
                        | "item_id"
                        | "run_id"
                        | "worker_id"
                        | "sha"
                        | "oid"
                ) {
                    Cow::Owned(format!("{k}=<id>"))
                } else if matches!(
                    k_low.as_str(),
                    "ts" | "at" | "time" | "timestamp" | "duration" | "ms" | "secs"
                ) {
                    Cow::Owned(format!("{k}=<ts>"))
                } else {
                    Cow::Owned(format!("{k}={}", normalize_token(v)))
                }
            } else {
                normalize_token(tok)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

struct DaemonGroup {
    recent_count: usize,
    first_seen: f64,
    is_error: bool,
    target: String,
    sample_msg: String,
}

fn daemon_log_faults(logs: &Path, now: f64) -> Vec<Fault> {
    let mut seen_files: HashSet<(u64, u64)> = HashSet::new();
    let mut groups: BTreeMap<(String, String), DaemonGroup> = BTreeMap::new();

    for name in ["daemon.err.log", "daemon.log"] {
        let path = logs.join(name);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if !seen_files.insert((meta.dev(), meta.ino())) {
                continue;
            }
        }
        #[cfg(not(unix))]
        let _ = (&meta, &mut seen_files);

        let Some(tail) = read_tail(&path, MAX_LOG_BYTES) else {
            continue;
        };
        for raw_line in tail.lines() {
            let clean = strip_ansi(raw_line);
            let Some(parsed) = parse_log_line(&clean, now) else {
                continue;
            };
            let norm = normalize_message(parsed.msg);
            let key = (parsed.target.to_ascii_lowercase(), norm);
            let in_window = now - parsed.ts <= DAEMON_WINDOW_SECS;
            groups
                .entry(key)
                .and_modify(|g| {
                    if in_window {
                        g.recent_count += 1;
                    }
                    if parsed.ts < g.first_seen {
                        g.first_seen = parsed.ts;
                    }
                    g.is_error |= parsed.is_error;
                })
                .or_insert_with(|| DaemonGroup {
                    recent_count: usize::from(in_window),
                    first_seen: parsed.ts,
                    is_error: parsed.is_error,
                    target: parsed.target.to_owned(),
                    sample_msg: parsed.msg.to_owned(),
                });
        }
    }

    let mut ranked: Vec<(u8, Fault)> = groups
        .into_values()
        .filter(|g| g.recent_count >= DAEMON_MIN_COUNT)
        .map(|g| {
            let sev_rank = daemon_severity_rank(&g.sample_msg, g.is_error);
            let words = format_daemon_words(&g.target, &g.sample_msg, now - g.first_seen);
            let fault = Fault {
                kind: FaultKind::DaemonLog,
                words,
                action: "csr-engine status --deep".to_owned(),
                since: g.first_seen,
                count: g.recent_count,
            };
            (sev_rank, fault)
        })
        .collect();

    ranked.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.count.cmp(&a.1.count))
            .then_with(|| a.1.since.total_cmp(&b.1.since))
            .then_with(|| a.1.words.cmp(&b.1.words))
    });
    ranked.into_iter().map(|(_, f)| f).collect()
}

fn daemon_severity_rank(msg: &str, is_error: bool) -> u8 {
    let low = msg.to_ascii_lowercase();
    if low.contains("disk i/o")
        || low.contains("not a database")
        || low.contains("malformed")
        || low.contains("corrupt")
    {
        0
    } else if is_error {
        1
    } else {
        2
    }
}

fn daemon_component(target: &str, msg: &str) -> &'static str {
    let t = target.to_ascii_lowercase();
    let m = msg.to_ascii_lowercase();
    if t.contains("bridge") || m.contains("bridge") {
        "Bridge"
    } else if t.contains("storage")
        || t.contains("sqlite")
        || m.contains("storage")
        || m.contains("sqlite")
        || m.contains("db")
    {
        "Store"
    } else if t.contains("dream") || m.contains("dream") {
        "Dream"
    } else if t.contains("import") || m.contains("import") {
        "Import"
    } else {
        "Daemon"
    }
}

fn daemon_reason(msg: &str) -> String {
    let low = msg.to_ascii_lowercase();
    if low.contains("disk i/o") {
        return "disk I/O".to_owned();
    }
    if low.contains("file is not a database") || low.contains("not a database") {
        return "not a DB".to_owned();
    }
    if low.contains("malformed") || low.contains("corrupt") {
        return "corrupt DB".to_owned();
    }
    if low.contains("database is locked") || low.contains("busy") {
        return "DB locked".to_owned();
    }
    if low.contains("permission denied") {
        return "no access".to_owned();
    }
    if low.contains("no space") {
        return "disk full".to_owned();
    }
    let raw = msg
        .split_once("error=")
        .map_or(msg, |(_, rhs)| rhs)
        .trim()
        .trim_end_matches('.');
    if raw.is_empty() {
        "error".to_owned()
    } else {
        raw.to_owned()
    }
}

fn format_daemon_words(target: &str, msg: &str, age_secs: f64) -> String {
    let component = daemon_component(target, msg);
    let age = short_age(age_secs);
    let prefix = format!("{component} failing {age}");
    let reason = daemon_reason(msg);
    let full = format!("{prefix} ({reason})");
    if full.chars().count() <= WORDS_MAX {
        return full;
    }
    let prefix_len = prefix.chars().count();
    if prefix_len + 4 < WORDS_MAX {
        let avail = WORDS_MAX - prefix_len - 3;
        let clipped = clip_chars(&reason, avail);
        if !clipped.is_empty() {
            return format!("{prefix} ({clipped})");
        }
    }
    fit_words(&prefix)
}

/// Formats an elapsed duration concisely (e.g., `"1 m"`, `"45 m"`, `"2 h"`, `"1 d"`).
pub(crate) fn short_age(secs: f64) -> String {
    let secs = secs.max(0.);
    if secs < 90. {
        "1 m".to_owned()
    } else if secs < 3570. {
        format!("{} m", (secs / 60.).round().max(1.) as u64)
    } else if secs < 84_600. {
        format!("{} h", (secs / 3600.).round().max(1.) as u64)
    } else {
        format!("{} d", (secs / 86_400.).round().max(1.) as u64)
    }
}

fn clip_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for ch in s.chars().take(max_chars) {
        out.push(ch);
    }
    out.trim_end().to_owned()
}

/// Fits text to [`WORDS_MAX`] characters, clipping cleanly when longer.
pub(crate) fn fit_words(s: &str) -> String {
    if s.chars().count() <= WORDS_MAX {
        return s.to_owned();
    }
    clip_chars(s, WORDS_MAX)
}

#[derive(Default)]
struct HistoryLatest {
    claude_7d: Option<f64>,
    codex_weekly: Option<f64>,
    agy: Option<f64>,
}

fn max_opt(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn read_history_latest(keep: &Path, now: f64) -> HistoryLatest {
    let mut out = HistoryLatest::default();
    let Some(tail) = read_tail(&keep.join(super::forecast::FILE), MAX_LOG_BYTES) else {
        return out;
    };
    for line in tail.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(at) = v["at"].as_f64().filter(|&t| valid_ts(t, now)) else {
            continue;
        };
        let Some(kind) = v["kind"].as_str() else {
            continue;
        };
        if kind == "seven_day" {
            out.claude_7d = max_opt(out.claude_7d, Some(at));
        } else if kind == "codex:weekly" {
            out.codex_weekly = max_opt(out.codex_weekly, Some(at));
        } else if kind.starts_with("agy:") {
            out.agy = max_opt(out.agy, Some(at));
        }
    }
    out
}

fn json_ts(v: &Value, now: f64) -> Option<f64> {
    v.as_f64().filter(|&t| valid_ts(t, now))
}

fn claude_file_7d_ts(claude: &Value, file_at: Option<f64>, now: f64) -> Option<f64> {
    if claude["seven_day"].is_object() {
        return json_ts(&claude["seven_day"]["at"], now).or(file_at);
    }
    if claude["weekly"].is_object() {
        return json_ts(&claude["weekly"]["at"], now).or(file_at);
    }
    let has_weekly_limit = super::array(&claude["limits"])
        .iter()
        .any(|l| matches!(l["kind"].as_str(), Some("weekly_all" | "seven_day")));
    if has_weekly_limit {
        return file_at;
    }
    None
}

fn usage_feed_faults(keep: &Path, now: f64) -> Vec<Fault> {
    let mut out = vec![];
    let hist = read_history_latest(keep, now);

    // 1. Claude 7-day feed: stale (> 30 min) or missing 7-day row while claude-usage.json is fresh.
    let claude = super::paths::read_json(&keep.join(super::claude_quota::FILE));
    let claude_file_at = json_ts(&claude["at"], now);
    let claude_file_7d = claude_file_7d_ts(&claude, claude_file_at, now);
    let latest_claude_7d = max_opt(claude_file_7d, hist.claude_7d);
    if !latest_claude_7d.is_some_and(|t| now - t <= CLAUDE_STALE_SECS) {
        if claude_file_at.is_some_and(|t| now - t <= CLAUDE_STALE_SECS) && claude_file_7d.is_none()
        {
            let (words, since) = match hist.claude_7d {
                Some(old) => (
                    fit_words(&format!("Claude 7d missing ({} old)", short_age(now - old))),
                    old,
                ),
                None => (
                    "Claude 7d row missing".to_owned(),
                    claude_file_at.unwrap_or(now),
                ),
            };
            out.push(Fault {
                kind: FaultKind::ClaudeFeed,
                words,
                action: "reopen the pane".to_owned(),
                since,
                count: 1,
            });
        } else if let Some(ts) = latest_claude_7d.or(claude_file_at) {
            if now - ts > CLAUDE_STALE_SECS {
                out.push(Fault {
                    kind: FaultKind::ClaudeFeed,
                    words: fit_words(&format!("Claude 7d feed {} old", short_age(now - ts))),
                    action: "reopen the pane".to_owned(),
                    since: ts,
                    count: 1,
                });
            }
        }
    }

    // 2. Codex weekly reading: stale (> 2 h).
    let codex_file = super::paths::read_json(&keep.join("codex-usage.json"));
    let codex_file_at = json_ts(&codex_file["at"], now);
    let latest_codex = max_opt(hist.codex_weekly, codex_file_at);
    if let Some(ts) = latest_codex {
        if now - ts > CODEX_STALE_SECS {
            out.push(Fault {
                kind: FaultKind::CodexFeed,
                words: fit_words(&format!("Codex weekly {} old", short_age(now - ts))),
                action: "reopen the pane".to_owned(),
                since: ts,
                count: 1,
            });
        }
    }

    // 3. agy usage reading: stale (> 2 h) or fresh file with empty/missing groups.
    let agy = super::paths::read_json(&keep.join(super::agy::FILE));
    let agy_at = json_ts(&agy["at"], now);
    let agy_has_groups = agy["groups"].as_array().is_some_and(|g| !g.is_empty());
    let latest_agy = max_opt(agy_at, hist.agy);
    if agy_at.is_some_and(|t| now - t <= AGY_STALE_SECS) && !agy_has_groups {
        out.push(Fault {
            kind: FaultKind::AgyFeed,
            words: "agy usage groups missing".to_owned(),
            action: "reopen the pane".to_owned(),
            since: agy_at.unwrap_or(now),
            count: 1,
        });
    } else if let Some(ts) = latest_agy {
        if now - ts > AGY_STALE_SECS {
            let (words, action) = match super::agy_login::words(keep) {
                Some([why, fix]) => (format!("Gemini: {why}"), fix),
                None => (
                    format!("agy usage {} old", short_age(now - ts)),
                    "reopen the pane",
                ),
            };
            out.push(Fault {
                kind: FaultKind::AgyFeed,
                words: fit_words(&words),
                action: action.to_owned(),
                since: ts,
                count: 1,
            });
        }
    }

    out
}

#[cfg(test)]
#[path = "faults_tests.rs"]
mod tests;
