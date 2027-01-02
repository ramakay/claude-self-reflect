//! Where the 5H and 7D windows will stand at their reset, from the usage the pane has seen.
//!
//! Every usage reading that reaches the companion is appended to one small local file beside the
//! other companion state, `<keep>/usage-history.jsonl`: one line per window and reading, written
//! only when the figure moved or a few minutes passed. The forecast reads the current window's
//! lines back and extends the recent burn rate to the reset. It says nothing until the window has
//! enough lines spread over enough of its length: a number it cannot back is never shown.

use super::{masthead, private, render::text};
use crate::bridge::item::Provider;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

/// The history file under the pane's keep.
pub const FILE: &str = "usage-history.jsonl";

/// Use this session's windows when available, otherwise the account reading.
pub(super) fn pane_outlook(
    keep: &Path,
    kept: &Value,
    limits: &Value,
    now: f64,
    persist: bool,
    viewer: Provider,
) -> Value {
    let session = &kept["fields"]["rate_limits"];
    // agy's kept reading joins the account's limits later in the frame (claude_quota.rs): read
    // it here too, for its meter (vendor_meter.rs decides whether it is fresh).
    let mut account = if limits.is_object() {
        limits.clone()
    } else {
        json!({})
    };
    if account["agy"].is_null() && super::agy::enabled() {
        account["agy"] = super::paths::read_json(&keep.join(super::agy::FILE));
    }
    if persist {
        if let Some(at) = kept["at"].as_f64() {
            record(keep, at, session);
        }
        super::vendor_meter::record_agy(keep, &account["agy"]);
    }
    let rates = if session.as_object().is_some_and(|v| !v.is_empty()) {
        session
    } else {
        limits
    };
    outlook_with_for(keep, rates, &account, (now / 60.).floor() * 60., viewer)
}

/// The least readings of the current window a forecast stands on.
pub const MIN_SAMPLES: usize = 6;
/// The least share of the window those readings must span.
pub const MIN_SPAN: f64 = 0.10;
/// A window is early until this share of it has passed. While it is early the pace may still
/// swing and the card shows no projected figure, only what earlier windows reached.
pub const EARLY_UNTIL: f64 = 0.10;
/// A reading that did not move is written again after this long, so the file shows the gap.
const REPEAT_AFTER: f64 = 600.;
/// A window's reset time may differ this much between readings and still be the same window.
pub(super) const SAME_WINDOW: f64 = 600.;
/// Readings older than this are not read back: the longest window and a margin.
const KEEP_FOR: f64 = 9. * 86400.;
/// How much of the file's end is read to find a window's last line.
const TAIL: u64 = 16 * 1024;

/// One reading of one window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub at: f64,
    pub used: f64,
    pub resets: f64,
}

/// The two windows the masthead has circles for: (code, API kind, length in seconds).
pub const WINDOWS: [(&str, &str, f64); 2] =
    [("5H", "five_hour", 18000.), ("7D", "seven_day", 604800.)];

fn line_of(kind: &str, s: &Sample) -> String {
    json!({"at": s.at, "kind": kind, "used": s.used, "resets": s.resets}).to_string()
}

fn parse_line(line: &str) -> Option<(String, Sample)> {
    let v: Value = serde_json::from_str(line).ok()?;
    let finite = |k: &str| v[k].as_f64().filter(|n| n.is_finite());
    Some((
        v["kind"].as_str()?.to_owned(),
        Sample {
            at: finite("at")?,
            used: finite("used")?,
            resets: finite("resets")?,
        },
    ))
}

fn tail(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL))).ok()?;
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    Some(text)
}

/// The last line the file holds for `kind`, read from its end.
pub(crate) fn last_of(path: &Path, kind: &str) -> Option<Sample> {
    tail(path)?
        .lines()
        .rev()
        .filter_map(parse_line)
        .find(|(k, _)| k == kind)
        .map(|(_, s)| s)
}

/// A page may need several missing windows. Read the same tail once and keep the
/// newest line for each kind, with the same bounds and ordering as `last_of`.
pub(crate) fn last_by_kind(path: &Path) -> std::rc::Rc<HashMap<String, Sample>> {
    super::memo::parsed(path, "latest quota tail", |path| {
        let mut latest = HashMap::new();
        if let Some(text) = tail(path) {
            for (kind, sample) in text.lines().rev().filter_map(parse_line) {
                latest.entry(kind).or_insert(sample);
            }
        }
        latest
    })
}

/// What each process last wrote or saw per file and window, so a steady reading costs no file
/// read at all.
type Memo = HashMap<(PathBuf, String), Sample>;
static MEMO: LazyLock<Mutex<Memo>> = LazyLock::new(|| Mutex::new(Memo::new()));

pub(super) fn should_record(at: f64, last_at: f64, same: bool) -> bool {
    at > last_at && (!same || at - last_at >= REPEAT_AFTER)
}

/// Append the readings of `rate_limits` (the masthead's `{five_hour: {used_percentage,
/// resets_at}}` shape) taken at `at`, or at the window's own `at` when it carries one. A window
/// without both a percentage and a reset time is skipped. A reading equal to the window's last
/// line, or too soon after it to say more, is not written.
pub fn record(keep: &Path, at: f64, rate_limits: &Value) {
    for (_, kind, _) in WINDOWS {
        let window = &rate_limits[kind];
        let (Some(used), Some(resets)) = (
            window["used_percentage"]
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.),
            window["resets_at"].as_f64().filter(|n| n.is_finite()),
        ) else {
            continue;
        };
        let at = window["at"].as_f64().unwrap_or(at);
        record_one(keep, at, kind, used, resets);
    }
}

/// Append one reading of one window of any vendor (`kind` names it: `seven_day`, `codex:weekly`,
/// `agy:Gemini Models:weekly`), by the same rules as `record`.
pub(super) fn record_one(keep: &Path, at: f64, kind: &str, used: f64, resets: f64) {
    if !at.is_finite() || at <= 0. || !used.is_finite() || used < 0. || !resets.is_finite() {
        return;
    }
    let path = keep.join(FILE);
    let Ok(mut memo) = MEMO.lock() else {
        return;
    };
    let now = Sample { at, used, resets };
    let key = (path.clone(), kind.to_owned());
    let last = memo.get(&key).copied().or_else(|| last_of(&path, kind));
    if let Some(last) = last {
        let same = last.used == used && (last.resets - resets).abs() < SAME_WINDOW;
        if !should_record(at, last.at, same) {
            memo.insert(key, last);
            return;
        }
    }
    let line = format!("{}\n", line_of(kind, &now));
    if private::append(&path, &line, keep).is_ok() {
        memo.insert(key, now);
    }
}

/// Readings in the forecast window, with each kind stored once.
#[derive(Default)]
struct Kept {
    kinds: Vec<String>,
    rows: Vec<(usize, Sample)>,
}
/// Every line of the file in the last nine days, by window kind. What was read is kept
/// (`memo::grown`), so a frame that asks again reads nothing, and after a new line only that one.
pub(crate) fn history(keep: &Path, now: f64) -> Vec<(String, Sample)> {
    // Keep enough for any query this UTC day. Rebuild once when the day
    // changes, including on clock rollback. The exact cutoff still applies below.
    let day = (now / 86400.).floor();
    let start = day * 86400. - KEEP_FOR;
    let take = |kept: &mut Kept, line: &[u8]| {
        let line = std::str::from_utf8(line).ok().and_then(parse_line);
        let Some((kind, sample)) = line else {
            return;
        };
        if sample.at <= start {
            return;
        }
        let at = kept.kinds.iter().position(|k| *k == kind);
        let at = at.unwrap_or_else(|| {
            kept.kinds.push(kind);
            kept.kinds.len() - 1
        });
        kept.rows.push((at, sample));
    };
    let kept = super::memo::grown_in(&keep.join(FILE), "history", day as i64, take);
    kept.rows
        .iter()
        .filter(|(_, s)| now - s.at < KEEP_FOR)
        .map(|(kind, s)| (kept.kinds[*kind].clone(), *s))
        .collect()
}

/// The same pace used in the usage lanes, for a Bridge quota reading.
pub(crate) fn window_forecast(
    rows: &[(String, Sample)],
    kind: &str,
    len: f64,
    used: f64,
    resets: f64,
    now: f64,
) -> Option<Estimate> {
    Row::of(rows, kind, kind, kind, len, used, resets, now)?.estimate
}

/// What the windows' own readings say about where one window ends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Estimate {
    /// The percentage the window reaches at its reset, not capped: above 100 means it fills.
    pub at_reset: f64,
    /// When the window fills before its reset, when it does.
    pub runs_out: Option<f64>,
    /// Less than a tenth of the window has passed: the figure may still swing. The card shows no
    /// figure for an early window (see `outlook`); the math is kept for the later ones.
    pub early: bool,
    /// Finished windows' peaks were blended in, not the live pace alone.
    pub blended: bool,
}

/// Where a window ends up. The live pace is the share used over the share of the window gone;
/// it stands once two readings of this window exist or a twentieth of the window has passed.
/// With finished windows behind it, the median of their peaks is blended in, more of it the
/// earlier in the window it is. `None` when neither backs a figure: nothing is made up.
/// `seen` is how many readings of this window exist, the newest included.
pub fn estimate(
    len: f64,
    used: f64,
    resets: f64,
    now: f64,
    seen: usize,
    peaks: &[f64],
) -> Option<Estimate> {
    let left = resets - now;
    if !(left > 0. && left <= len && used.is_finite() && (0. ..=100.).contains(&used)) {
        return None;
    }
    let elapsed = 1. - left / len;
    let live = (elapsed >= 0.01 && (seen >= 2 || elapsed >= 0.05)).then_some(used / elapsed);
    let typical = median(peaks);
    let (reach, blended) = match (live, typical) {
        (Some(live), Some(typical)) => {
            let weight = (elapsed / 0.5).clamp(0.2, 1.);
            (weight * live + (1. - weight) * typical, true)
        }
        (Some(live), None) => (live, false),
        (None, Some(typical)) => (typical, true),
        (None, None) => return None,
    };
    let reach = reach.max(used);
    let runs_out = (reach >= 100. && used < 100.)
        .then_some(now + (100. - used) / (reach - used) * left)
        .filter(|at| *at < resets);
    Some(Estimate {
        at_reset: reach,
        runs_out,
        early: is_early(elapsed),
        blended,
    })
}

/// Whether `elapsed` (the share of the window gone) is under `EARLY_UNTIL`. A hair of slack so a
/// tenth that float division lands on 0.0999999999 still counts as a tenth.
fn is_early(elapsed: f64) -> bool {
    elapsed < EARLY_UNTIL - 1e-9
}

fn median(values: &[f64]) -> Option<f64> {
    let mut v: Vec<f64> = values.iter().copied().filter(|n| n.is_finite()).collect();
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2.
    })
}

/// The highest figure each finished window of `kind` reached, from its readings, where the
/// readings reach the window's last fifth (a window seen only at its start says nothing of its
/// end). The current window, the one that resets at `resets`, is not one of them. Each peak
/// comes with the reset time of its window, oldest first.
fn finished(
    rows: &[(String, Sample)],
    kind: &str,
    len: f64,
    resets: f64,
    now: f64,
) -> Vec<(f64, f64)> {
    let mut mine: Vec<Sample> = rows
        .iter()
        .filter(|(k, s)| k == kind && (s.resets - resets).abs() >= SAME_WINDOW && s.resets < now)
        .map(|(_, s)| *s)
        .collect();
    mine.sort_by(|a, b| a.resets.total_cmp(&b.resets));
    let mut out = vec![];
    let mut group: Vec<Sample> = vec![];
    let mut close = |group: &mut Vec<Sample>| {
        if let Some(first) = group.first() {
            let end = group.iter().map(|s| s.at).fold(f64::MIN, f64::max);
            if end >= first.resets - len * 0.2 {
                out.push((
                    first.resets,
                    group.iter().map(|s| s.used).fold(0., f64::max),
                ));
            }
        }
        group.clear();
    };
    for s in mine {
        if group
            .first()
            .is_some_and(|g| (s.resets - g.resets).abs() >= SAME_WINDOW)
        {
            close(&mut group);
        }
        group.push(s);
    }
    close(&mut group);
    out
}

/// The words under a circle of the old layouts: where the window ends up, or roughly when it
/// fills.
pub fn caption(f: &Estimate, now: f64) -> (String, bool) {
    match f.runs_out {
        Some(at) => (format!("out ~{}", masthead::reset_label(at, now)), true),
        None => (
            format!("→ ~{:.0}% at reset", f.at_reset.min(100.).round()),
            false,
        ),
    }
}

/// A span left, as "4h 35m", "23m" or "2d 20h".
pub fn until(seconds: f64) -> String {
    let s = seconds.max(0.);
    let (d, h, m) = (
        (s / 86400.).floor() as i64,
        ((s % 86400.) / 3600.).floor() as i64,
        ((s % 3600.) / 60.).floor() as i64,
    );
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m")
    }
}

/// A moment as the owner reads a clock: "3:40 pm", or "Thu 3:40 pm" on another day.
pub fn clock(at: f64, now: f64) -> String {
    use chrono::{Local, TimeZone};
    let Some(when) = Local.timestamp_opt(at as i64, 0).single() else {
        return String::new();
    };
    let same_day = Local
        .timestamp_opt(now as i64, 0)
        .single()
        .is_some_and(|n| n.date_naive() == when.date_naive());
    when.format(if same_day {
        "%-I:%M %P"
    } else {
        "%a %-I:%M %P"
    })
    .to_string()
}

/// "Thursday's reset", or "the 3:40 pm reset" for a reset later today.
fn reset_name(at: f64, now: f64) -> String {
    use chrono::{Local, TimeZone};
    let Some(when) = Local.timestamp_opt(at as i64, 0).single() else {
        return "the reset".into();
    };
    let same_day = Local
        .timestamp_opt(now as i64, 0)
        .single()
        .is_some_and(|n| n.date_naive() == when.date_naive());
    if same_day {
        format!("the {} reset", when.format("%-I:%M %P"))
    } else {
        format!("{}'s reset", when.format("%A"))
    }
}

/// What the finished windows before this one reached: the median of their peaks.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Past {
    median: f64,
    /// How many finished windows the median stands on.
    count: usize,
    /// Exactly one, and it ended just before this one began: it is "last week", not "a week".
    last: bool,
}

impl Past {
    /// `done` is `finished()`'s output for the window that resets at `resets`.
    fn of(done: &[(f64, f64)], len: f64, resets: f64) -> Option<Past> {
        let median = median(&done.iter().map(|d| d.1).collect::<Vec<_>>())?;
        Some(Past {
            median,
            count: done.len(),
            last: done.len() == 1 && resets - done[0].0 < 1.5 * len,
        })
    }

    /// "last week peaked at 93%": which window it was, and the figure it reached.
    fn words(&self, code: &str) -> String {
        let peak = self.median.round();
        match (code == "7D", self.count, self.last) {
            (true, _, _) if self.count > 1 => format!("earlier weeks peaked around {peak}%"),
            (true, _, true) => format!("last week peaked at {peak}%"),
            (true, _, false) => format!("an earlier week peaked at {peak}%"),
            (false, _, _) if self.count > 1 => {
                format!("earlier 5-hour windows peaked around {peak}%")
            }
            (false, _, true) => format!("the last 5-hour window peaked at {peak}%"),
            (false, _, false) => format!("an earlier 5-hour window peaked at {peak}%"),
        }
    }
}

/// One window as the card says it: Claude's, or another vendor's (vendor_meter.rs).
#[derive(Clone, Debug)]
pub(super) struct Row {
    pub(super) code: String,
    pub(super) name: String,
    /// The window's length in seconds.
    pub(super) len: f64,
    pub(super) used: f64,
    pub(super) resets: f64,
    /// The figure the card stands on. `None` while the window is early: nothing is projected.
    pub(super) estimate: Option<Estimate>,
    pub(super) early: bool,
    past: Option<Past>,
    /// How many readings of this window the history holds (the newest included).
    pub(super) seen: usize,
}

impl Row {
    /// The row for one window of `kind` read at `used` with its reset at `resets`, from the
    /// history `rows`; `None` when the reset is past or further off than the window is long.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn of(
        rows: &[(String, Sample)],
        kind: &str,
        code: &str,
        name: &str,
        len: f64,
        used: f64,
        resets: f64,
        now: f64,
    ) -> Option<Row> {
        if !(used.is_finite() && used >= 0. && resets.is_finite()) {
            return None;
        }
        if resets <= now || resets - now > len {
            return None;
        }
        // Readings of this window by the second they were taken: two panes writing the same
        // reading are one reading.
        let seen = rows
            .iter()
            .filter(|(k, s)| {
                k == kind && (s.resets - resets).abs() < SAME_WINDOW && s.at <= now + 60.
            })
            .map(|(_, s)| s.at.floor() as i64)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            .max(1);
        let done = finished(rows, kind, len, resets, now);
        let peaks: Vec<f64> = done.iter().map(|d| d.1).collect();
        let early = is_early(1. - (resets - now) / len);
        Some(Row {
            code: code.to_owned(),
            name: name.to_owned(),
            len,
            used,
            resets,
            // The math runs for every window, but an early one shows no figure from it.
            estimate: estimate(len, used, resets, now, seen, &peaks).filter(|_| !early),
            early,
            past: Past::of(&done, len, resets),
            seen,
        })
    }

    /// Which window's words `Past` speaks in: a week's or a 5-hour window's.
    fn span(&self) -> &'static str {
        if self.len >= 86400. {
            "7D"
        } else {
            "5H"
        }
    }

    /// The row as the outlook's JSON has it.
    pub(super) fn json(&self, now: f64) -> Value {
        json!({
            "code": self.code,
            "name": self.name,
            "used": self.used,
            "sev": self.sev(),
            "tick": self.estimate.map(|e| e.at_reset.clamp(0., 100.).round()),
            "runs_out": self.estimate.and_then(|e| e.runs_out),
            "early": self.early,
            "blended": self.estimate.is_some_and(|e| e.blended),
            "line": self.line(now),
        })
    }

    /// The colour of its state by what it has used and where it is headed: amber from 75%, red
    /// from 90% or when it fills before its reset.
    pub(super) fn sev(&self) -> &'static str {
        let reach = self
            .estimate
            .map_or(self.used, |e| e.at_reset.max(self.used));
        if self.used >= 100. || reach >= 90. || self.estimate.is_some_and(|e| e.runs_out.is_some())
        {
            "red"
        } else if reach >= 75. {
            "amber"
        } else {
            "ok"
        }
    }

    pub(super) fn line(&self, now: f64) -> String {
        let left = until(self.resets - now);
        if self.used >= 100. {
            return format!("Limit reached · resets in {left}");
        }
        // Early in the window there is no pace to state: say what earlier windows reached, or
        // that it is too soon. A prior is never worded as a measured pace.
        if self.early {
            return match self.past {
                Some(past) => format!("Early · {} · resets in {left}", past.words(self.span())),
                None => format!("Too early to tell · resets in {left}"),
            };
        }
        let Some(e) = self.estimate else {
            return format!("Pace shows after a few readings · resets in {left}");
        };
        match e.runs_out {
            Some(at) => format!(
                "On pace to run out around {} · resets in {left}",
                clock(at, now)
            ),
            None => format!(
                "On pace for about {:.0}% by reset · resets in {left}",
                e.at_reset.round()
            ),
        }
    }
}

/// The sentence that heads the card and the colour it is in. It stands on the windows that are
/// past their early stretch; an early window adds only what it has already used, never a guess.
///
/// The warnings stand on every vendor's windows (`vendors`: Codex, agy's groups), named as each
/// vendor's (`Codex weekly`); with no warning the calm sentence is Claude's own, in Claude's words,
/// and another vendor's only when no Claude window was read.
#[allow(dead_code)]
pub(super) fn headline(
    claude: &[Row],
    vendors: &[Row],
    now: f64,
) -> Option<(String, &'static str)> {
    headline_for(claude, vendors, now, Provider::Claude)
}

pub(super) fn headline_for(
    claude: &[Row],
    vendors: &[Row],
    now: f64,
    viewer: Provider,
) -> Option<(String, &'static str)> {
    let all: Vec<Row> = claude.iter().chain(vendors).cloned().collect();
    warning(&all, now)
        .or_else(|| calm(&super::vendor_copy::calm_rows(claude, vendors, viewer), now))
}

/// The red and amber sentences, from the window closest to its limit.
fn warning(rows: &[Row], now: f64) -> Option<(String, &'static str)> {
    let soonest = rows
        .iter()
        .filter_map(|r| Some((r, r.estimate?.runs_out?)))
        .min_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((row, at)) = soonest {
        return Some((
            format!(
                "On course to run out: {} limit hit around {}.",
                row.name,
                clock(at, now)
            ),
            "red",
        ));
    }
    if let Some(row) = rows.iter().find(|r| r.used >= 100.) {
        return Some((
            format!(
                "{} limit reached. It resets in {}.",
                row.name,
                until(row.resets - now)
            ),
            "red",
        ));
    }
    let reach = |r: &Row| r.estimate.map_or(r.used, |e| e.at_reset.max(r.used));
    let worst = rows
        .iter()
        .filter(|r| !r.early)
        .max_by(|a, b| reach(a).total_cmp(&reach(b)));
    let at = worst.map_or(0., reach);
    // An early window far into its limit already says so, in what it has used.
    let used_up = rows
        .iter()
        .filter(|r| r.early && r.used >= 75. && r.used > at)
        .max_by(|a, b| a.used.total_cmp(&b.used));
    if let Some(row) = used_up {
        return Some((
            format!(
                "{} is already at {:.0}% of its limit.",
                row.name,
                row.used.round()
            ),
            if row.used >= 90. { "red" } else { "amber" },
        ));
    }
    if let Some(worst) = worst {
        if at >= 90. {
            return Some((
                format!(
                    "Close to the limit. Expect about {:.0}% of the {} limit by reset.",
                    at.round(),
                    worst.name
                ),
                "red",
            ));
        }
        if at >= 75. {
            return Some((
                format!(
                    "Heading toward the limit: about {:.0}% of the {} limit by reset.",
                    at.round(),
                    worst.name
                ),
                "amber",
            ));
        }
    }
    None
}

/// The quiet and calm sentences, when no window warns.
fn calm(rows: &[Row], now: f64) -> Option<(String, &'static str)> {
    let first = rows.first()?;
    let reach = |r: &Row| r.estimate.map_or(r.used, |e| e.at_reset.max(r.used));
    let worst = rows
        .iter()
        .filter(|r| !r.early)
        .max_by(|a, b| reach(a).total_cmp(&reach(b)));
    if rows.iter().all(|r| r.estimate.is_none()) {
        // Every window is early, or has no pace yet: no verdict, only where it stands.
        if rows.iter().all(|r| r.early) {
            let lead = rows.iter().find(|r| r.code == "7D").unwrap_or(first);
            let span = if lead.code == "7D" { "week" } else { "window" };
            return Some((
                format!(
                    "Early in the {span}. {} is at {:.0}% so far.",
                    lead.name,
                    lead.used.round()
                ),
                "quiet",
            ));
        }
        return Some((
            format!(
                "Watching the limits: {} is at {:.0}% so far.",
                first.name,
                first.used.round()
            ),
            "quiet",
        ));
    }
    // The reset it names is the week's, as the usage mod does; the 5 Hour's when the week is
    // early or absent.
    let lead = rows
        .iter()
        .find(|r| r.code == "7D" && r.estimate.is_some())
        .or(worst)?;
    Some((
        format!(
            "On track. You should reach {} with room to spare.",
            reset_name(lead.resets, now)
        ),
        "ok",
    ))
}

/// The card's outlook for `rate_limits` (the masthead's shape) at `now`: a headline, one line
/// per window with its tick, and, for the layouts that still draw circles, the short caption
/// under each as `{"5H": {"text", "out"}}` in `quota`. A window with no readings is not there.
pub fn outlook(keep: &Path, rate_limits: &Value, now: f64) -> Value {
    outlook_with(keep, rate_limits, &Value::Null, now)
}

/// `outlook`, with the other vendors' meters beside Claude's: the account reading `account`
/// carries agy's (`agy`), the history file Codex's (vendor_meter.rs). Adds `vendors` (each other
/// vendor's window, read or unknown) and `series` (each vendor's week, for the forecast plot).
pub(super) fn outlook_with(keep: &Path, rate_limits: &Value, account: &Value, now: f64) -> Value {
    outlook_with_for(keep, rate_limits, account, now, Provider::Claude)
}

/// A second refresh in the same minute uses the same forecast inputs. Keep a single result for
/// this thread, and still read capacity and the history stamp on every refresh.
#[derive(PartialEq)]
struct OutlookKey {
    keep: PathBuf,
    history: Option<super::gate::Stamp>,
    rates: Value,
    account: Value,
    now: f64,
    viewer: Provider,
    capacity: crate::bridge::capacity::Capacity,
}

thread_local! {
    static OUTLOOK: std::cell::RefCell<Option<(OutlookKey, Value)>> = const {
        std::cell::RefCell::new(None)
    };
}
#[cfg(test)]
thread_local! {
    pub(super) static OUTLOOK_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn outlook_with_for(
    keep: &Path,
    rate_limits: &Value,
    account: &Value,
    now: f64,
    viewer: Provider,
) -> Value {
    let key = OutlookKey {
        keep: keep.to_owned(),
        history: super::gate::Stamp::of(&keep.join(FILE)),
        rates: rate_limits.clone(),
        account: account.clone(),
        now,
        viewer,
        capacity: crate::bridge::capacity::read(None, keep, now),
    };
    OUTLOOK.with_borrow_mut(|kept| {
        if let Some((_, value)) = kept.as_ref().filter(|(old, _)| *old == key) {
            return value.clone();
        }
        let value = build_outlook(keep, rate_limits, account, now, viewer, &key.capacity);
        *kept = Some((key, value.clone()));
        value
    })
}

fn build_outlook(
    keep: &Path,
    rate_limits: &Value,
    account: &Value,
    now: f64,
    viewer: Provider,
    capacity: &crate::bridge::capacity::Capacity,
) -> Value {
    #[cfg(test)]
    OUTLOOK_BUILDS.set(OUTLOOK_BUILDS.get() + 1);
    let rows = history(keep, now);
    let mut windows = vec![];
    for (code, kind, len) in WINDOWS {
        let window = &rate_limits[kind];
        let (Some(used), Some(resets)) = (
            window["used_percentage"]
                .as_f64()
                .filter(|n| n.is_finite() && *n >= 0.),
            window["resets_at"].as_f64().filter(|n| n.is_finite()),
        ) else {
            continue;
        };
        let name = if code == "5H" { "5 Hour" } else { "Weekly" };
        windows.extend(Row::of(&rows, kind, code, name, len, used, resets, now));
    }
    let mut quota = serde_json::Map::new();
    for r in &windows {
        if let Some(e) = r.estimate {
            let (text, out) = caption(&e, now);
            quota.insert(
                r.code.clone(),
                json!({"text": text::one_line(&text, 40), "out": out}),
            );
        }
    }
    let vendors = super::vendor_meter::meters(&rows, account, now);
    let read: Vec<Row> = vendors.iter().filter_map(|m| m.row.clone()).collect();
    let head = headline_for(&windows, &read, now, viewer);
    let multi_head = super::forecast_head::with_claude_models(
        super::forecast_head::build(&windows, &vendors, now),
        capacity,
    );
    json!({
        "headline": head.map(|(text, sev)| json!({"text": text, "sev": sev})),
        "head": multi_head,
        "windows": windows.iter().map(|r| r.json(now)).collect::<Vec<_>>(),
        "quota": quota,
        "vendors": vendors.iter().map(|m| m.json(now)).collect::<Vec<_>>(),
        "series": super::vendor_meter::series(&rows, &windows, &vendors),
    })
}
