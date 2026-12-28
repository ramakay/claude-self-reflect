//! What CSR cost in the plan's week and what you took up: pane.py's `plan_of`, `narrative_week`,
//! `week_value` and `Spend`, behind the info page's "What CSR cost you this week" facts.
use super::{array, db::Db, masthead, num, paths::Paths, private, pyfmt, string};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub const WEEK: f64 = 604800.;
const BOUND_MODEL: &str = "opus-5-5";
const SCAN_LIST_EVERY: f64 = 60.;
// The weekly spend cache is reconstructible. Keep its checkpoint traffic
// bounded across panes while continuing to update their in-memory totals.
const SPEND_EVERY: f64 = 120.;
const SCAN_LINES: usize = 256;
const SPEND_FILE: &str = "spend.json";

/// The window the value line counts in: `{mode, start, used}`. A subscription's status line
/// carries `rate_limits.seven_day` (the session's own, else the account's newest): mode `plan`,
/// the week that resets at its `resets_at`. With none, mode `api`: the last seven days.
pub fn plan_of(fields: &Value, limits: &Value, now: f64) -> Value {
    for source in [&fields["rate_limits"], limits] {
        let week = &source["seven_day"];
        let Some(mut resets) = week
            .is_object()
            .then(|| masthead::seconds_of(&week["resets_at"]))
            .flatten()
        else {
            continue;
        };
        let mut used = masthead::percent_of(&week["used_percentage"]);
        if resets <= now {
            resets += WEEK * (1. + ((now - resets) / WEEK).floor());
            used = None;
        }
        return json!({"mode": "plan", "start": now.min(resets - WEEK), "used": used});
    }
    json!({"mode": "api", "start": now - WEEK, "used": null})
}

/// US$ at list price for one request's counts; None when the model has no price.
pub fn cost_of(model: &str, counts: [i64; 5]) -> Option<f64> {
    crate::journal::composer::list_cost(model, counts)
}

/// (input, output, cache read, cache write, of it kept an hour) from a usage in the API's spelling.
pub fn usage_counts(usage: &Value) -> [i64; 5] {
    let count = |v: &Value| -> i64 {
        if v.is_number() {
            (v.as_f64().unwrap_or(0.) as i64).max(0)
        } else {
            0
        }
    };
    [
        count(&usage["input_tokens"]),
        count(&usage["output_tokens"]),
        count(&usage["cache_read_input_tokens"]),
        count(&usage["cache_creation_input_tokens"]),
        count(&usage["cache_creation"]["ephemeral_1h_input_tokens"]),
    ]
}

/// csr-engine's own model calls since `start`, from `narrative_usage`: `{calls, tokens, usd,
/// unpriced}`. `{}` when the table cannot be read, as pane.py's fail_open left it.
pub fn narrative_week(db: &Db, start: f64) -> Value {
    let since = chrono::DateTime::from_timestamp(start as i64, 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_default();
    let Ok(rows) = db.try_query(
        "select model, count(*), sum(input_tokens), sum(output_tokens), sum(cache_read_tokens), \
         sum(cache_creation_tokens) from narrative_usage where ts >= ? group by model",
        &[json!(since)],
    ) else {
        return json!({});
    };
    let (mut calls, mut tokens, mut usd) = (0, 0, 0.);
    let mut unpriced = vec![];
    for row in rows {
        let model = string(&row[0]);
        let counts = [2, 3, 4, 5].map(|i| num(&row[i]) as i64);
        if model.to_lowercase().contains("haiku") {
            calls += num(&row[1]) as i64;
            tokens += counts.iter().sum::<i64>();
        }
        let cost = if counts.iter().any(|n| *n != 0) {
            crate::journal::composer::list_cost_summed(
                model,
                [counts[0], counts[1], counts[2], counts[3], 0],
            )
        } else {
            Some(0.)
        };
        match cost {
            Some(c) => usd += c,
            None => unpriced.push(model.to_owned()),
        }
    }
    json!({
        "calls": calls,
        "tokens": tokens,
        "usd": if unpriced.is_empty() { json!(usd) } else { Value::Null },
        "unpriced": unpriced,
    })
}

/// Each line of a JSONL log that is an object; a missing log, or a line that is not one, gives
/// nothing.
pub fn log_lines(path: &Path) -> Vec<Value> {
    std::fs::read(path)
        .map(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(Value::is_object)
                .collect()
        })
        .unwrap_or_default()
}
fn dream_logs(paths: &Paths) -> Vec<PathBuf> {
    let one = paths.keep.join("dreams.jsonl");
    let former = paths
        .home
        .join(".claude-self-reflect/csr-shifts/dreams.jsonl");
    if one == former {
        vec![one]
    } else {
        vec![one, former]
    }
}
fn float_of(v: &Value) -> Option<f64> {
    match v {
        Value::Null => Some(0.),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}
fn since(at: Option<f64>, start: f64) -> bool {
    at.is_some_and(|at| at >= start)
}
/// One `look` or `dream` line of a dreamer log, as the value line counts it.
struct DreamerLine {
    at: Option<f64>,
    called: bool,
    tokens: i64,
    cost: (Option<f64>, bool),
}
/// What the value line reads of one dreamer log: its `look` and `dream` lines in order, and each
/// `answer` with an id as (when, the id as JSON, the answer).
#[derive(Default)]
struct DreamerLog {
    first: Option<f64>,
    lines: Vec<DreamerLine>,
    answers: Vec<(Option<f64>, String, String)>,
    /// Every look and dream (Neon's too) and each finished compaction, trimmed to what the usage
    /// tap-through counts (csr_use.rs), from the same one parse: when, and the line as JSON text
    /// without the fields it does not have. As parsed values these took 40 MB of a pane after
    /// 18,000 looks, nearly all of them older than any window that is counted.
    uses: Vec<(f64, Box<str>)>,
}
impl DreamerLog {
    fn keep_use(&mut self, at: Option<f64>, mut line: Value) {
        // A line without a time is in no window.
        let (Some(at), Some(fields)) = (at, line.as_object_mut()) else {
            return;
        };
        fields.retain(|_, field| !field.is_null());
        self.uses.push((at, line.to_string().into()));
    }
}
/// The trimmed look, dream and compaction lines of the dreamer logs since `start` (csr_use.rs).
pub(super) fn use_lines(paths: &Paths, start: f64) -> (Vec<Value>, Option<f64>) {
    let mut rows = Vec::new();
    let mut first = None;
    for (i, path) in dream_logs(paths).into_iter().enumerate() {
        let log = dreamer_log(&path);
        // The retired log contributes observations. Only the active log establishes coverage.
        if i == 0 {
            first = log.first;
        }
        let lines = log.uses.iter().filter(|(at, _)| *at >= start);
        rows.extend(lines.filter_map(|(at, line)| {
            let mut line: Value = sonic_rs::from_str(line).ok()?;
            line["at"] = json!(at);
            Some(line)
        }));
    }
    (rows, first)
}

/// The vendor pane writes a dream as a copy of its completed look. The Claude relay's
/// dream is the only terminal row for a successful offer, and carries the schedule.
fn usage_carrier(row: &Value) -> bool {
    super::dreams::is_completed_look(row)
        || (row["kind"] == "dream"
            && (row["every"].is_number()
                || row["reader"].is_null()
                || matches!(string(&row["reader"]), "claude" | "host")))
}
/// The log as read so far (`memo::grown`): it is megabytes, and every session writes to it.
fn dreamer_log(path: &Path) -> std::rc::Rc<DreamerLog> {
    super::memo::grown(path, "week value", |log: &mut DreamerLog, line| {
        let line = String::from_utf8_lossy(line);
        if let Ok(r @ Value::Object(_)) = serde_json::from_str::<Value>(&line) {
            log.take(&r);
        }
    })
}
impl DreamerLog {
    fn take(&mut self, r: &Value) {
        let kind = string(&r["kind"]);
        let at = float_of(&r["at"]).filter(|at| at.is_finite() && *at > 0.);
        if let Some(at) = at.filter(|_| {
            matches!(
                kind,
                "look" | "looking" | "dream" | "batch" | "answer" | "compact"
            )
        }) {
            self.first = Some(self.first.map_or(at, |first| first.min(at)));
        }
        let carries_usage = usage_carrier(r);
        if carries_usage || kind == "dream" || (kind == "compact" && r["event"] == "compact") {
            let line = json!({
                "kind": r["kind"], "reader": r["reader"], "id": r["id"],
                "usage": r["usage"], "dreamer_usage": r["dreamer_usage"], "tokens": r["tokens"],
                "dreamer": r["dreamer"], "carries_usage": carries_usage,
                "outcome": r["outcome"], "by": r["by"], "ctx_before": r["ctx_before"],
            });
            self.keep_use(at, line);
        } else if kind == "batch" {
            for dream in array(&r["dreams"]).iter().filter(|d| d["id"].is_string()) {
                let own = |key| dream.get(key).filter(|v| !v.is_null()).unwrap_or(&r[key]);
                let line = json!({
                    "kind": "dream", "id": dream["id"], "reader": own("reader"),
                    "carries_usage": false,
                });
                self.keep_use(float_of(own("at")), line);
            }
        }
        // The weekly value line retains its own accounting rules.
        match kind {
            "look" | "dream"
                if !super::neon::routing::Lane::parse(string(&r["reader"]))
                    .is_some_and(super::neon::routing::Lane::is_remote) =>
            {
                self.lines.push(DreamerLine {
                    at: float_of(&r["at"]),
                    called: called_model(r),
                    tokens: look_tokens(r),
                    cost: look_cost(r),
                })
            }
            "look" | "dream" if r["dreamer"] == "claude" => self.lines.push(DreamerLine {
                at: float_of(&r["at"]),
                called: true,
                tokens: r["dreamer_tokens"].as_i64().unwrap_or_default(),
                cost: (
                    r["dreamer_usage"].as_object().and_then(|_| {
                        cost_of(
                            string(&r["dreamer_model"]),
                            usage_counts(&r["dreamer_usage"]),
                        )
                    }),
                    false,
                ),
            }),
            "answer" if r["answer"] == super::dreams::UNDONE => {
                let id = r["id"].to_string();
                let taken = (self.answers.iter())
                    .rposition(|a| a.1 == id && super::dreams::takes_back(r, &a.2));
                if let Some(i) = taken {
                    self.answers.remove(i);
                }
            }
            "answer" if super::truthy(&r["id"]) => self.answers.push((
                float_of(&r["at"]),
                r["id"].to_string(),
                string(&r["answer"]).to_owned(),
            )),
            _ => (),
        }
    }
}
pub(super) fn look_tokens(record: &Value) -> i64 {
    match &record["tokens"] {
        Value::Number(n) => (n.as_f64().unwrap_or(0.) as i64).max(0),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0).max(0),
        _ => 0,
    }
}
fn called_model(record: &Value) -> bool {
    record["usage"].is_object() || look_tokens(record) > 0
}
fn look_cost(record: &Value) -> (Option<f64>, bool) {
    if record["usage"].is_object() {
        return (
            cost_of(string(&record["model"]), usage_counts(&record["usage"])),
            false,
        );
    }
    let tokens = look_tokens(record);
    if tokens > 0 {
        let price = crate::journal::composer::model_price(BOUND_MODEL).map_or(0., |p| p.0);
        (Some(tokens as f64 * price / 1e6), true)
    } else {
        (Some(0.), false)
    }
}
fn looks_cost(lines: &[&DreamerLine]) -> (Option<f64>, bool) {
    let (mut total, mut bound) = (0., false);
    for line in lines {
        match line.cost {
            (Some(cost), upper) => {
                total += cost;
                bound |= upper;
            }
            (None, _) => return (None, false),
        }
    }
    (Some(total), bound)
}
/// The dreams you took up since `start` (helpful, or handed to Claude), each once. One you said no
/// to after is not counted.
fn dreams_taken(logs: &[std::rc::Rc<DreamerLog>], start: f64) -> usize {
    let answers = || logs.iter().flat_map(|log| &log.answers);
    let rejected: BTreeSet<&str> = answers()
        .filter(|a| a.2 == "rejected")
        .map(|a| a.1.as_str())
        .collect();
    answers()
        .filter(|a| super::dreams::ADOPTED.contains(&a.2.as_str()) && since(a.0, start))
        .map(|a| a.1.as_str())
        .collect::<BTreeSet<_>>()
        .difference(&rejected)
        .count()
}
/// The Lost and found threads whose ask you typed into Claude's prompt since `start`, each once.
fn threads_taken(paths: &Paths, start: f64) -> usize {
    let sent = super::memo::parsed(&paths.keep.join("lost-found.jsonl"), "sent", |path| {
        log_lines(path)
            .iter()
            .filter(|r| r["answer"] == "sent" && super::truthy(&r["key"]))
            .map(|r| (float_of(&r["at"]), r["key"].to_string()))
            .collect::<Vec<_>>()
    });
    sent.iter()
        .filter(|(at, _)| since(*at, start))
        .map(|(_, key)| key)
        .collect::<BTreeSet<_>>()
        .len()
}
/// The items liked since `start` and still liked: the last line per key wins, an expand is no like.
fn likes_since(paths: &Paths, start: f64) -> usize {
    let last = super::memo::parsed(&paths.keep.join("likes.jsonl"), "likes", |path| {
        let mut last: BTreeMap<String, (bool, f64)> = BTreeMap::new();
        for r in log_lines(path) {
            let signal = r.get("signal").map_or("explicit_like", |v| string(v));
            if let (Some(key), "explicit_like") = (r["key"].as_str(), signal) {
                if let Some(at) = float_of(&r["at"]) {
                    last.insert(key.to_owned(), (super::truthy(&r["liked"]), at));
                }
            }
        }
        last
    });
    last.values()
        .filter(|(liked, at)| *liked && *at >= start)
        .count()
}
/// The share of the weekly limit CSR used, in points of the plan's meter.
fn plan_share(used: f64, csr: f64, local: f64, narrative: f64, looks: f64) -> Option<f64> {
    let seen = local + narrative + looks;
    (seen > 0.).then_some(used * csr / seen)
}
fn week_figure(plan: &Value, narrative: &Value, lines: &[&DreamerLine], spend: &Value) -> Value {
    let (looks, bound) = looks_cost(lines);
    let (Some(looks), Some(narrative_usd)) = (looks, narrative["usd"].as_f64()) else {
        return Value::Null;
    };
    let usd = narrative_usd + looks;
    let share = (plan["mode"] == "plan"
        && !plan["used"].is_null()
        && num(&spend["messages"]) != 0.
        && array(&spend["unpriced"]).is_empty()
        && usd > 0.)
        .then(|| {
            plan_share(
                num(&plan["used"]),
                usd,
                num(&spend["usd"]),
                narrative_usd,
                looks,
            )
        })
        .flatten();
    json!({"usd": usd, "bound": bound, "share": share})
}
/// What the value line counts, all in the plan's one window: `{mode, calls, looks, tokens, dreams,
/// threads, likes, figure}`.
pub fn week_value(paths: &Paths, plan: &Value, narrative: &Value, spend: &Value) -> Value {
    let start = num(&plan["start"]);
    let logs: Vec<_> = dream_logs(paths)
        .iter()
        .map(PathBuf::as_path)
        .map(dreamer_log)
        .collect();
    let lines: Vec<&DreamerLine> = logs
        .iter()
        .flat_map(|log| &log.lines)
        .filter(|line| since(line.at, start))
        .collect();
    json!({
        "mode": plan["mode"],
        "calls": num(&narrative["calls"]) as i64,
        "looks": lines.iter().filter(|line| line.called).count(),
        "tokens": num(&narrative["tokens"]) as i64 + lines.iter().map(|l| l.tokens).sum::<i64>(),
        "dreams": dreams_taken(&logs, start),
        "threads": threads_taken(paths, start),
        "likes": likes_since(paths, start),
        "figure": week_figure(plan, narrative, &lines, spend),
    })
}
/// How long the narrative's week query is kept.
pub const WEEK_EVERY: f64 = 60.;
/// Account cost reads for the value line: the plan's week, what CSR cost in it, and the counts of
/// what you took. The narrative's query is kept `WEEK_EVERY`; the spend steps on its own clock.
pub fn week_data(
    (paths, db, persist): (&Paths, Option<&Db>, bool),
    (narrative_kept, spend_kept): (&mut Option<(Value, f64, Value)>, &mut Option<Spend>),
    data: &mut Value,
    now: f64,
) {
    let plan = plan_of(&data["claude_fields"], &data["limits"], now);
    // Codex's weekly reading joins the usage history, for its pace and the forecast plot.
    if persist {
        super::vendor_meter::record_codex(&paths.keep, &data["codex"]["week"]);
    }
    let week = if plan["mode"] == "plan" {
        plan["start"].clone()
    } else {
        plan["mode"].clone()
    };
    let stale = narrative_kept
        .as_ref()
        .is_none_or(|(key, at, _)| *key != week || now - at >= WEEK_EVERY);
    if stale {
        let narrative = db
            .map(|db| narrative_week(db, num(&plan["start"])))
            .unwrap_or_else(|| json!({}));
        *narrative_kept = Some((week, now, narrative));
    }
    let narrative = narrative_kept.as_ref().map_or(json!({}), |n| n.2.clone());
    let mut spent = Value::Null;
    if plan["mode"] == "plan" {
        let start = num(&plan["start"]);
        let spend = spend_kept.get_or_insert_with(|| Spend::new(paths, persist));
        let budget = if persist { 0.1 } else { 30. };
        spend.step(start, now, Duration::from_secs_f64(budget));
        if spend.ready && spend.start() == Some(start) {
            spent = spend.total();
        }
    } else {
        // Only a plan's week is added up, and only a frame in plan mode steps the spend: left
        // in place, its listing deadline would stay in the past and its unfinished work
        // would keep the pane busy for good.
        *spend_kept = None;
    }
    let starts = super::csr_use::Starts::of(data, now);
    data["value"] = week_value(paths, &plan, &narrative, &spent);
    data["value"]["uses"] = super::csr_use::gather(paths, db, starts, now, persist);
    data["plan"] = plan;
    data["narrative"] = narrative;
    data["spend"] = spent;
}

pub fn plural(n: i64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}
pub fn money_text(usd: Option<f64>, bound: bool) -> String {
    let Some(usd) = usd.filter(|u| *u > 0.) else {
        return String::new();
    };
    if bound {
        let cents = ((usd * 100. * 1e6).round_ties_even() / 1e6).ceil();
        return if cents >= 100. {
            format!("≤${}", pyfmt::fixed(cents / 100., 2))
        } else {
            format!("≤{}¢", cents as i64)
        };
    }
    let cents = pyfmt::round(usd * 100.);
    if cents >= 100. {
        format!("${}", pyfmt::fixed(usd, 2))
    } else if cents < 1. {
        "<1¢".into()
    } else {
        format!("{}¢", cents as i64)
    }
}
pub fn share_text(percent: Option<f64>, bound: bool) -> String {
    let Some(percent) = percent.filter(|p| *p > 0.) else {
        return String::new();
    };
    let mark = if bound { "≤" } else { "≈" };
    let digits = if percent >= 1. {
        1
    } else {
        -(libm::log10(percent).floor() as i32)
    };
    let scale = 10f64.powi(digits);
    let shown = if bound {
        ((percent * scale * 1e6).round_ties_even() / 1e6).ceil()
    } else {
        pyfmt::round(percent * scale)
    } / scale;
    if shown >= 1. {
        return format!("{mark}{}%", pyfmt::fixed(shown, 1));
    }
    let digits = -((libm::log10(shown) + 1e-9).floor() as i32);
    format!("{mark}{}%", pyfmt::fixed(shown, digits.max(0) as usize))
}

/// Presentation of the existing weekly figure; no accounting or extra reads happen here.
#[derive(Clone, Debug)]
pub struct InstrumentCost {
    pub usd: Option<f64>,
    pub share: Option<f64>,
    pub bound: bool,
    pub calls: i64,
    /// What Self-Reflect used, by role and vendor (csr_use.rs `gather`): the row's tap-through.
    pub uses: Value,
}
impl InstrumentCost {
    pub fn from_week(week: &Value) -> Self {
        let figure = &week["figure"];
        let usd = figure["usd"].as_f64().filter(|n| n.is_finite() && *n >= 0.);
        Self {
            usd,
            share: if usd == Some(0.) {
                Some(0.)
            } else {
                usd.and_then(|_| figure["share"].as_f64())
                    .filter(|n| n.is_finite() && *n >= 0.)
            },
            bound: figure["bound"] == true,
            calls: (num(&week["calls"]) + num(&week["looks"])) as i64,
            uses: week["uses"].clone(),
        }
    }
    pub fn share_label(&self) -> String {
        match self.share {
            None => "—".into(),
            Some(0.) => "0".into(),
            Some(n) => share_text(Some(n), self.bound)
                .trim_start_matches('≈')
                .trim_end_matches('%')
                .into(),
        }
    }
    /// The share as a percent of Claude's week, never "pts": "≈0.003%" ("≤…" a bound), "0%",
    /// or "—" when it cannot be said.
    pub fn week_label(&self) -> String {
        match self.share {
            None => "—".into(),
            Some(0.) => "0%".into(),
            Some(n) => share_text(Some(n), self.bound),
        }
    }
    pub fn money_line(&self) -> String {
        match self.usd {
            None => "CSR —".into(),
            Some(0.) => "$0 this week".into(),
            usd => format!("{} this week", money_text(usd, self.bound)),
        }
    }
    pub fn api_line(&self) -> String {
        let cost = if self.usd == Some(0.) {
            "CSR 0".into()
        } else {
            self.money_line()
        };
        format!("{cost} · {}", plural(self.calls, "call"))
    }
    /// Fractions of the same full meter as the quota; never exaggerate a tiny share.
    pub fn segment(&self, used: f64) -> Option<(f32, f32)> {
        self.share
            .filter(|share| *share > 0.)
            .map(|share| (0., (share.min(used.max(0.)) / 100.).clamp(0., 1.) as f32))
    }
}
/// What CSR cost, the figure alone: `≈0.04%` of the weekly limit on a subscription, `$1.69` at list
/// price with an API key; empty when it cannot be said.
pub fn fuel_text(v: &Value) -> String {
    let figure = &v["figure"];
    if v["mode"] == "plan" {
        share_text(figure["share"].as_f64(), figure["bound"] == true)
    } else {
        money_text(figure["usd"].as_f64(), figure["bound"] == true)
    }
}
/// What CSR cost, as the plan counts it.
pub fn cost_piece(v: &Value) -> String {
    let said = fuel_text(v);
    if said.is_empty() {
        String::new()
    } else if v["mode"] == "plan" {
        format!("{said} of your weekly limit")
    } else {
        format!("{said} at list price")
    }
}

/// What this machine's sessions spent in the plan's week, from Claude Code's own transcripts, read
/// a little at a time and kept in `spend.json` so a restarted pane goes on from where it stopped.
pub struct Spend {
    path: PathBuf,
    projects: PathBuf,
    persist: bool,
    start: Option<f64>,
    since: String,
    files: BTreeMap<String, Entry>,
    queue: Vec<String>,
    listed: Option<f64>,
    saved: f64,
    dirty: bool,
    pub ready: bool,
    sums: Option<Value>,
}
#[derive(Default)]
struct Entry {
    inode: u64,
    offset: u64,
    msgs: BTreeMap<String, (Value, [i64; 5])>,
}
impl Spend {
    pub fn new(paths: &Paths, persist: bool) -> Self {
        Self {
            path: paths.keep.join(SPEND_FILE),
            projects: paths.projects.clone(),
            persist,
            start: None,
            since: String::new(),
            files: BTreeMap::new(),
            queue: vec![],
            listed: None,
            saved: 0.,
            dirty: false,
            ready: false,
            sums: None,
        }
    }
    pub fn start(&self) -> Option<f64> {
        self.start
    }
    fn begin(&mut self, start: f64) {
        self.start = Some(start);
        self.files.clear();
        self.queue.clear();
        self.listed = None;
        self.ready = false;
        self.sums = None;
        self.since = chrono::DateTime::from_timestamp(start as i64, 0)
            .map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string())
            .unwrap_or_default();
        let kept = super::paths::read_json(&self.path);
        if kept["start"].as_f64() == Some(start) {
            for (path, entry) in kept["files"].as_object().into_iter().flatten() {
                if let Some(msgs) = entry["msgs"].as_object() {
                    self.files.insert(
                        path.clone(),
                        Entry {
                            inode: entry["inode"].as_u64().unwrap_or(0),
                            offset: entry["offset"].as_u64().unwrap_or(0),
                            msgs: msgs
                                .iter()
                                .filter_map(|(key, row)| {
                                    let row = row.as_array()?;
                                    let mut counts = [0i64; 5];
                                    for (i, count) in counts.iter_mut().enumerate() {
                                        *count = row.get(i + 1)?.as_i64()?;
                                    }
                                    Some((key.clone(), (row[0].clone(), counts)))
                                })
                                .collect(),
                        },
                    );
                }
            }
        }
    }
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                Self::walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "jsonl") {
                out.push(path);
            }
        }
    }
    /// The transcripts written since the week began, each queued while there is more of it to read.
    fn list(&mut self) {
        self.queue.clear();
        let start = self.start.unwrap_or(0.);
        let mut found = vec![];
        Self::walk(&self.projects, &mut found);
        for path in found {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let modified = meta.mtime() as f64 + meta.mtime_nsec() as f64 / 1e9;
            if modified < start {
                continue;
            }
            let key = path.to_string_lossy().into_owned();
            let stale = self
                .files
                .get(&key)
                .is_none_or(|e| e.inode != meta.ino() || meta.len() < e.offset);
            if stale {
                self.files.insert(
                    key.clone(),
                    Entry {
                        inode: meta.ino(),
                        ..Entry::default()
                    },
                );
                self.sums = None;
                self.dirty = true;
            }
            if meta.len() > self.files[&key].offset {
                self.queue.push(key);
            }
        }
    }
    /// One transcript line: kept when it is an assistant message of this week.
    fn take(since: &str, entry: &mut Entry, line: &[u8]) -> bool {
        const STAMP: &[u8] = b"\"timestamp\":\"";
        if !line.windows(11).any(|w| w == b"\"assistant\"") {
            return false;
        }
        if let Some(at) = line.windows(STAMP.len()).rposition(|w| w == STAMP) {
            let from = at + STAMP.len();
            if let Some(stamp) = line.get(from..from + 19) {
                if String::from_utf8_lossy(stamp).as_ref() < since {
                    return false;
                }
            }
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else {
            return false;
        };
        let message = &record["message"];
        if record["type"] != "assistant"
            || !message.is_object()
            || !message["usage"].is_object()
            || message["model"] == "<synthetic>"
            || string(&record["timestamp"]) < since
        {
            return false;
        }
        let py = |v: &Value| match v {
            Value::Null => "None".to_owned(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let key = format!("{}|{}", py(&message["id"]), py(&record["requestId"]));
        let counts = usage_counts(&message["usage"]);
        let merged = match entry.msgs.get(&key) {
            Some((_, old)) => std::array::from_fn(|i| old[i].max(counts[i])),
            None => counts,
        };
        entry.msgs.insert(key, (message["model"].clone(), merged));
        true
    }
    /// Read one transcript on from its place until its end or the budget's; true at its end. A
    /// last line still being written (no newline yet) waits for the next read.
    fn read(&mut self, path: &str, began: Instant, budget: Duration) -> bool {
        let since = self.since.clone();
        let Some(entry) = self.files.get_mut(path) else {
            return true;
        };
        let Ok(mut file) = std::fs::File::open(path) else {
            return true;
        };
        if file.seek(SeekFrom::Start(entry.offset)).is_err() {
            return true;
        }
        let mut reader = std::io::BufReader::new(file);
        let mut line = vec![];
        let mut changed = false;
        let mut k = 0;
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if !line.ends_with(b"\n") {
                self.sums = self.sums.take().filter(|_| !changed);
                self.dirty |= changed;
                return true;
            }
            entry.offset += line.len() as u64;
            changed |= Self::take(&since, entry, &line);
            k += 1;
            if k % SCAN_LINES == 0 && began.elapsed() >= budget {
                if changed {
                    self.sums = None;
                    self.dirty = true;
                }
                return false;
            }
        }
        if changed {
            self.sums = None;
        }
        self.dirty = true;
        true
    }
    /// Read on for at most `budget`; true once every transcript has been read to its end.
    /// When the transcripts are listed again: a new file, or a long-quiet one written to, is only
    /// found then, and nothing in the pane's gate sees them.
    pub fn next_listing(&self) -> Option<f64> {
        self.listed.map(|at| at + SCAN_LIST_EVERY)
    }
    pub fn step(&mut self, start: f64, now: f64, budget: Duration) -> bool {
        let began = Instant::now();
        if self.start != Some(start) {
            self.begin(start);
        }
        if self.listed.is_none_or(|at| now - at >= SCAN_LIST_EVERY) {
            self.list();
            self.listed = Some(now);
        }
        while let Some(path) = self.queue.first().cloned() {
            if began.elapsed() >= budget {
                break;
            }
            if self.read(&path, began, budget) {
                self.queue.remove(0);
            }
        }
        let caught = !self.ready && self.queue.is_empty();
        self.ready = self.ready || self.queue.is_empty();
        self.save(now, caught);
        self.ready
    }
    fn save(&mut self, now: f64, force: bool) {
        if !self.persist || !self.dirty || (!force && now - self.saved < SPEND_EVERY) {
            return;
        }
        let root = self.path.parent().unwrap_or(Path::new("/"));
        let Ok(lock) = private::open_private(&self.path.with_extension("lock"), true, root) else {
            return;
        };
        if fs2::FileExt::try_lock_exclusive(&lock).is_err() {
            return;
        }
        // All panes share the checkpoint. A recently saved cache is enough
        // even for a pane that just caught up; its fresh totals stay in memory.
        if let Some(age) = std::fs::metadata(&self.path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|at| at.elapsed().ok())
            .filter(|age| age.as_secs_f64() < SPEND_EVERY)
        {
            self.saved = now - age.as_secs_f64();
            return;
        }
        let files: serde_json::Map<String, Value> = self
            .files
            .iter()
            .map(|(path, e)| {
                let msgs: serde_json::Map<String, Value> = e
                    .msgs
                    .iter()
                    .map(|(key, (model, c))| {
                        (key.clone(), json!([model, c[0], c[1], c[2], c[3], c[4]]))
                    })
                    .collect();
                (
                    path.clone(),
                    json!({"inode": e.inode, "offset": e.offset, "msgs": msgs}),
                )
            })
            .collect();
        let body = json!({"start": self.start, "files": files}).to_string();
        if private::write_atomic(&self.path, &body, root).is_ok() {
            self.saved = now;
            self.dirty = false;
        }
    }
    /// `{usd, messages, unpriced}`: the week's spend so far, each message once across every file.
    pub fn total(&mut self) -> Value {
        if self.sums.is_none() {
            let mut merged: BTreeMap<&String, (Value, [i64; 5])> = BTreeMap::new();
            for entry in self.files.values() {
                for (key, (model, counts)) in &entry.msgs {
                    merged
                        .entry(key)
                        .and_modify(|old| {
                            *old = (
                                model.clone(),
                                std::array::from_fn(|i| old.1[i].max(counts[i])),
                            )
                        })
                        .or_insert((model.clone(), *counts));
                }
            }
            let (mut usd, mut unpriced) = (0., BTreeSet::new());
            for (model, counts) in merged.values() {
                let name = match model {
                    Value::Null => "None",
                    other => other.as_str().unwrap_or(""),
                };
                match cost_of(name, *counts) {
                    Some(cost) => usd += cost,
                    None => {
                        unpriced.insert(name.to_owned());
                    }
                }
            }
            self.sums = Some(json!({
                "usd": usd,
                "messages": merged.len(),
                "unpriced": unpriced,
            }));
        }
        self.sums.clone().unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod week_tests {
    use super::*;

    #[test]
    fn spend_checkpoint_is_throttled_across_panes() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().into());
        let mut first = Spend::new(&paths, true);
        first.start = Some(1.);
        first.dirty = true;
        first.save(1000., true);
        assert!(!first.dirty);
        let before = std::fs::metadata(&first.path).unwrap().ino();
        let mut second = Spend::new(&paths, true);
        second.start = Some(2.);
        second.dirty = true;
        second.save(1001., true);
        assert!(second.dirty);
        assert_eq!(std::fs::metadata(&first.path).unwrap().ino(), before);
        std::fs::File::open(&first.path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(121))
            .unwrap();
        second.save(1122., false);
        assert!(!second.dirty);
        assert_eq!(super::super::paths::read_json(&first.path)["start"], 2.);
    }

    /// The kept parses (`memo`) count what the logs say now: each write shows at the next read.
    #[test]
    fn the_week_counts_follow_every_write_to_the_logs() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().into());
        std::fs::create_dir_all(&paths.keep).unwrap();
        let plan = json!({"mode": "plan", "start": 100., "used": null});
        let week = || week_value(&paths, &plan, &json!({"usd": 0.}), &Value::Null);
        let append = |file: &str, line: &str| {
            let path = paths.keep.join(file);
            let mut text = std::fs::read_to_string(&path).unwrap_or_default();
            text.push_str(line);
            text.push('\n');
            std::fs::write(path, text).unwrap();
        };
        let count = |what: &str| week()[what].as_i64().unwrap();
        assert_eq!((count("looks"), count("dreams")), (0, 0));
        let (dreams, likes, lost) = ("dreams.jsonl", "likes.jsonl", "lost-found.jsonl");
        append(dreams, r#"{"kind":"look","at":50,"tokens":9}"#);
        append(dreams, r#"{"kind":"look","at":150,"tokens":7}"#);
        assert_eq!((count("looks"), count("tokens")), (1, 7));
        let answer = |said: &str, at: u32| {
            append(
                dreams,
                &format!(r#"{{"kind":"answer","id":"a","answer":"{said}","at":{at}}}"#),
            )
        };
        answer("helpful", 160);
        assert_eq!(count("dreams"), 1);
        let undo = super::super::dreams::undo_row("a", "helpful", 161.).to_string();
        append(dreams, &undo);
        assert_eq!(count("dreams"), 0, "taken back in the panel");
        answer("helpful", 162);
        assert_eq!(count("dreams"), 1);
        answer("rejected", 1);
        assert_eq!(count("dreams"), 0, "a no said after takes it back");
        append(likes, r#"{"key":"k","liked":true,"at":200}"#);
        assert_eq!(count("likes"), 1);
        append(likes, r#"{"key":"k","liked":false,"at":201}"#);
        assert_eq!(count("likes"), 0, "the last line per key wins");
        append(lost, r#"{"key":"t","answer":"sent","at":300}"#);
        append(lost, r#"{"key":"t","answer":"sent","at":301}"#);
        assert_eq!(count("threads"), 1, "each thread once");
        std::fs::remove_file(paths.keep.join("dreams.jsonl")).unwrap();
        assert_eq!((count("looks"), count("dreams")), (0, 0));
    }
}
