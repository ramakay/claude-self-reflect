//! "Where the work stands": the four lines of the sheet a tap on the masthead name opens
//! (DESIGN §4). Each line names its source; the pane works in any repo, so the release charter
//! and `.plans/` files are never a source.
//!
//! - Done: the session story's newest entry (its claim; "(not checked)" when no receipt grounds
//!   it), else the commits in the session's repo since its last compaction or 12 hours ago.
//! - Now: live bridge worker runs and running API-lane workers, else the session's turn state.
//! - Next: the bridge's next task, else the dreamer's next step for a should-be item, else
//!   "Unknown."
//! - Blocked: only what stops work: asks waiting for you.
//!
//! The commit count comes from `git log`, run on a thread with a [`GIT_TIMEOUT`] limit and kept
//! for [`GIT_EVERY`] seconds: a frame only reads what the last run found.
use super::render::instrument::Composition;
use super::{array, string};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The sheet's title: the story card's own title, so one title means one thing.
pub const TITLE: &str = "Where the work stands";
/// The Blocked line when nothing waits for you.
pub const NOTHING_BLOCKS: &str = "Nothing blocks the work.";
/// The longest `git log` may take.
pub const GIT_TIMEOUT: Duration = Duration::from_millis(300);
/// How long a commit count is kept before a frame asks for a new one.
pub const GIT_EVERY: f64 = 60.;
/// The window the commit count looks back at most.
pub const GIT_WINDOW: f64 = 12. * 3600.;

/// One line of the sheet: its label, its sentence, quiet words after it, and its source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub label: String,
    pub text: String,
    #[serde(default)]
    pub note: String,
    pub source: String,
}

/// Commits in the session's repo since `since`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Commits {
    pub count: usize,
    pub since: f64,
}

/// What the four lines read, gathered from the composition.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    /// The story's newest entry: its claim, and whether a receipt grounds it.
    pub story: Option<(String, bool)>,
    pub commits: Option<Commits>,
    /// Live bridge worker runs: (vendor, run label).
    pub runs: Vec<(String, String)>,
    /// API-lane workers running on this Mac.
    pub api: usize,
    pub busy: bool,
    pub next_task: Option<String>,
    pub next_step: Option<String>,
    pub asks: usize,
}

impl Facts {
    /// From the composition, the session's data `s`, and the commit count the last `git log`
    /// found.
    pub fn of(c: &Composition, s: &Value, commits: Option<Commits>) -> Facts {
        let story = c.shifts.iter().find_map(|e| {
            let claim = string(&e["claim"]).trim();
            (!claim.is_empty()).then(|| (claim.to_owned(), e["grounded"] == true))
        });
        let runs = c
            .bridge
            .team
            .iter()
            .filter(|m| !m.you && matches!(m.state.as_str(), "running" | "busy"))
            .filter_map(|m| {
                m.run
                    .as_ref()
                    .map(|r| (m.vendor().to_owned(), r.label.clone()))
            })
            .collect();
        let next_step = c
            .should_be
            .iter()
            .find_map(|i| i["next"].as_str().map(str::trim).filter(|t| !t.is_empty()))
            .map(str::to_owned);
        Facts {
            story,
            commits,
            runs,
            api: c.credit.as_ref().map_or(0, |cr| cr.active),
            busy: s["busy"] == true,
            next_task: c
                .bridge
                .card
                .next_task
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned),
            next_step,
            asks: c.bridge.card.waiting_rows.len(),
        }
    }
}

/// `text` as a sentence: a capital first letter and a full stop.
pub fn sentence(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The local clock time of `at`, `09:10`.
pub fn clock(at: f64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map_or_else(String::new, |t| t.format("%H:%M").to_string())
}

/// The four lines: Done, Now, Next, Blocked.
pub fn lines(f: &Facts) -> Vec<Line> {
    let done = match (&f.story, f.commits) {
        (Some((claim, grounded)), _) => Line {
            label: "Done".into(),
            text: sentence(claim),
            note: if *grounded {
                String::new()
            } else {
                "(not checked)".into()
            },
            source: "the session story's newest entry".into(),
        },
        (None, Some(c)) => Line {
            label: "Done".into(),
            text: if c.count == 0 {
                format!("No commits in this repo since {}.", clock(c.since))
            } else {
                format!(
                    "{} in this repo since {}.",
                    plural(c.count, "commit", "commits"),
                    clock(c.since)
                )
            },
            note: String::new(),
            source: "git log in the session's folder".into(),
        },
        (None, None) => Line {
            label: "Done".into(),
            text: "Unknown.".into(),
            note: String::new(),
            source: "no story yet, and git log gave no answer".into(),
        },
    };
    let mut now = vec![];
    if let Some((vendor, label)) = f.runs.first() {
        now.push(format!("{vendor} runs \"{label}\"."));
        if f.runs.len() > 1 {
            now.push(format!(
                "{} more.",
                plural(f.runs.len() - 1, "worker runs", "workers run")
            ));
        }
    }
    if f.api > 0 {
        now.push(format!(
            "{}.",
            plural(f.api, "API worker runs", "API workers run")
        ));
    }
    let now = if now.is_empty() {
        Line {
            label: "Now".into(),
            text: if f.busy {
                "Claude works on your prompt.".into()
            } else {
                "Claude waits for your prompt.".into()
            },
            note: String::new(),
            source: "the session's turn state".into(),
        }
    } else {
        Line {
            label: "Now".into(),
            text: now.join(" "),
            note: String::new(),
            source: "bridge runs and API-lane live files".into(),
        }
    };
    let next = match (&f.next_task, &f.next_step) {
        (Some(task), _) => Line {
            label: "Next".into(),
            text: sentence(task),
            note: String::new(),
            source: "the bridge's next task".into(),
        },
        (None, Some(step)) => Line {
            label: "Next".into(),
            text: sentence(step),
            note: String::new(),
            source: "the dreamer's last look".into(),
        },
        (None, None) => Line {
            label: "Next".into(),
            text: "Unknown.".into(),
            note: String::new(),
            source: "no bridge task and no next step from a look".into(),
        },
    };
    let blocked = Line {
        label: "Blocked".into(),
        text: match f.asks {
            0 => NOTHING_BLOCKS.into(),
            1 => "1 ask waits for you.".into(),
            n => format!("{n} asks wait for you."),
        },
        note: String::new(),
        source: "bridge asks that wait for you".into(),
    };
    vec![done, now, next, blocked]
}

/// Where the commit window starts: the session's last compaction, or the hour 12 hours ago if
/// later. The hour keeps the words ("since 05:00") from changing every minute.
pub fn window_start(s: &Value, now: f64) -> f64 {
    let hour = ((now - GIT_WINDOW) / 3600.).floor() * 3600.;
    array(&s["compacts"])
        .iter()
        .filter_map(Value::as_f64)
        .fold(hour, f64::max)
}

/// Commit times (`%ct`, one a line) at or after `since`, counted.
pub fn count_since(out: &str, since: f64) -> usize {
    out.lines()
        .filter_map(|l| l.trim().parse::<f64>().ok())
        .filter(|t| *t >= since)
        .count()
}

/// `git log` in `cwd`: the newest 500 commit times, or `None` when git fails or takes longer
/// than `timeout` (the process is then killed).
pub fn git_times(cwd: &Path, timeout: Duration) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut child = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["log", "--max-count=500", "--format=%ct"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(Some(_)) => return None,
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut out = String::new();
    child.stdout.take()?.read_to_string(&mut out).ok()?;
    Some(out)
}

/// What the last `git log` of a folder found: when it was asked, and its output.
type GitKept = HashMap<PathBuf, (f64, Option<String>)>;

fn git_kept() -> &'static Mutex<GitKept> {
    static KEPT: OnceLock<Mutex<GitKept>> = OnceLock::new();
    KEPT.get_or_init(Default::default)
}

/// The commits in `cwd` since `since`, as the last `git log` found them. A count older than
/// [`GIT_EVERY`] asks a thread for a new one; this call never waits for git.
pub fn commits(cwd: &Path, since: f64, now: f64) -> Option<Commits> {
    if cwd.as_os_str().is_empty() || !cwd.is_dir() {
        return None;
    }
    let mut kept = git_kept().lock().unwrap_or_else(|e| e.into_inner());
    let entry = kept.get(cwd).cloned();
    if entry
        .as_ref()
        .is_none_or(|(at, _)| now - at >= GIT_EVERY || now < *at)
    {
        // Asked now, so the next frames do not start a second run while this one works.
        let out = entry.as_ref().and_then(|(_, out)| out.clone());
        kept.insert(cwd.to_path_buf(), (now, out));
        if kept.len() > 64 {
            kept.retain(|_, (at, _)| now - *at < GIT_EVERY);
        }
        let cwd = cwd.to_path_buf();
        std::thread::spawn(move || {
            let out = git_times(&cwd, GIT_TIMEOUT);
            let mut kept = git_kept().lock().unwrap_or_else(|e| e.into_inner());
            kept.insert(cwd, (now, out));
        });
    }
    let out = entry.and_then(|(_, out)| out)?;
    Some(Commits {
        count: count_since(&out, since),
        since,
    })
}

/// The sheet's popup item id (an `ObsCard::Bridge` item, as the Team sheet is).
pub const ID: &str = "stands";
/// The chart's title, unit and the sheet's one footnote.
pub const CHART: &str = "Cost and value this session";
pub const UNIT: &str = "in input-price tokens";
pub const RINGS: &str = "Self-Reflect this session";
pub const FOOTNOTE: &str = "* Estimate. c copies each row with its source.";

/// One row of the waterfall.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub label: String,
    /// `gain` (adds), `cost` (takes away), `total` (a running total), `net` (the last total).
    pub kind: String,
    /// `None`: not measured, drawn hatched with "unknown".
    pub value: Option<f64>,
    pub text: String,
    pub source: String,
}

/// One ring of "Self-Reflect this session", as the Usage card draws it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Ring {
    pub number: String,
    pub label: String,
    pub fill: Option<f64>,
}

/// Everything the sheet draws. No field ticks with the clock: the picture is drawn again only
/// when a fact changes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sheet {
    /// The shown name, the address when it differs, and "named Wed 7:14 pm" when the name is
    /// over a day old.
    pub name: String,
    pub address: String,
    pub named: String,
    pub lines: Vec<Line>,
    pub headline: String,
    pub bars: Vec<Bar>,
    /// "1.4M Gemini tokens", outside the sum; empty when Neon read no look.
    pub gemini: String,
    /// "What the recalls replaced: unknown." when recalls were used.
    pub recalls: String,
    pub rings: Vec<Ring>,
    /// What the Compaction cost row's detail holds: the summarizer's measured requests.
    pub check: String,
}

/// The waterfall's rows from a session's value, in the chart's order.
pub fn bars(v: &super::session_value::SessionValue) -> Vec<Bar> {
    let bar = |label: &str, kind: &str, f: super::session_value::Figure, source: &str| Bar {
        label: label.into(),
        kind: kind.into(),
        value: f.value,
        text: f.text(),
        source: source.into(),
    };
    vec![
        bar(
            "Saved by compaction",
            "gain",
            v.saved,
            "the payback tally's cache model: requests after each compaction × the saving per request",
        ),
        bar(
            "\u{2212} Compaction cost",
            "cost",
            v.compaction_cost,
            "the payback tally's cache model: each compaction's own request",
        ),
        bar(
            "= Net from compaction",
            "total",
            v.net_compaction,
            "the tally: the tokens saved ring",
        ),
        bar(
            "\u{2212} Claude looks",
            "cost",
            v.claude_looks,
            "dreams.jsonl: this session's looks Claude read, their usage",
        ),
        bar(
            "\u{2212} Context injected at start",
            "cost",
            v.injected,
            "not counted in the chart's unit",
        ),
        bar(
            "\u{2212} Story, briefings, memory",
            "cost",
            v.story,
            "narrative_usage and prompt-time memory have no session column",
        ),
        bar(
            "= Net, known costs only",
            "net",
            v.net_known(),
            "the net from compaction less the known costs",
        ),
    ]
}

/// A ring's number and words with one estimate mark: `*` after the figure, never `~` or
/// "(est.)"; the words under the ring without the figure ("13 compactions" → "compactions").
pub fn ring(number: &str, label: &str) -> Ring {
    let est = label.contains("(est.)") || number.starts_with(['~', '\u{2248}']);
    let mut number = number.trim_start_matches(['~', '\u{2248}']).to_owned();
    let label = label.replace(" (est.)", "");
    let label = match label.split_once(' ') {
        Some((first, rest)) if first.trim_start_matches(['~', '\u{2248}']) == number => {
            rest.to_owned()
        }
        _ => label,
    };
    if est {
        number.push('*');
    }
    Ring {
        number,
        label,
        fill: None,
    }
}

/// The name line's parts for this pane's session: the shown name, the address when the name is
/// not it, and the name's age when no look answered for a day (`work_name`).
fn name_of(c: &Composition) -> (String, String, String) {
    let Some(me) = c.bridge.team.iter().find(|m| m.you) else {
        return Default::default();
    };
    let (name, address) = super::work_name::display_name(me);
    let named = me
        .shown
        .as_ref()
        .map(|s| s.named.clone())
        .unwrap_or_default();
    (name, address, named)
}

/// The sheet for this pane's session.
pub fn sheet(c: &Composition, s: &Value, paths: &super::paths::Paths, sid: &str) -> Sheet {
    let since = window_start(s, c.now);
    let commits = s["cwd"]
        .as_str()
        .and_then(|cwd| commits(Path::new(cwd), since, c.now));
    let facts = Facts::of(c, s, commits);
    // Under the "Compacted." notice (2 minutes) the composition holds no tally, so the ring does
    // not say the notice twice: the sheet reads the tally itself then.
    let compacted = c
        .notice
        .as_deref()
        .is_some_and(|n| n.starts_with("Compacted."));
    let tally = if c.tally.is_null() && compacted {
        let tally = super::infinite::infinite_info(paths, sid, c.now, s)["tally"].clone();
        if tally.is_null() {
            serde_json::json!({})
        } else {
            tally
        }
    } else {
        c.tally.clone()
    };
    let log = super::session_value::log_of(paths, sid);
    let value = super::session_value::SessionValue::of(&tally, log);
    let (name, address, named) = name_of(c);
    let asks = c.figure["asks"].as_u64().unwrap_or(0);
    Sheet {
        name,
        address,
        named,
        lines: lines(&facts),
        headline: value.headline(),
        bars: bars(&value),
        gemini: value
            .gemini
            .map(|n| format!("{} Gemini tokens", super::pyfmt::short(n as f64)))
            .unwrap_or_default(),
        recalls: if asks > 0 {
            "What the recalls replaced: unknown.".into()
        } else {
            String::new()
        },
        rings: super::contract::csr_parts(c)
            .into_iter()
            .map(|(number, label, fill)| Ring {
                fill,
                ..ring(&number, &label)
            })
            .collect(),
        check: if value.log.compact_requests > 0 {
            format!(
                "Measured: {} summarizer requests, {} raw tokens.",
                value.log.compact_requests,
                super::pyfmt::short(value.log.compact_raw as f64)
            )
        } else {
            String::new()
        },
    }
}

/// The sheet as plain words: what `c` copies, each row with its source. A heading mark starts
/// it, so it never reads as the story card's own popup ("Where the work stands" and its line).
pub fn copy_text(sheet: &Sheet) -> String {
    let mut out = format!("# {TITLE}\n{}\n", name_line(sheet));
    for l in &sheet.lines {
        let note = if l.note.is_empty() {
            String::new()
        } else {
            format!(" {}", l.note)
        };
        out.push_str(&format!(
            "{}: {}{note} (source: {})\n",
            l.label, l.text, l.source
        ));
    }
    out.push_str(&format!("\n{CHART} ({UNIT})\n{}\n", sheet.headline));
    for b in &sheet.bars {
        out.push_str(&format!("{}: {} (source: {})\n", b.label, b.text, b.source));
    }
    if !sheet.check.is_empty() {
        out.push_str(&format!("{}\n", sheet.check));
    }
    if !sheet.gemini.is_empty() {
        out.push_str(&format!(
            "Neon looks: {} (source: dreams.jsonl, not in the sum)\n",
            sheet.gemini
        ));
    }
    out
}

/// "10.1.4 release coordination · csr-engine-50 · named Wed 7:14 pm".
pub fn name_line(sheet: &Sheet) -> String {
    [&sheet.name, &sheet.address, &sheet.named]
        .into_iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// The sheet as a Bridge popup item.
pub fn item(sheet: &Sheet) -> Value {
    serde_json::json!({
        "id": ID,
        "kind": "stands",
        "stands": sheet,
        "copy": copy_text(sheet),
    })
}

/// Put the sheet's item on the composition (after the Team sheet's), or take it off when the
/// pane has no session.
pub fn attach(c: &mut Composition, paths: &super::paths::Paths, sid: &str, s: &Value) {
    c.bridge_items.retain(|i| i["id"] != ID);
    if sid.is_empty() {
        return;
    }
    let item = item(&sheet(c, s, paths, sid));
    c.bridge_items.push(item);
}

/// The sheet in words for the text pane: the sectioned popup's view.
pub fn view(item: &Value) -> super::handed::View {
    use super::handed::{Look, Row, Section, View};
    let sheet: Sheet = serde_json::from_value(item["stands"].clone()).unwrap_or_default();
    let row = |label: &str, text: String| Row {
        label: Some(label.to_owned()),
        text,
    };
    let plain = |text: String| Row { label: None, text };
    let mut chart = vec![plain(sheet.headline.clone())];
    chart.extend(sheet.bars.iter().map(|b| row(&b.label, b.text.clone())));
    if !sheet.gemini.is_empty() {
        chart.push(row("Neon looks", sheet.gemini.clone()));
    }
    if !sheet.recalls.is_empty() {
        chart.push(plain(sheet.recalls.clone()));
    }
    let mut sections = vec![
        Section {
            heading: "The work".into(),
            meta: String::new(),
            look: Look::Lead,
            rows: sheet
                .lines
                .iter()
                .map(|l| {
                    let note = if l.note.is_empty() {
                        String::new()
                    } else {
                        format!(" {}", l.note)
                    };
                    row(&l.label, format!("{}{note}", l.text))
                })
                .collect(),
        },
        Section {
            heading: CHART.into(),
            meta: UNIT.into(),
            look: Look::Lead,
            rows: chart,
        },
    ];
    if !sheet.rings.is_empty() {
        sections.push(Section {
            heading: RINGS.into(),
            meta: String::new(),
            look: Look::Plain,
            rows: vec![plain(
                sheet
                    .rings
                    .iter()
                    .map(|r| format!("{} {}", r.number, r.label))
                    .collect::<Vec<_>>()
                    .join(" \u{b7} "),
            )],
        });
    }
    View {
        kicker: name_line(&sheet),
        caption: FOOTNOTE,
        sections,
    }
}

#[cfg(test)]
#[path = "stands_tests.rs"]
mod tests;
