//! Every plan as one lane of the usage picture: how much is used, when it runs out at this pace,
//! when it starts anew, and which agent to use now. Home and the Usage page draw the same lanes,
//! so they cannot disagree.
//!
//! Nothing is estimated here. The pace is `forecast::Row`'s, the room for big work is
//! `forecast_head::rooms`' (the load balancer's own direction stands on it), the floors are
//! `bridge::capacity`'s. What is added is which reading counts:
//!
//! - The newest reading of a window wins, whichever session took it.
//! - A reading older than `capacity::MAX_AGE_SECS` keeps its number and says its age. It gets no
//!   forecast, and its agent gets no advice: the load balancer would not count it either.
//! - A window that started anew since its last reading has no number. A plan never read says so.
use super::limits::{Read, Source};
use super::usage_balancer::{self, Balancer, Inputs as BalancerInputs};
use super::{array, short, string, Composition};
use crate::bridge::capacity::{self, Capacity, Pct};
use crate::companion::forecast::{self, Row, Sample};
use crate::companion::vendor_meter::{Meter, CODEX_KIND};
use crate::companion::{agy, claude_quota, contract, forecast_head, paths};
use serde_json::Value;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const WEEK: f64 = 604_800.;
const FIVE_HOURS: f64 = 18_000.;
const HOUR: f64 = 3_600.;
/// A steady reading is written every ten minutes: only an older one says its age by itself.
const SAYS_AGE: f64 = 900.;
/// The most points a lane's history carries.
const POINTS: usize = 48;

/// Whose quota it is; the colour of the lane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Plan {
    #[default]
    Claude,
    Codex,
    Gemini,
    /// The Claude and GPT models of the Antigravity CLI.
    Antigravity,
}
impl Plan {
    /// The agent in words.
    pub fn name(self) -> &'static str {
        match self {
            Plan::Claude => "Claude",
            Plan::Codex => "Codex",
            Plan::Gemini => "Gemini",
            Plan::Antigravity => "Antigravity",
        }
    }
    /// The provider whose mark stands for it.
    pub fn provider(self) -> &'static str {
        match self {
            Plan::Claude | Plan::Antigravity => "claude",
            Plan::Codex => "codex",
            Plan::Gemini => "gemini",
        }
    }
    /// The load balancer's label of it.
    fn of_room(label: &str) -> Option<Plan> {
        Some(match label {
            "Claude" => Plan::Claude,
            "Codex" => Plan::Codex,
            "agy Gemini" => Plan::Gemini,
            "agy Claude/GPT" => Plan::Antigravity,
            _ => return None,
        })
    }
}

/// What is known of a window now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// No reading in nine days.
    #[default]
    Never,
    /// It started anew after its last reading.
    Anew,
    /// The number is known, and too old to say more.
    Old,
    /// Its app has no login: it is not read, and it takes no work.
    SignedOut,
    /// The number is fresh, and it is too early for a pace.
    Early,
    /// It has enough until its reset, at this pace.
    Lasts,
    /// It runs out before its reset, at this pace.
    RunsOut,
    /// It is used up.
    Empty,
}

/// One window of one plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lane {
    /// `seven_day`, `codex:weekly`: the window in the usage history.
    pub key: String,
    pub plan: Plan,
    /// "Claude", "Fable", "Antigravity".
    pub name: String,
    /// The same as the subject of a sentence: "Claude's 5-hour limit".
    pub subject: String,
    /// The length of the window in seconds.
    pub len: f64,
    pub state: State,
    /// Percent used, by the last reading. None: it was never read, or started anew since.
    pub used: Option<f64>,
    /// When it was read, when it starts anew and when it runs out, in epoch seconds.
    pub at: Option<f64>,
    pub resets: Option<f64>,
    pub out: Option<f64>,
    /// Percent used at the reset, at this pace.
    pub at_reset: Option<f64>,
    /// Almost gone, by a fresh reading: the old card's red by use (`contract::sev_for`).
    pub low: bool,
    /// "Runs out about Sat 4:30 am, back Sat 10:39 pm".
    pub said: String,
    /// "25 min ago", for a reading that is not of now.
    pub age: String,
    /// This session has no reading of its own: another one took it.
    pub shared: bool,
    /// What a tap on the lane says of it.
    pub facts: Vec<String>,
    /// Each reading of this window: when, and percent used.
    pub points: Vec<(f64, f64)>,
}
impl Lane {
    pub fn fresh(&self) -> bool {
        use State::*;
        matches!(self.state, Early | Lasts | RunsOut | Empty)
    }
    /// It is not as the healthy ones are: it runs out, is empty, or is almost gone.
    pub fn warns(&self) -> bool {
        self.low || matches!(self.state, State::RunsOut | State::Empty)
    }
}

/// The answer in one sentence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Headline {
    pub text: String,
    /// Something runs out before its reset.
    pub warns: bool,
    /// Whole-sentence alternatives, in decreasing order of detail.
    pub shorter: Vec<String>,
}

/// Which agent to use now, and why.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Advice {
    /// "Big jobs: Gemini, then Claude."
    pub short: String,
    /// "Big jobs", the agents, and the reason.
    pub rows: Vec<(&'static str, String, String)>,
    /// The order of the plotted plans, with the recommended ones first.
    pub plan_order: Vec<Plan>,
}

/// The API credit: dollars, never on the axis of the plans.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Money {
    /// "$14.77 left of $200".
    pub left: String,
    /// The part that is spent.
    pub share: Option<f32>,
    /// "Today $0.00, 7 days $1.53".
    pub spent: String,
    /// "About 68 days at this week's pace".
    pub lasts: String,
    /// "by ledger", and what else the old block says.
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lanes {
    pub now: f64,
    pub week: Vec<Lane>,
    pub hours: Vec<Lane>,
    pub headline: Headline,
    pub advice: Advice,
    pub balancer: Balancer,
    /// Known times in the next week when no forecast plan has quota.
    pub gaps: Vec<(f64, f64)>,
    pub money: Option<Money>,
    /// "192k tokens": what fills the context, also while nobody says how large it is.
    pub context: String,
}

impl Lanes {
    pub fn ordered_week(&self) -> impl Iterator<Item = &Lane> {
        self.advice
            .plan_order
            .iter()
            .flat_map(|plan| self.week.iter().filter(move |lane| lane.plan == *plan))
            .chain(
                self.week
                    .iter()
                    .filter(|lane| !self.advice.plan_order.contains(&lane.plan)),
            )
    }
}

/// A window a plan has: the plan, its words in `limits`, its history kind and its card code.
struct Spec {
    plan: Plan,
    vendor: &'static str,
    kind: &'static str,
    code: &'static str,
    week: bool,
}
const fn spec(
    plan: Plan,
    vendor: &'static str,
    kind: &'static str,
    code: &'static str,
    week: bool,
) -> Spec {
    Spec {
        plan,
        vendor,
        kind,
        code,
        week,
    }
}
const AGY_GEMINI: &str = "Gemini Models";
const AGY_CLAUDE: &str = "Claude and GPT models";
const WINDOWS: [Spec; 7] = [
    spec(Plan::Claude, "Claude", "seven_day", "7D", true),
    spec(Plan::Codex, "Codex", CODEX_KIND, "CX", true),
    spec(
        Plan::Gemini,
        "Gemini",
        "agy:Gemini Models:weekly",
        "AGY-GEMINI-7D",
        true,
    ),
    spec(
        Plan::Antigravity,
        "agy Claude/GPT",
        "agy:Claude and GPT models:weekly",
        "AGY-CLAUDE/GPT-7D",
        true,
    ),
    spec(Plan::Claude, "Claude", "five_hour", "5H", false),
    spec(
        Plan::Gemini,
        "Gemini",
        "agy:Gemini Models:5h",
        "AGY-GEMINI-5H",
        false,
    ),
    spec(
        Plan::Antigravity,
        "agy Claude/GPT",
        "agy:Claude and GPT models:5h",
        "AGY-CLAUDE/GPT-5H",
        false,
    ),
];

/// A reading of a window, and where it is from.
#[derive(Clone, Copy, Debug, Default)]
struct Seen {
    used: f64,
    at: Option<f64>,
    resets: Option<f64>,
    source: Source,
}

type Rows = Vec<(String, Sample)>;
/// The history by window, each reading once: many sessions write the same one.
struct Past {
    of: Vec<(String, Rows)>,
}
impl Past {
    fn rows(&self, kind: &str) -> &[(String, Sample)] {
        let mine = self.of.iter().find(|(k, _)| k == kind);
        mine.map_or(&[], |(_, rows)| rows)
    }
    fn read(keep: &Path, now: f64) -> Past {
        let mut of: Vec<(String, Rows)> = vec![];
        for (kind, s) in forecast::history(keep, now) {
            let at = of.iter().position(|(k, _)| *k == kind);
            let rows = match at {
                Some(i) => &mut of[i].1,
                None => {
                    of.push((kind.clone(), vec![]));
                    &mut of.last_mut().expect("just pushed").1
                }
            };
            rows.push((kind, s));
        }
        for (_, rows) in &mut of {
            rows.sort_by(|a, b| a.1.at.total_cmp(&b.1.at));
            rows.dedup_by(|a, b| a.1 == b.1);
        }
        Past { of }
    }
}

/// What the lanes read of the files, kept until one of them changes or a minute passes.
struct Kept {
    keep: PathBuf,
    stamp: (Option<(SystemTime, u64)>, i64),
    past: std::rc::Rc<Past>,
    capacity: Capacity,
    agy: std::rc::Rc<Value>,
    claude: std::rc::Rc<Value>,
    plans: Option<KeptPlans>,
}
/// The lane estimates and advice use only these parts of the composition. The history, gates,
/// Claude file and clock minute are already covered by the enclosing `Kept` entry.
struct KeptPlans {
    reads: Vec<Read>,
    agy: Value,
    installed: Value,
    login: Value,
    lanes: Lanes,
    balancer_inputs: BalancerInputs,
}

fn same_readings(a: &[Read], b: &[Read]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.vendor == b.vendor
                && a.label == b.label
                && a.used == b.used
                && a.at == b.at
                && a.resets == b.resets
                && a.source == b.source
        })
}

thread_local! {
    static KEPT: RefCell<Option<Kept>> = const { RefCell::new(None) };
}
#[cfg(test)]
thread_local! {
    static PLAN_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
type Files = (
    std::rc::Rc<Past>,
    Capacity,
    std::rc::Rc<Value>,
    std::rc::Rc<Value>,
);
fn files(keep: &Path, now: f64) -> Files {
    let stat = std::fs::metadata(keep.join(forecast::FILE)).ok();
    let stamp = (
        stat.and_then(|m| Some((m.modified().ok()?, m.len()))),
        (now / 60.).floor() as i64,
    );
    KEPT.with(|kept| {
        let mut kept = kept.borrow_mut();
        let same = |k: &Kept| k.keep == keep && k.stamp == stamp;
        if !kept.as_ref().is_some_and(same) {
            let claude = if claude_quota::on(keep) {
                paths::read_json(&keep.join(claude_quota::FILE))
            } else {
                Value::Null
            };
            *kept = Some(Kept {
                keep: keep.to_owned(),
                stamp,
                past: Past::read(keep, now).into(),
                capacity: capacity::read(None, keep, now),
                agy: if agy::enabled() {
                    paths::read_json(&keep.join(agy::FILE)).into()
                } else {
                    Value::Null.into()
                },
                claude: claude.into(),
                plans: None,
            });
        }
        let k = kept.as_ref().expect("just filled");
        (k.past.clone(), k.capacity, k.agy.clone(), k.claude.clone())
    })
}

/// The moment the plans are drawn for: steps of five minutes, or the last reading or reset when
/// that came since. Every mark, clock and forecast hangs on it, all over the page. With a step a
/// minute the whole page, 11 MB, went to the terminal each minute of a panel at rest.
fn moment(now: f64, reads: &[Read]) -> f64 {
    let whole = |at: f64, step: f64| (at / step).floor() * step;
    let minute = whole(now, 60.);
    let news = reads.iter().flat_map(|r| [r.at, r.resets]).flatten();
    news.map(|at| (at / 60.).ceil() * 60.)
        .filter(|at| *at <= minute)
        .fold(whole(now, 300.), f64::max)
}

pub(super) fn read(c: &Composition, keep: &Path, reads: Vec<Read>) -> Lanes {
    let now = moment(c.now, &reads);
    let (past, capacity, agy, claude) = files(keep, now);
    let agy = if c.figure["agy"]["groups"].is_array() {
        &c.figure["agy"]
    } else {
        &*agy
    };
    let installed = &c.csr_cost.uses["installed"];
    let login = &c.figure["agy_login"];
    let balancer_inputs = BalancerInputs::of(&c.bridge);
    let mut all = KEPT.with_borrow_mut(|kept| {
        let kept = kept.as_mut().expect("just filled");
        if let Some(plans) = kept.plans.as_mut().filter(|p| {
            same_readings(&p.reads, &reads)
                && &p.agy == agy
                && &p.installed == installed
                && &p.login == login
        }) {
            if plans.balancer_inputs != balancer_inputs {
                plans.lanes.balancer = usage_balancer::build(&plans.lanes, &balancer_inputs);
                plans.balancer_inputs = balancer_inputs;
            }
            return plans.lanes.clone();
        }
        let mut lanes = plans(
            &reads, &past, &capacity, agy, &claude, installed, login, now,
        );
        lanes.balancer = usage_balancer::build(&lanes, &balancer_inputs);
        kept.plans = Some(KeptPlans {
            reads,
            agy: agy.clone(),
            installed: installed.clone(),
            login: login.clone(),
            lanes: lanes.clone(),
            balancer_inputs,
        });
        lanes
    });
    // These can change even when the plans and their clock have not.
    all.money = money(c);
    all.context = c.figure["ctx"]["tokens"]
        .as_f64()
        .filter(|n| *n > 0.)
        .map_or_else(String::new, |n| format!("{} tokens", short(n)));
    all
}

#[allow(clippy::too_many_arguments)]
fn plans(
    reads: &[Read],
    past: &Past,
    capacity: &Capacity,
    agy: &Value,
    claude: &Value,
    installed: &Value,
    login: &Value,
    now: f64,
) -> Lanes {
    #[cfg(test)]
    PLAN_BUILDS.set(PLAN_BUILDS.get() + 1);
    let mut week = vec![];
    let mut hours = vec![];
    let mut rows: Vec<(Plan, bool, Row)> = vec![];
    for w in &WINDOWS {
        let (seen, shared) = newest(w, reads, past.rows(w.kind), agy);
        let vendor = match w.plan {
            Plan::Claude => "claude",
            Plan::Codex => "codex",
            _ => "agy",
        };
        let away = seen.is_none() && installed[vendor] == false;
        let (name, subject) = match (w.plan.name(), w.week) {
            (name, true) => (name.to_owned(), name.to_owned()),
            (name, false) => (name.to_owned(), format!("{name}'s 5-hour limit")),
        };
        let len = if w.week { WEEK } else { FIVE_HOURS };
        let mut lane = Lane {
            key: w.kind.to_owned(),
            plan: w.plan,
            name,
            subject,
            len,
            shared: shared && w.plan == Plan::Claude,
            ..Lane::default()
        };
        let row = fill(&mut lane, seen, past.rows(w.kind), w.code, now);
        // Signed out, the app takes no work whatever the last number was. Absent: signed in.
        if let Some(why) = login[0].as_str().filter(|_| w.kind.starts_with("agy:")) {
            lane.state = State::SignedOut;
            (lane.low, lane.out, lane.at_reset) = (false, None, None);
            lane.said = capital(why);
            if let Some(at) = lane.resets {
                lane.said += &format!(". Starts anew {}", forecast::clock(at, now));
            }
            if let Some(fix) = login[1].as_str() {
                lane.said += &format!(" · {fix}");
            }
            if let Some(at) = lane.at.filter(|_| lane.used.is_some()) {
                lane.age = ago((now - at).max(0.));
            }
        } else if let Some(row) = row {
            rows.push((w.plan, w.week, row));
        }
        // No plan leaves the picture without a word: the lane stays and says why it is empty.
        if away {
            lane.facts
                .push("Its app was not found on this computer.".into());
        }
        if w.week {
            week.push(lane);
            if w.plan == Plan::Claude {
                week.extend(models(reads, claude, now));
            }
        } else {
            hours.push(lane);
        }
    }
    let mut all = Lanes {
        now,
        week,
        hours,
        ..Lanes::default()
    };
    let covered = coverage(&all);
    all.gaps = covered.as_ref().map_or_else(Vec::new, |(_, gaps)| {
        gaps.iter().map(|(a, b)| (*a, b.min(now + WEEK))).collect()
    });
    all.headline = headline_with_coverage(&all, covered);
    all.advice = advice(&all, &rows, capacity);
    all
}

/// The days (or, over a few hours, the hours) that start within `span` seconds: how far on each
/// starts, and its name.
pub fn ticks(now: f64, span: f64) -> Vec<(f64, String)> {
    use chrono::{Duration, Local, TimeZone, Timelike};
    let Some(from) = Local.timestamp_opt(now as i64, 0).single() else {
        return vec![];
    };
    let mut out = vec![];
    if span > 2. * 86_400. {
        for n in 1..=(span / 86_400.) as i64 + 1 {
            let day = from.date_naive() + Duration::days(n);
            let start = day.and_hms_opt(0, 0, 0);
            // A day without a midnight (a clock change) has no line.
            let start = start.and_then(|t| Local.from_local_datetime(&t).earliest());
            if let Some(start) = start {
                out.push((start.timestamp() as f64, start.format("%a").to_string()));
            }
        }
    } else {
        let past = f64::from(from.minute() * 60 + from.second());
        for n in 1..=(span / HOUR) as i64 + 1 {
            let at = now.floor() - past + n as f64 * HOUR;
            if let Some(t) = Local.timestamp_opt(at as i64, 0).single() {
                out.push((at, t.format("%-I %P").to_string()));
            }
        }
    }
    out.iter_mut().for_each(|t| t.0 -= now);
    out.retain(|t| t.0 > 0. && t.0 < span);
    out
}

/// The newest reading of a window, and whether this session has none of its own.
fn newest(
    w: &Spec,
    reads: &[Read],
    past: &[(String, Sample)],
    agy: &Value,
) -> (Option<Seen>, bool) {
    let label = if w.week { "Week" } else { "5 hours" };
    let own = reads
        .iter()
        .find(|r| r.vendor == w.vendor && r.label == label)
        .and_then(|r| {
            Some(Seen {
                used: r.used?,
                at: r.at,
                resets: r.resets,
                source: r.source,
            })
        });
    let shared = own.is_none();
    // The Antigravity CLI's own file says when a bucket started anew; `limits` calls it empty.
    let bucket = w.kind.strip_prefix("agy:").and_then(|rest| {
        let (group, window) = rest.rsplit_once(':')?;
        debug_assert!(group == AGY_GEMINI || group == AGY_CLAUDE);
        let group = array(&agy["groups"]).iter().find(|g| g["name"] == group)?;
        let b = array(&group["buckets"])
            .iter()
            .find(|b| b["window"] == window)?;
        Some(Seen {
            used: ((1. - b["left"].as_f64()?) * 100.).clamp(0., 100.),
            at: agy["at"].as_f64(),
            resets: b["resets"].as_f64(),
            source: Source::Meter,
        })
    });
    let own = match (bucket, own) {
        (Some(b), Some(o)) if o.at > b.at => Some(o),
        (Some(b), _) => Some(b),
        (None, o) => o,
    };
    let last = past.last().map(|(_, s)| Seen {
        used: s.used,
        at: Some(s.at),
        resets: Some(s.resets),
        source: Source::History,
    });
    let best = match (own, last) {
        // The history rounds nothing, but a second session may write a moment later.
        (Some(o), Some(l)) if l.at > o.at.map(|at| at + 60.) => Some(l),
        (Some(o), _) => Some(o),
        (None, l) => l,
    };
    (best, shared)
}

/// Fill in what the reading says at `now`. The row is the load balancer's view of a fresh one.
fn fill(
    lane: &mut Lane,
    seen: Option<Seen>,
    past: &[(String, Sample)],
    code: &str,
    now: f64,
) -> Option<Row> {
    let Some(seen) = seen else {
        lane.said = "No reading yet".into();
        lane.facts.push("No session has a reading of it.".into());
        return None;
    };
    let clock = |at: f64| forecast::clock(at, now);
    let gone = seen.at.map(|at| (now - at).max(0.));
    lane.at = seen.at;
    let age = gone.map_or("at an unknown time".into(), ago);
    if lane.shared {
        // This session has no windows: the number stands on what the others wrote down.
        lane.age = format!("{age}, from the shared history");
    } else if gone.is_none_or(|g| g >= SAYS_AGE) {
        lane.age = age.clone();
    }
    let source = match (lane.plan, seen.source) {
        (Plan::Claude, Source::Meter) => "Claude Code's report to this session",
        (Plan::Claude, _) => "the history that all sessions on this computer share",
        (Plan::Codex, _) => "Codex's own session records",
        _ => "the Antigravity CLI's usage report",
    };
    lane.facts.push(format!("Read {age}, from {source}."));
    if let Some(back) = seen.resets.filter(|r| *r <= now) {
        lane.state = State::Anew;
        lane.resets = None;
        lane.said = format!("Started anew {}, not read since", clock(back));
        lane.age.clear();
        lane.facts.push(format!(
            "The last number was {:.0}%, before it started anew.",
            seen.used.round()
        ));
        return None;
    }
    lane.used = Some(seen.used);
    lane.resets = seen.resets;
    if let Some(at) = seen.resets {
        let mut points: Vec<(f64, f64)> = past
            .iter()
            .filter(|(_, s)| (s.resets - at).abs() < forecast::SAME_WINDOW && s.at <= now + 60.)
            .map(|(_, s)| (s.at, s.used))
            .collect();
        points.dedup_by(|b, a| b.1 == a.1 && b.0 - a.0 < lane.len / 200.);
        if points.len() > POINTS {
            let step = points.len().div_ceil(POINTS);
            let last = points[points.len() - 1];
            points = points.into_iter().step_by(step).collect();
            if points.last() != Some(&last) {
                points.push(last);
            }
        }
        lane.points = points;
    }
    let back = match seen.resets {
        Some(at) => format!("Starts anew {}", clock(at)),
        None => "No reset time yet".into(),
    };
    if gone.is_none_or(|g| g > capacity::MAX_AGE_SECS as f64) {
        lane.state = State::Old;
        lane.said = format!("Too old for a forecast. {back}");
        return None;
    }
    let row = seen.resets.and_then(|at| {
        Row::of(
            past, &lane.key, code, &lane.name, lane.len, seen.used, at, now,
        )
    });
    lane.low = contract::sev_for(seen.used) == "red";
    if seen.used >= 100. {
        lane.state = State::Empty;
        lane.said = match seen.resets {
            Some(at) => format!("Empty until {}", clock(at)),
            None => "Empty".into(),
        };
        return row;
    }
    let pace = row.as_ref().and_then(|r| r.estimate);
    lane.at_reset = pace.map(|e| e.at_reset);
    lane.out = pace.and_then(|e| e.runs_out);
    (lane.state, lane.said) = match (lane.out, pace, seen.resets) {
        (Some(out), _, Some(at)) => (
            State::RunsOut,
            format!("Runs out about {}, back {}", clock(out), clock(at)),
        ),
        (_, pace, Some(at)) if lane.low => (
            if pace.is_some() {
                State::Lasts
            } else {
                State::Early
            },
            format!("Starts anew {}", clock(at)),
        ),
        (_, Some(e), Some(at)) => (
            State::Lasts,
            format!(
                "About {:.0}% used at its reset {}",
                e.at_reset.min(100.).round(),
                clock(at)
            ),
        ),
        (_, _, Some(_)) => (State::Early, format!("Too early for a forecast. {back}")),
        _ => (State::Early, back),
    };
    if lane.low {
        lane.said = format!("Almost gone. {}", lane.said);
    }
    if pace.is_some_and(|e| e.blended) {
        lane.facts
            .push("The forecast also uses how full earlier ones got.".into());
    }
    row
}

/// "just now", "25 min ago", "3h 10m ago".
fn ago(gone: f64) -> String {
    match (gone / 60.).floor() as i64 {
        0 => "just now".into(),
        n @ 1..=59 => format!("{n} min ago"),
        _ => format!("{} ago", forecast::until(gone)),
    }
}

/// A model with a limit of its own inside Claude's week. Its reading is kept past the hour the old
/// page draws it.
fn models(reads: &[Read], kept: &Value, now: f64) -> Vec<Lane> {
    let shown = reads.iter().filter_map(|r| {
        let model = r.label.strip_suffix(", this week")?;
        let seen = Seen {
            used: r.used?,
            at: r.at,
            resets: r.resets,
            source: Source::Meter,
        };
        (r.vendor == "Claude").then(|| (model.to_owned(), seen))
    });
    let mut all: Vec<(String, Seen)> = shown.collect();
    for r in array(&kept["scoped"]) {
        let model = string(&r["model"]);
        let Some(used) = r["used"].as_f64().filter(|_| !model.is_empty()) else {
            continue;
        };
        let seen = Seen {
            used,
            at: kept["at"].as_f64(),
            resets: r["resets"].as_f64(),
            source: Source::Meter,
        };
        match all.iter_mut().find(|(m, _)| m == model) {
            Some((_, s)) => *s = seen,
            None => all.push((model.to_owned(), seen)),
        }
    }
    all.into_iter()
        .map(|(model, seen)| {
            let mut lane = Lane {
                key: format!("model:{model}"),
                name: model.clone(),
                subject: model.clone(),
                len: WEEK,
                ..Lane::default()
            };
            // It has no history of its own: the pace is this reading's alone.
            fill(&mut lane, Some(seen), &[], &model, now);
            lane.facts[0] = format!(
                "Read {}, from the limits of your Claude account.",
                seen.at
                    .map_or("at an unknown time".into(), |at| ago((now - at).max(0.)))
            );
            lane.facts
                .push(format!("{model} counts toward Claude's week too."));
            lane
        })
        .collect()
}

/// The windows that warn, the first to bite first: empty now, then by when each runs out, then
/// the ones that are almost gone and still last.
pub fn warnings(all: &Lanes) -> Vec<&Lane> {
    let lanes = all.week.iter().chain(&all.hours);
    let mut bad: Vec<&Lane> = lanes.filter(|l| l.warns()).collect();
    let when = |l: &Lane| match l.state {
        State::Empty => (0, -l.resets.unwrap_or(f64::MAX)),
        State::RunsOut => (1, l.out.unwrap_or(f64::MAX)),
        _ => (2, l.resets.unwrap_or(f64::MAX)),
    };
    bad.sort_by(|a, b| {
        let (a, b) = (when(a), when(b));
        a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1))
    });
    bad
}

/// Intervals when a forecast window has quota, including repeated resets. The estimate is
/// expressed as use at the next reset; its remaining slope continues from zero after that reset.
type Interval = (f64, f64);

fn quota_intervals(lane: &Lane, now: f64, end: f64) -> Option<Vec<Interval>> {
    if !matches!(lane.state, State::Lasts | State::RunsOut) {
        return None;
    }
    let reset = lane.resets.filter(|r| *r > now)?;
    let rate = (lane.at_reset? - lane.used?).max(0.) / (reset - now);
    let mut intervals = vec![(now, lane.out.unwrap_or(reset).min(end))];
    let mut start = reset;
    while start < end {
        let stop = (start + lane.len).min(end);
        intervals.push((start, (start + 100. / rate).min(stop)));
        start += lane.len;
    }
    Some(intervals)
}

/// The plans with a forecast, and when none of them has quota. A gap is a statement about every
/// plan, so a plan that may have quota but has no forecast yet leaves the gaps unknown (None).
/// Unknown model-specific limits do not close the plan as a whole.
type Coverage = (Vec<Plan>, Vec<Interval>);

fn coverage(all: &Lanes) -> Option<Coverage> {
    let horizon = all.now + WEEK;
    // Look one more week ahead only to name the actual end of a gap that begins this week.
    let end = horizon + WEEK;
    let mut plans = vec![];
    let mut available = vec![];
    let mut unknown = false;
    for week in all.week.iter().filter(|l| !l.key.starts_with("model:")) {
        let Some(mut intervals) = quota_intervals(week, all.now, end) else {
            // Just reset, or read too long ago: nobody knows that it is empty.
            unknown |= matches!(week.state, State::Early | State::Old | State::Anew);
            // An empty plan has quota again from its reset.
            if let (State::Empty, Some(back)) = (week.state, week.resets) {
                available.push((back, back + week.len));
            }
            continue;
        };
        // A 5-hour limit closes its plan only until its own reset, and only when it is empty or
        // on course to be. One that was read long ago, or has no pace yet, closes nothing.
        for hour in all.hours.iter().filter(|l| l.plan == week.plan) {
            let shut = match hour.state {
                State::Empty => Some(all.now),
                State::RunsOut => hour.out,
                _ => None,
            };
            let (Some(shut), Some(open)) = (shut, hour.resets) else {
                continue;
            };
            intervals = intervals
                .iter()
                .flat_map(|&(a, b)| [(a, b.min(shut)), (a.max(open), b)])
                .filter(|(a, b)| a < b)
                .collect();
        }
        if !intervals.is_empty() {
            plans.push(week.plan);
            available.extend(intervals);
        }
    }
    if plans.is_empty() {
        return None;
    }
    available.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut covered = all.now;
    let mut gaps = Vec::new();
    for (start, stop) in available {
        if covered >= horizon {
            break;
        }
        if start > covered + 0.001 {
            gaps.push((covered, start));
        }
        covered = covered.max(stop);
    }
    if covered < horizon {
        gaps.push((covered, end));
    }
    (gaps.is_empty() || !unknown).then_some((plans, gaps))
}

/// What runs out, and when: at most two windows by name, of any length.
#[cfg(any(test, feature = "test-seams"))]
pub(super) fn headline(all: &Lanes) -> Headline {
    headline_with_coverage(all, coverage(all))
}

fn headline_with_coverage(all: &Lanes, covered: Option<Coverage>) -> Headline {
    let lanes = || all.week.iter().chain(&all.hours);
    let clock = |at: Option<f64>| at.map(|at| forecast::clock(at, all.now));
    let bad = warnings(all);
    // A model's own quota is a distinct warning, even when its plan still has room.
    // Empty and short-window warnings retain their priority.
    if !bad.iter().any(|l| l.state == State::Empty || l.len < WEEK) {
        if let Some((model, used)) = bad
            .iter()
            .filter(|l| l.low && l.key.starts_with("model:"))
            .find_map(|l| l.used.map(|used| (l, used)))
        {
            return Headline {
                text: format!("{} quota is {:.0}% used.", model.name, used),
                warns: true,
                ..Headline::default()
            };
        }
    }
    let urgent = bad
        .iter()
        .any(|l| l.low || l.state == State::Empty || l.len < WEEK || l.key.starts_with("model:"));
    if !urgent {
        if let Some((plans, gaps)) = covered {
            let gap = gaps.first().copied();
            let text = match gap {
                None => "You're fine this week.".into(),
                Some((out, back)) if plans.len() == 1 => {
                    format!(
                        "At this pace {} runs out {}, full again {}.",
                        plans[0].name(),
                        forecast::clock(out, all.now),
                        forecast::clock(back, all.now)
                    )
                }
                Some((out, back)) => format!(
                    "No plan has quota {} to {}.",
                    forecast::clock(out, all.now),
                    forecast::clock(back, all.now)
                ),
            };
            return Headline {
                text,
                warns: gap.is_some(),
                ..Headline::default()
            };
        }
    }
    if let Some(first) = bad.first() {
        let left = |l: &Lane| (100. - l.used.unwrap_or(0.)).max(0.).ceil();
        let back = clock(first.resets);
        let mut text = match (first.state, clock(first.out), &back) {
            (State::Empty, _, Some(back)) => format!("{} is empty until {back}", first.subject),
            (State::Empty, _, None) => format!("{} is empty", first.subject),
            (_, Some(out), _) => format!("At this pace {} runs out {out}", first.subject),
            _ => format!("{} is almost gone, {}% left", first.subject, left(first)),
        };
        // An empty plan is the first thing to know. Give the next run-out its own sentence
        // so the drawing can keep the date, shorten it to a day, or omit that sentence.
        if first.state == State::Empty && bad.len() == 2 {
            let second = bad[1];
            if let Some(out) = second.out.filter(|_| second.state == State::RunsOut) {
                let primary = format!("{text}.");
                let day = chrono::DateTime::from_timestamp(out as i64, 0)
                    .map(|t| t.with_timezone(&chrono::Local).format("%a").to_string())
                    .unwrap_or_default();
                let exact = forecast::clock(out, all.now);
                let who = &second.subject;
                return Headline {
                    text: format!("{primary} {who} runs out {exact}."),
                    warns: true,
                    shorter: vec![format!("{primary} {who} runs out {day}."), primary],
                };
            }
        }
        if let Some(l) = bad.get(1) {
            // "At this pace Claude's 5-hour limit runs out 7:08 pm, its week Fri 9:00 am".
            let model = |l: &Lane| l.key.starts_with("model:");
            let who = if l.plan != first.plan || model(l) || model(first) {
                l.subject.as_str()
            } else if l.len >= WEEK {
                "its week"
            } else {
                "its 5-hour limit"
            };
            let same = l.state == first.state;
            text += &match (l.state, clock(l.out), clock(l.resets)) {
                (State::Empty, _, Some(back)) if same => format!(", {who} until {back}"),
                (State::Empty, _, _) => format!(", {who} is empty"),
                (_, Some(out), _) if same => format!(", {who} {out}"),
                (_, Some(out), _) => format!(", at this pace {who} runs out {out}"),
                _ => format!(", {who} is almost gone, {}% left", left(l)),
            };
        } else if let (State::RunsOut | State::Lasts | State::Early, Some(back)) =
            (first.state, back)
        {
            text += &format!(", resets {back}");
        }
        let more = match bad.len() {
            0..=2 => "",
            3 => ", and one more",
            _ => ", and others",
        };
        text = format!("{text}{more}.");
        if bad.len() == 1 && first.low {
            let alternative = all
                .week
                .iter()
                .filter(|l| l.plan != first.plan && !l.key.starts_with("model:") && l.fresh())
                .filter(|l| {
                    lanes()
                        .filter(|w| w.plan == l.plan && w.fresh() && !w.key.starts_with("model:"))
                        .all(|w| {
                            !w.warns()
                                && w.used.is_some_and(|u| {
                                    u <= crate::bridge::offer::TARGET_HEADROOM_MAX_USED_PCT
                                })
                        })
                })
                .min_by(|a, b| {
                    a.resets
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b.resets.unwrap_or(f64::INFINITY))
                });
            if let Some(l) = alternative {
                text += &format!(" {} has room.", l.plan.name());
            }
        }
        return Headline {
            text,
            warns: bad.iter().take(2).any(|l| l.low),
            ..Headline::default()
        };
    }
    // A window that has not begun has no reset, and nothing of it is used. A 5-hour window that
    // nobody ever reported may be one the plan does not have.
    let begun = |l: &&Lane| match l.state {
        State::Never => l.len >= WEEK,
        _ => l.resets.is_some() || l.used.is_none_or(|n| n >= 1.),
    };
    let lanes = || lanes().filter(begun);
    let count = |f: fn(&Lane) -> bool| lanes().filter(|l| f(l)).count();
    let (total, lasts) = (lanes().count(), count(|l| l.state == State::Lasts));
    let text = if lasts > 0 && lasts == total {
        "All plans last until their reset.".into()
    } else if count(Lane::fresh) == 0 {
        match lanes()
            .filter_map(|l| l.at.filter(|_| l.used.is_some()))
            .reduce(f64::max)
        {
            Some(at) => format!(
                "Every reading is old. The newest is from {}.",
                ago(all.now - at)
            ),
            None if lanes().any(|l| l.state == State::Anew) => {
                "Your plans started anew and were not read since.".into()
            }
            None => "No plan was read yet.".into(),
        }
    } else if lasts == 0 {
        "Too early to say when a plan runs out.".into()
    } else if lanes().all(Lane::fresh) {
        // Some windows are young: no pace yet, and nothing that warns.
        "So far, no plan runs out before its reset.".into()
    } else {
        "Every plan with a fresh reading lasts until its reset.".into()
    };
    Headline {
        text,
        ..Headline::default()
    }
}

/// The gates' view of a plan: percent left and the floor under which it takes no work.
pub(super) fn floor(cap: &Capacity, plan: Plan) -> Pct {
    match plan {
        Plan::Claude => cap.plan,
        Plan::Codex => cap.codex,
        Plan::Gemini => cap.agy_gemini,
        Plan::Antigravity => cap.agy,
    }
}

fn advice(all: &Lanes, rows: &[(Plan, bool, Row)], cap: &Capacity) -> Advice {
    let lanes = |plan: Plan| {
        let mine = move |l: &&Lane| l.plan == plan && l.fresh() && !l.key.starts_with("model:");
        all.week.iter().chain(&all.hours).filter(mine)
    };
    let claude: Vec<Row> = rows
        .iter()
        .filter(|(p, _, _)| *p == Plan::Claude)
        .map(|(_, _, r)| r.clone())
        .collect();
    let mut meters: Vec<Meter> = vec![];
    for plan in [Plan::Claude, Plan::Codex, Plan::Gemini, Plan::Antigravity] {
        for l in lanes(plan) {
            let week = l.len >= WEEK;
            let row = rows.iter().find(|(p, w, _)| *p == plan && *w == week);
            if plan == Plan::Claude && row.is_some() {
                continue;
            }
            meters.push(Meter {
                vendor: match plan {
                    Plan::Claude => "Claude",
                    Plan::Codex => "Codex",
                    Plan::Gemini => "Gemini",
                    _ => "Claude/GPT",
                }
                .into(),
                kind: l.key.clone(),
                code: match (plan, week) {
                    (Plan::Claude, true) => "7D",
                    (Plan::Claude, false) => "5H",
                    (_, true) => "-7D",
                    (_, false) => "-5H",
                }
                .into(),
                name: l.name.clone(),
                len: l.len,
                used: l.used,
                at: l.at,
                resets: l.resets,
                row: row.map(|(_, _, r)| r.clone()),
            });
        }
    }
    // The meters the load balancer could not read itself are filled in from the lanes: its words
    // must not call a plan full that the lane beside them shows with room.
    let filled = |plan: Plan| {
        let week = lanes(plan).find(|l| l.len >= WEEK).and_then(|l| l.used);
        let gate = floor(cap, plan);
        let away = |l: &Lane| l.plan == plan && l.state == State::SignedOut;
        Pct {
            left: gate
                .left
                .filter(|_| !all.week.iter().any(away))
                .or(week.map(|u| 100. - u)),
            floor: gate.floor,
        }
    };
    let cap = &Capacity {
        plan: filled(Plan::Claude),
        codex: filled(Plan::Codex),
        agy_gemini: filled(Plan::Gemini),
        agy: filled(Plan::Antigravity),
        ..*cap
    };
    let remaining = |l: &Lane| (100. - l.used.unwrap_or(0.)).max(0.).round();
    let again = |l: &Lane| {
        l.resets.map_or(String::new(), |at| {
            format!(", full again {}", forecast::clock(at, all.now))
        })
    };
    let (mut big, mut normal, mut small, mut shut) = (vec![], vec![], vec![], vec![]);
    for room in forecast_head::rooms(&claude, &meters, all.now) {
        let Some(plan) = Plan::of_room(&room.label) else {
            continue;
        };
        // It runs out, and it is far gone already: the old card's amber by use. One that is only on
        // course to run out still takes normal work.
        let far = |l: &Lane| contract::sev_for(l.used.unwrap_or(0.)) != "ok";
        let ends = lanes(plan).any(|l| l.state == State::RunsOut && far(l));
        let gate = floor(cap, plan);
        // The gates look at the week alone; a 5-hour window that is almost gone shuts it too.
        let gone = lanes(plan).find(|l| l.low);
        let shuts = match (gone, gate.left) {
            (Some(l), _) if l.state == State::Empty => Some(format!("Empty{}", again(l))),
            (Some(l), _) if l.len < WEEK => {
                Some(format!("5-hour limit, {}% left{}", remaining(l), again(l)))
            }
            (Some(l), _) => Some(format!("{}% left{}", remaining(l), again(l))),
            (None, Some(left)) if gate.has_room() == Some(false) => {
                let back = lanes(plan)
                    .find(|l| l.len >= WEEK)
                    .map_or(String::new(), again);
                Some(if back.is_empty() {
                    format!(
                        "{:.0}% left, and the Bridge gives no work under {:.0}%",
                        left.max(0.),
                        gate.floor
                    )
                } else {
                    format!("{:.0}% left{back}", left.max(0.))
                })
            }
            _ => None,
        };
        if let Some(why) = shuts {
            shut.push((plan, why));
        } else if ends {
            small.push(plan);
        } else if room.open {
            big.push(plan);
        } else {
            normal.push(plan);
        }
    }
    // Normal work goes first to the plan that lasts, then to the one that lasts longest.
    let ends = |plan: Plan| {
        let out = lanes(plan).filter_map(|l| l.out).reduce(f64::min);
        out.unwrap_or(f64::MAX)
    };
    normal.sort_by(|a, b| ends(*b).total_cmp(&ends(*a)));
    let why = |plan: Plan, big: bool| {
        let l = lanes(plan).max_by(|a, b| {
            let rank = |l: &Lane| (l.out.is_some(), big && l.len >= WEEK);
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.used.unwrap_or(0.).total_cmp(&b.used.unwrap_or(0.)))
        });
        l.map(|l| {
            let of = if l.len < WEEK { "5-hour limit, " } else { "" };
            let left = format!("{of}{}% left", remaining(l));
            if let Some(out) = l.out {
                let day = |at| {
                    let clock = forecast::clock(at, all.now);
                    if clock.as_bytes().get(3) == Some(&b' ')
                        && clock.as_bytes()[0].is_ascii_alphabetic()
                    {
                        clock[..3].to_owned()
                    } else {
                        clock
                    }
                };
                let back = l
                    .resets
                    .map_or(String::new(), |at| format!(", full again {}", day(at)));
                format!("{left}. Runs out {} at this pace{}", day(out), back)
            } else {
                format!("{left}{}", again(l))
            }
        })
        .unwrap_or_default()
    };
    let list = |plans: &[Plan]| {
        let names: Vec<&str> = plans.iter().map(|p| p.name()).collect();
        names.join(", then ")
    };
    let reasons = |plans: &[Plan], big: bool| {
        plans
            .iter()
            .take(2)
            .map(|p| {
                let reason = why(*p, big);
                if big || plans.len() > 1 {
                    format!("{}: {reason}", p.name())
                } else {
                    capital(&reason)
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut rows: Vec<(&'static str, String, String)> = vec![];
    let none = big.is_empty() && normal.is_empty() && small.is_empty();
    if none && shut.is_empty() {
        return Advice {
            short: "No advice without a fresh reading.".into(),
            ..Advice::default()
        };
    }
    if !none {
        rows.push(match big.first() {
            Some(_) => ("Big jobs", list(&big), reasons(&big, true)),
            None => ("Big jobs", "None lasts for them".into(), String::new()),
        });
        // Where both can do it, the one without room for big jobs takes the normal ones.
        rows.push(match (normal.first(), big.first()) {
            (Some(_), _) => ("Normal work", list(&normal), reasons(&normal, false)),
            (None, Some(_)) => ("Normal work", "The same plans".into(), String::new()),
            (None, None) => ("Normal work", "None lasts for it".into(), String::new()),
        });
    }
    if let Some(first) = small.first() {
        let until = lanes(*first).filter_map(|l| l.out).reduce(f64::min);
        let until = until.map(|at| forecast::clock(at, all.now));
        rows.push((
            "Small jobs",
            list(&small),
            format!("Runs out about {}", until.unwrap_or_default()),
        ));
    }
    let closed: Vec<Plan> = shut.iter().map(|s| s.0).collect();
    if let [(_, only)] = &shut[..] {
        rows.push(("Not now", list(&closed), capital(only)));
    } else if !shut.is_empty() {
        let why = shut.iter().map(|(p, why)| format!("{}: {why}", p.name()));
        let why: Vec<String> = why.collect();
        rows.push((
            "Not now",
            list(&closed).replace(", then ", ", "),
            why.join(". "),
        ));
    }
    let unsure: Vec<Plan> = [Plan::Claude, Plan::Codex, Plan::Gemini, Plan::Antigravity]
        .into_iter()
        .filter(|p| {
            let mut week = all.week.iter().filter(|l| l.plan == *p);
            week.next()
                .is_some_and(|l| matches!(l.state, State::Old | State::Anew))
        })
        .collect();
    if !unsure.is_empty() {
        let names = list(&unsure).replace(", then ", ", ");
        rows.push(("Unknown", names, "No fresh reading".into()));
    }
    let away = || {
        let lanes = all.week.iter();
        lanes.filter(|l| l.state == State::SignedOut)
    };
    if let Some(first) = away().next() {
        let names: Vec<&str> = away().map(|l| l.name.as_str()).collect();
        let fix = first.said.split_once(" · ").map(|(_, fix)| capital(fix));
        rows.push(("Signed out", names.join(", "), fix.unwrap_or_default()));
    }
    let two = |plans: &[Plan]| list(&plans[..plans.len().min(2)]);
    let short = if !big.is_empty() {
        format!("Big jobs: {}.", two(&big))
    } else if !normal.is_empty() {
        format!("Normal work: {}. None lasts for big jobs.", two(&normal))
    } else if !small.is_empty() {
        format!("Small jobs only: {}.", two(&small))
    } else if closed.iter().all(|p| lanes(*p).any(|l| l.low)) {
        // Every plan is low now, not only on course to be.
        "Every plan is almost gone. Hold other work until a reset.".into()
    } else {
        "No plan is over the Bridge's floor. New work waits for a reset.".into()
    };
    Advice {
        short,
        rows,
        plan_order: big
            .into_iter()
            .chain(closed)
            .chain(normal)
            .chain(small)
            .collect(),
    }
}

fn capital(s: &str) -> String {
    let mut letters = s.chars();
    let first = letters.next().map(|a| a.to_uppercase().to_string());
    first.map_or(String::new(), |a| a + letters.as_str())
}

/// The API lanes' credit, in the words and sums of the old block (`usage_api`).
fn money(c: &Composition) -> Option<Money> {
    let credit = c.credit.as_ref().filter(|v| !v.unconfigured)?;
    let old = super::usage_page::api_text(c);
    let left = credit.left.max(0.);
    let amount = credit.amount.filter(|a| *a > 0.);
    let dollars = |v: f64| {
        let text = format!("{v:.2}");
        text.strip_suffix(".00").unwrap_or(&text).to_owned()
    };
    let source = old
        .first()
        .and_then(|l| l.rsplit(" · ").next())
        .filter(|s| !s.contains('$'));
    // Who runs now, and what the wallet says of itself.
    let rest = old.get(1).filter(|_| old.len() > 2);
    let rest = rest.into_iter().flat_map(|l| l.split(" · "));
    let rest = rest.filter(|s| !s.starts_with("spent "));
    let note: Vec<&str> = source.into_iter().chain(rest).collect();
    Some(Money {
        left: match amount {
            Some(a) => format!("${left:.2} left of ${}", dollars(a)),
            None => format!("${left:.2} left"),
        },
        share: amount.map(|a| ((a - left) / a).clamp(0., 1.) as f32),
        spent: format!("Today ${:.2}, 7 days ${:.2}", credit.today, credit.week),
        lasts: match credit.days() {
            _ if left <= 0. => "Used up".into(),
            Some(d) if d < 1. => "Runs out in under a day at this week's pace".into(),
            Some(d) => format!("About {} days at this week's pace", d.round() as i64),
            None => String::new(),
        },
        note: note.join(", "),
    })
}

#[cfg(test)]
#[path = "usage_lanes_tests.rs"]
mod tests;
