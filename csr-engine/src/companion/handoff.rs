//! The handoff for a thread that went quiet (the Lost and found popup): what CSR holds about the
//! conversation the thread came from, shown in the popup and written as the prompt a fresh Claude
//! Code session is given.
//!
//! Every line is read from a stored row or a file: the summary from the episode CSR stored, the
//! numbers from the transcript through `crate::transcript`, the places from the disk and the
//! `transcript_mirror` table. What is missing is said in words, never left out. The prompt is the
//! person's to send, so it is not CSR's emission: it must import like any other prompt (see the
//! test), and it carries no dream marker because no dream produced it. Most of its words are
//! CSR's, though, so it ends with one source tag, `↳ csr-handoff <conversation id>`
//! (`storage::handoff_marker`): search labels the stored paste, and a derived artifact drops
//! everything but the ask and what the person typed around it.
use super::{
    db::Db,
    num,
    paths::{self, Paths},
    recall, string,
};
use crate::journal::composer::{push_stated_section, EpisodeFacts};
use crate::storage::handoff_marker::{
    self, HANDOFF_ASK_HEADER, HANDOFF_LEAD, HANDOFF_NUMBERS_TITLE, HANDOFF_OPENING,
    HANDOFF_PLACES_TITLE, HANDOFF_READ_TITLE, HANDOFF_SUMMARY_TITLE, HANDOFF_THREAD_TITLE,
    MAX_WHOLE_DRAFT_BYTES,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Most characters of one summary field the popup and the prompt carry.
const FIELD_CHARS: usize = 700;

/// The rule a fresh session is given, word for word.
const RULE: &str = "CSR's rule: read a session through the csr_transcript tool, never by \
                    hand-rolling jq or Python over the raw JSONL.";

/// One headed block of the popup.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Section {
    pub heading: &'static str,
    pub lines: Vec<String>,
}

/// The popup's content for one thread.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct View {
    pub title: String,
    /// One line under the heading: when it went quiet and how it got here.
    pub kicker: String,
    pub sections: Vec<Section>,
    /// The transcript is still being read: the numbers are not there yet.
    pub reading: bool,
    /// The session's shape (Tools, Context, Other shares and the verdict word), when measured:
    /// the picture draws it as the Context card's donut on the "Shape:" line.
    pub mix: Option<([f64; 3], &'static str)>,
}

/// What a session is made of, from the byte counts `session_facts` made in its one pass, read
/// by the same shares, verdict words and half threshold as the Context card's donut.
fn shape_of(stats: &Value) -> Option<([f64; 3], &'static str)> {
    stats.is_object().then_some(())?;
    super::render::instrument::session_mix_of(
        num(&stats["tool_bytes"]),
        num(&stats["context_bytes"]),
        num(&stats["other_bytes"]),
    )
}

/// The one "Shape:" line of the popup and the draft.
pub const SHAPE_PREFIX: &str = "Shape: ";

fn shape_line(stats: &Value) -> String {
    match shape_of(stats) {
        Some((shares, verdict)) => format!(
            "{SHAPE_PREFIX}{verdict} (Tools {:.0}%, Context {:.0}%, Other {:.0}%)",
            shares[0] * 100.,
            shares[1] * 100.,
            shares[2] * 100.
        ),
        None => format!("{SHAPE_PREFIX}not measured"),
    }
}

/// A `LIKE` pattern that matches `text` literally: `_` and `%` are wildcards, and ids hold `_`.
fn like_literal(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// The session id a transcript path (relative to the projects folder) belongs to:
/// `project/<sid>.jsonl` and `project/<sid>/subagents/agent-x.jsonl` are both session `<sid>`.
fn session_of(rel: &str) -> Option<(&str, &str)> {
    let mut parts = rel.split('/');
    let project = parts.next().filter(|p| !p.is_empty())?;
    let second = parts.next().filter(|p| !p.is_empty())?;
    Some((project, second.strip_suffix(".jsonl").unwrap_or(second)))
}

/// Where a thread's conversation is: its id, its transcript path relative to the projects folder
/// (the first component is the project), and what could not be settled.
#[derive(Default)]
struct Origin {
    sid: Option<String>,
    rel: Option<String>,
    /// The eight-character prefix of a thread that names no full id and matches more than one
    /// conversation, live or archived: none is chosen.
    ambiguous: Option<String>,
    /// More than one mirror row could be this conversation's: none is claimed.
    mirror_ambiguous: bool,
}

fn rel_of(paths: &Paths, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(&paths.projects).ok()?;
    let parts: Vec<_> = rel.iter().filter_map(|p| p.to_str()).collect();
    (parts.len() >= 2).then(|| parts.join("/"))
}

/// Every conversation whose id starts with `prefix`: a live transcript or session folder, or a
/// mirror row (an archived one). Keyed by id, each with the main transcript's relative path.
fn prefix_candidates(
    paths: &Paths,
    db: Option<&Db>,
    prefix: &str,
) -> std::collections::BTreeMap<String, std::collections::BTreeSet<String>> {
    let mut found: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        Default::default();
    for dir in paths::folders(&paths.projects) {
        let Some(project) = dir.file_name().and_then(|n| n.to_str()).map(str::to_owned) else {
            continue;
        };
        for entry in paths::folders(&dir) {
            let Some(name) = entry.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let id = name.strip_suffix(".jsonl").unwrap_or(name);
            let session = entry.is_dir() || name.ends_with(".jsonl");
            if session && id.starts_with(prefix) && paths::valid_id(id) {
                found
                    .entry(id.to_owned())
                    .or_default()
                    .insert(format!("{project}/{id}.jsonl"));
            }
        }
    }
    if let Some(db) = db {
        for row in db.query(
            "SELECT rel_path FROM transcript_mirror WHERE rel_path LIKE ?1 ESCAPE '\\'",
            &[json!(format!("%/{}%", like_literal(prefix)))],
        ) {
            if let Some((project, id)) = session_of(string(&row[0])) {
                if id.starts_with(prefix) && paths::valid_id(id) {
                    found
                        .entry(id.to_owned())
                        .or_default()
                        .insert(format!("{project}/{id}.jsonl"));
                }
            }
        }
    }
    found
}

fn resolve(paths: &Paths, db: Option<&Db>, item: &Value) -> Origin {
    let mut out = Origin {
        sid: Some(string(&item["origin_sid"]))
            .filter(|s| paths::valid_id(s))
            .map(str::to_owned),
        ..Origin::default()
    };
    // The path kept with the thread names its project and file, whether or not it is still there.
    let kept = string(&item["origin_path"]);
    if !kept.is_empty() {
        out.rel = rel_of(paths, Path::new(kept));
    }
    // A thread kept before it named its conversation holds only the first eight characters.
    if out.sid.is_none() {
        let prefix = string(&item["came_from"]);
        if prefix.len() >= 6 && paths::valid_id(prefix) {
            let found = prefix_candidates(paths, db, prefix);
            let mut ids = found.iter();
            match (ids.next(), ids.next()) {
                (Some((id, mains)), None) if mains.len() == 1 => {
                    out.sid = Some(id.clone());
                    out.rel = out.rel.take().or_else(|| mains.iter().next().cloned());
                }
                (None, _) => (),
                _ => out.ambiguous = Some(prefix.to_owned()),
            }
        }
        return out;
    }
    if out.rel.is_none() {
        let sid = out.sid.clone().unwrap_or_default();
        if let Some(live) = paths.transcript(&sid) {
            out.rel = rel_of(paths, &live);
        } else if let Some(db) = db {
            let rows = db.query(
                "SELECT rel_path FROM transcript_mirror WHERE rel_path LIKE ?1 ESCAPE '\\'",
                &[json!(format!("%/{}.jsonl", like_literal(&sid)))],
            );
            // `project/<sid>.jsonl` only: a subagent run's own file is not the session's.
            let mains: Vec<_> = rows
                .iter()
                .map(|r| string(&r[0]).to_owned())
                .filter(|r| {
                    session_of(r).is_some_and(|(_, id)| id == sid) && r.matches('/').count() == 1
                })
                .collect();
            match mains.len() {
                0 => (),
                1 => out.rel = mains.into_iter().next(),
                _ => out.mirror_ambiguous = true,
            }
        }
    }
    out
}

fn size(bytes: f64) -> String {
    if bytes >= 1_048_576. {
        format!("{:.1} MB", bytes / 1_048_576.)
    } else {
        format!("{:.0} KB", (bytes / 1024.).max(1.))
    }
}

fn span(secs: f64) -> String {
    let (h, m) = (
        (secs / 3600.).floor() as u64,
        ((secs % 3600.) / 60.).floor() as u64,
    );
    match (h, m) {
        (0, 0) => "under a minute".into(),
        (0, m) => format!("{m} min"),
        (h, m) => format!("{h} h {m} min"),
    }
}

/// What CSR holds about the conversation `item` went quiet in. Reads the disk, the database and
/// the transcript: it belongs off the draw path. `{conv, project, path, path_exists, mirror,
/// summary, stats, stats_note}`; a part that cannot be read is null.
pub fn gather(paths: &Paths, item: &Value) -> Value {
    let db = Db::open(paths).ok();
    let origin = resolve(paths, db.as_ref(), item);
    let sid = origin.sid.clone();
    let rel = origin.rel.clone();
    let path = rel.as_ref().map(|r| paths.projects.join(r)).or_else(|| {
        // a kept path outside the projects folder is shown as it was kept
        Some(string(&item["origin_path"]))
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    });
    let project = rel
        .as_deref()
        .and_then(|r| r.split('/').next())
        .map(str::to_owned);
    // The mirror row is looked up by the exact relative path, never by a suffix of it.
    let row: Option<Vec<Value>> = rel.as_ref().zip(db.as_ref()).and_then(|(rel, db)| {
        db.query(
            "SELECT rel_path, source_bytes, zst_bytes, frames, sealed, updated_at, \
             source_gone_at FROM transcript_mirror WHERE rel_path = ?1",
            &[json!(rel)],
        )
        .into_iter()
        .next()
    });
    let data_dir = paths.db.parent().map(Path::to_path_buf).unwrap_or_default();
    let zst = rel
        .as_ref()
        .map(|r| crate::mirror::transcripts_dir(&data_dir).join(format!("{r}.zst")));
    let mirror = zst.as_ref().map(|z| {
        json!({
            "zst": z.display().to_string(),
            "exists": z.is_file(),
            "row": row.as_ref().map(|r| json!({
                "source_bytes": r[1], "zst_bytes": r[2], "frames": r[3],
                "sealed": r[4], "updated_at": r[5], "source_gone_at": r[6],
            })),
        })
    });
    let summary = sid
        .as_deref()
        .zip(db.as_ref())
        .and_then(|(sid, db)| db.episode_facts(sid))
        .map(|e: EpisodeFacts| {
            json!({"request": e.request, "completed": e.completed, "outcome": e.outcome,
                   "files": e.files})
        });
    // The numbers come from the transcript the `csr_transcript` stats view reads: the JSONL,
    // else the mirror's copy.
    let source = path
        .clone()
        .filter(|p| p.is_file())
        .or_else(|| zst.clone().filter(|z| z.is_file()));
    let (stats, stats_note) = match source {
        None => (
            Value::Null,
            "No transcript on disk and no mirror copy to read.".to_owned(),
        ),
        Some(source) => {
            let parsed = if source.extension().is_some_and(|e| e == "zst") {
                crate::transcript::parse_mirrored_transcript(&source)
            } else {
                crate::transcript::parse_transcript(&source)
            };
            match parsed {
                Ok(parsed) => (
                    serde_json::to_value(crate::transcript::query::session_facts(&parsed))
                        .unwrap_or(Value::Null),
                    String::new(),
                ),
                Err(e) => (
                    Value::Null,
                    format!("The transcript could not be read: {e}"),
                ),
            }
        }
    };
    json!({
        "conv": sid,
        "project": project,
        "path": path.as_ref().map(|p| p.display().to_string()),
        "path_exists": path.as_ref().is_some_and(|p| p.is_file()),
        "db": paths.db.display().to_string(),
        "mirror": mirror,
        "ambiguous": origin.ambiguous,
        "mirror_ambiguous": origin.mirror_ambiguous,
        "summary": summary,
        "stats": stats,
        "stats_note": stats_note,
    })
}

/// Stored words with any secret redacted, whole and before anything is cut from them: a cut can
/// leave half a token the scrub no longer recognises. The scrub is `redact::scrub_inline`, which
/// also takes a `NAME_TOKEN=value` after a timestamp, a bullet or a few words.
pub(crate) fn scrub(text: &str) -> String {
    crate::redact::scrub_inline(text).into_owned()
}

/// `scrub`, one line cut to `cap` characters.
fn stored_line(text: &str, cap: usize) -> String {
    clip_to(&scrub(text), cap)
}

/// The draft is the person's prompt and must import like one, but two distinct emission field
/// tokens in one text (`NEXT:`, `LAST:`, `(outcome=`) read as CSR echoing its own format. The
/// draft's own fixed words carry none (`csr_reflect_on_past` is written without its opening
/// parenthesis), so only stored words can trip the guard, and a draft that does not trip it is
/// left byte for byte as stored. One that would gets the least change: all but one distinct token
/// get a space before their last character, outside backtick spans and quoted strings first; the
/// inside of those only when that was not enough. The guard itself is untouched.
pub(crate) fn import_fit(md: String) -> String {
    use crate::extraction::provenance::{is_csr_emission, EMISSION_FIELD_TOKENS};
    if !is_csr_emission(&md) {
        return md;
    }
    let present: Vec<&str> = EMISSION_FIELD_TOKENS
        .iter()
        .copied()
        .filter(|t| md.contains(t))
        .collect();
    // flagged for some other reason: nothing here to rewrite
    if present.len() < 2 {
        return md;
    }
    // the token kept whole is one that sits inside a span or quote, where a rewrite is worst
    let ranges = protected_ranges(&md);
    let keep = present
        .iter()
        .copied()
        .find(|t| {
            md.match_indices(t)
                .any(|(at, _)| ranges.iter().any(|(from, to)| (*from..*to).contains(&at)))
        })
        .unwrap_or(present[0]);
    let outside = defang_tokens(&md, &present, keep, false);
    if !is_csr_emission(&outside) {
        return outside;
    }
    defang_tokens(&md, &present, keep, true)
}

/// Byte ranges of the backtick spans and quoted strings of `text`, each on one line. An
/// apostrophe inside a word (`Claude's`) opens nothing, and a quote never closed is no span.
fn protected_ranges(text: &str) -> Vec<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = vec![];
    let mut open: Option<(usize, char)> = None;
    for (i, &(at, c)) in chars.iter().enumerate() {
        if c == '\n' {
            open = None;
            continue;
        }
        match open {
            Some((from, quote)) if c == quote => {
                out.push((from, at + c.len_utf8()));
                open = None;
            }
            Some(_) => (),
            None if matches!(c, '`' | '\'' | '"') => {
                let apostrophe = c == '\''
                    && i > 0
                    && chars[i - 1].1.is_alphanumeric()
                    && chars.get(i + 1).is_some_and(|n| n.1.is_alphanumeric());
                if !apostrophe {
                    open = Some((at, c));
                }
            }
            None => (),
        }
    }
    out
}

/// `text` with every token of `tokens` but `keep` given a space before its last character; the
/// ones inside a code span or quote only when `inside`.
fn defang_tokens(text: &str, tokens: &[&str], keep: &str, inside: bool) -> String {
    let mut out = text.to_owned();
    for token in tokens.iter().filter(|t| **t != keep) {
        let ranges = protected_ranges(&out);
        let split = token.len() - token.chars().last().map_or(1, char::len_utf8);
        let mut next = String::with_capacity(out.len() + 4);
        let mut from = 0;
        for (at, _) in out.match_indices(token) {
            let guarded = ranges.iter().any(|(a, b)| (*a..*b).contains(&at));
            next.push_str(&out[from..at]);
            if guarded && !inside {
                next.push_str(token);
            } else {
                next.push_str(&token[..split]);
                next.push(' ');
                next.push_str(&token[split..]);
            }
            from = at + token.len();
        }
        next.push_str(&out[from..]);
        out = next;
    }
    out
}

/// One line: whitespace folded, cut at `FIELD_CHARS` with an ellipsis.
fn clip(text: &str) -> String {
    clip_to(text, FIELD_CHARS)
}

/// [`clip`] to `cap` characters.
fn clip_to(text: &str, cap: usize) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&one, cap)
}

/// `text` as one line (a newline is a space), cut at `cap` characters with an ellipsis; whitespace
/// is otherwise kept as it is.
fn cut(text: &str, cap: usize) -> String {
    let one = text.replace(['\n', '\r'], " ");
    if one.chars().count() <= cap {
        return one;
    }
    let mut cut: String = one.chars().take(cap.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// The popup's words without markdown emphasis: stored summaries carry `**bold**` and `` `code` ``.
fn plain(text: &str) -> String {
    text.replace("**", "").replace("__", "").replace('`', "")
}

/// CSR's stored summary of the conversation as lines, or none when it stored no text. `draft`
/// keeps the markdown and defangs emission tokens; the popup preview strips the markdown.
/// `draft` is the per-field cap in characters when the lines are for the draft, `None` for the popup.
fn summary_lines(facts: &Value, draft: Option<usize>) -> Vec<String> {
    let s = &facts["summary"];
    [
        ("Asked", "request"),
        ("Done before it stopped", "completed"),
        ("Outcome", "outcome"),
    ]
    .iter()
    .filter_map(|(label, key)| {
        let text = crate::extraction::wrappers::without_harness_tags(string(&s[*key]));
        let text = text.trim();
        (!text.is_empty()).then(|| {
            if let Some(cap) = draft {
                format!("{label}: {}", stored_line(text, cap))
            } else {
                format!("{label}: {}", clip(&plain(&scrub(text))))
            }
        })
    })
    .collect()
}

fn session_lines(item: &Value) -> Vec<String> {
    let facts = &item["handoff"];
    if item["reading"] == true {
        return vec!["Reading the transcript…".into(), shape_line(&Value::Null)];
    }
    let st = &facts["stats"];
    if !st.is_object() {
        let note = string(&facts["stats_note"]);
        return vec![
            if note.is_empty() {
                "Not on record: the transcript was not read.".to_owned()
            } else {
                note.to_owned()
            },
            shape_line(&Value::Null),
        ];
    }
    let when = |key: &str| {
        paths::epoch(string(&st[key]))
            .map_or_else(|| "-".to_owned(), |t| recall::date(t, "%Y-%m-%d %H:%M"))
    };
    let origin_sid = item["origin_sid"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| facts["conv"].as_str())
        .unwrap_or("");
    let who = super::vendor_copy::vendor_name(super::vendor_copy::session_provider(origin_sid));
    let mut out = vec![format!(
        "{} turns ({} yours, {} {who}'s){}",
        st["turns"],
        st["user_turns"],
        st["assistant_turns"],
        st["duration_secs"]
            .as_f64()
            .map(|d| format!(" over {}", span(d)))
            .unwrap_or_default()
    )];
    if st["first_ts"].is_string() {
        out.push(format!("From {} to {}", when("first_ts"), when("last_ts")));
    }
    out.push(format!(
        "{} tool calls ({} failed), {} files touched, {} compaction{}",
        st["tool_calls"],
        st["tool_errors"],
        st["files_touched"],
        st["compactions"],
        if st["compactions"] == 1 { "" } else { "s" }
    ));
    out.push(shape_line(st));
    if st["from_mirror"] == true {
        out.push("Read from the mirror copy: the JSONL is gone.".into());
    }
    if let Some(e) = st["read_error"].as_str() {
        out.push(format!("Incomplete: the mirror stopped decoding ({e})."));
    }
    out
}

fn where_lines(item: &Value) -> Vec<String> {
    let facts = &item["handoff"];
    if !facts.is_object() {
        return vec!["Not read yet.".into()];
    }
    let mut out = vec![];
    match string(&facts["conv"]) {
        "" => out.push(match facts["ambiguous"].as_str() {
            Some(prefix) => format!(
                "Conversation: more than one conversation starts with {prefix}; none is chosen."
            ),
            None => "Conversation: no id on record for this thread.".to_owned(),
        }),
        id => out.push(format!(
            "Conversation: {id}{}",
            facts["project"]
                .as_str()
                .map(|p| format!(" (project folder {p})"))
                .unwrap_or_default()
        )),
    }
    out.push(match facts["path"].as_str() {
        Some(p) if facts["path_exists"] == true => format!("Transcript: {p}"),
        Some(p) => format!("Transcript: {p} (gone from disk)"),
        None => "Transcript: no JSONL found on disk.".to_owned(),
    });
    let m = &facts["mirror"];
    if facts["mirror_ambiguous"] == true {
        out.push(
            "Mirror: more than one transcript_mirror row could be this conversation's; none is claimed."
                .to_owned(),
        );
    }
    out.push(match (m["exists"] == true, m["row"].is_object()) {
        (true, true) => {
            let r = &m["row"];
            format!(
                "Mirror: {} ({} from {} of transcript, {} frames, {}, updated {})",
                string(&m["zst"]),
                size(num(&r["zst_bytes"])),
                size(num(&r["source_bytes"])),
                r["frames"],
                if r["sealed"] == 1 {
                    "sealed"
                } else {
                    "not sealed"
                },
                string(&r["updated_at"])
            )
        }
        (true, false) => format!(
            "Mirror: {} (file exists, no transcript_mirror row)",
            string(&m["zst"])
        ),
        (false, true) => format!(
            "Mirror: transcript_mirror row present but {} is missing.",
            string(&m["zst"])
        ),
        (false, false) => {
            "Mirror missing: no copy of this transcript and no transcript_mirror row.".to_owned()
        }
    });
    out.push(match string(&facts["conv"]) {
        "" => format!("Database: {}", string(&facts["db"])),
        conv => format!(
            "Database: {} (conv_{conv} chunks, episodes and summary)",
            string(&facts["db"])
        ),
    });
    out
}

/// What the popup shows for a thread item (`{key, text, state, last_seen, times, why, ...}` plus
/// `handoff`, once read).
/// What the send key types, under the thread.
pub const HANDS_OVER: &str = "s types this into Claude, with CSR's notes on it.";

pub(crate) fn hands_over_for(provider: crate::bridge::item::Provider) -> String {
    format!(
        "s types this into {}, with CSR's notes on it.",
        super::vendor_copy::vendor_name(provider)
    )
}
/// A thread as sentences: a summary's "a; b; c" is read as three things left open, each starting
/// with a capital unless it starts with a code name.
pub fn thread_lines(text: &str) -> Vec<String> {
    plain(&scrub(text))
        .split("; ")
        .map(|clause| clause.trim().trim_end_matches([';', '.']).trim())
        .filter(|clause| !clause.is_empty())
        .map(|clause| {
            let word = clause.split_whitespace().next().unwrap_or("");
            if word.chars().skip(1).any(char::is_uppercase) {
                return clause.to_owned();
            }
            let mut chars = clause.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect()
}

pub fn view(item: &Value) -> View {
    let facts = &item["handoff"];
    let lines = summary_lines(facts, None);
    let times = item["times"].as_u64().unwrap_or(0);
    let mut kicker = vec![format!(
        "{} {}",
        if string(&item["state"]) == "carried" {
            "Carried in, last seen"
        } else {
            "Quiet since"
        },
        recall::date(num(&item["last_seen"]), "%m-%d %H:%M")
    )];
    if times > 0 {
        kicker.push(format!(
            "carried through {times} compaction{}",
            if times == 1 { "" } else { "s" }
        ));
    }
    let mut v = View {
        title: plain(&scrub(string(&item["text"]))),
        kicker: kicker.join(" · "),
        reading: item["reading"] == true,
        mix: (item["reading"] != true)
            .then(|| shape_of(&item["handoff"]["stats"]))
            .flatten(),
        sections: vec![
            Section {
                heading: "CSR's summary",
                lines: if lines.is_empty() {
                    vec![if facts.is_object() && facts["conv"].is_string() {
                        "No CSR summary yet.".to_owned()
                    } else if facts.is_object() {
                        "No CSR summary yet: the conversation could not be identified.".to_owned()
                    } else {
                        "Reading what CSR holds…".to_owned()
                    }]
                } else {
                    lines
                },
            },
            Section {
                heading: "The session",
                lines: session_lines(item),
            },
            Section {
                heading: "Where CSR keeps it",
                lines: where_lines(item),
            },
        ],
    };
    for section in &mut v.sections {
        for line in &mut section.lines {
            *line = scrub(line);
        }
    }
    v.kicker = scrub(&v.kicker);
    v
}

/// The prompt a fresh Claude Code session is given: the thread, CSR's summary, the numbers, where
/// CSR keeps the conversation, the tools to read it with and the ask. `None` while the facts are
/// still being read.
///
/// It ends with the source marker and is at most `MAX_WHOLE_DRAFT_BYTES` long: the importer keeps
/// a draft whole as one chunk only up to that size, so when a field-by-field draft would be
/// longer the per-field cap shrinks (700, 350, 175, 90, 40 characters) until it fits. The
/// marker always stays.
pub fn draft(item: &Value) -> Option<String> {
    if item["reading"] == true || !item["handoff"].is_object() {
        return None;
    }
    let marker = handoff_marker::marker_line(item["handoff"]["conv"].as_str());
    let mut fitted = None;
    for cap in [FIELD_CHARS, 350, 175, 90, 40] {
        let body = compose(item, cap)?;
        let whole = format!("{body}{marker}\n");
        let fits = whole.len() <= MAX_WHOLE_DRAFT_BYTES;
        fitted = Some(whole);
        if fits {
            break;
        }
    }
    fitted
}

/// The draft without its marker, every stored field cut to `cap` characters.
fn compose(item: &Value, cap: usize) -> Option<String> {
    let facts = &item["handoff"];
    let conv = facts["conv"].as_str();
    let title = clip_to(&scrub(string(&item["text"])), cap);
    let mut md = format!("{HANDOFF_OPENING}{title}\n\n");
    md.push_str(&format!(
        "{HANDOFF_LEAD}{} in {}. Everything below is copied from CSR's stored \
         rows or read from the files named; nothing is inferred.\n\n",
        recall::date(num(&item["last_seen"]), "%Y-%m-%d %H:%M"),
        match (conv, facts["project"].as_str()) {
            (Some(c), Some(p)) => format!("conversation `{c}` (project `{}`)", cut(p, cap)),
            (Some(c), None) => format!("conversation `{c}`"),
            _ => match facts["ambiguous"].as_str() {
                Some(prefix) => format!(
                    "a conversation CSR could not identify (more than one starts with {})",
                    cut(prefix, cap)
                ),
                None => "a conversation CSR could not identify".to_owned(),
            },
        }
    ));
    md.push_str(&format!("### {HANDOFF_THREAD_TITLE}\n\n"));
    md.push_str(&format!("{title}\n\n"));
    for line in std::iter::once(string(&item["why"]))
        .chain(
            item["detail"]
                .as_array()
                .into_iter()
                .flatten()
                .take(3)
                .map(string),
        )
        .filter(|l| !l.is_empty())
    {
        md.push_str(&format!("- {}\n", stored_line(line, cap)));
    }
    md.push('\n');
    let summary = summary_lines(facts, Some(cap));
    push_stated_section(
        &mut md,
        HANDOFF_SUMMARY_TITLE,
        (!summary.is_empty())
            .then(|| summary.join("\n\n"))
            .as_deref(),
        "No CSR summary yet — CSR stored no episode summary for this conversation. Nothing \
         is claimed about what it concluded; read it with the tools below.",
    );
    md.push_str(&format!("### {HANDOFF_NUMBERS_TITLE}\n\n"));
    for line in session_lines(item) {
        md.push_str(&format!("- {}\n", cut(&line, cap)));
    }
    md.push_str(&format!("\n### {HANDOFF_PLACES_TITLE}\n\n"));
    for line in where_lines(item) {
        md.push_str(&format!("- {}\n", cut(&line, cap)));
    }
    md.push_str(&format!("\n### {HANDOFF_READ_TITLE}\n\n"));
    md.push_str(RULE);
    md.push_str("\n\n");
    match conv {
        Some(c) => {
            md.push_str(&format!(
                "1. csr_transcript(session=\"{c}\", view=\"stats\"), then view=\"prompts\", then \
                 view=\"slice\" with last=20 for the end of it.\n\
                 2. csr_reflect_on_past with the query \"conv_{c}\" for CSR's stored view of it.\n\
                 3. get_full_conversation(conversation_id=\"{c}\") only if those are not enough.\n\n"
            ));
        }
        None => md.push_str(
            "No conversation id is on record. Find it with csr_reflect_on_past using the thread \
             title, then read the hit with csr_transcript (view=\"stats\", then \"prompts\").\n\n",
        ),
    }
    md.push_str(HANDOFF_ASK_HEADER);
    md.push_str("\n\n");
    md.push_str(
        "Revisit this thread as a side task: finish or close it in a few steps without \
         derailing the current work, then tell me in one line.\n",
    );
    // Whatever else went in, nothing leaves this function unscrubbed. The source tag is added by
    // `draft` after the scrub and the import fit, so neither can touch it: it is a fixed prefix
    // and an id cut to id characters, and it closes the draft exactly once.
    Some(import_fit(scrub(&md)))
}

/// A draft over an invented thread, for the contamination canary.
pub(crate) fn canary_draft() -> String {
    let sid = "3002ab28-7ba1-4c61-9d2e-0a1b2c3d4e5f";
    let item = json!({
        "key": "k1", "text": "Retry the upload once the hub is back",
        "state": "carried", "times": 2, "last_seen": 1_761_990_000.,
        "why": "session 3002ab28, quiet when it ended",
        "detail": ["10-31 14:02 you: retry it later"],
        "came_from": "3002ab28", "origin_sid": sid,
        "handoff": {
            "conv": sid, "project": "-Users-x-projects-site",
            "path": format!("/Users/x/.claude/projects/-Users-x-projects-site/{sid}.jsonl"),
            "path_exists": true, "db": "/Users/x/.claude-self-reflect/csr-engine.db",
            "mirror": null,
            "summary": {"request": "Fix the upload", "completed": "Wrote the retry; the hub was down.",
                        "outcome": "partial", "files": []},
            "stats": null, "stats_note": "",
        },
    });
    draft(&item).expect("the invented thread has its facts")
}
