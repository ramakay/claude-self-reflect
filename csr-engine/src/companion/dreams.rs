use super::{
    num,
    paths::{read_json, Paths},
    private, string,
};
use serde_json::{json, Value};
use std::collections::HashMap;
pub const SETTLED: &[&str] = &[
    "helpful",
    "not_relevant",
    "ask_claude",
    "thought_of_it",
    "got_it",
    "dismiss",
    "ignored",
    "turn_off",
    "expired",
    "sent",
    "rejected",
];
pub const ADOPTED: &[&str] = &["helpful", "ask_claude", "sent"];

/// All readers that supply usage use the Claude-shaped split in the dream log.
/// New includes fresh input, cache writes and output. The dream's own row is the source.
pub fn look_token_line(dream: &Value) -> Option<String> {
    let tokens = super::csr_use::recorded_tokens(&dream["usage"])?;
    let short = super::pyfmt::short;
    Some(format!(
        "This look: {} new, {} from cache",
        short(tokens.fresh.saturating_add(tokens.out) as f64),
        short(tokens.cached as f64)
    ))
}

#[cfg(test)]
#[test]
fn look_token_line_uses_the_dream_rows_own_usage() {
    let row = json!({"kind":"dream","usage":{"input_tokens":2000,"cache_creation_input_tokens":1800,"output_tokens":300,"cache_read_input_tokens":38000}});
    assert_eq!(
        look_token_line(&row).as_deref(),
        Some("This look: 4.1k new, 38k from cache")
    );
    assert_eq!(
        look_token_line(&json!({"kind":"dream","tokens":0,"usage":{}})),
        None
    );
    assert_eq!(look_token_line(&json!({"kind":"dream"})), None);
}

#[cfg(test)]
#[test]
fn pending_setup_decline_stops_the_panel_even_if_settings_are_on() {
    use super::store::{Store, MACHINE};
    use crate::setup::consent::{record_dreams_answer, Basis, CARD_ANSWER_KEY};

    let home = tempfile::tempdir().unwrap();
    let paths = Paths::new(home.path().to_path_buf());
    assert!(dreams_on(&paths));
    let store = Store::at(paths.keep.join("companion.db"));
    record_dreams_answer(&store, false, Basis::Asked, 1).unwrap();
    assert!(!dreams_on(&paths));
    let mut row = store.get(MACHINE, CARD_ANSWER_KEY).unwrap().unwrap();
    row["applied"] = json!(true);
    store.set(MACHINE, CARD_ANSWER_KEY, &row).unwrap();
    assert!(dreams_on(&paths));
}
pub fn is_settled(answer: &str) -> bool {
    SETTLED.contains(&answer) || super::dream_verdict::is_verdict_answer(answer)
}
pub fn is_adopted(answer: &str) -> bool {
    ADOPTED.contains(&answer) || super::dream_verdict::is_adopted_verdict(answer)
}
/// The person's ratings: the answers that can be taken back.
pub const RATINGS: &[&str] = &["helpful", "thought_of_it", "not_relevant"];
/// The answer that takes a rating back, so that the dream is open again. Its row names the rating
/// in `undoes`: it takes back that one, and nothing that came after it. Every reader of the log's
/// answers has to know it.
pub const UNDONE: &str = "undone";
/// The row that takes `rating` back.
pub(crate) fn undo_row(id: &str, rating: &str, at: f64) -> Value {
    json!({"kind":"answer","id":id,"answer":UNDONE,"undoes":rating,"at":at,"by":"pane"})
}
/// Whether this row takes back `answer`, the one that stands.
pub fn takes_back(row: &Value, answer: &str) -> bool {
    row["answer"] == UNDONE && row["undoes"] == answer && RATINGS.contains(&answer)
}
/// The dream as it stood before its rating.
fn reopen(dream: &mut Value) {
    dream["answer"] = Value::Null;
    if let Some(dream) = dream.as_object_mut() {
        dream.remove("said");
    }
}
/// Whether the dream a person pressed on is the one that is kept now. That it went to the agent
/// meanwhile, or that the agent answered, changes nothing for the person's own answer.
pub fn same_question(shown: &Value, now: &Value) -> bool {
    let theirs = |dream: &Value| {
        let mut dream = dream.clone();
        if let Some(dream) = dream.as_object_mut() {
            dream.remove("duck");
            dream.remove("verdict");
        }
        dream
    };
    shown["id"] == now["id"] && theirs(shown) == theirs(now)
}
/// Stable lock shared by appenders and Ask recovery. The file is never replaced
/// or removed during normal operation, including when the history is rotated.
pub(crate) fn history_lock(paths: &Paths) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::time::{Duration, Instant};
    private::ensure_dir(&paths.keep, &paths.keep)?;
    let path = paths.keep.join(".dreams.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)?;
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.mode() & 0o7777 != 0o600
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "unsafe history lock",
        ));
    }
    let deadline = Instant::now() + Duration::from_millis(250);
    loop {
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => break,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => return Err(e),
        }
    }
    let current = std::fs::symlink_metadata(path)?;
    if current.dev() != meta.dev() || current.ino() != meta.ino() || current.nlink() != 1 {
        return Err(std::io::Error::other("history lock replaced"));
    }
    Ok(file)
}

// An ordinary answer can race a recovery after delivery. Only protect dreams with
// an existing Ask claim, leaving unrelated history records unchanged.
fn claimed_answer(paths: &Paths, record: &Value) -> std::io::Result<bool> {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::OpenOptionsExt;
    let Some(id) = record["id"].as_str() else {
        return Ok(false);
    };
    if record["kind"] != "answer" || !paths.keep.join("ask-intents").is_dir() {
        return Ok(false);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(paths.keep.join("dreams.jsonl"))?;
    let mut session = None;
    let mut answer = None;
    for line in BufReader::new(file).lines() {
        let line = line?;
        let row: Value = serde_json::from_str(&line)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        match row["kind"].as_str() {
            Some("answer") if row["id"] == id => {
                let said = row["answer"].as_str().map(str::to_owned);
                if takes_back(&row, answer.as_deref().unwrap_or("")) {
                    answer = None;
                } else if row["answer"] != UNDONE {
                    answer = said;
                }
            }
            Some("dream") if row["id"] == id => {
                session = row["session"].as_str().map(str::to_owned);
            }
            Some("batch")
                if row["dreams"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|d| d["id"] == id)) =>
            {
                session = row["session"].as_str().map(str::to_owned);
            }
            _ => {}
        }
    }
    let Some(session) = session else {
        return Ok(false);
    };
    let key = blake3::hash(format!("{session}\0{id}").as_bytes())
        .to_hex()
        .to_string();
    if !paths.keep.join("ask-intents").join(key).try_exists()? {
        return Ok(false);
    }
    if record["answer"] == UNDONE && answer.is_none() {
        // Nothing stands that could be taken back.
        return Ok(true);
    }
    if let Some(answer) = answer {
        if takes_back(record, &answer) {
            return Ok(false);
        }
        if record["answer"] == answer {
            return Ok(true);
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "claimed dream already answered",
        ));
    }
    Ok(false)
}

pub fn keep(paths: &Paths, record: &Value) -> std::io::Result<()> {
    {
        use std::io::Write;
        let _guard = history_lock(paths)?;
        let mut log = private::open_private(&paths.keep.join("dreams.jsonl"), true, &paths.keep)?;
        fs2::FileExt::try_lock_exclusive(&log)?;
        if claimed_answer(paths, record)? {
            return Ok(());
        }
        log.write_all((private::dumps_record(record) + "\n").as_bytes())?;
    }
    if matches!(record["kind"].as_str(), Some("look" | "dream")) {
        if let (Some(sid), Some(name)) =
            (record["session"].as_str(), record["session_name"].as_str())
        {
            let at = record["at"].as_f64().unwrap_or_else(super::paths::now);
            let _ = super::work_name::offer(&paths.keep, sid, name, at);
        }
    }
    let vendor_read = record["session"]
        .as_str()
        .and_then(super::paths::vendor_session)
        .is_some()
        && record["reader"]
            .as_str()
            .and_then(super::neon::routing::Lane::parse)
            .is_some_and(super::neon::routing::Lane::is_remote)
        && record["kind"] == "look";
    if vendor_read
        || (record["reader"] == "neon" && matches!(record["kind"].as_str(), Some("look" | "dream")))
    {
        super::neon::record(paths, record)?;
    }
    Ok(())
}
pub fn keep_verdict(
    paths: &Paths,
    dream_id: &str,
    by: super::dream_verdict::VerdictBy,
    verdict: &super::dream_verdict::Verdict,
    reply: &str,
    repo: Option<&str>,
    at: f64,
) -> std::io::Result<Value> {
    super::dream_verdict::record(paths, dream_id, by, verdict, reply, repo, at)
}
#[derive(Default)]
struct DreamIndex {
    positions: HashMap<String, usize>,
    items: Vec<Value>,
    /// Some: index only this session's dreams (a pane's [`DreamLog::for_session`]).
    only: Option<String>,
}
impl DreamIndex {
    fn apply(&mut self, r: &Value) {
        // After a batch's items took the batch's session: the filter sees each dream's own.
        if r["kind"] == "dream"
            && self
                .only
                .as_ref()
                .is_some_and(|sid| r["session"] != sid.as_str())
        {
            return;
        }
        if r["kind"] == "batch" {
            for item in super::array(&r["dreams"]) {
                let mut item = item.clone();
                if !item.is_object() {
                    continue;
                }
                for key in [
                    "at",
                    "session",
                    "repo",
                    "budget",
                    "threads",
                    "confusing_claude",
                    "should_be",
                    "same_page",
                    "usage",
                ] {
                    if item[key].is_null() {
                        item[key] = r[key].clone();
                    }
                }
                item["kind"] = json!("dream");
                self.apply(&item);
            }
            return;
        }
        // What the duck did with a dream, and what the agent answered. Neither is the person's
        // answer: the dream stays open to them.
        if let Some(field) = match string(&r["kind"]) {
            "duck" => Some("state"),
            "verdict" => Some("verdict"),
            _ => None,
        } {
            let kind = string(&r["kind"]);
            if let Some(i) = self.positions.get(string(&r["id"])).copied() {
                // A later draft or expiry cannot take back a confirmed delivery.
                if kind == "duck" && self.items[i][kind] == "sent" {
                    return;
                }
                self.items[i][kind] = if kind == "duck" {
                    r[field].clone()
                } else {
                    r.clone()
                };
            }
            return;
        }
        if r["kind"] == "answer" && r["answer"] == "carried" {
            if let Some(i) = self.positions.get(string(&r["id"])).copied() {
                self.items[i]["carried"] = json!(true);
            }
            return;
        }
        if r["kind"] == "answer" && r["answer"] == UNDONE {
            if let Some(i) = self.positions.get(string(&r["id"])).copied() {
                if takes_back(r, string(&self.items[i]["answer"])) {
                    reopen(&mut self.items[i]);
                }
            }
            return;
        }
        if r["kind"] == "dream"
            && r["id"].is_string()
            && r["line"].as_str().is_some_and(|s| !s.is_empty())
        {
            let mut d = r.clone();
            d["answer"] = Value::Null;
            if d["at"].is_null() {
                d["at"] = json!(0.);
            }
            if let Some(i) = self.positions.get(string(&r["id"])).copied() {
                self.items[i] = d;
            } else {
                self.positions
                    .insert(string(&r["id"]).to_owned(), self.items.len());
                self.items.push(d);
            }
        } else if r["kind"] == "answer" && is_settled(string(&r["answer"])) {
            if let Some(d) = self
                .positions
                .get(string(&r["id"]))
                .map(|i| &mut self.items[*i])
            {
                let a = string(&d["answer"]);
                let next = string(&r["answer"]);
                let is_verdict = super::dream_verdict::is_verdict_answer(next);
                if matches!(a, "" | "dismiss" | "got_it" | "ignored")
                    || matches!(next, "helpful" | "not_relevant" | "rejected")
                    || (next == "sent" && matches!(a, "ask_claude" | "expired"))
                    || (is_verdict && a != "rejected")
                {
                    d["answer"] = r["answer"].clone();
                    d["said"] = if super::truthy(&r["said"]) {
                        json!(super::render::text::one_line(string(&r["said"]), 300))
                    } else {
                        Value::Null
                    };
                    if is_verdict {
                        let parsed = super::dream_verdict::parse_answer(next);
                        if let Some(label) = r["label"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| parsed.map(|(_, l)| l.as_str()))
                        {
                            d["label"] = json!(label);
                        }
                        if let Some(by) = r["by"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| parsed.map(|(b, _)| b.as_str()))
                        {
                            d["by"] = json!(by);
                        }
                        d["premise_wrong"] = json!(r["premise_wrong"].as_bool().unwrap_or(false));
                        d["words"] = if super::truthy(&r["words"]) {
                            json!(super::render::text::one_line(string(&r["words"]), 300))
                        } else {
                            Value::Null
                        };
                        d["refuted_fact"] = if r["refuted_fact"].is_object() {
                            r["refuted_fact"].clone()
                        } else {
                            Value::Null
                        };
                    } else if let Some(obj) = d.as_object_mut() {
                        for key in ["label", "words", "premise_wrong", "refuted_fact"] {
                            obj.remove(key);
                        }
                    }
                }
            }
        }
    }
}
/// The dream log as read so far. `default()` keeps every row; a pane's
/// [`DreamLog::for_session`] keeps only what that pane draws, which is a few rows out of a log
/// of every session's (8 MB, 34 MB parsed, on one machine).
#[derive(Default)]
pub struct DreamLog {
    tail: super::tail::Tail,
    index: DreamIndex,
    /// The chapter, look, dream and batch rows, in log order. Scoped to a session: that
    /// session's rows, plus, of every other session's look rows, only the newest per repo (and
    /// per no repo), which is all [`last_look`] can return of them.
    pub records: Vec<Value>,
    /// When the completed looks a scoped log let go of were made (8 bytes each, see
    /// [`looks_since`]): the away line counts every session's looks, and the rows are gone.
    looks_gone: Vec<f64>,
    /// The dream whose rating can still be taken back: [`DreamLog::shown`] keeps it in view.
    pub held: Option<String>,
}
impl DreamLog {
    /// A log that keeps only `sid`'s dreams and rows. Everything a pane draws from the log is
    /// filtered to its own session, except [`last_look`]; an empty `sid` keeps everything.
    pub fn for_session(sid: &str) -> Self {
        let mut log = Self::default();
        log.index.only = (!sid.is_empty()).then(|| sid.to_owned());
        log
    }
    pub fn poll(&mut self, paths: &Paths) {
        let mut tail = std::mem::take(&mut self.tail);
        let _ = tail.poll(
            &paths.keep.join("dreams.jsonl"),
            usize::MAX,
            || false,
            |line| {
                let Some(line) = line else {
                    self.index = DreamIndex {
                        only: self.index.only.take(),
                        ..DreamIndex::default()
                    };
                    self.records.clear();
                    self.looks_gone.clear();
                    return;
                };
                if let Ok(row) = sonic_rs::from_slice::<Value>(line) {
                    self.index.apply(&row);
                    self.keep_record(row);
                }
            },
        );
        self.tail = tail;
    }
    fn keep_record(&mut self, row: Value) {
        let kind = string(&row["kind"]);
        if !matches!(kind, "chapter" | "look" | "dream" | "batch" | "looking") {
            return;
        }
        let Some(sid) = self.index.only.as_deref() else {
            self.records.push(row);
            return;
        };
        if row["session"] == sid {
            self.records.push(row);
        } else if kind != "chapter" {
            // Another session's look: it replaces the one kept for its repo, at the log's end.
            // The row goes; when it was a completed look its time is kept, for the away count.
            let repo = &row["repo"];
            let gone = &mut self.looks_gone;
            self.records.retain(|r| {
                let kept = r["session"] == sid || r["kind"] == "chapter" || r["repo"] != *repo;
                if !kept && is_completed_look(r) {
                    gone.push(num(&r["at"]));
                }
                kept
            });
            self.records.push(row);
        }
    }
    /// The times of the completed looks this log let go of: pass with the rows to [`looks_since`].
    pub fn look_stamps(&self) -> &[f64] {
        &self.looks_gone
    }
    pub fn dreams(&self, root: &str) -> Vec<Value> {
        let mut dreams: Vec<_> = self
            .index
            .items
            .iter()
            .filter(|d| root.is_empty() || d["repo"].is_null() || d["repo"] == root)
            .cloned()
            .collect();
        dreams.sort_by(|a, b| num(&b["at"]).total_cmp(&num(&a["at"])));
        dreams
    }
    /// The same for the panel's pages: the dream rated a moment ago stands where it stood, still
    /// open, so that the next one never looks rated. Nothing else may ask here whether it is.
    pub fn shown(&self, root: &str) -> Vec<Value> {
        let mut dreams = self.dreams(root);
        let held = dreams.iter_mut().find(|d| {
            self.held.as_deref().is_some_and(|id| d["id"] == id)
                && RATINGS.contains(&string(&d["answer"]))
        });
        if let Some(dream) = held {
            reopen(dream);
        }
        dreams
    }
}
pub fn load_dream_log(records: &[Value], root: &str) -> Vec<Value> {
    let mut index = DreamIndex::default();
    for r in records {
        index.apply(r);
    }
    let mut dreams = index.items;
    dreams.retain(|d| root.is_empty() || d["repo"].is_null() || d["repo"] == root);
    dreams.sort_by(|a, b| num(&b["at"]).total_cmp(&num(&a["at"])));
    dreams
}
pub fn last_chapter(records: &[Value], root: &str, sid: &str) -> Value {
    records
        .iter()
        .rev()
        .find(|r| {
            r["kind"] == "chapter"
                && r["session"] == sid
                && (r["repo"].is_null() || r["repo"] == root)
        })
        .map(|r| {
            json!({
                "at": num(&r["at"]),
                "of": r["of"].as_u64().filter(|n| *n > 0).unwrap_or(5),
            })
        })
        .unwrap_or(Value::Null)
}
/// A look that finished: not one still under way.
pub(super) fn is_completed_look(row: &Value) -> bool {
    row["kind"] == "look" && !matches!(string(&row["outcome"]), "dreaming" | "started")
}
/// How many completed looks, of any session, were made after `since`: the rows in `records`, and
/// the times in `gone` (a scoped log's [`DreamLog::look_stamps`], as JSON numbers) of the looks
/// whose rows it let go. A look is in one of the two, never both.
pub fn looks_since(records: &[Value], gone: &[Value], since: f64) -> usize {
    let rows = records
        .iter()
        .filter(|r| is_completed_look(r) && num(&r["at"]) > since);
    rows.count() + gone.iter().filter(|at| num(at) > since).count()
}
pub fn last_look(records: &[Value], root: &str) -> Value {
    last_matching_look(records, root, |_| true)
}
pub(super) fn last_session_look(records: &[Value], root: &str, sid: &str) -> Value {
    last_matching_look(records, root, |r| r["session"] == sid)
}

pub(super) fn pane_look<'a>(data: &'a Value, sid: &str) -> &'a Value {
    [&data["session_look"], &data["look"]]
        .into_iter()
        .find(|look| look["session"].as_str() == Some(sid))
        .unwrap_or(&Value::Null)
}
fn last_matching_look(
    records: &[Value],
    root: &str,
    matches_session: impl Fn(&Value) -> bool,
) -> Value {
    records
        .iter()
        .rev()
        .find(|r| {
            matches_session(r)
                && matches!(string(&r["kind"]), "look" | "dream" | "batch" | "looking")
                && (r["repo"].is_null() || r["repo"] == root)
        })
        .cloned()
        .unwrap_or(Value::Null)
}
pub fn dreams_on(paths: &Paths) -> bool {
    dreams_on_for(
        paths,
        "",
        &read_json(&paths.home.join(".claude/settings.json")),
    )
}

pub(crate) fn setup_declined(store: &super::store::Store) -> bool {
    store
        .get(
            super::store::MACHINE,
            crate::setup::consent::CARD_ANSWER_KEY,
        )
        .ok()
        .flatten()
        .is_some_and(|row| pending_decline(&row))
}

fn pending_decline(row: &Value) -> bool {
    row["from"] == "setup" && row["value"] == false && row["applied"] != true
}

pub(crate) fn dreams_on_for(paths: &Paths, sid: &str, claude_settings: &Value) -> bool {
    super::paths::vendor_session(sid).map_or_else(
        || {
            let answer = super::store::read_existing::<Value>(
                &paths.keep,
                super::store::MACHINE,
                crate::setup::consent::CARD_ANSWER_KEY,
            );
            dreams_on_in(claude_settings)
                && !answer
                    .ok()
                    .flatten()
                    .is_some_and(|row| pending_decline(&row))
        },
        |(provider, _)| super::neon::native::enabled(paths, provider),
    )
}
/// [`dreams_on`] from settings.json already read.
pub fn dreams_on_in(settings: &Value) -> bool {
    !settings["pluginConfigs"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(name, c)| {
            name.split('@').next() == Some("csr-companion") && c["options"]["dreams"] == false
        })
}
/// What every surface says while `CSR_NO_DREAMING` has stopped dreams. The variable wins over the
/// `/config` Dreams row, whether the row is on or off.
pub const STOPPED: &str = "Dreams are stopped. CSR_NO_DREAMING is set where Claude Code runs. \
Unset it and start Claude Code again to dream.";
/// The start of [`STOPPED`]: the terminal pane's headline while stopped.
pub const STOPPED_HEAD: &str = "Dreams are stopped.";
/// Added when the `/config` row is off as well: unsetting the variable alone starts no dream.
const ROW_OFF_TOO: &str = " Dreams are also off in /config. Turn them on there too.";
/// The card title's short form: it keeps the variable's name.
pub const STOPPED_TAG: &str = "Stopped by CSR_NO_DREAMING";
/// [`STOPPED`], and what else to do when the `/config` Dreams row is off too.
pub fn stopped_words(row_on: bool) -> String {
    if row_on {
        STOPPED.to_owned()
    } else {
        format!("{STOPPED}{ROW_OFF_TOO}")
    }
}
/// Whether `notice` is exactly [`stopped_words`], for the row on or off. A notice that only starts
/// the same way is not.
fn is_stopped_words(notice: &str) -> bool {
    notice == STOPPED || notice.strip_prefix(STOPPED) == Some(ROW_OFF_TOO)
}
/// Whether a pane notice is the stopped words.
pub fn says_stopped(notice: &Option<String>) -> bool {
    notice.as_deref().is_some_and(is_stopped_words)
}
/// The status line for a notice. The stopped words lose their head, which the headline or the
/// card's tag already says. Over a dream that is up (`dream_up`) the headline is the dream's
/// question and the card has no tag, so they stay whole. So does any other notice.
pub fn status_words(notice: &str, dream_up: bool) -> String {
    match notice.strip_prefix(STOPPED_HEAD) {
        Some(rest) if !dream_up && is_stopped_words(notice) => rest.trim_start().to_owned(),
        _ => notice.to_owned(),
    }
}
/// The parts a status gives the meta row of the terminal pane's picture. The stopped words name
/// every step to take, so `wrap` breaks them into rows and none is cut off. Any other status
/// splits at its dots, and a part that is too wide for its row is cut.
pub fn meta_parts(
    notice: &Option<String>,
    status: &str,
    wrap: impl Fn(&str) -> Vec<String>,
) -> Vec<String> {
    if says_stopped(notice) {
        return wrap(status);
    }
    let parts = status.split(" · ").filter(|p| !p.is_empty());
    parts.map(str::to_owned).collect()
}
/// What the last part of the picture's one kept meta row reads when a pane with no room left drops
/// the rows under it. The stopped words go back to one part: the row shows what fits of them and
/// ends in "…", and a click on it opens them in full. Any other part gives way to the mark alone.
/// So does every part of a card whose status is not in its meta rows (`in_meta` false: a dream
/// that is up draws its status under the answers).
pub fn cut_part(notice: &Option<String>, status: &str, in_meta: bool) -> String {
    if in_meta && says_stopped(notice) {
        status.to_owned()
    } else {
        "…".into()
    }
}
/// Whether the app found `CSR_NO_DREAMING` set: it writes the fact into the session's usage file
/// (`usage::measure`), and the pane's own process (herdr starts it, so its environment is not
/// Claude Code's) reads it back as `claude_fields.dreams_stopped`.
pub fn stopped(data: &Value) -> bool {
    data["claude_fields"]["dreams_stopped"] == true
}
/// Whether the pane offers to turn dreams on: the row is off and the variable is not set. A press
/// cannot help under the variable.
pub fn offered(data: &Value) -> bool {
    data["dreams_on"].as_bool() == Some(false) && !stopped(data)
}
/// The notice under the dreamer card: the stopped words under the variable, else the pane's own.
pub fn offer_notice(data: &Value) -> Option<String> {
    if stopped(data) {
        return Some(stopped_words(data["dreams_on"].as_bool() != Some(false)));
    }
    data["offer_notice"].as_str().map(str::to_owned)
}
pub fn feed(dreams: &[Value], chapter: &Value, sid: &str) -> Value {
    let mine: Vec<_> = dreams
        .iter()
        .filter(|d| d["session"] == sid)
        .cloned()
        .collect();
    let start = num(&chapter["at"]);
    let of = chapter["of"].as_u64().unwrap_or(5) as usize;
    let current: Vec<_> = mine.iter().filter(|d| num(&d["at"]) >= start).collect();
    let count = current
        .iter()
        .filter(|d| is_adopted(string(&d["answer"])))
        .count();
    let mut pending: Vec<_> = mine
        .iter()
        .filter(|d| d["answer"].is_null() && (num(&d["at"]) >= start || d["carried"] == true))
        .cloned()
        .collect();
    pending.sort_by(|a, b| {
        num(&b["confidence"])
            .total_cmp(&num(&a["confidence"]))
            .then_with(|| num(&b["at"]).total_cmp(&num(&a["at"])))
    });
    let star = pending.first().cloned().unwrap_or(Value::Null);
    let adopted: Vec<_> = mine
        .iter()
        .filter(|d| is_adopted(string(&d["answer"])))
        .take(2)
        .cloned()
        .collect();
    let folded: Vec<_> = mine
        .iter()
        .filter(|d| *d != &star && !adopted.contains(d))
        .cloned()
        .collect();
    let passed: Vec<_> = folded
        .iter()
        .filter(|d| !is_adopted(string(&d["answer"])))
        .cloned()
        .collect();
    json!({
        "left": (of + count).saturating_sub(current.len()),
        "of": of + count,
        "queue": pending.iter().skip(1).collect::<Vec<_>>(),
        "budget": star["budget"],
        "star": star,
        "adopted": adopted,
        "folded": folded,
        "passed": passed,
    })
}
pub fn answer_word(word: &str) -> &str {
    match word {
        "ask_claude" => "delivery not confirmed",
        "thought_of_it" => "you'd thought of it",
        "not_relevant" => "not relevant",
        "got_it" => "read",
        "dismiss" => "dismissed",
        "ignored" => "passed",
        "turn_off" => "turned dreams off",
        "expired" => "folded at a compaction",
        "sent" => "sent to Claude",
        "rejected" => "you said no",
        s => match super::dream_verdict::parse_answer(s) {
            Some((_, super::dream_verdict::VerdictLabel::Built)) => "built",
            Some((_, super::dream_verdict::VerdictLabel::Queued)) => "queued",
            Some((_, super::dream_verdict::VerdictLabel::Partial)) => "partial",
            Some((_, super::dream_verdict::VerdictLabel::Rejected)) => "agent rejected",
            Some((_, super::dream_verdict::VerdictLabel::Answered)) => "answered",
            Some((_, super::dream_verdict::VerdictLabel::Unclear)) => "unclear",
            None => s,
        },
    }
}
