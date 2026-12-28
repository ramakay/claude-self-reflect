//! CSR's cost and value for one session, for the "Where the work stands" sheet (DESIGN §4).
//!
//! One unit for every row of the chart: tokens at input price, the unit the payback tally uses
//! (`masthead::compaction_cost`, `masthead::request_saving`): input not served from a cache at 1,
//! cached input at [`CACHED`], output at [`OUTPUT`].
//!
//! - Saved by compaction and the compactions' own cost: the tally's `gross` and `cost`
//!   (`compact::compact_story`), both from the cache model, so both are estimates. Their
//!   difference is the ring's number (`payback`).
//! - Claude looks: `dreams.jsonl` `kind` `look`/`dream` of this session read by Claude, and the
//!   Claude what-if after a Neon reading (`dreamer_usage`), from each row's `usage` (measured).
//! - Neon looks: the same rows with `reader:"neon"`, in Gemini tokens. They never join a Claude
//!   sum (`csr_use.rs`: each vendor in its own window).
//! - `ysk` rows are Claude Code's own "You should know" side agent, which CSR watches: never
//!   CSR's spend.
//! - Context injected at start, and story, briefings and memory: not measured per session
//!   (`narrative_usage` has no session column), so `None`, drawn as "unknown", never 0.
use super::csr_use::{tokens, Shape, Tokens};
use super::paths::Paths;
use crate::bridge::item::Provider;
use serde_json::Value;

/// What cached input costs against fresh input in the tally's unit.
pub const CACHED: f64 = 0.1;
/// What output costs against fresh input in the tally's unit.
pub const OUTPUT: f64 = 5.;

/// Tokens of one usage at input price.
pub fn weigh(t: Tokens) -> f64 {
    t.fresh as f64 + CACHED * t.cached as f64 + OUTPUT * t.out as f64
}

fn raw(t: Tokens) -> i64 {
    t.fresh + t.cached + t.out
}

/// What `dreams.jsonl` says about one session's model use.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Log {
    /// Looks Claude read that report their use.
    pub claude_looks: usize,
    /// Their use at input price.
    pub claude: f64,
    /// Some Claude looks report a total only: counted at input price, so the sum is an estimate.
    pub claude_lump: bool,
    /// Looks Neon read.
    pub neon_looks: usize,
    /// Their Gemini tokens, raw.
    pub gemini: i64,
    gemini_measured: bool,
    /// Summarizer requests CSR started for this session that report their use, and their raw
    /// tokens: the measured check of the compaction cost, never a second subtraction.
    pub compact_requests: usize,
    pub compact_raw: i64,
    /// Claude Code's own side agent: rows and raw tokens, never CSR's.
    pub ysk_rows: usize,
    pub ysk_raw: i64,
}

impl Log {
    /// Add one `dreams.jsonl` row; rows of other sessions are left out.
    pub fn add(&mut self, r: &Value, sid: &str) {
        if sid.is_empty() || r["session"] != sid {
            return;
        }
        match r["kind"].as_str().unwrap_or("") {
            "ysk" => {
                self.ysk_rows += 1;
                self.ysk_raw += tokens(Shape::Claude, &r["usage"]).map_or(0, raw);
            }
            "compact" => {
                if let Some(t) = tokens(Shape::Claude, &r["usage"]) {
                    self.compact_requests += 1;
                    self.compact_raw += raw(t);
                }
            }
            "look" | "dream" if r["reader"] == "neon" => {
                self.neon_looks += 1;
                self.gemini += tokens(Shape::Claude, &r["usage"]).map_or(0, raw);
                self.gemini_measured |= [
                    "input_tokens",
                    "output_tokens",
                    "cache_read_input_tokens",
                    "cache_creation_input_tokens",
                ]
                .iter()
                .any(|key| r["usage"][*key].is_number());
                // A Claude what-if after Neon's reading is Claude's.
                if let Some(t) = tokens(Shape::Claude, &r["dreamer_usage"]) {
                    self.claude_looks += 1;
                    self.claude += weigh(t);
                }
            }
            "look" | "dream" => {
                if let Some(t) = tokens(Shape::Claude, &r["usage"]) {
                    self.claude_looks += 1;
                    self.claude += weigh(t);
                } else if let Some(n) = r["tokens"].as_f64().filter(|n| *n > 0.) {
                    self.claude_looks += 1;
                    self.claude += n;
                    self.claude_lump = true;
                }
            }
            _ => {}
        }
    }
    /// The log of `sid` in `rows`.
    pub fn of(rows: &[Value], sid: &str) -> Log {
        let mut log = Log::default();
        for r in rows {
            log.add(r, sid);
        }
        log
    }
}

/// This session's rows of `dreams.jsonl`, as read so far (`memo::grown`).
pub fn log_of(paths: &Paths, sid: &str) -> Log {
    if sid.is_empty() {
        return Log::default();
    }
    let path = paths.keep.join("dreams.jsonl");
    let what = format!("session value of {sid}");
    let mine = memchr::memmem::Finder::new(sid);
    let kept = super::memo::grown(&path, &what, |log: &mut Log, line| {
        // Most lines are another session's, and need no parse to say so.
        if mine.find(line).is_some() {
            if let Ok(row) = sonic_rs::from_slice(line) {
                log.add(&row, sid);
            }
        }
    });
    (*kept).clone()
}

/// One figure of the chart: `None` is not measured ("unknown"); `estimate` draws the `*`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Figure {
    pub value: Option<f64>,
    pub estimate: bool,
}

impl Figure {
    pub const UNKNOWN: Figure = Figure {
        value: None,
        estimate: false,
    };
    pub fn measured(n: f64) -> Self {
        Figure {
            value: Some(n),
            estimate: false,
        }
    }
    pub fn modelled(n: f64) -> Self {
        Figure {
            value: Some(n),
            estimate: true,
        }
    }
    /// The figure as the sheet prints it: `46M*`, `0`, `unknown`.
    pub fn text(self) -> String {
        let Some(n) = self.value else {
            return "unknown".into();
        };
        let body = if n < 0. {
            format!("\u{2212}{}", super::pyfmt::short(-n))
        } else {
            super::pyfmt::short(n)
        };
        if self.estimate {
            format!("{body}*")
        } else {
            body
        }
    }
}

/// The sheet's chart for one session.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionValue {
    pub provider: Option<Provider>,
    pub saved: Figure,
    pub compaction_cost: Figure,
    pub net_compaction: Figure,
    pub claude_looks: Figure,
    pub injected: Figure,
    pub story: Figure,
    /// Neon's looks in Gemini tokens; `None` when Neon read no look of this session.
    pub gemini: Option<i64>,
    pub log: Log,
}

impl SessionValue {
    /// From the infinite-session tally (`{by_csr, payback, gross, cost}`, null with no compaction
    /// of CSR's) and the session's log.
    pub fn of(tally: &Value, log: Log, provider: Option<Provider>) -> Self {
        if provider != Some(Provider::Claude) {
            return Self {
                provider,
                gemini: log.gemini_measured.then_some(log.gemini),
                log,
                ..Self::default()
            };
        }
        let (saved, compaction_cost, net_compaction) = if tally.is_object() {
            let modelled = |key: &str| {
                tally[key]
                    .as_f64()
                    .map_or(Figure::UNKNOWN, Figure::modelled)
            };
            (modelled("gross"), modelled("cost"), modelled("payback"))
        } else {
            // No compaction of CSR's: nothing saved and nothing spent on one, a count of 0.
            (
                Figure::measured(0.),
                Figure::measured(0.),
                Figure::measured(0.),
            )
        };
        SessionValue {
            provider,
            saved,
            compaction_cost,
            net_compaction,
            claude_looks: Figure {
                value: Some(log.claude),
                estimate: log.claude_lump,
            },
            injected: Figure::UNKNOWN,
            story: Figure::UNKNOWN,
            gemini: (log.neon_looks > 0).then_some(log.gemini),
            log,
        }
    }
    /// The costs subtracted after the compactions' net, in the chart's order.
    pub fn costs(&self) -> [Figure; 3] {
        [self.claude_looks, self.injected, self.story]
    }
    /// How many costs are not measured.
    pub fn unknown_costs(&self) -> usize {
        self.costs().iter().filter(|c| c.value.is_none()).count()
    }
    /// The net after the known costs only; unknown when the compactions' net is.
    pub fn net_known(&self) -> Figure {
        let Some(net) = self.net_compaction.value else {
            return Figure::UNKNOWN;
        };
        let known: f64 = self.costs().iter().filter_map(|c| c.value).sum();
        Figure {
            value: Some(net - known),
            estimate: self.net_compaction.estimate || self.costs().iter().any(|c| c.estimate),
        }
    }
    /// The chart's one sentence: what CSR saved after its known costs, and how many are unknown.
    pub fn headline(&self) -> String {
        if self.provider != Some(Provider::Claude) {
            return if self.gemini.is_some() {
                "CSR measured only Neon looks in Gemini tokens.".into()
            } else {
                "CSR measured no token costs or savings for this session.".into()
            };
        }
        let n = self.unknown_costs();
        let unknown = match n {
            0 => String::new(),
            1 => " 1 cost is unknown.".into(),
            n => format!(" {n} costs are unknown."),
        };
        let net = self.net_known();
        match net.value {
            None => format!("What CSR saved is unknown.{unknown}"),
            Some(v) if v >= 0. => {
                format!(
                    "CSR saved {} tokens after its known costs.{unknown}",
                    net.text()
                )
            }
            Some(v) => format!(
                "CSR used {} tokens more than it saved, after its known costs.{unknown}",
                Figure {
                    value: Some(-v),
                    ..net
                }
                .text()
            ),
        }
    }
}

#[cfg(test)]
#[path = "session_value_tests.rs"]
mod tests;
