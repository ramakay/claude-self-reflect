//! Codex runs beside the session, read from Codex's own rollout files and nothing else.
//!
//!   <HOME>/.codex/sessions/**/rollout-*.jsonl
//!
//! Three kinds of record are read, for their metadata only, and no conversation text is kept:
//!   session_meta  id, start time, cwd (and a model or effort, where an older Codex wrote one there)
//!   turn_context  the latest model, effort and cwd
//!   event_msg / token_count  the run's cumulative total_tokens, and the plan's rate limits
//!
//! No Codex program is started and no process is inspected: there is no database, no network and
//! no model call. A run is live while its rollout was written less than `LIVE_SECONDS` ago. The
//! week line is the newest valid reading of the "codex" limit's 10080-minute window, which Codex
//! writes as `primary` or `secondary` (it is not assumed to be either); percentages of different
//! runs are never added.
//!
//! Files are read incrementally: each remembers where its last read stopped, only whole lines are
//! taken (a line still being written waits for its newline), a file that shrank or changed is read
//! again from its start, and a line that is not JSON is skipped. One scan reads at most about
//! `READ_BUDGET` bytes, newest file first, and the rest waits for the next scan.
use chrono::{Datelike, Local, NaiveDate, TimeZone};
use regex::Regex;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const LIVE_SECONDS: f64 = 60.;
const WEEK_MINUTES: f64 = 10080.;
/// Percent of the week at which the line turns amber, then red.
const AMBER: f64 = 75.;
const RED: f64 = 90.;
const LIMIT_ID: &str = "codex";
/// A rollout older than this tells nothing of the week and of no live run.
const KEEP_DAYS: f64 = 8.;
/// Seconds between two scans of the folder; a frame in between reads what the last found.
pub const EVERY: f64 = 2.;
/// A line longer than this (a tool's whole output) is skipped unread.
const MAX_LINE: usize = 1 << 20;
/// Characters of a line looked at to tell whether it is a record worth parsing.
const HEAD: usize = 400;
/// Bytes one scan reads at most, newest file first; a line that crosses it is finished.
const READ_BUDGET: u64 = 32 << 20;

static KINDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""type"\s*:\s*"(session_meta|turn_context|event_msg)""#).unwrap()
});
static COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""type"\s*:\s*"token_count""#).unwrap());

/// A time given as epoch seconds (or milliseconds), or an ISO date and time, as seconds.
fn epoch(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().map(|v| if v > 1e11 { v / 1000. } else { v }),
        Value::String(s) if !s.trim().is_empty() => super::paths::epoch(s),
        _ => None,
    }
}
/// A short string from a record, no control in it; None when it is not a non-empty string.
fn text_of(value: &Value, most: usize) -> Option<String> {
    let text = value.as_str().filter(|s| !s.trim().is_empty())?;
    let clean: String = text
        .chars()
        .filter(|c| !matches!(*c as u32, 0..=31 | 127..=159))
        .collect();
    let out: String = clean.trim().chars().take(most).collect();
    (!out.is_empty()).then_some(out)
}
fn count_of(value: &Value) -> Option<u64> {
    let n = value.as_f64().filter(|_| value.is_number())?;
    (0. ..1e15).contains(&n).then_some(n as u64)
}
fn percent_of(value: &Value) -> Option<f64> {
    let n = value.as_f64().filter(|_| value.is_number())?;
    (0. ..=1000.).contains(&n).then_some(n)
}
/// (time, percent, resets_at) from the Codex limit in `primary` or `secondary`.
type QuotaSample = (f64, f64, Option<f64>);

fn quota_reading(limits: &Value, at: Option<f64>, minutes: f64) -> Option<QuotaSample> {
    if limits["limit_id"] != LIMIT_ID {
        return None;
    }
    for name in ["primary", "secondary"] {
        let window = &limits[name];
        if !window.is_object() || window["window_minutes"].as_f64() != Some(minutes) {
            continue;
        }
        let Some(percent) = percent_of(&window["used_percent"]) else {
            continue;
        };
        let mut resets = epoch(&window["resets_at"]);
        if resets.is_none() {
            if let (Some(at), Some(secs)) = (at, window["resets_in_seconds"].as_f64()) {
                resets = Some(at + secs);
            }
        }
        return Some((at.unwrap_or(0.), percent, resets));
    }
    None
}

/// What is known of one rollout file. No text of the conversation is held.
#[derive(Default)]
struct Run {
    offset: u64,
    mtime: f64,
    inode: Option<u64>,
    identity: Option<String>,
    started: Option<f64>,
    model: Option<String>,
    effort: Option<String>,
    cwd: Option<String>,
    meta_model: Option<String>,
    meta_effort: Option<String>,
    meta_cwd: Option<String>,
    tokens: Option<u64>,
    /// (record time, percent, resets_at or None)
    week: Option<QuotaSample>,
    five_hour: Option<QuotaSample>,
    credits: Option<(f64, bool)>,
    /// The scan's budget ran out before the end of the file.
    behind: bool,
}
impl Run {
    fn take(&mut self, record: &Value) {
        let kind = record["type"].as_str().unwrap_or("");
        let payload = &record["payload"];
        if !payload.is_object() {
            return;
        }
        let at = epoch(&record["timestamp"]);
        match kind {
            "session_meta" => {
                self.identity = text_of(&payload["id"], 100)
                    .or_else(|| text_of(&payload["session_id"], 100))
                    .or(self.identity.take());
                self.started = epoch(&payload["timestamp"])
                    .filter(|t| *t != 0.)
                    .or(at.filter(|t| *t != 0.))
                    .or(self.started);
                self.meta_cwd = text_of(&payload["cwd"], 400).or(self.meta_cwd.take());
                self.meta_model = text_of(&payload["model"], 80).or(self.meta_model.take());
                self.meta_effort = text_of(&payload["effort"], 20)
                    .or_else(|| text_of(&payload["reasoning_effort"], 20))
                    .or(self.meta_effort.take());
            }
            "turn_context" => {
                self.model = text_of(&payload["model"], 80).or(self.model.take());
                self.effort = text_of(&payload["effort"], 20)
                    .or_else(|| text_of(&payload["reasoning_effort"], 20))
                    .or(self.effort.take());
                self.cwd = text_of(&payload["cwd"], 400).or(self.cwd.take());
            }
            "event_msg" if payload["type"] == "token_count" => {
                let total = &payload["info"]["total_token_usage"];
                if let Some(tokens) = count_of(&total["total_tokens"]) {
                    // cumulative: the latest is the run's, never a sum
                    self.tokens = Some(tokens);
                }
                for (minutes, window) in
                    [(WEEK_MINUTES, &mut self.week), (300., &mut self.five_hour)]
                {
                    if let Some(reading) = quota_reading(&payload["rate_limits"], at, minutes) {
                        if window.is_none_or(|w| reading.0 >= w.0) {
                            *window = Some(reading);
                        }
                    }
                }
                let limits = &payload["rate_limits"];
                let credits = &limits["credits"];
                if limits["limit_id"] == LIMIT_ID && credits.is_object() {
                    let at = at.unwrap_or_default();
                    if self.credits.is_none_or(|(prior, _)| at >= prior) {
                        let can_spend =
                            credits["has_credits"] == true || credits["unlimited"] == true;
                        self.credits = Some((at, can_spend));
                    }
                }
            }
            _ => (),
        }
    }
    fn started(&self) -> f64 {
        self.started.filter(|s| *s != 0.).unwrap_or(self.mtime)
    }
}

/// The rollout files under <home>/.codex/sessions, read a little at a time and kept as metadata.
pub struct CodexRolloutIndex {
    root: PathBuf,
    sessions: PathBuf,
    runs: BTreeMap<PathBuf, Run>,
    checked: Option<f64>,
    /// What the files looked like at the last scan: see [`Self::fingerprint`].
    scanned: u64,
    budget: u64,
}
/// The files' identity, length and modification time to the nanosecond, folded to one number.
fn stamp_of(found: &[(PathBuf, fs::Metadata)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for (path, info) in found {
        (path, info.dev(), info.ino(), info.len()).hash(&mut hasher);
        (info.mtime(), info.mtime_nsec()).hash(&mut hasher);
    }
    hasher.finish()
}
impl CodexRolloutIndex {
    pub fn new(home: &Path) -> Self {
        Self::from_codex_home(home.join(".codex"))
    }

    pub(crate) fn from_codex_home(root: PathBuf) -> Self {
        Self {
            sessions: root.join("sessions"),
            root,
            runs: BTreeMap::new(),
            checked: None,
            scanned: 0,
            budget: READ_BUDGET,
        }
    }

    pub fn present(&self) -> bool {
        self.root.is_dir()
    }
    /// Which rollout files exist and how far each has been written, as one number. An append
    /// to a file already known moves it; a folder's own timestamp would not. Zero with no
    /// Codex at all.
    pub fn fingerprint(&self, now: f64) -> u64 {
        if !self.present() {
            return 0;
        }
        let mut found = self.paths(now);
        found.sort_by(|a, b| a.0.cmp(&b.0));
        stamp_of(&found)
    }
    /// What [`Self::fingerprint`] was when the runs were last read: the pane's gate compares the
    /// files with this, so a write that landed inside the scan's two seconds is still news
    /// when they pass.
    pub fn scanned(&self) -> u64 {
        self.scanned
    }
    /// Codex is gone (its folder removed or renamed): what the scans read is forgotten, so the
    /// fingerprint of no files, zero, is again what the last scan saw.
    pub fn forget(&mut self) {
        self.runs.clear();
        self.checked = None;
        self.scanned = 0;
    }
    /// Files recorded but not yet read to their end: the next scan has work whatever the files do.
    pub fn behind(&self) -> bool {
        self.runs.values().any(|r| r.behind)
    }
    /// The rollout files worth reading: written within `KEEP_DAYS`, found without following
    /// links. Date folders (YYYY/MM/DD) older than that are not entered.
    fn paths(&self, now: f64) -> Vec<(PathBuf, fs::Metadata)> {
        let cutoff = now - KEEP_DAYS * 86400.;
        let floor = Local
            .timestamp_opt(cutoff as i64, 0)
            .single()
            .map(|t| t.date_naive() - chrono::Days::new(1))
            .unwrap_or(NaiveDate::MIN);
        let mut found = vec![];
        let mut stack = vec![(self.sessions.clone(), Vec::<String>::new())];
        while let Some((folder, chain)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&folder) else {
                continue;
            };
            let mut dirs = vec![];
            let mut files = vec![];
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let Ok(info) = fs::symlink_metadata(entry.path()) else {
                    continue;
                };
                if info.is_dir() {
                    if !old(&chain, &name, floor) {
                        dirs.push(name);
                    }
                } else if info.is_file()
                    && name.starts_with("rollout-")
                    && name.ends_with(".jsonl")
                    && info.mtime() as f64 + info.mtime_nsec() as f64 / 1e9 >= cutoff
                {
                    files.push((entry.path(), info));
                }
            }
            files.sort_by(|a, b| a.0.cmp(&b.0));
            found.extend(files);
            dirs.sort();
            // the stack pops the last pushed, so push in reverse to walk the sorted order
            for name in dirs.into_iter().rev() {
                let mut chain = chain.clone();
                chain.push(name.clone());
                stack.push((folder.join(name), chain));
            }
        }
        found
    }
    /// New whole lines of one rollout into its Run, as far as the scan's `budget` allows; with
    /// the budget spent the file is recorded and left unread.
    fn read(&mut self, path: &Path, info: &fs::Metadata, budget: &mut u64) {
        let mtime = info.mtime() as f64 + info.mtime_nsec() as f64 / 1e9;
        let run = self.runs.remove(path);
        let mut run = match run {
            Some(run) if run.inode == Some(info.ino()) && info.len() >= run.offset => run,
            // a file new, replaced or truncated is read from its start
            _ => Run::default(),
        };
        run.inode = Some(info.ino());
        run.mtime = mtime;
        if info.len() != run.offset && *budget > 0 {
            read_lines(path, &mut run, budget);
        }
        run.behind = *budget == 0 && run.offset < info.len();
        self.runs.insert(path.to_path_buf(), run);
    }
    /// Scan, at most every `EVERY` seconds; the runs seen, and the week.
    pub fn refresh(&mut self, now: f64) -> Value {
        if self
            .checked
            .is_some_and(|at| (0. ..EVERY).contains(&(now - at)))
        {
            return self.snapshot(now);
        }
        self.checked = Some(now);
        let mut seen = std::collections::BTreeSet::new();
        let mut found = self.paths(now);
        found.sort_by(|a, b| a.0.cmp(&b.0));
        self.scanned = stamp_of(&found);
        // newest first, so a spent budget leaves the oldest files for the next scan
        found.sort_by(|a, b| {
            let stamp = |i: &fs::Metadata| i.mtime() as f64 + i.mtime_nsec() as f64 / 1e9;
            stamp(&b.1)
                .total_cmp(&stamp(&a.1))
                .then_with(|| a.0.cmp(&b.0))
        });
        let mut budget = self.budget;
        for (path, info) in found {
            self.read(&path, &info, &mut budget);
            seen.insert(path);
        }
        // a file gone is forgotten
        self.runs.retain(|path, _| seen.contains(path));
        self.snapshot(now)
    }

    /// The pane's exact Codex session can be idle and no longer in `snapshot`'s live rows.
    pub(super) fn session_cwd(&self, sid: &str) -> Option<&str> {
        let (crate::bridge::item::Provider::Codex, id) = super::paths::vendor_session(sid)? else {
            return None;
        };
        self.runs
            .values()
            .filter(|run| run.identity.as_deref() == Some(id))
            .max_by(|a, b| a.mtime.total_cmp(&b.mtime))
            .and_then(|run| run.cwd.as_deref().or(run.meta_cwd.as_deref()))
            .filter(|cwd| Path::new(cwd).is_absolute())
    }

    pub(super) fn session_model(&self, sid: &str) -> Option<&str> {
        let (_, id) = super::paths::vendor_session(sid)?;
        self.runs
            .values()
            .filter(|run| run.identity.as_deref() == Some(id))
            .max_by(|a, b| a.mtime.total_cmp(&b.mtime))
            .and_then(|run| run.model.as_deref().or(run.meta_model.as_deref()))
    }

    /// {rows: the live runs, live: K, week: {percent, resets_at, level} or null}
    fn snapshot(&self, now: f64) -> Value {
        let mut newest: BTreeMap<String, &Run> = BTreeMap::new();
        for (path, run) in &self.runs {
            if run
                .meta_cwd
                .as_deref()
                .or(run.cwd.as_deref())
                .is_some_and(|cwd| {
                    crate::bridge::scope::is_neon_workspace(
                        &crate::companion::private::default_root(),
                        Path::new(cwd),
                    )
                })
            {
                continue;
            }
            let key = run
                .identity
                .clone()
                .unwrap_or_else(|| format!("\0{}", path.display()));
            // one session found in two files is one run
            if newest.get(&key).is_none_or(|have| run.mtime > have.mtime) {
                newest.insert(key, run);
            }
        }
        let mut live: Vec<&Run> = newest
            .into_values()
            .filter(|run| (0. ..LIVE_SECONDS).contains(&(now - run.mtime)))
            .collect();
        live.sort_by(|a, b| b.started().total_cmp(&a.started()));
        let rows: Vec<Value> = live
            .iter()
            .map(|run| {
                let started = run.started();
                json!({
                    "identity": run.identity,
                    "started": started,
                    "model": run.model.as_ref().or(run.meta_model.as_ref()),
                    "effort": run.effort.as_ref().or(run.meta_effort.as_ref()),
                    "cwd": run.cwd.as_ref().or(run.meta_cwd.as_ref()),
                    "tokens": run.tokens,
                    "minutes": if started != 0. {
                        json!(((now - started) / 60.).floor().max(0.) as i64)
                    } else {
                        Value::Null
                    },
                })
            })
            .collect();
        // a newest file read in part holds an older reading than its end: the gauge would climb
        // a scan at a time, and each step repaints the pane's whole picture
        let newest = self
            .runs
            .values()
            .max_by(|a, b| a.mtime.total_cmp(&b.mtime));
        let latest = |window: fn(&Run) -> Option<QuotaSample>| {
            if newest.is_some_and(|run| run.behind) {
                return None;
            }
            self.runs
                .values()
                .rev() // Keep the first rollout in path order when sample timestamps tie.
                .filter_map(window)
                .max_by(|a, b| a.0.total_cmp(&b.0))
        };
        let reading = latest(|run| run.week)
            // past its reset the figure is the last week's: unavailable
            .filter(|w| w.2.is_none_or(|resets| resets > now))
            .map(|(at, percent, resets)| {
                json!({
                    "at": (at > 0.).then_some(at),
                    "percent": percent,
                    "resets_at": resets,
                    "level": if percent >= RED {
                        json!("red")
                    } else if percent >= AMBER {
                        json!("amber")
                    } else {
                        Value::Null
                    },
                })
            });
        let five_hour = latest(|run| run.five_hour)
            .map(|(at, percent, resets)| json!({"at":at,"percent":percent,"resets_at":resets}));
        let paid_credits = self
            .runs
            .values()
            .filter_map(|run| run.credits)
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .is_some_and(|(_, available)| available);
        json!({"rows": rows, "live": live.len(), "week": reading, "five_hour": five_hour,
            "paid_credits": paid_credits})
    }
}
/// A date folder (year, then month, then day, by depth) wholly before `floor`; any other folder
/// is not.
fn old(chain: &[String], name: &str, floor: NaiveDate) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if chain.len() > 2 || !digits(name) || !chain.iter().all(|p| digits(p)) {
        return false;
    }
    let key: Vec<i64> = chain
        .iter()
        .map(String::as_str)
        .chain([name])
        .map(|p| p.parse().unwrap_or(i64::MAX))
        .collect();
    let bound = [
        floor.year() as i64,
        floor.month() as i64,
        floor.day() as i64,
    ];
    key[..] < bound[..key.len()]
}
/// Reads whole lines from the run's offset, taking their size from `budget`; stops at the first
/// line boundary at or past it, so the line that crosses it is finished.
fn read_lines(path: &Path, run: &mut Run, budget: &mut u64) {
    let Ok(file) = File::open(path) else {
        return;
    };
    let mut reader = BufReader::new(file);
    if reader.seek(SeekFrom::Start(run.offset)).is_err() {
        return;
    }
    let mut line = Vec::new();
    while *budget > 0 {
        line.clear();
        let got = (&mut reader)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line);
        let Ok(mut taken) = got else { return };
        if taken == 0 {
            return;
        }
        if line.len() > MAX_LINE && !line.ends_with(b"\n") {
            // a line too long to read: past its end, unparsed
            let mut rest = Vec::new();
            loop {
                rest.clear();
                let more = (&mut reader)
                    .take(MAX_LINE as u64)
                    .read_until(b'\n', &mut rest)
                    .unwrap_or(0);
                if more == 0 {
                    // its newline is not here yet: wait for it
                    return;
                }
                taken += more;
                if rest.ends_with(b"\n") {
                    break;
                }
            }
            run.offset += taken as u64;
            *budget = budget.saturating_sub(taken as u64);
            continue;
        }
        if !line.ends_with(b"\n") {
            // a line still being written: its newline is not here yet
            return;
        }
        run.offset += taken as u64;
        *budget = budget.saturating_sub(taken as u64);
        let head = String::from_utf8_lossy(&line[..line.len().min(HEAD)]).into_owned();
        let Some(found) = KINDS.captures(&head) else {
            continue;
        };
        if &found[1] == "event_msg" && !COUNT.is_match(&head) {
            continue;
        }
        if let Ok(record) = serde_json::from_slice::<Value>(&line) {
            if record.is_object() {
                run.take(&record);
            }
        }
    }
}

/// 'Codex week 43% · resets Sun 09:00 · 2 live'; 'Codex week unavailable' while there is no
/// current reading.
pub fn week_line(week: &Value, live: u64) -> String {
    if week.is_null() {
        return format!("Codex week unavailable · {live} live");
    }
    let resets = week["resets_at"]
        .as_f64()
        .filter(|r| *r != 0.)
        .and_then(|r| Local.timestamp_opt(r as i64, 0).single())
        .map(|t| format!(" · resets {}", t.format("%a %H:%M")))
        .unwrap_or_default();
    format!(
        "Codex week {}%{resets} · {live} live",
        super::pyfmt::fixed(week["percent"].as_f64().unwrap_or(0.), 0)
    )
}
