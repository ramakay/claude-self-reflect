//! What Self-Reflect used, by role and by vendor: the usage page's tap-through (10.1.3 T3.5).
//!
//! A tap on the "Self-Reflect this session" row opens it as a sectioned popup (the renderer that
//! "What CSR told Claude" uses). Its rows, primary roles first:
//!
//! - **Dreamer**: Claude's looks and Neon's on Gemini, from `dreams.jsonl` `usage` (measured).
//! - **Pane runner**: draws on this Mac and starts no model (measured: B1 inventory row 21).
//! - **Narratives**: `claude -p` story and briefing calls, `narrative_usage` (measured).
//! - **Compactions CSR started**: `dreams.jsonl` `kind:"compact"`; the summarizer's own request
//!   since the compactor keeps it (`usage`), "not recorded" before.
//! - **Injections**: SessionStart recaps and prompt-time memory, bytes from `hook-timing.log`,
//!   tokens estimated at 4 bytes a token.
//! - **Lookups**: memories `retrieval_events` returned, by phase (counts measured, sizes not
//!   recorded).
//! - **Routed by CSR**: bridge runs per lane and vendor, from each run's own log: the user's work,
//!   apart from CSR's overhead.
//!
//! Every number says M (measured), E (estimated, with its basis), or "not recorded": never 0 for
//! something nobody counted. Each vendor is counted in its own window; nothing is summed across
//! vendors. Gathered off the frame's clock every `EVERY` seconds, with file reads cached by state.
use super::{array, db::Db, num, paths::Paths, pyfmt::short, string};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

/// The popup's title; the Self-Reflect row's tap opens it.
pub const TITLE: &str = "What Self-Reflect used";
/// How long a gathering is kept.
const EVERY: f64 = 60.;
/// How much of a run's log is read from its end to find its last usage.
const LOG_TAIL: u64 = 256 * 1024;
/// How much of `hook-timing.log` is read from its end.
const HOOK_TAIL: u64 = 8 * 1024 * 1024;
/// Bytes per token for injected text that nobody tokenized.
const BYTES_PER_TOKEN: f64 = 4.;

/// Tokens of one usage, normalized across vendors: input not served from a cache (`fresh`, cache
/// writes included), input the cache served (`cached`), and output.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Tokens {
    pub fresh: i64,
    pub cached: i64,
    pub out: i64,
}

impl Tokens {
    fn add(&mut self, o: Tokens) {
        self.fresh += o.fresh;
        self.cached += o.cached;
        self.out += o.out;
    }
    fn max(self, o: Tokens) -> Tokens {
        Tokens {
            fresh: self.fresh.max(o.fresh),
            cached: self.cached.max(o.cached),
            out: self.out.max(o.out),
        }
    }
    fn json(self) -> Value {
        json!({"fresh": self.fresh, "cached": self.cached, "out": self.out})
    }
    fn of_json(v: &Value) -> Option<Tokens> {
        v.is_object().then(|| Tokens {
            fresh: num(&v["fresh"]) as i64,
            cached: num(&v["cached"]) as i64,
            out: num(&v["out"]) as i64,
        })
    }
    /// "1.2M fresh · 30M cached · 40k out".
    pub fn words(self) -> String {
        format!(
            "{} fresh · {} cached · {} out",
            short(self.fresh as f64),
            short(self.cached as f64),
            short(self.out as f64)
        )
    }
}

/// Whose spelling a usage is in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Anthropic's (and Neon's reader log, which keeps it): `input_tokens` leaves out cache reads
    /// and writes (claude-code.d.ts `ModelUsage`: "Uncached input tokens").
    Claude,
    /// Codex `turn.completed.usage`: `input_tokens` includes `cached_input_tokens` (observed in
    /// every record read; codex-cli 0.170.0).
    Codex,
    /// agy headless `result.usage`: `input_tokens` and `cache_read_tokens` apart (agy 1.5.20
    /// headless docs); `total_tokens` is never recomputed from them.
    Agy,
}

/// One usage in `shape`'s spelling, normalized; none when it is not an object.
pub fn tokens(shape: Shape, usage: &Value) -> Option<Tokens> {
    if !usage.is_object() {
        return None;
    }
    let n = |k: &str| (num(&usage[k]) as i64).max(0);
    Some(match shape {
        Shape::Claude => Tokens {
            fresh: n("input_tokens") + n("cache_creation_input_tokens"),
            cached: n("cache_read_input_tokens"),
            out: n("output_tokens"),
        },
        Shape::Codex => Tokens {
            fresh: (n("input_tokens") - n("cached_input_tokens")).max(0)
                + n("cache_write_input_tokens"),
            cached: n("cached_input_tokens"),
            out: n("output_tokens"),
        },
        Shape::Agy => Tokens {
            fresh: n("input_tokens"),
            cached: n("cache_read_tokens"),
            out: n("output_tokens"),
        },
    })
}

fn usage_recorded(usage: &Value) -> bool {
    [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ]
    .iter()
    .any(|key| usage[*key].as_f64().is_some_and(|n| n >= 0.))
}

pub(super) fn recorded_tokens(usage: &Value) -> Option<Tokens> {
    tokens(Shape::Claude, usage).filter(|_| usage_recorded(usage))
}

/// Each vendor's own window start (epoch seconds) that its rows count from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Starts {
    pub claude: f64,
    pub claude_rolling: bool,
    pub codex: Option<f64>,
    pub gemini: Option<f64>,
    pub agy_partners: Option<f64>,
}

impl Starts {
    /// The popup uses current meter resets. Without one, Claude's activity uses the last 7 days.
    pub fn of(data: &Value, now: f64) -> Starts {
        use super::value::WEEK;
        let claude = [&data["claude_fields"]["rate_limits"], &data["limits"]]
            .into_iter()
            .find_map(|source| {
                let reset = super::masthead::seconds_of(&source["seven_day"]["resets_at"])?;
                current_start(Some(reset - WEEK), now)
            });
        let codex = data["codex"]["week"]["resets_at"]
            .as_f64()
            .map(|r| r - WEEK);
        let agy_start = |group: &str| {
            array(&data["limits"]["agy"]["groups"])
                .iter()
                .filter(|g| g["name"] == group)
                .flat_map(|g| array(&g["buckets"]))
                .find(|b| b["window"] == "weekly")
                .and_then(|b| b["resets"].as_f64())
                .map(|r| r - WEEK)
        };
        Starts {
            claude: claude.unwrap_or(now - WEEK),
            claude_rolling: claude.is_none(),
            codex,
            gemini: agy_start("Gemini Models"),
            agy_partners: agy_start("Claude and GPT models"),
        }
    }

    fn current(self, now: f64) -> Self {
        Self {
            codex: current_start(self.codex, now),
            gemini: current_start(self.gemini, now),
            agy_partners: current_start(self.agy_partners, now),
            ..self
        }
    }
}

fn current_start(start: Option<f64>, now: f64) -> Option<f64> {
    start.filter(|at| (*at..*at + super::value::WEEK).contains(&now))
}

/// A run log's state (length, modified ms) and the last usage read from it.
type LogSeen = (u64, i64, Option<Tokens>);

thread_local! {
    /// The last gathering: its starts, when, and what it found.
    static KEPT: RefCell<Option<(Starts, f64, Value)>> = const { RefCell::new(None) };
    /// Each run log's last usage, by the log's state.
    static LOGS: RefCell<BTreeMap<PathBuf, LogSeen>> = const { RefCell::new(BTreeMap::new()) };
}

/// What Self-Reflect used in each vendor's window, kept `EVERY` seconds.
/// Only Claude's rolling start slides between frames.
fn same_starts(a: Starts, b: Starts) -> bool {
    a.claude_rolling == b.claude_rolling
        && (a.claude == b.claude || (a.claude_rolling && (a.claude - b.claude).abs() < EVERY))
        && a.codex == b.codex
        && a.gemini == b.gemini
        && a.agy_partners == b.agy_partners
}

/// The last gathering a live pane kept, for a process that reads no week (`--json --cards`).
pub const FILE: &str = "csr-use.json";
/// A kept gathering older than this is not shown: "not gathered yet" instead.
const KEPT_FOR: f64 = 900.;

/// What Self-Reflect used, kept `EVERY` seconds in the process; a pane that persists (`persist`)
/// also keeps each new gathering in `<keep>/csr-use.json` for `kept` to read.
pub fn gather(paths: &Paths, db: Option<&Db>, starts: Starts, now: f64, persist: bool) -> Value {
    let starts = starts.current(now);
    let kept = KEPT.with_borrow(|k| {
        k.as_ref()
            .filter(|(s, at, _)| same_starts(*s, starts) && now - at < EVERY && now >= *at)
            .map(|k| k.2.clone())
    });
    if let Some(kept) = kept {
        return kept;
    }
    let got = gather_now(paths, db, starts, now);
    KEPT.with_borrow_mut(|k| *k = Some((starts, now, got.clone())));
    if persist {
        let file = json!({"at": now, "uses": got});
        let _ =
            super::private::write_atomic(&paths.keep.join(FILE), &file.to_string(), &paths.keep);
    }
    got
}

/// The gathering a live pane kept, while it is fresh; null (shown as "not gathered yet")
/// otherwise. Reading one small file keeps `--json --cards` as cheap as it was: it adds up no
/// week of its own.
pub fn kept(paths: &Paths, now: f64) -> Value {
    let file = super::paths::read_json(&paths.keep.join(FILE));
    let fresh = file["at"]
        .as_f64()
        .is_some_and(|at| now - at < KEPT_FOR && at <= now + 60.);
    let uses = &file["uses"];
    let starts = &uses["starts"];
    let current = ["codex", "gemini", "agy_partners"]
        .into_iter()
        .chain((starts["claude_rolling"] == false).then_some("claude"))
        .filter_map(|key| starts[key].as_f64())
        .all(|start| current_start(Some(start), now).is_some());
    if fresh && current && uses["activity"].is_object() {
        uses.clone()
    } else {
        Value::Null
    }
}

fn gather_now(paths: &Paths, db: Option<&Db>, starts: Starts, now: f64) -> Value {
    let starts = starts.current(now);
    let since = now - 2. * super::value::WEEK;
    let (lines, first) = super::value::use_lines(paths, since);
    let (dreamer, compactions) = dream_log(&lines, starts, now, first);
    json!({
        "starts": {"claude": starts.claude, "claude_rolling": starts.claude_rolling,
                   "codex": starts.codex, "gemini": starts.gemini, "agy_partners": starts.agy_partners},
        "activity": activity(&lines, first, now),
        "lost_found": super::lost::done_activity(paths, now),
        "dreamer": dreamer,
        "compactions": compactions,
        "narratives": db.map_or(Value::Null, |db| narratives(db, starts.claude, now)),
        "injections": injections(&paths.home.join(".claude-self-reflect/hook-timing.log"), starts.claude, now),
        "lookups": db.map_or(Value::Null, |db| lookups(db, starts.claude, now)),
        "routed": routed(paths, starts, now),
        // Which other vendors this home has: one never read still shows, as unknown.
        "installed": {
            "codex": paths.home.join(".codex").is_dir(),
            "agy": super::agy::enabled() && super::agy::binary(&paths.home).is_some(),
        },
    })
}

/// An observed count in the last seven days and the seven immediately before them.
/// History that starts inside a window cannot establish a zero for that window.
pub(super) fn adjacent_counts(counts: [usize; 2], first: Option<f64>, now: f64) -> Value {
    let count = |i: usize| {
        (counts[i] > 0 || first.is_some_and(|at| at <= now - (i + 1) as f64 * super::value::WEEK))
            .then_some(counts[i])
    };
    let (latest, previous) = (count(0), count(1));
    let change = first
        .filter(|at| *at <= now - 2. * super::value::WEEK)
        .map(|_| counts[0] as i64 - counts[1] as i64);
    json!({"latest": latest, "previous": previous, "change": change})
}

pub(super) fn recent_window(at: f64, now: f64) -> Option<usize> {
    use super::value::WEEK;
    (now - 2. * WEEK..=now)
        .contains(&at)
        .then_some(usize::from(at < now - WEEK))
}

fn activity(lines: &[Value], first: Option<f64>, now: f64) -> Value {
    let mut looks = [0; 2];
    let mut measured = 0;
    let mut offers = [BTreeSet::new(), BTreeSet::new()];
    for r in lines {
        let Some(i) = r["at"].as_f64().and_then(|at| recent_window(at, now)) else {
            continue;
        };
        if super::dreams::is_completed_look(r) {
            looks[i] += 1;
            if i == 0 && (usage_recorded(&r["usage"]) || super::value::look_tokens(r) > 0) {
                measured += 1;
            }
        } else if r["kind"] == "dream" {
            if let Some(id) = r["id"].as_str().filter(|id| !id.is_empty()) {
                offers[i].insert(id);
            }
        }
    }
    let looks = adjacent_counts(looks, first, now);
    json!({
        "usage_recorded": looks["latest"].as_u64().map(|_| measured),
        "looks": looks,
        "dreams": adjacent_counts(offers.map(|ids| ids.len()), first, now),
    })
}

#[derive(Default)]
struct ReaderUsage {
    looks: usize,
    look_usage: usize,
    relay_usage: usize,
    split: Option<Tokens>,
    lump: i64,
}

impl ReaderUsage {
    fn take(&mut self, r: &Value) {
        let is_look = super::dreams::is_completed_look(r);
        self.looks += usize::from(is_look);
        let split = recorded_tokens(&r["usage"]);
        let lump = super::value::look_tokens(r);
        if let Some(t) = split {
            self.split.get_or_insert_with(Tokens::default).add(t);
        } else {
            self.lump += lump;
        }
        if split.is_some() || lump > 0 {
            if is_look {
                self.look_usage += 1;
            } else {
                self.relay_usage += 1;
            }
        }
    }

    fn data(&self, covered: bool) -> Option<Value> {
        let known = self.looks > 0 || covered;
        if !known && self.relay_usage == 0 {
            return None;
        }
        Some(json!({
            "looks": known.then_some(self.looks),
            "look_usage": known.then_some(self.look_usage),
            "relay_usage": self.relay_usage,
            "tokens": self.split.map(Tokens::json),
            "lump_tokens": self.lump,
        }))
    }
}

/// The readers' recorded usage and CSR's compactions, since each one's billing window started.
fn dream_log(lines: &[Value], starts: Starts, now: f64, first: Option<f64>) -> (Value, Value) {
    use super::neon::routing::Lane;
    let (mut claude, mut neon) = (ReaderUsage::default(), ReaderUsage::default());
    let mut fallbacks: BTreeMap<_, (f64, ReaderUsage)> = BTreeMap::new();
    let (mut what_if_calls, mut what_if_usage, mut what_if_tokens) = (0, 0, Tokens::default());
    let (mut count, mut recorded, mut ctx, mut summarizer) = (0, 0, 0., Tokens::default());
    let mut by: BTreeMap<String, i64> = BTreeMap::new();
    for r in lines {
        let Some(at) = r["at"].as_f64().filter(|at| *at <= now) else {
            continue;
        };
        if r["kind"] == "compact" {
            if at < starts.claude {
                continue;
            }
            count += 1;
            ctx += num(&r["ctx_before"]);
            *by.entry(string(&r["by"]).to_owned()).or_default() += 1;
            if let Some(t) = recorded_tokens(&r["usage"]) {
                recorded += 1;
                summarizer.add(t);
            }
            continue;
        }
        if r["carries_usage"] != true {
            continue;
        }
        // Claude follow-ups use the Claude window independently of the reader.
        if at >= starts.claude && r["dreamer"] == "claude" {
            what_if_calls += 1;
            if let Some(t) = recorded_tokens(&r["dreamer_usage"]) {
                what_if_usage += 1;
                what_if_tokens.add(t);
            }
        }
        if let Some(reader) = Lane::parse(string(&r["reader"])).filter(|lane| lane.is_remote()) {
            let start = match reader {
                Lane::Neon => starts.gemini,
                Lane::CodexSol => starts.codex,
                Lane::AgyClaude | Lane::AgyGpt => starts.agy_partners,
                Lane::Host => None,
            };
            let Some(start) = start.filter(|start| at >= *start) else {
                continue;
            };
            let tally = if reader == Lane::Neon {
                &mut neon
            } else {
                &mut fallbacks
                    .entry(reader.slug())
                    .or_insert_with(|| (start, ReaderUsage::default()))
                    .1
            };
            tally.take(r);
        } else if at >= starts.claude
            && (r["reader"].is_null() || matches!(string(&r["reader"]), "claude" | "host"))
        {
            claude.take(r);
        }
    }
    let covered = |start| first.is_some_and(|at| at <= start);
    let fallbacks: serde_json::Map<_, _> = fallbacks
        .into_iter()
        .filter(|(_, (_, usage))| usage.looks > 0 || usage.relay_usage > 0)
        .filter_map(|(lane, (start, usage))| Some((lane.to_owned(), usage.data(covered(start))?)))
        .collect();
    (
        json!({
            "claude": claude.data(covered(starts.claude)),
            "neon": starts.gemini.and_then(|start| neon.data(covered(start))),
            "claude_followup": (what_if_calls > 0).then(|| json!({
                "calls": what_if_calls, "recorded": what_if_usage,
                "tokens": (what_if_usage > 0).then(|| what_if_tokens.json()),
            })),
            "fallbacks": fallbacks,
        }),
        json!({
            "count": (count > 0 || covered(starts.claude)).then_some(count),
            "by": by, "ctx_before": ctx, "recorded": recorded,
            "tokens": (recorded > 0).then(|| summarizer.json()),
        }),
    )
}

/// `claude -p` calls by call site in the popup's window.
fn narratives(db: &Db, start: f64, now: f64) -> Value {
    let Ok(rows) = db.try_query(
        "select call_site, count(*), sum(input_tokens), sum(output_tokens), \
         sum(cache_read_tokens), sum(cache_creation_tokens) from narrative_usage \
         where ts >= ? and ts < ? and (ts < ? or cast(substr(ts, 20) as real) <= ?) \
         group by call_site order by count(*) desc",
        &sqlite_window(start, now),
    ) else {
        return Value::Null;
    };
    json!(rows
        .iter()
        .map(|r| json!({
            "site": string(&r[0]),
            "calls": num(&r[1]) as i64,
            "tokens": Tokens {
                fresh: (num(&r[2]) + num(&r[5])) as i64,
                cached: num(&r[4]) as i64,
                out: num(&r[3]) as i64,
            }.json(),
        }))
        .collect::<Vec<_>>())
}

/// Memories handed back in the popup's window, by phase (`mcp_search`, `prompt_submit`, ...).
fn lookups(db: &Db, start: f64, now: f64) -> Value {
    let Ok(rows) = db.try_query(
        "select hook_phase, count(*), count(distinct session_id) from retrieval_events \
         where retrieved_at >= ? and retrieved_at < ? \
         and (retrieved_at < ? or cast(substr(retrieved_at, 20) as real) <= ?) \
         group by hook_phase order by count(*) desc",
        &sqlite_window(start, now),
    ) else {
        return Value::Null;
    };
    json!(rows
        .iter()
        .map(
            |r| json!({"phase": string(&r[0]), "items": num(&r[1]) as i64,
                        "sessions": num(&r[2]) as i64})
        )
        .collect::<Vec<_>>())
}

fn sqlite_time(at: f64) -> String {
    chrono::DateTime::from_timestamp(at as i64, 0)
        .map(|t| t.format("%Y-%m-%dT%H:%M:%S").to_string())
        .unwrap_or_default()
}

/// Bound the indexed time range at whole seconds, then check fractions in the final second.
/// Both tables store UTC, with an optional decimal fraction before the zone suffix.
fn sqlite_window(start: f64, now: f64) -> [Value; 4] {
    [
        json!(sqlite_time(start)),
        json!(sqlite_time(now + 1.)),
        json!(sqlite_time(now)),
        json!(now.fract()),
    ]
}

/// The end of a file, from at most `tail` bytes before it, and whether it was cut.
fn read_tail(path: &Path, tail: u64) -> Option<(String, bool)> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = len.saturating_sub(tail);
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = vec![];
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Some((text, from > 0))
}

/// SessionStart recaps and prompt-time memory in the window: how many and how many bytes, from
/// the hooks' own log (`... session-start inject ... stdout=<n>B`, `... prompt-submit ...
/// injected=<n>`, one prompt once).
fn injections(path: &Path, start: f64, now: f64) -> Value {
    let Some((text, cut)) = read_tail(path, HOOK_TAIL) else {
        return Value::Null;
    };
    let since = sqlite_time(start);
    let through = sqlite_time(now);
    let field = |line: &str, key: &str| -> Option<i64> {
        let rest = &line[line.find(key)? + key.len()..];
        rest.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    };
    let (mut recap, mut memory) = ((0, 0), (0, 0));
    let mut prompts = std::collections::BTreeSet::new();
    let mut first: Option<&str> = None;
    let mut lines = text.lines();
    if cut {
        // The tail began mid-line: its first line is a piece of one.
        lines.next();
    }
    for line in lines {
        let Some(ts) = line.get(..19) else {
            continue;
        };
        first.get_or_insert(ts);
        if ts < since.as_str() || ts > through.as_str() {
            continue;
        }
        if line.contains(" session-start inject ") {
            if let Some(b) = field(line, "stdout=") {
                recap.0 += 1;
                recap.1 += b;
            }
        } else if line.contains(" prompt-submit ") {
            let Some(b) = field(line, "injected=").filter(|b| *b > 0) else {
                continue;
            };
            // The hook logs some prompts twice: one prompt counts once.
            let key = line
                .find("prompt_id=")
                .map(|i| line[i..].split(' ').next().unwrap_or("").to_owned());
            if key.is_none_or(|k| prompts.insert(k)) {
                memory.0 += 1;
                memory.1 += b;
            }
        }
    }
    // The tail began after the window did: what it counts is a floor.
    let partial = cut && first.is_some_and(|ts| ts > since.as_str());
    json!({
        "recap": {"count": recap.0, "bytes": recap.1},
        "memory": {"count": memory.0, "bytes": memory.1},
        "partial": partial,
    })
}

/// Where a run's usage is read from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    /// The run's own log (`<run dir>/log/agent-*.jsonl`), in the vendor's spelling.
    Log(Shape),
    /// A Codex worker's own session record (`~/.codex/sessions/**/rollout-*-<id>.jsonl`): its
    /// last `token_count.info.total_token_usage`, the session's running total.
    Rollout,
}

/// The last usage a run's log holds: Codex's last `turn.completed` or `token_count`, agy's
/// largest `result.usage` (all cumulative per thread, so never summed within one file).
fn log_usage(path: &Path, source: Source) -> Option<Tokens> {
    let shape = match source {
        Source::Log(shape) => shape,
        Source::Rollout => Shape::Codex,
    };
    let meta = std::fs::metadata(path).ok()?;
    let state = (
        meta.len(),
        meta.modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as i64),
    );
    if let Some(hit) = LOGS.with_borrow(|logs| {
        logs.get(path)
            .filter(|(len, at, _)| (*len, *at) == state)
            .map(|h| h.2)
    }) {
        return hit;
    }
    let (text, _) = read_tail(path, LOG_TAIL)?;
    let mut best: Option<Tokens> = None;
    for line in text.lines() {
        let wanted = match source {
            Source::Rollout => line.contains("\"token_count\""),
            Source::Log(Shape::Codex) => line.contains("\"turn.completed\""),
            Source::Log(_) => line.contains("\"usage\""),
        };
        if !wanted {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let usage = if source == Source::Rollout {
            &v["payload"]["info"]["total_token_usage"]
        } else if v["usage"].is_object() {
            &v["usage"]
        } else {
            &v["result"]["usage"]
        };
        if let Some(t) = tokens(shape, usage) {
            best = Some(match (shape, best) {
                (Shape::Codex, _) | (_, None) => t,
                (_, Some(b)) => b.max(t),
            });
        }
    }
    LOGS.with_borrow_mut(|logs| logs.insert(path.to_path_buf(), (state.0, state.1, best)));
    best
}

/// Codex's session records by session id, for the days around Codex's week (the folders are
/// dated; a day either side covers any time zone).
fn rollouts(home: &Path, start: f64) -> BTreeMap<String, PathBuf> {
    use chrono::{Datelike, Local, TimeZone};
    let root = home.join(".codex/sessions");
    let mut out = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for day in 0..10 {
        let at = start - 86400. + f64::from(day) * 86400.;
        let Some(t) = Local.timestamp_opt(at as i64, 0).single() else {
            continue;
        };
        let dir = root.join(format!("{:04}/{:02}/{:02}", t.year(), t.month(), t.day()));
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let name = e.file_name();
            let id = name
                .to_str()
                .and_then(|n| n.strip_prefix("rollout-")?.strip_suffix(".jsonl"))
                .filter(|n| n.len() > 36)
                .map(|n| n[n.len() - 36..].to_owned());
            if let Some(id) = id {
                out.insert(id, e.path());
            }
        }
    }
    out
}

/// The bridge runs CSR launched in each vendor's window, per lane and vendor: how many, their
/// models, and their tokens. A Codex worker's tokens come from its own session record (which
/// stays after its run folder goes), else from its run's logs. A run with several logs gives a
/// range: from its largest log (the logs resumed one thread) to their sum (each was its own).
fn routed(paths: &Paths, starts: Starts, now: f64) -> Value {
    let Ok(entries) = std::fs::read_dir(paths.keep.join("bridge-control")) else {
        return json!([]);
    };
    let records = starts
        .codex
        .map(|start| rollouts(&paths.home, start))
        .unwrap_or_default();
    // (lane, vendor) -> (runs, models, low, high, runs with nothing read)
    type Lane = (i64, Vec<String>, Tokens, Tokens, i64);
    let mut lanes: BTreeMap<(String, String), Lane> = BTreeMap::new();
    for entry in entries.flatten() {
        let state = super::paths::read_json(&entry.path().join("state.json"));
        let provider = string(&state["provider"]);
        let model = string(&state["model"]);
        let model_slug = model.to_ascii_lowercase();
        let family = model_slug.strip_prefix("agy-").unwrap_or(&model_slug);
        let (shape, start, vendor) = match provider {
            "codex" => (Shape::Codex, starts.codex, "Codex"),
            "agy" if family.starts_with("gemini") || family.starts_with("orchestrator") => {
                (Shape::Agy, starts.gemini, "Gemini")
            }
            "agy" if family.starts_with("claude") || family.starts_with("gpt") => {
                (Shape::Agy, starts.agy_partners, "agy")
            }
            "claude" => (Shape::Claude, Some(starts.claude), "Claude"),
            _ => continue,
        };
        if !start
            .zip(state["created"].as_f64())
            .is_some_and(|(start, at)| (start..=now).contains(&at))
        {
            continue;
        }
        let lane = lanes
            .entry((string(&state["lane"]).to_owned(), vendor.to_owned()))
            .or_default();
        lane.0 += 1;
        if !model.is_empty() && !lane.1.iter().any(|seen| seen == model) {
            lane.1.push(model.to_owned());
        }
        if let Some(t) = (provider == "codex")
            .then(|| records.get(string(&state["conversation"])))
            .flatten()
            .and_then(|p| log_usage(p, Source::Rollout))
        {
            lane.2.add(t);
            lane.3.add(t);
            continue;
        }
        let logs: Vec<PathBuf> =
            std::fs::read_dir(Path::new(string(&state["directory"])).join("log"))
                .map(|d| {
                    d.flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| n.starts_with("agent-") && n.ends_with(".jsonl"))
                        })
                        .collect()
                })
                .unwrap_or_default();
        let used: Vec<Tokens> = logs
            .iter()
            .filter_map(|p| log_usage(p, Source::Log(shape)))
            .collect();
        if used.is_empty() {
            lane.4 += 1;
            continue;
        }
        let mut sum = Tokens::default();
        let mut max = Tokens::default();
        for t in &used {
            sum.add(*t);
            max = max.max(*t);
        }
        lane.2.add(max);
        lane.3.add(sum);
    }
    json!(lanes
        .into_iter()
        .map(
            |((lane, vendor), (runs, models, low, high, unread))| json!({
                "lane": lane, "vendor": vendor, "runs": runs, "models": models,
                "tokens": low.json(), "high": (high != low).then(|| high.json()),
                "unread": unread,
            })
        )
        .collect::<Vec<_>>())
}

#[path = "csr_use_view.rs"]
mod view;
pub use view::{data, detail, view, CAPTION};

#[cfg(test)]
#[path = "csr_use_tests.rs"]
mod tests;
