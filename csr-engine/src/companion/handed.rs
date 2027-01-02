//! What CSR told Claude, in plain words: the popup behind the "CSR handed over" row, and the
//! prompt its Resume button types.
//!
//! The text is what the transcript kept of CSR's SessionStart injection (or the hook's own note
//! while the transcript has no row yet), plus the notes CSR put on the owner's prompts
//! (`told_log`). No model reads it: each line is placed by what it opens with, and a line no
//! rule recognises goes into "Also told", so nothing CSR said vanishes. Tool-call tails
//! (`→ csr_transcript(...)`) and machine sentinels (`[[CSR:*]]`) are the one thing dropped, and
//! every line passes the handoff scrubber.
//!
//! The Resume prompt is a prompt the owner sends, so it follows the handoff grammar exactly
//! (`storage::handoff_marker`): the importer then knows its words are CSR's, keeps the ask, and
//! never reads the rest as the owner's.

use super::{handoff, start, vendor_copy};
use crate::bridge::item::Provider;
use crate::storage::handoff_marker::{
    self, HANDOFF_ASK_HEADER, HANDOFF_LEAD, HANDOFF_NUMBERS_TITLE, HANDOFF_OPENING,
    HANDOFF_PLACES_TITLE, HANDOFF_READ_TITLE, HANDOFF_SUMMARY_TITLE, HANDOFF_THREAD_TITLE,
    MAX_WHOLE_DRAFT_BYTES,
};
use chrono::{Local, TimeZone};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::sync::LazyLock;

/// The one caption under the title: how Claude reads everything below.
pub const CAPTION: &str = "Claude reads all of this as history, not as tasks.";
/// The popup's title.
pub const TITLE: &str = "What CSR told Claude";

/// Vendor-aware popup title ("What CSR told <vendor>").
pub fn title_for(provider: Provider) -> String {
    format!("What CSR told {}", vendor_copy::vendor_name(provider))
}

/// Vendor-aware caption under the title.
pub fn caption_for(provider: Provider) -> String {
    format!(
        "{} reads all of this as history, not as tasks.",
        vendor_copy::vendor_name(provider)
    )
}
/// The section a line no rule recognises goes to.
pub const ALSO: &str = "Also told";

/// How a section's rows are drawn: the type size, and the mark in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// A bold label, then the words, in the body size.
    Lead,
    /// Body size, a gold dot in front.
    Gold,
    /// Caption size, a quiet dot in front.
    Quiet,
    /// Body size, no mark.
    Plain,
    /// Monospace code / diff / tool-output lines: no bullet mark, +/- diff tinting.
    Code,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub label: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub heading: String,
    /// What follows the heading, quieter: "4 open", "a model wrote this, trust unknown".
    pub meta: String,
    pub look: Look,
    pub rows: Vec<Row>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct View {
    /// The gold line under the title: "This run · resumed today 06:57 · about 1k tokens".
    pub kicker: String,
    pub caption: Cow<'static, str>,
    pub sections: Vec<Section>,
}

impl View {
    /// The words of the whole popup, one block per section: what `c` copies and the text pane shows.
    pub fn plain(&self) -> String {
        self.plain_titled(TITLE)
    }

    /// [`Self::plain`] with a custom top title (reused by `ObsCard::Bridge`).
    pub fn plain_titled(&self, title: &str) -> String {
        let mut out = format!("{title}\n{}\n{}\n", self.kicker, self.caption);
        for s in &self.sections {
            out.push('\n');
            out.push_str(&s.heading);
            if !s.meta.is_empty() {
                out.push_str(&format!(" · {}", s.meta));
            }
            out.push('\n');
            for r in &s.rows {
                match (&r.label, s.look) {
                    (Some(l), _) => out.push_str(&format!("{l}: {}\n", r.text)),
                    (None, Look::Gold | Look::Quiet) => out.push_str(&format!("- {}\n", r.text)),
                    (None, _) => out.push_str(&format!("{}\n", r.text)),
                }
            }
        }
        out
    }
    /// Rows the popup would show, counted: a test and the empty check use it.
    pub fn row_count(&self) -> usize {
        self.sections.iter().map(|s| s.rows.len()).sum()
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "today 06:57" for a time on `now`'s day, else "Nov 5 16:23". Local time.
pub fn when_label(at: f64, now: f64) -> String {
    let (Some(a), Some(n)) = (
        Local.timestamp_opt(at as i64, 0).single(),
        Local.timestamp_opt(now as i64, 0).single(),
    ) else {
        return String::new();
    };
    let clock = a.format("%H:%M").to_string();
    if a.date_naive() == n.date_naive() {
        format!("today {clock}")
    } else {
        use chrono::Datelike;
        format!("{} {} {clock}", MONTHS[a.month0() as usize], a.day())
    }
}

/// "about 1k tokens" from a character count.
pub fn tokens_label(chars: usize) -> String {
    let n = start::tokens(chars as u64);
    if n < 1000. {
        format!("about {} tokens", (n / 10.).round() as u64 * 10)
    } else {
        let k = format!("{:.1}", n / 1000.);
        format!("about {}k tokens", k.trim_end_matches(".0"))
    }
}

fn sentinel_free(line: &str) -> String {
    static SENTINEL: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\s*\[\[CSR:[A-Z_]+\]\]").unwrap());
    SENTINEL.replace_all(line, "").trim().to_owned()
}

/// `text` without a trailing tool call: `... → csr_transcript(...)`.
fn without_call(text: &str) -> &str {
    ["→ csr_", "-> csr_"]
        .iter()
        .filter_map(|m| text.find(m))
        .min()
        .map_or(text, |i| text[..i].trim_end())
}

/// `text` without a `(conv 1234abcd)` tail.
fn without_conv(text: &str) -> String {
    static CONV: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\s*\(conv [0-9A-Za-z-]+\)").unwrap());
    CONV.replace_all(text, "").trim().to_owned()
}

fn row(label: Option<&str>, text: &str) -> Row {
    Row {
        label: label.map(str::to_owned),
        text: handoff::scrub(text.trim()),
    }
}

/// The sentence a `Corrected:` clause reads as: `I said yes (2bb8ba03:127, 2026-11-02).` becomes
/// `"I said yes" (Nov 2).`
fn corrected(text: &str) -> String {
    static C: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^(.*?)\s*\([0-9a-f]{6,8}:\d+,\s*\d{4}-(\d\d)-(\d\d)\)\.?$").unwrap()
    });
    match C.captures(text.trim()) {
        Some(m) => {
            let month = m[2]
                .parse::<usize>()
                .ok()
                .and_then(|n| MONTHS.get(n.wrapping_sub(1)))
                .copied()
                .unwrap_or("");
            let day = m[3].trim_start_matches('0');
            format!("\"{}\" ({month} {day}).", m[1].trim_end_matches('.'))
        }
        None => text.trim().to_owned(),
    }
}

/// An episode line of the index: `- [3d ago] title — summary (outcome=x) → csr_reflect_on_past(...)`
/// as `3d ago: title`.
fn episode(line: &str) -> Option<String> {
    let rest = line.strip_prefix("- [")?;
    let (age, rest) = rest.split_once(']')?;
    let rest = without_call(rest);
    let title = rest.split(" — ").next().unwrap_or(rest).trim();
    Some(format!("{}: {title}", age.trim()))
}

/// A line of the compact receipt block, in plain words.
fn receipt_row(line: &str, provider: Provider) -> Option<String> {
    static TURNS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"turns (\d+\.\.\d+)").unwrap());
    let who = vendor_copy::vendor_name(provider);
    if line.starts_with("Before this compact:") {
        return Some(match TURNS.captures(line) {
            Some(m) => format!(
                "Turns {} were replaced by the summary. {who} can read them back.",
                &m[1]
            ),
            None => format!(
                "The summary replaced this session's earlier turns. {who} can read them back."
            ),
        });
    }
    if line.starts_with("Compact receipt:") {
        let turns = TURNS
            .captures(line)
            .map(|m| m[1].to_owned())
            .unwrap_or_default();
        let source = line
            .split("source: ")
            .nth(1)
            .and_then(|s| s.split(". ").next())
            .unwrap_or("");
        return Some(format!(
            "Receipt for turns {turns}, from {source}. History, not tasks."
        ));
    }
    let anchor = line.strip_prefix("- ")?;
    let anchor = without_call(anchor);
    for (lead, said) in [
        ("request ", "You asked: "),
        ("error (historical) ", "An error: "),
        ("edit attempt ", "An edit attempt: "),
    ] {
        if let Some(rest) = anchor.strip_prefix(lead) {
            return Some(format!("{said}{rest}"));
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    None,
    Briefing,
    Episodes,
    Receipt,
    /// `Open [from the last compact summary, ...]:` and its bullets.
    Open,
}

/// The inline clause markers of a recap line, in the order a recap writes them.
const INLINE: [(&str, &str); 5] = [
    (" Settled: ", "Settled"),
    (" Now: ", "Now"),
    (" Next: ", "Next"),
    (" Learnt-then-retired while away: ", "Retired"),
    (" Dreamt: ", "Dreamt"),
];

#[derive(Default)]
struct Parts {
    left: Vec<Row>,
    changed: Vec<Row>,
    briefing: Vec<Row>,
    episodes: Vec<Row>,
    compact: Vec<Row>,
    /// The open items a compact summary lists: Lost and found when no thread is known.
    open: Vec<Row>,
    also: Vec<Row>,
}

impl Parts {
    /// A clause that opens a line, or sits inside the recap line: `Settled: ...`.
    fn clause(&mut self, name: &str, text: &str) {
        let text = text.trim();
        match name {
            "Settled" => self.left.push(row(Some("Settled"), text)),
            "Next" => self.left.push(row(Some("Next"), text)),
            "Now" => {
                for part in text.split(" | ") {
                    let part = without_conv(part);
                    if part.starts_with("last turn did not finish") {
                        self.left
                            .push(row(Some("Stopped"), "the last turn did not finish."));
                    } else {
                        self.left.push(row(Some("Still open"), &part));
                    }
                }
            }
            "Retired" => self
                .changed
                .push(row(None, &format!("Learnt, then retired: {text}"))),
            _ => self.changed.push(row(None, text)),
        }
    }
    fn recap(&mut self, line: &str) {
        let rest = line.split_once("]: ").map_or(line, |(_, r)| r);
        let mut cuts: Vec<(usize, &str, &str)> = INLINE
            .iter()
            .filter_map(|(m, n)| rest.find(m).map(|i| (i, *m, *n)))
            .collect();
        cuts.sort_by_key(|c| c.0);
        let head_end = cuts.first().map_or(rest.len(), |c| c.0);
        let head = rest[..head_end].trim();
        // `<ask>. Then: <ask2>`: two asks, the second one is not a "Done".
        let (head, then) = match head.find("Then: ") {
            Some(i) => (
                head[..i].trim_end_matches([' ', '.', ':']),
                head[i + 6..].trim(),
            ),
            None => (head, ""),
        };
        let (intent, done) = match [head.find(": "), head.find(". ")]
            .into_iter()
            .flatten()
            .min()
        {
            Some(i) => (
                &head[..i],
                head[i + 1..].trim_start_matches(['.', ':', ' ']),
            ),
            None => (head, ""),
        };
        if !intent.is_empty() {
            self.left.push(row(Some("You asked"), intent));
        }
        if !done.is_empty() {
            self.left.push(row(Some("Done"), done));
        }
        if !then.is_empty() {
            self.left.push(row(Some("Then you asked"), then));
        }
        for (i, (at, marker, name)) in cuts.iter().enumerate() {
            let from = at + marker.len();
            let to = cuts.get(i + 1).map_or(rest.len(), |c| c.0);
            self.clause(name, rest[from..to].trim());
        }
    }
}

/// The sections of what CSR told Claude, from the SessionStart text and what the pane knows:
/// `told_text` (empty when nothing is known), how the session `source`d it, when (`at`), the open
/// Lost and found threads, and the notes on prompts. Order: where you left off, Lost and found,
/// what changed, the briefing, earlier threads, the last compact, notes on prompts, the rest.
pub fn view(
    told_text: &str,
    source: &str,
    at: f64,
    lost_threads: &[Value],
    told_log: &[(f64, String)],
) -> View {
    view_for(
        told_text,
        source,
        at,
        lost_threads,
        told_log,
        Provider::Claude,
    )
}

pub fn view_for(
    told_text: &str,
    source: &str,
    at: f64,
    lost_threads: &[Value],
    told_log: &[(f64, String)],
    provider: Provider,
) -> View {
    view_at_for(
        told_text,
        source,
        at,
        lost_threads,
        told_log,
        super::paths::now(),
        provider,
    )
}

pub fn view_at(
    told_text: &str,
    source: &str,
    at: f64,
    lost_threads: &[Value],
    told_log: &[(f64, String)],
    now: f64,
) -> View {
    view_at_for(
        told_text,
        source,
        at,
        lost_threads,
        told_log,
        now,
        Provider::Claude,
    )
}

pub fn view_at_for(
    told_text: &str,
    source: &str,
    at: f64,
    lost_threads: &[Value],
    told_log: &[(f64, String)],
    now: f64,
    provider: Provider,
) -> View {
    let mut p = Parts::default();
    let mut mode = Mode::None;
    for raw in told_text.lines() {
        let line = sentinel_free(raw);
        if line.is_empty() {
            continue;
        }
        // Blocks that run over several lines keep their mode until a line that is not theirs.
        match mode {
            Mode::Briefing if line.starts_with("- ") || line.starts_with("**") => {
                let text = line.trim_start_matches("- ").replace("**", "");
                p.briefing.push(row(None, &text));
                continue;
            }
            Mode::Episodes if line.starts_with("- [") => {
                if let Some(text) = episode(&line) {
                    p.episodes.push(row(None, &text));
                    continue;
                }
            }
            Mode::Open if line.starts_with("- ") => {
                p.open.push(row(None, line.trim_start_matches("- ")));
                continue;
            }
            Mode::Receipt => {
                if let Some(text) = receipt_row(&line, provider)
                    .filter(|_| line.starts_with("- "))
                    .or_else(|| {
                        line.starts_with("No request, edit or error anchors")
                            .then(|| line.clone())
                    })
                {
                    p.compact.push(row(None, &text));
                    continue;
                }
            }
            _ => {}
        }
        mode = Mode::None;
        if ["CSR ENDLESS MEMORY", "The blocks below", "Reflex:"]
            .iter()
            .any(|h| line.starts_with(h))
        {
            continue;
        }
        if line.starts_with("Open [") && line.contains("]:") {
            mode = Mode::Open;
        } else if line.starts_with("[briefing") || line.starts_with("## Session Intelligence") {
            mode = Mode::Briefing;
        } else if line.contains("EPISODE INDEX") {
            mode = Mode::Episodes;
        } else if line.starts_with("Before this compact:") || line.starts_with("Compact receipt:") {
            mode = Mode::Receipt;
            if let Some(text) = receipt_row(&line, provider) {
                p.compact.push(row(None, &text));
            }
        } else if line.starts_with("recap [") {
            p.recap(&line);
        } else if let Some(t) = line.strip_prefix("Last:") {
            p.left.push(row(Some("Last reply"), &without_conv(t)));
        } else if let Some(t) = line.strip_prefix("Corrected:") {
            p.left.push(row(Some("You corrected"), &corrected(t)));
        } else if let Some(t) = line.strip_prefix("Uncommitted:") {
            p.left.push(row(Some("Not committed"), t));
        } else if line.starts_with("ANCHORS") {
            let text = line.split_once("):").map_or(line.as_str(), |(_, t)| t);
            let what = line
                .split_once('(')
                .and_then(|(_, r)| r.split_once(')'))
                .map_or("files", |(w, _)| w);
            p.left.push(row(Some("Files"), &format!("{what}:{text}")));
        } else if line.starts_with("Full state:") {
            // A tool call, not words: Claude has it, the popup does not.
        } else if let Some(t) = line.strip_prefix("Settled:") {
            p.clause("Settled", t);
        } else if let Some(t) = line.strip_prefix("Now:") {
            p.clause("Now", t);
        } else if let Some(t) = line.strip_prefix("Next:") {
            p.clause("Next", t);
        } else if let Some(t) = line.strip_prefix("Learnt-then-retired while away:") {
            p.clause("Retired", t);
        } else if let Some(t) = line.strip_prefix("Dreamt:") {
            p.clause("Dreamt", t);
        } else if let Some(t) = line.strip_prefix("learnt [") {
            let body = t.split_once("]: ").map_or(t, |(_, b)| b);
            for part in body.split("; ") {
                p.changed.push(row(None, part.trim_end_matches('.')));
            }
        } else {
            p.also.push(row(None, without_call(&line)));
        }
    }
    let mut sections = vec![];
    let mut add = |heading: &str, meta: String, look: Look, rows: Vec<Row>| {
        if !rows.is_empty() {
            sections.push(Section {
                heading: heading.to_owned(),
                meta,
                look,
                rows,
            });
        }
    };
    add("Where you left off", String::new(), Look::Lead, p.left);
    // The threads CSR knows; with none, the open items the compact summary listed. Never both.
    let known: Vec<Row> = lost_threads
        .iter()
        .map(|t| {
            let text = t["text"].as_str().or(t["line"].as_str()).unwrap_or("");
            row(None, text)
        })
        .filter(|r| !r.text.is_empty())
        .collect();
    let threads = if known.is_empty() { p.open } else { known };
    add(
        "Lost and found",
        format!("{} open", threads.len()),
        Look::Gold,
        threads,
    );
    add(
        "What changed while you were away",
        String::new(),
        Look::Plain,
        p.changed,
    );
    add(
        "Briefing",
        "a model wrote this, trust unknown".to_owned(),
        Look::Quiet,
        p.briefing,
    );
    let n = p.episodes.len();
    let earlier_heading = format!(
        "Earlier threads {} can look up",
        vendor_copy::vendor_name(provider)
    );
    add(&earlier_heading, n.to_string(), Look::Quiet, p.episodes);
    add(
        "What the last compact kept",
        String::new(),
        Look::Quiet,
        p.compact,
    );
    let notes: Vec<Row> = told_log
        .iter()
        .rev()
        .map(|(t, text)| {
            row(
                None,
                &format!("{}: {}", capital(&when_label(*t, now)), log_sentence(text)),
            )
        })
        .collect();
    let n = notes.len();
    add(
        "While you worked",
        format!("{n} note{} on your prompts", if n == 1 { "" } else { "s" }),
        Look::Quiet,
        notes,
    );
    add(ALSO, String::new(), Look::Quiet, p.also);
    let kicker = if told_text.trim().is_empty() {
        "This run · nothing from the start is kept".to_owned()
    } else {
        let verb = match source {
            "resume" => "resumed",
            "compact" => "after a compact",
            "clear" => "cleared",
            _ => "started",
        };
        format!(
            "This run · {verb} {} · {}",
            when_label(at, now),
            tokens_label(told_text.chars().count())
        )
    };
    View {
        kicker,
        caption: if provider == Provider::Claude {
            Cow::Borrowed(CAPTION)
        } else {
            Cow::Owned(caption_for(provider))
        },
        sections,
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// One plain sentence for a note CSR put on a prompt.
fn log_sentence(text: &str) -> String {
    let notes = text.lines().filter(|l| l.starts_with("- [")).count();
    let plural = |n: usize| format!("{n} past note{}", if n == 1 { "" } else { "s" });
    if text.starts_with("CSR PICKUP") {
        let first = text.lines().next().unwrap_or("");
        let said = if first.contains("matches a past episode") {
            "your prompt matches a past episode. Verify first."
        } else {
            "CSR picked up an earlier episode for your prompt."
        };
        return if notes > 0 {
            format!("{said} {}.", plural(notes))
        } else {
            said.to_owned()
        };
    }
    if text.starts_with("CSR:") {
        let first = text.lines().next().unwrap_or("").trim_start_matches("CSR:");
        // "... was modified in a recent session — episode: csr_reflect_on_past(...)": words only.
        let words = first.find("csr_").map_or(first, |i| &first[..i]);
        let words = words
            .trim_end()
            .trim_end_matches("episode:")
            .trim_end()
            .trim_end_matches('—')
            .trim();
        return handoff::scrub(without_call(words));
    }
    format!("{} matched your prompt.", plural(notes.max(1)))
}

/// The pane's item for the popup: what CSR told this session, as `Composition` holds it.
/// `text` is the SessionStart text (or the hook note's, or just the recap clause when CSR kept
/// only that), `summary_only` says which.
pub fn view_of(item: &Value) -> View {
    view_of_for(item, Provider::Claude)
}

pub fn view_of_for(item: &Value, provider: Provider) -> View {
    let log: Vec<(f64, String)> = item["told_log"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((r[0].as_f64()?, r[1].as_str()?.to_owned())))
        .collect();
    let threads: Vec<Value> = item["threads"].as_array().cloned().unwrap_or_default();
    let at = item["at"].as_f64().unwrap_or(0.);
    let text = item["text"].as_str().unwrap_or("");
    if item["summary_only"] == true {
        let mut v = view_for(
            &format!("recap []: {text}"),
            item["source"].as_str().unwrap_or("startup"),
            at,
            &threads,
            &log,
            provider,
        );
        v.kicker = "This run · CSR kept only the summary of what it said".to_owned();
        return v;
    }
    view_for(
        text,
        item["source"].as_str().unwrap_or("startup"),
        at,
        &threads,
        &log,
        provider,
    )
}

/// The first `cap` characters of `text` on one line.
fn cap_line(text: &str, cap: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= cap {
        return one;
    }
    let mut cut: String = one.chars().take(cap.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The prompt Resume types: the handoff grammar, with this session's context in it. `None` when
/// CSR told nothing and no thread is open.
///
/// It is at most `MAX_WHOLE_DRAFT_BYTES` long, no line over 4000 characters, and ends with the
/// source marker: the per-field cap shrinks (700, 350, 175, 90, 40 characters) until it fits, and
/// the marker always stays.
pub fn draft(item: &Value) -> Option<String> {
    draft_for(item, Provider::Claude)
}

pub fn draft_for(item: &Value, provider: Provider) -> Option<String> {
    let v = view_of_for(item, provider);
    let sid = item["sid"].as_str().filter(|s| !s.is_empty());
    // The view's Lost and found rows: the known threads, or the compact summary's open items.
    let threads: Vec<&str> = v
        .sections
        .iter()
        .filter(|s| s.heading == "Lost and found")
        .flat_map(|s| &s.rows)
        .map(|r| r.text.as_str())
        .collect();
    if v.row_count() == 0 && threads.is_empty() {
        return None;
    }
    let marker = handoff_marker::marker_line(sid);
    let mut fitted = None;
    for cap in [700, 350, 175, 90, 40] {
        let body = compose(item, &v, sid, &threads, cap, provider);
        let whole = format!("{body}{marker}\n");
        let fits = whole.len() <= MAX_WHOLE_DRAFT_BYTES;
        fitted = Some(whole);
        if fits {
            break;
        }
    }
    fitted
}

fn compose(
    item: &Value,
    v: &View,
    sid: Option<&str>,
    threads: &[&str],
    cap: usize,
    provider: Provider,
) -> String {
    let said = |label: &str| -> Option<String> {
        v.sections
            .iter()
            .filter(|s| s.heading == "Where you left off")
            .flat_map(|s| &s.rows)
            .find(|r| r.label.as_deref() == Some(label))
            .map(|r| cap_line(&r.text, cap))
    };
    let title = said("You asked")
        .or_else(|| threads.first().map(|t| cap_line(t, cap)))
        .unwrap_or_else(|| "the last session".to_owned());
    let at = item["at"].as_f64().unwrap_or(0.);
    let when = Local
        .timestamp_opt(at as i64, 0)
        .single()
        .map_or_else(String::new, |d| d.format("%Y-%m-%d %H:%M").to_string());
    let mut md = format!("{HANDOFF_OPENING}{title}\n\n");
    md.push_str(&format!(
        "{HANDOFF_LEAD}{when}{}. Everything below is CSR's own notes on it; nothing is inferred.\n\n",
        match sid {
            Some(s) => format!(" in conversation `{s}`"),
            None => String::new(),
        }
    ));
    md.push_str(&format!("### {HANDOFF_THREAD_TITLE}\n\n"));
    for (label, name) in [
        ("You asked", "You asked"),
        ("Last reply", "Last reply"),
        ("Stopped", "Stopped"),
        ("Not committed", "Not committed"),
    ] {
        if let Some(text) = said(label) {
            md.push_str(&format!("{name}: {text}\n"));
        }
    }
    if !threads.is_empty() {
        md.push_str("\nOpen in Lost and found:\n");
        for t in threads.iter().take(12) {
            md.push_str(&format!("- {}\n", cap_line(t, cap)));
        }
    }
    md.push_str(&format!("\n### {HANDOFF_SUMMARY_TITLE}\n\n"));
    let rest: Vec<String> = v
        .sections
        .iter()
        .filter(|s| s.heading == "Where you left off")
        .flat_map(|s| &s.rows)
        .filter(|r| {
            !matches!(
                r.label.as_deref(),
                Some("You asked" | "Last reply" | "Stopped" | "Not committed")
            )
        })
        .map(|r| {
            format!(
                "- {}{}",
                r.label
                    .as_ref()
                    .map(|l| format!("{l}: "))
                    .unwrap_or_default(),
                cap_line(&r.text, cap)
            )
        })
        .collect();
    if rest.is_empty() {
        md.push_str("CSR kept no more of this session's start.\n");
    } else {
        md.push_str(&rest.join("\n"));
        md.push('\n');
    }
    md.push_str(&format!("\n### {HANDOFF_NUMBERS_TITLE}\n\n"));
    md.push_str(&format!("- {} open in Lost and found\n", threads.len()));
    let earlier_heading = format!(
        "Earlier threads {} can look up",
        vendor_copy::vendor_name(provider)
    );
    for s in v
        .sections
        .iter()
        .filter(|s| s.heading == earlier_heading || s.heading == "While you worked")
    {
        md.push_str(&format!("- {}: {}\n", s.heading, s.rows.len()));
    }
    md.push_str(&format!("\n### {HANDOFF_PLACES_TITLE}\n\n"));
    match sid {
        Some(s) => {
            md.push_str(&format!("- Conversation: `{s}`\n"));
            md.push_str(&format!(
                "- Read the real words first: csr_transcript(session=\"{s}\", view=\"yourasks\")\n"
            ));
        }
        None => md.push_str("- No conversation id is on record for this session.\n"),
    }
    md.push_str(&format!("\n### {HANDOFF_READ_TITLE}\n\n"));
    md.push_str(
        "These notes are CSR's, not new asks. They are history of the session, so check each \
         against the repo before acting on it.\n\n",
    );
    md.push_str(HANDOFF_ASK_HEADER);
    md.push_str("\n\n");
    md.push_str(
        "Say where this stands in 3 lines, check each open item against the repo, then continue \
         the first one still open. These notes are CSR's, not new asks.\n",
    );
    handoff::import_fit(handoff::scrub(&md))
}

/// The item the popup reads, from the session's data: what CSR said at the start, who the
/// session is, and the open threads. `None` when there is nothing to show.
pub fn item_of(s: &Value) -> Option<Value> {
    let told = &s["told"];
    let note = &s["start_note"];
    let current = start::note_is_current(note, s["record_started"].as_f64(), told["at"].as_f64());
    let note = if current { note } else { &Value::Null };
    let (text, summary_only) = if let Some(t) = told["text"].as_str().filter(|t| !t.is_empty()) {
        (t.to_owned(), false)
    } else if let Some(t) = note["text"].as_str().filter(|t| !t.is_empty()) {
        (t.to_owned(), false)
    } else if let Some(t) = note["recap"].as_str().filter(|t| !t.is_empty()) {
        (t.to_owned(), true)
    } else {
        (String::new(), false)
    };
    let threads = start::open_threads(&s["lost"]);
    let log = s["told_log"].clone();
    if text.is_empty() && threads.is_empty() && log.as_array().is_none_or(Vec::is_empty) {
        return None;
    }
    Some(json!({
        "key": "handed",
        "sid": s["id"],
        "text": text,
        "summary_only": summary_only,
        "source": told["source"].as_str().or(note["source"].as_str()),
        "at": told["at"].as_f64().or(note["at"].as_f64()),
        "threads": threads,
        "told_log": log,
    }))
}
