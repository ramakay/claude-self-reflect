//! Watching Claude Code's built-in "You should know" (YSK), or playing its part (bar T2.5).
//!
//! Opt-in: the `ysk_watch` option of the csr-companion plugin, off by default, and
//! `CSR_NO_YSK_WATCH=1` stops it whatever the option says.
//!
//! * **Capture** (`capture_forward`, called by the prompt-submit hook): a prompt that opens with
//!   "Here is a note offered by a side agent:" (YSK) or "...by CSR (claude-self-reflect):" is a
//!   forwarded note. Its quoted words are kept in `<keep>/side-notes.jsonl` with their source,
//!   tagged as a watcher's words, never as the owner's. Only with the `ysk_watch` option on:
//!   with it off nothing is kept. No model is called and the YSK store is not read.
//! * **Presence** (`presence`): per session, from the YSK private store's `sessions[]` (only that
//!   field is read; `seen` and `known` are not session-keyed and never reach a session) or a
//!   forwarded YSK note in that session. Only the dreamer loop and `csr-engine status` read the
//!   store, never a hook. A store that does not parse counts as `aux_schema_miss:ysk_store`.
//! * **The dreamer's part** (`block_text`, `lens_text`): when YSK ran in the session, the look
//!   gets the newest 3 YSK notes as context to avoid repeating or contradicting; when it did
//!   not, the look gets CSR's own "heads up" lens. The lens is CSR's wording and asks for no
//!   extra model call.

use super::{paths::vendor_session, private};
use crate::hooks::HookInput;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
};

pub const KILL_ENV: &str = "CSR_NO_YSK_WATCH";
pub const NOTES_FILE: &str = "side-notes.jsonl";
const LOCK_FILE: &str = "side-notes.lock";
/// The kept notes per session; the oldest go first.
pub const SESSION_CAP: usize = 200;
/// A kept note older than this is dropped.
pub const NOTE_TTL_SECS: f64 = 30. * 86_400.;
/// The longest note kept, in characters.
pub const NOTE_CHARS: usize = 2000;
/// Notes the dreamer's block holds, and the characters of each.
pub const BLOCK_NOTES: usize = 3;
pub const BLOCK_CHARS: usize = 300;
/// The plugin's id in `settings.json` `enabledPlugins`.
pub const PLUGIN_ID: &str = "cc-plugin-you-should-know@builtin";
const STORE_PREFIX: &str = "cc-plugin-you-should-know_builtin-";
/// The `aux_schema_miss:` source for a YSK store that does not read as expected.
pub const SCHEMA_MISS: &str = "ysk_store";
/// What labels the block in the dreamer's prompt.
pub const BLOCK_LABEL: &str = "Another watcher already told the owner this. Do not repeat it. \
    Do not contradict it without a quote.";

/// Whether `CSR_NO_YSK_WATCH` is `1` or `true`.
pub fn killed_by(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        let v = v.trim();
        v == "1" || v.eq_ignore_ascii_case("true")
    })
}

pub fn killed() -> bool {
    killed_by(std::env::var(KILL_ENV).ok().as_deref())
}

/// Whether the `ysk_watch` option is on in settings.json, under any marketplace suffix.
pub fn watch_option(settings: &Value) -> bool {
    settings["pluginConfigs"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(name, c)| {
            name.split('@').next() == Some("csr-companion") && c["options"]["ysk_watch"] == true
        })
}

// ---------------------------------------------------------------- kept notes

/// A forwarded note, kept as a watcher's words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SideNote {
    pub session: String,
    /// Seconds.
    pub at: f64,
    /// What kind of words these are: never the owner's.
    pub tag: String,
    pub text: String,
    /// `ysk` ("a side agent") or `csr` ("CSR (claude-self-reflect)").
    pub source: String,
}

/// The tag every kept note carries (the transcript class of a forwarded note).
pub const TAG: &str = "side_agent_note";

/// A note's own tag: YSK opens its first line "Heads up · <headline>". Without one, [`TAG`].
pub fn tag_of(words: &str) -> String {
    let first = words.lines().next().unwrap_or_default();
    match first.split_once(" · ") {
        Some((tag, _)) if !tag.is_empty() && tag.chars().count() <= 24 && !tag.contains('*') => {
            tag.to_string()
        }
        _ => TAG.to_string(),
    }
}

/// The source and quoted words of a forwarded note, or none when `prompt` is not one.
pub fn parse_forward(prompt: &str) -> Option<(&'static str, String)> {
    crate::extraction::provenance::strip_forwarded_note(prompt)?;
    let text = prompt.replace("\r\n", "\n");
    let mut lines = text.trim().lines();
    let opener = lines.next()?.trim();
    let source = match opener
        .strip_prefix(crate::extraction::provenance::SIDE_AGENT_NOTE_PREFIX)?
        .trim()
    {
        "a side agent:" => "ysk",
        "CSR (claude-self-reflect):" => "csr",
        _ => return None,
    };
    let quote: Vec<&str> = lines
        .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('>'))
        .filter_map(|line| line.trim_start().strip_prefix('>'))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect();
    let words = quote.join("\n").trim().to_string();
    (!words.is_empty()).then_some((source, words))
}

fn locked<T>(keep: &Path, work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    let lock = private::open_private(&keep.join(LOCK_FILE), true, keep)?;
    lock.lock_exclusive()?;
    let done = work();
    let _ = FileExt::unlock(&lock);
    done
}

/// The kept notes, oldest first; a line that does not parse is skipped.
pub fn read_notes(keep: &Path) -> Vec<SideNote> {
    let text = std::fs::read_to_string(keep.join(NOTES_FILE)).unwrap_or_default();
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Keep `prompt`'s note, if it is a forwarded one. True when a note was added; the same words
/// kept for the session already are not kept twice.
pub fn capture(keep: &Path, session: &str, prompt: &str, now: f64) -> io::Result<bool> {
    let Some((source, words)) = parse_forward(prompt) else {
        return Ok(false);
    };
    let words: String = crate::redact::redact_secrets(&words)
        .chars()
        .take(NOTE_CHARS)
        .collect();
    locked(keep, || {
        let mut notes = read_notes(keep);
        if notes
            .iter()
            .any(|n| n.session == session && n.source == source && n.text == words)
        {
            return Ok(false);
        }
        notes.push(SideNote {
            session: session.to_string(),
            at: now,
            tag: tag_of(&words),
            text: words,
            source: source.into(),
        });
        notes.retain(|n| now - n.at <= NOTE_TTL_SECS);
        let mut held = std::collections::HashMap::<String, usize>::new();
        for note in &notes {
            *held.entry(note.session.clone()).or_default() += 1;
        }
        let mut text = String::new();
        for note in notes {
            let over = held.get_mut(&note.session).filter(|n| **n > SESSION_CAP);
            if let Some(n) = over {
                *n -= 1; // the oldest of an over-full session goes
                continue;
            }
            text.push_str(&serde_json::to_string(&note).map_err(io::Error::other)?);
            text.push('\n');
        }
        private::write_atomic(&keep.join(NOTES_FILE), &text, keep)?;
        Ok(true)
    })
}

/// The prompt-submit hook's capture. Never fails the hook: no model, no store, no output.
/// Only with the `ysk_watch` option on in settings.json: kept notes are for the watch, so with it
/// off nothing is kept. The kill switch wins.
pub fn capture_forward(data_dir: &Path, input: &HookInput) {
    capture_forward_at(data_dir, input, dirs::home_dir().as_deref());
}

/// [`capture_forward`] with the home whose `.claude/settings.json` carries the option.
pub fn capture_forward_at(data_dir: &Path, input: &HookInput, home: Option<&Path>) {
    if killed() || input.subagent().is_some() {
        return;
    }
    let (Some(session), Some(prompt)) = (input.session_id.as_deref(), input.prompt.as_deref())
    else {
        return;
    };
    if !prompt
        .trim_start()
        .starts_with(crate::extraction::provenance::SIDE_AGENT_NOTE_PREFIX)
    {
        return;
    }
    // Read only now, for a forwarded note: an ordinary prompt never costs a settings read.
    let Some(home) = home else {
        return;
    };
    if !watch_option(&super::paths::read_json(
        &home.join(".claude/settings.json"),
    )) {
        return;
    }
    let keep = data_dir.join("csr-companion");
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        capture(&keep, session, prompt, super::paths::now())
    }));
}

/// The newest `limit` YSK notes kept for `session`, newest first.
pub fn newest_ysk(keep: &Path, session: &str, now: f64, limit: usize) -> Vec<SideNote> {
    let mut notes: Vec<SideNote> = read_notes(keep)
        .into_iter()
        .filter(|n| n.session == session && n.source == "ysk" && now - n.at <= NOTE_TTL_SECS)
        .collect();
    notes.reverse();
    notes.truncate(limit);
    notes
}

// ---------------------------------------------------------------- the store

/// What the YSK private store says. Only `sessions[].id` is read.
#[derive(Debug, Default, PartialEq)]
pub struct StoreRead {
    pub found: bool,
    pub sessions: HashSet<String>,
    /// Things that did not read as expected.
    pub misses: usize,
}

/// `<home>/.claude/plugins/store/cc-plugin-you-should-know_builtin-<hash>.json`, the newest.
pub fn store_path(home: &Path) -> Option<PathBuf> {
    let dir = home.join(".claude/plugins/store");
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.starts_with(STORE_PREFIX) && name.ends_with(".json")
        })
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

pub fn parse_store(text: &str) -> StoreRead {
    let mut read = StoreRead {
        found: true,
        ..Default::default()
    };
    let Ok(store) = serde_json::from_str::<Value>(text) else {
        read.misses = 1;
        return read;
    };
    let Some(rows) = store["sessions"].as_array() else {
        read.misses = 1;
        return read;
    };
    for row in rows {
        match row["id"].as_str().filter(|id| !id.is_empty()) {
            Some(id) => {
                read.sessions.insert(id.to_string());
            }
            None => read.misses += 1,
        }
    }
    read
}

pub fn read_store(home: &Path) -> StoreRead {
    let Some(path) = store_path(home) else {
        return StoreRead::default();
    };
    match std::fs::read_to_string(path) {
        Ok(text) => parse_store(&text),
        Err(_) => StoreRead {
            found: true,
            misses: 1,
            ..Default::default()
        },
    }
}

/// Count `misses` in `aux_schema_miss:ysk_store` of the engine's database, without migrating or
/// creating anything: a database that is not there or is busy is left alone.
pub fn count_misses(db: &Path, misses: usize) {
    if misses == 0 || !db.is_file() {
        return;
    }
    let Ok(conn) = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(100));
    let key = format!("aux_schema_miss:{SCHEMA_MISS}");
    let current: i64 = conn
        .query_row("SELECT value FROM meta WHERE key = ?1", [&key], |row| {
            row.get::<_, String>(0)
        })
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let _ = conn.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        [key, (current + misses as i64).to_string()],
    );
}

// ---------------------------------------------------------------- presence

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Ran,
    NotRun,
    Unknown,
}

impl Presence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ran => "ran",
            Self::NotRun => "not run",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether the YSK plugin is enabled in settings.json: none when settings.json does not say.
pub fn enabled_in(settings: &Value) -> Option<bool> {
    settings["enabledPlugins"][PLUGIN_ID].as_bool()
}

/// Did YSK run in `session`? `ran`: its id is in the store, or the session holds a forwarded YSK
/// note. `not run`: a Codex or agy session, or YSK is not enabled in settings.json (an absent
/// entry is off: YSK is opt-in in Claude Code). Anything else, YSK enabled and this session not
/// in the store yet, is `unknown`: CSR neither shows a block nor plays YSK's part there.
pub fn presence(
    session: &str,
    store: &StoreRead,
    has_ysk_note: bool,
    enabled: Option<bool>,
) -> Presence {
    if store.sessions.contains(session) || has_ysk_note {
        Presence::Ran
    } else if vendor_session(session).is_some() || enabled != Some(true) {
        Presence::NotRun
    } else {
        Presence::Unknown
    }
}

// ---------------------------------------------------------------- the dreamer's part

/// The dreamer's block of YSK's notes: at most [`BLOCK_NOTES`], [`BLOCK_CHARS`] characters each,
/// labelled. Empty when there are none.
pub fn block_text(notes: &[SideNote]) -> String {
    if notes.is_empty() {
        return String::new();
    }
    let mut text = format!("{BLOCK_LABEL}\n");
    for note in notes.iter().take(BLOCK_NOTES) {
        let flat = note.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let cut: String = flat.chars().take(BLOCK_CHARS).collect();
        text.push_str(&format!("- {cut}\n"));
    }
    text.trim_end().to_string()
}

/// CSR's own "heads up" lens, for a session no other watcher is on. It asks for no extra model
/// call: it changes what the one look may offer, in the same dream format.
pub fn lens_text() -> String {
    "Heads up lens. No other watcher is known to be on this session. Besides a what-if, the \
     look may offer one heads up: a thing the agent or the owner may be missing right now. A \
     heads up uses the same dream format. It quotes the brief word for word and names its \
     receipt. With no quote and no receipt, offer none."
        .to_string()
}

// ---------------------------------------------------------------- the status line

/// A week, for the status line's count of sessions.
const WEEK_SECS: f64 = 7. * 86_400.;

/// The Claude sessions with a transcript written in the last week: the `*.jsonl` directly under
/// each folder of `projects`.
fn recent_sessions(projects: &Path, now: f64) -> Vec<String> {
    let mut ids = Vec::new();
    for folder in super::paths::folders(projects) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            let (Some("jsonl"), Some(id)) = (
                path.extension().and_then(|e| e.to_str()),
                path.file_stem().and_then(|s| s.to_str()),
            ) else {
                continue;
            };
            let written = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0., |d| d.as_secs_f64());
            if now - written <= WEEK_SECS {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

/// `ysk: ran in 4 of 9 sessions (7 d) · 12 notes kept · watch off`.
pub fn status_line(home: &Path, keep: &Path, projects: &Path, now: f64) -> String {
    let store = read_store(home);
    let notes = read_notes(keep);
    let from_notes: HashSet<&str> = notes
        .iter()
        .filter(|n| n.source == "ysk" && now - n.at <= WEEK_SECS)
        .map(|n| n.session.as_str())
        .collect();
    let sessions = recent_sessions(projects, now);
    let ran = sessions
        .iter()
        .filter(|id| store.sessions.contains(*id) || from_notes.contains(id.as_str()))
        .count();
    let kept = notes.iter().filter(|n| n.source == "ysk").count();
    let settings = super::paths::read_json(&home.join(".claude/settings.json"));
    let watching = watch_option(&settings) && !killed();
    format!(
        "ysk: ran in {ran} of {} sessions (7 d) · {kept} notes kept · watch {}",
        sessions.len(),
        if watching { "on" } else { "off" }
    )
}

/// The status command's notes on stderr, beside the JSON on stdout: `note` (its own line, when
/// it has one), then one `ysk:` line. Reads the store, as the dreamer loop does; no hook is
/// involved. No `ysk:` line is printed where there is no HOME.
pub fn eprint_status(db_path: &Path, projects: &Path, note: Option<String>) {
    if let Some(note) = note {
        eprintln!("{note}");
    }
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let keep = db_path
        .parent()
        .map_or_else(private::default_root, |dir| dir.join("csr-companion"));
    eprintln!(
        "{}",
        status_line(&home, &keep, projects, super::paths::now())
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn forward(who: &str, quote: &[&str], tail: &str) -> String {
        let mut text = format!("Here is a note offered by {who}:\n\n");
        for line in quote {
            text.push_str(&format!("> {line}\n"));
        }
        if !tail.is_empty() {
            text.push_str(&format!("\n{tail}"));
        }
        text
    }

    #[test]
    fn milestone_t2_5_detects_ysk_per_session_from_store_and_forwards() {
        let home = tempfile::tempdir().unwrap();
        let store = home.path().join(".claude/plugins/store");
        std::fs::create_dir_all(&store).unwrap();
        let body = json!({"sessions":[
            {"id":"sess-in-store","askedTurn":"a","offeredTurn":"b","tag":"Heads up"},
            {"id":"sess-two"}],
            "seen":["not session keyed"],"known":["nor this"]});
        std::fs::write(
            store.join("cc-plugin-you-should-know_builtin-19776595df2c.json"),
            body.to_string(),
        )
        .unwrap();
        std::fs::write(store.join("cc-plugin-diff_builtin-3903e77c01b1.json"), "{}").unwrap();
        let read = read_store(home.path());
        assert!(read.found);
        assert_eq!(read.misses, 0);
        assert_eq!(read.sessions.len(), 2, "only sessions[] is read");
        let on = Some(true);
        assert_eq!(presence("sess-in-store", &read, false, on), Presence::Ran);
        // A forwarded YSK note in the session shows YSK ran there, store or no store.
        assert_eq!(presence("sess-fwd", &read, true, on), Presence::Ran);
        assert_eq!(presence("sess-other", &read, false, on), Presence::Unknown);
        assert_eq!(presence("codex:abc", &read, false, on), Presence::NotRun);
        assert_eq!(presence("sess-other", &read, false, None), Presence::NotRun);
        assert_eq!(
            presence("sess-other", &read, false, Some(false)),
            Presence::NotRun
        );
        assert_eq!(
            enabled_in(&json!({"enabledPlugins":{PLUGIN_ID:true}})),
            Some(true)
        );
        assert_eq!(enabled_in(&json!({})), None);
        // No store at all: nothing found and no miss; a store that does not parse is a miss.
        assert_eq!(
            read_store(tempfile::tempdir().unwrap().path()),
            StoreRead::default()
        );
        assert_eq!(parse_store("not json").misses, 1);
        assert_eq!(parse_store(r#"{"sessions":{"id":"x"}}"#).misses, 1);
        assert_eq!(
            parse_store(r#"{"sessions":[{"id":"ok"},{"nope":1}]}"#).misses,
            1
        );
    }

    #[test]
    fn milestone_t2_5_keeps_forwarded_side_notes_tagged_not_as_owner_words() {
        let keep = tempfile::tempdir().unwrap();
        let keep = keep.path();
        let now = 5_000_000.;
        let ysk = forward(
            "a side agent",
            &["**The build is red**", "", "- CI failed on main."],
            "please look",
        );
        assert!(capture(keep, "s1", &ysk, now).unwrap());
        assert!(
            !capture(keep, "s1", &ysk, now + 1.).unwrap(),
            "not kept twice"
        );
        let csr = forward("CSR (claude-self-reflect)", &["What if A?"], "");
        assert!(capture(keep, "s1", &csr, now + 2.).unwrap());
        // Not a forward, a forward of nobody we know, and a prompt that only mentions it.
        for text in [
            "Please fix the build",
            &forward("someone else", &["x"], ""),
            "I read: Here is a note offered by a side agent: it was fine",
        ] {
            assert!(!capture(keep, "s1", text, now + 3.).unwrap());
        }
        let notes = read_notes(keep);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].source, "ysk");
        assert_eq!(notes[0].tag, TAG);
        assert_eq!(notes[0].session, "s1");
        assert_eq!(
            notes[0].text,
            "**The build is red**\n\n- CI failed on main."
        );
        assert!(
            !notes[0].text.contains("please look"),
            "the owner's tail is not the note"
        );
        assert_eq!(notes[1].source, "csr");
        // The owner's words never become the note, and YSK's notes are told from CSR's.
        assert_eq!(newest_ysk(keep, "s1", now + 5., 3).len(), 1);
        assert!(newest_ysk(keep, "s2", now + 5., 3).is_empty());
        // Thirty days on, the notes are gone.
        assert!(newest_ysk(keep, "s1", now + NOTE_TTL_SECS + 10., 3).is_empty());
        // The hook's wrapper keeps nothing for a subagent, and nothing under the kill switch.
        let data = tempfile::tempdir().unwrap();
        let input = HookInput {
            session_id: Some("s9".into()),
            prompt: Some(ysk.clone()),
            ..Default::default()
        };
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        // With the watch off (no settings, then the option false), nothing is kept.
        capture_forward_at(data.path(), &input, Some(home));
        let off = json!({"pluginConfigs":{"csr-companion@here":{"options":{"ysk_watch":false}}}});
        std::fs::write(home.join(".claude/settings.json"), off.to_string()).unwrap();
        capture_forward_at(data.path(), &input, Some(home));
        capture_forward_at(data.path(), &input, None);
        assert!(read_notes(&data.path().join("csr-companion")).is_empty());
        // With it on, the note is kept.
        let on = json!({"pluginConfigs":{"csr-companion@here":{"options":{"ysk_watch":true}}}});
        std::fs::write(home.join(".claude/settings.json"), on.to_string()).unwrap();
        capture_forward_at(data.path(), &input, Some(home));
        assert_eq!(read_notes(&data.path().join("csr-companion")).len(), 1);
        let sub = HookInput {
            agent_id: Some("agent-1".into()),
            ..input
        };
        let other = tempfile::tempdir().unwrap();
        capture_forward_at(other.path(), &sub, Some(home));
        assert!(read_notes(&other.path().join("csr-companion")).is_empty());
        assert!(killed_by(Some("1")) && killed_by(Some("TRUE")) && !killed_by(Some("0")));
    }

    /// A forwarded row as Claude Code wrote it into a session transcript (cut after four lines).
    const REAL_FORWARD: &str = "Here is a note offered by a side agent:\n\n> Heads up · The new setup question about model limits is skipped whenever setup runs without a terminal, so most installs may never see it.\n>\n> **Many users may never be asked about model limits**\n> - **Model limits** is the new pane option that shows each Claude model's own weekly limit, such as Fable's.";

    #[test]
    fn a_real_forwarded_row_is_kept_with_its_own_tag_and_a_pure_forward_is_a_machine_prompt() {
        // The hook must keep it from the client, ahead of the machine-prompt exit.
        assert!(crate::hooks::prompt_submit::is_machine_prompt(
            None,
            REAL_FORWARD
        ));
        let keep = tempfile::tempdir().unwrap();
        assert!(capture(keep.path(), "s1", REAL_FORWARD, 100.).unwrap());
        let notes = read_notes(keep.path());
        assert_eq!(notes.len(), 1);
        assert_eq!(
            (notes[0].source.as_str(), notes[0].tag.as_str()),
            ("ysk", "Heads up")
        );
        assert!(notes[0]
            .text
            .starts_with("Heads up · The new setup question"));
        assert!(notes[0]
            .text
            .contains("**Many users may never be asked about model limits**"));
        assert!(!notes[0].text.contains("Here is a note offered by"));
        assert_eq!(tag_of("A plain first line"), TAG);
        assert_eq!(tag_of("**bold** · x"), TAG);
    }

    #[test]
    fn parse_misses_are_counted_as_aux_schema_miss_ysk_store() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("csr-engine.db");
        let storage = crate::storage::Storage::open(&db).unwrap();
        count_misses(&db, 0);
        count_misses(&db, 1);
        count_misses(&db, 2);
        count_misses(&dir.path().join("absent.db"), 5);
        assert!(!dir.path().join("absent.db").exists());
        let counters = storage.get_aux_counters().unwrap();
        assert!(
            counters.contains(&(SCHEMA_MISS.to_string(), 3)),
            "{counters:?}"
        );
    }

    #[test]
    fn the_status_line_counts_sessions_that_ran_notes_kept_and_the_watch() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let store = home.join(".claude/plugins/store");
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(
            store.join("cc-plugin-you-should-know_builtin-abc.json"),
            json!({"sessions":[{"id":"sess-a"}]}).to_string(),
        )
        .unwrap();
        let folder = home.join(".claude/projects/proj");
        std::fs::create_dir_all(&folder).unwrap();
        for id in ["sess-a", "sess-b", "sess-c"] {
            std::fs::write(folder.join(format!("{id}.jsonl")), "{}\n").unwrap();
        }
        let keep = home.join("keep");
        let now = crate::companion::paths::now();
        let text = forward("a side agent", &["Heads up."], "");
        assert!(capture(&keep, "sess-b", &text, now).unwrap());
        let line = |home: &Path| status_line(home, &keep, &home.join(".claude/projects"), now);
        assert_eq!(
            line(home),
            "ysk: ran in 2 of 3 sessions (7 d) · 1 notes kept · watch off"
        );
        let settings =
            json!({"pluginConfigs":{"csr-companion@here":{"options":{"ysk_watch":true}}}});
        assert!(watch_option(&settings));
        std::fs::write(home.join(".claude/settings.json"), settings.to_string()).unwrap();
        assert!(line(home).ends_with("watch on") || killed());
    }

    #[test]
    fn the_session_cap_drops_the_oldest_and_the_block_is_capped() {
        let keep = tempfile::tempdir().unwrap();
        for i in 0..(SESSION_CAP + 5) {
            let text = forward("a side agent", &[&format!("note {i}")], "");
            capture(keep.path(), "s1", &text, 1000. + i as f64).unwrap();
        }
        let notes = read_notes(keep.path());
        assert_eq!(notes.len(), SESSION_CAP);
        assert_eq!(notes[0].text, "note 5");
        let long = SideNote {
            session: "s1".into(),
            at: 1.,
            tag: TAG.into(),
            text: "x".repeat(900),
            source: "ysk".into(),
        };
        let block = block_text(&[long.clone(), long.clone(), long.clone(), long]);
        assert!(block.starts_with(BLOCK_LABEL));
        assert_eq!(block.lines().count(), 1 + BLOCK_NOTES);
        assert!(block
            .lines()
            .skip(1)
            .all(|l| l.chars().count() == 2 + BLOCK_CHARS));
        assert!(block_text(&[]).is_empty());
    }
}
