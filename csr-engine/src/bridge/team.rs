//! The room's team (HEADER1, release bar T1.6): every session in a bridge room, under the name
//! the owner and the agents use for it, with its role, context use and state.
//!
//! One roster, three readers: the companion pane's header and Team sheet, the
//! `csr-engine companion bridge team [--json]` command, and the room brief's `team` field.
//!
//! Names, per vendor, first found wins:
//! - Claude Code: `~/.claude/sessions/<pid>.json` `name` matched on `sessionId` (the ListAgents /
//!   SendMessage address, which `/rename` updates). The file is not in the public docs, so it is
//!   read defensively: a file that parses but has no `sessionId` or `name` is a miss
//!   (`aux_schema_miss:cc_session_name`). Then the transcript's `/rename` title, then its
//!   ai-title (the pane passes both for its own session), then a dreamer-given session name
//!   (`<keep>/session-names/<sid>.json`), then `claude-<id[:4]>`.
//! - Codex: `~/.codex/session_index.jsonl` `thread_name` by `id`, the newest line winning (Codex
//!   appends a line per rename), then a dreamer-given session name, then `codex-<id[-4:]>` (a
//!   UUIDv7 starts with the clock).
//! - agy: `~/.gemini/antigravity-cli/conversation_summaries.db` `title`, then `agent_name`, by
//!   `conversation_id`, opened read-only; then a dreamer-given session name, then
//!   `neon-<id[:4]>`. An empty string is no name.
//!
//! Every reader takes the home folder from the caller (never `dirs::home_dir()`), keeps what it
//! read in a process-wide cache keyed by the file's modified time, and never fails: what cannot
//! be read falls back. The pane calls it on every refresh, so a lookup is a few `stat`s.
use super::{
    item::Provider,
    lead, run_state, scope,
    store::{self, BridgeStore},
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

/// A worker run stays on the sheet this long after it ends.
const ENDED_RUN_SECS: f64 = 600.;
/// A context reading older than this is no reading.
const CTX_FRESH_SECS: f64 = 6. * 3600.;
/// How long an agy title lookup is kept: its database changes every few seconds.
const AGY_KEEP: Duration = Duration::from_secs(30);
/// Folder under `<keep>` storing display-only session names written by the dreamer.
pub const DREAM_NAMES_FOLDER: &str = "session-names";
/// Maximum character count accepted for a dreamer-given session name; overlong names are dropped.
pub const DREAM_NAME_MAX_CHARS: usize = 48;

/// Who a member is to the room.
pub const ROLE_LEAD: &str = "lead";
pub const ROLE_WORKER: &str = "worker";
pub const ROLE_PEER: &str = "peer";

/// One session in the room. No field ticks with the clock, so the pane's picture is redrawn
/// only when the team changes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TeamMember {
    /// The name the owner and the agents use.
    pub name: String,
    /// Where the name came from: `registry`, `pinned`, `rename`, `ai_title`, `thread_name`, `title`,
    /// `agent_name`, `dream`, `run_label` or `fallback`.
    pub name_source: String,
    /// `claude`, `codex` or `agy`.
    pub provider: String,
    /// The model family when known (`Opus`, `Astra`, ...), else empty.
    pub model: String,
    /// The full session id.
    pub session: String,
    /// `lead`, `worker` or `peer`.
    pub role: String,
    /// This is the session that asked (the pane's own session, or `--session`).
    pub you: bool,
    /// Context used, 0 to 100, rounded; `None` with no fresh reading.
    pub ctx_percent: Option<u32>,
    /// `busy`, `idle`, `running` or `ended`.
    pub state: String,
    /// The session's worktree when it is not the room's root, else empty.
    pub worktree: String,
    /// A worker's run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunRef>,
    /// The name the SendMessage tool reaches this session by (Claude Code only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_name: Option<String>,
    /// Handle and address classification from this roster's own registry observation.
    #[serde(skip)]
    pub claude_handle: Option<ClaudeHandle>,
    /// What the masthead and the sheet show (`work_name::attach`); never in the JSON.
    #[serde(skip)]
    pub shown: Option<crate::companion::work_name::Shown>,
}

impl TeamMember {
    pub fn is_lead(&self) -> bool {
        self.role == ROLE_LEAD
    }
    /// The vendor's display name.
    pub fn vendor(&self) -> &'static str {
        match self.provider.as_str() {
            "claude" => "Claude",
            "codex" => "Codex",
            "agy" => "agy",
            _ => "unknown",
        }
    }
    /// `ctx 62%`, or `ctx --` with no reading (never 0%).
    pub fn ctx_label(&self) -> String {
        ctx_label(self.ctx_percent)
    }
    /// The role word the sheet shows: the lead first, then `you`.
    pub fn role_word(&self) -> &str {
        if self.is_lead() {
            ROLE_LEAD
        } else if self.you {
            "you"
        } else {
            &self.role
        }
    }
}

/// `ctx 62%`, or `ctx --` with no reading.
pub fn ctx_label(percent: Option<u32>) -> String {
    match percent {
        Some(p) => format!("ctx {p}%"),
        None => "ctx --".into(),
    }
}

/// What the pane knows about its own session that no file outside its transcript says.
#[derive(Debug, Clone, Copy, Default)]
pub struct Titles<'a> {
    /// The newest `/rename` title in the transcript.
    pub rename: Option<&'a str>,
    /// The newest ai-title in the transcript.
    pub ai_title: Option<&'a str>,
}

/// The home folder that holds `keep` (`<home>/.claude-self-reflect/csr-companion`).
pub fn home_of(keep: &Path) -> PathBuf {
    keep.parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_default()
}

fn clean_name(s: &str) -> Option<String> {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let s = s.trim();
    (!s.is_empty()).then(|| super::item::truncate_utf8(s, 80).to_owned())
}

fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}'
    )
}

fn has_csr_marker(text: &str) -> bool {
    if crate::extraction::provenance::contains_machine_sentinel(text)
        || crate::extraction::provenance::is_csr_emission(text)
    {
        return true;
    }
    let normalized: String = text
        .chars()
        .filter(|&c| !is_zero_width(c))
        .map(|c| match c {
            '\u{FF3B}' | '\u{27E6}' | '\u{2E28}' => '[',
            '\u{FF3D}' | '\u{27E7}' | '\u{2E29}' => ']',
            other => other,
        })
        .collect::<String>()
        .to_ascii_lowercase();
    [
        "[[csr:",
        "[[/csr:",
        "<system-reminder>",
        "</system-reminder>",
    ]
    .iter()
    .any(|marker| normalized.contains(marker))
}

/// Sanitize a dreamer-given session name before storing or drawing it.
///
/// Rejects multi-line strings, control characters, CSR markers/sentinels, secrets,
/// unfilled template placeholders, and overlong names (> [`DREAM_NAME_MAX_CHARS`] chars).
pub fn sanitize_dream_name(raw: &str) -> Option<String> {
    if raw
        .chars()
        .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
    {
        return None;
    }
    if raw.chars().any(|c| c.is_control() && c != '\t') {
        return None;
    }
    if has_csr_marker(raw) {
        return None;
    }
    let mut s = String::with_capacity(raw.len());
    let mut prev_space = true;
    for c in raw.chars().filter(|&c| !is_zero_width(c)) {
        let c = if c == '\t' { ' ' } else { c };
        if c.is_whitespace() {
            if !prev_space {
                s.push(' ');
                prev_space = true;
            }
        } else {
            s.push(c);
            prev_space = false;
        }
    }
    let mut s = s.trim();
    if s.starts_with("**") && s.ends_with("**") && s.len() > 4 {
        s = s[2..s.len() - 2].trim();
    }
    let outer = |c: char| {
        matches!(
            c,
            '"' | '\'' | '`' | '\u{201C}' | '\u{201D}' | '\u{2018}' | '\u{2019}' | '«' | '»'
        ) || c.is_whitespace()
    };
    let s = s.trim_matches(outer).trim_end_matches(['.', ':']).trim();
    if s.is_empty() {
        return None;
    }
    if (s.starts_with('<') && s.ends_with('>')) || (s.starts_with('[') && s.ends_with(']')) {
        return None;
    }
    if ["none", "n/a", "null", "unknown", "untitled"]
        .iter()
        .any(|p| s.eq_ignore_ascii_case(p))
    {
        return None;
    }
    if !s.chars().any(char::is_alphanumeric) {
        return None;
    }
    if s.chars().count() > DREAM_NAME_MAX_CHARS {
        return None;
    }
    if crate::redact::redact_private(s) != s {
        return None;
    }
    if has_csr_marker(s) {
        return None;
    }
    Some(s.to_owned())
}

/// Write a sanitized dreamer-given session name to `<keep>/session-names/<sid>.json`.
pub fn write_dream_name(keep: &Path, session: &str, name: &str, at: f64) -> std::io::Result<bool> {
    let sid = session;
    if !crate::companion::paths::valid_session_id(sid) {
        return Ok(false);
    }
    let Some(clean) = sanitize_dream_name(name) else {
        return Ok(false);
    };
    let at = if at.is_finite() {
        at.trunc() as i64
    } else {
        crate::companion::paths::now().trunc() as i64
    };
    let path = keep.join(DREAM_NAMES_FOLDER).join(format!("{sid}.json"));
    let body = serde_json::json!({"name": clean, "at": at}).to_string();
    crate::companion::private::write_atomic(&path, &body, keep)?;
    Ok(true)
}

/// Read the cached dreamer-given session name from `<home>/.claude-self-reflect/csr-companion/session-names/<sid>.json`.
pub fn dream_session_name(home: &Path, session: &str) -> Option<String> {
    type DreamNameCache = HashMap<PathBuf, ((SystemTime, u64), Option<String>)>;
    static CACHE: OnceLock<Mutex<DreamNameCache>> = OnceLock::new();
    let sid = session;
    if !crate::companion::paths::valid_session_id(sid) {
        return None;
    }
    let path = home
        .join(".claude-self-reflect/csr-companion")
        .join(DREAM_NAMES_FOLDER)
        .join(format!("{sid}.json"));
    let now = stamp(&path)?;
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, entry)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&path) {
        if *at == now {
            return entry.clone();
        }
    }
    let entry = std::fs::read(&path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .and_then(|v| v["name"].as_str().and_then(sanitize_dream_name));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() > 256 {
        guard.clear();
    }
    guard.insert(path, (now, entry.clone()));
    entry
}

/// The first four alphanumerics of an id.
fn short4(session: &str) -> String {
    session
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(4)
        .collect()
}

/// The last four alphanumerics of an id.
fn tail4(session: &str) -> String {
    let mut tail: Vec<char> = session
        .chars()
        .rev()
        .filter(char::is_ascii_alphanumeric)
        .take(4)
        .collect();
    tail.reverse();
    tail.into_iter().collect()
}

/// The fallback name: `claude-1a2b`, `codex-9f3c` or `agy-1a2b`. Claude and agy ids are random
/// from the first character, so the name takes the first four. Codex ids are UUIDv7: the first
/// characters are the clock (every Codex session of a few days begins `01a2`), so the name takes
/// the last four, which are random bits.
pub fn fallback_name(provider: Provider, session: &str) -> String {
    let (word, id) = match provider {
        Provider::Claude => ("claude", short4(session)),
        Provider::Codex => ("codex", tail4(session)),
        Provider::Pi => ("pi", short4(session)),
        Provider::Agy => ("agy", short4(session)),
    };
    format!("{word}-{id}")
}

const TRANSCRIPT_TAIL_CAP_BYTES: u64 = 256 * 1024;

type TitlePair = (Option<String>, Option<String>);

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    mtime: SystemTime,
    len: u64,
    file_id: Option<(u64, u64)>,
}

fn file_id(meta: &std::fs::Metadata) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

fn transcript_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        mtime: meta.modified().ok()?,
        len: meta.len(),
        file_id: file_id(&meta),
    })
}

#[derive(Clone)]
struct TranscriptTitleEntry {
    path: PathBuf,
    stamp: FileStamp,
    offset: u64,
    titles: TitlePair,
}

type TranscriptTitlesCache = HashMap<(PathBuf, String), TranscriptTitleEntry>;

#[cfg(test)]
std::thread_local! {
    static TRANSCRIPT_DIR_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TRANSCRIPT_FILE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static TRANSCRIPT_BYTES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_transcript_counters() {
    TRANSCRIPT_DIR_WALKS.with(|c| c.set(0));
    TRANSCRIPT_FILE_READS.with(|c| c.set(0));
    TRANSCRIPT_BYTES_READ.with(|c| c.set(0));
}

#[cfg(test)]
pub(crate) fn transcript_counters() -> (usize, usize, usize) {
    (
        TRANSCRIPT_DIR_WALKS.with(|c| c.get()),
        TRANSCRIPT_FILE_READS.with(|c| c.get()),
        TRANSCRIPT_BYTES_READ.with(|c| c.get()),
    )
}

fn transcript_titles_cache() -> &'static Mutex<TranscriptTitlesCache> {
    static CACHE: OnceLock<Mutex<TranscriptTitlesCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn claude_projects(keep: &Path) -> Option<PathBuf> {
    let home = home_of(keep);
    (!home.as_os_str().is_empty()).then(|| home.join(".claude/projects"))
}

fn find_claude_transcript(keep: &Path, session: &str) -> Option<PathBuf> {
    if !crate::companion::paths::valid_id(session) {
        return None;
    }
    #[cfg(test)]
    TRANSCRIPT_DIR_WALKS.with(|c| c.set(c.get() + 1));
    let mut dirs: Vec<_> = claude_projects(keep).into_iter().collect();
    if let Some(data) = keep.parent() {
        let p = data.join("projects");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs.into_iter().filter(|d| d.is_dir()).find_map(|dir| {
        match crate::mcp::tools::find_conversation_file(&dir, session, None) {
            crate::mcp::tools::ConversationLookup::Found(path, _) => Some(path),
            _ => None,
        }
    })
}

fn parse_transcript_lines(text: &str, titles: &mut TitlePair) {
    for line in text.lines() {
        if !line.contains("custom-title") && !line.contains("ai-title") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("custom-title") => {
                if let Some(t) = v["customTitle"].as_str().and_then(clean_name) {
                    titles.0 = Some(t);
                }
            }
            Some("ai-title") => {
                if let Some(t) = v["aiTitle"].as_str().and_then(clean_name) {
                    titles.1 = Some(t);
                }
            }
            _ => {}
        }
    }
}

fn read_transcript_tail(
    path: &Path,
    start_offset: u64,
    len: u64,
    initial: TitlePair,
) -> Option<(u64, TitlePair)> {
    use std::io::{Read, Seek, SeekFrom};

    let capped_start = len.saturating_sub(TRANSCRIPT_TAIL_CAP_BYTES);
    let actual_start = start_offset.max(capped_start);
    let mut file = std::fs::File::open(path).ok()?;
    let drop_partial_first = if actual_start > start_offset {
        file.seek(SeekFrom::Start(actual_start - 1)).ok()?;
        let mut prev = [0u8; 1];
        file.read_exact(&mut prev).ok()?;
        prev[0] != b'\n'
    } else {
        file.seek(SeekFrom::Start(actual_start)).ok()?;
        false
    };
    let mut buf = Vec::new();
    file.take(TRANSCRIPT_TAIL_CAP_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    #[cfg(test)]
    {
        TRANSCRIPT_FILE_READS.with(|c| c.set(c.get() + 1));
        TRANSCRIPT_BYTES_READ.with(|c| c.set(c.get() + buf.len()));
    }
    let raw = String::from_utf8_lossy(&buf);
    let text = if drop_partial_first {
        raw.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &raw
    };
    let mut titles = initial;
    parse_transcript_lines(text, &mut titles);
    let next_offset = if let Some(pos) = buf.iter().rposition(|&b| b == b'\n') {
        actual_start + (pos as u64) + 1
    } else if (buf.len() as u64) >= TRANSCRIPT_TAIL_CAP_BYTES {
        actual_start + buf.len() as u64
    } else {
        actual_start
    };
    Some((next_offset, titles))
}

/// A fresh prompt hook already has the viewer's transcript path. Use the same
/// bounded window as a cold CLI lookup without walking the projects directory.
fn prompt_transcript_rename(keep: &Path, path: &Path, session: &str) -> Option<String> {
    let path = path.canonicalize().ok()?;
    if path.extension()?.to_str()? != "jsonl"
        || path.file_stem()?.to_str()? != session
        || !path.starts_with(claude_projects(keep)?.canonicalize().ok()?)
    {
        return None;
    }
    let meta = std::fs::metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let (_, (rename, _)) = read_transcript_tail(&path, 0, meta.len(), (None, None))?;
    rename
}

fn claude_transcript_titles_inner(
    keep: &Path,
    session: &str,
    allow_walk: bool,
) -> (Option<String>, Option<String>) {
    if !crate::companion::paths::valid_id(session) {
        return (None, None);
    }
    let key = (keep.to_path_buf(), session.to_owned());
    let cached = {
        let cache = transcript_titles_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.get(&key).cloned()
    };
    if let Some(entry) = cached {
        if let Some(now) = transcript_stamp(&entry.path) {
            if now == entry.stamp {
                return entry.titles;
            }
            let same_file = now.file_id == entry.stamp.file_id;
            let (start, base_titles) =
                if same_file && now.len > entry.stamp.len && entry.offset <= now.len {
                    (entry.offset, entry.titles.clone())
                } else {
                    (0, (None, None))
                };
            if let Some((offset, titles)) =
                read_transcript_tail(&entry.path, start, now.len, base_titles)
            {
                let updated = TranscriptTitleEntry {
                    path: entry.path,
                    stamp: now,
                    offset,
                    titles: titles.clone(),
                };
                transcript_titles_cache()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, updated);
                return titles;
            }
        }
        transcript_titles_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
    }
    if !allow_walk {
        return (None, None);
    }
    let Some(path) = find_claude_transcript(keep, session) else {
        return (None, None);
    };
    let Some(now) = transcript_stamp(&path) else {
        return (None, None);
    };
    let Some((offset, titles)) = read_transcript_tail(&path, 0, now.len, (None, None)) else {
        return (None, None);
    };
    let entry = TranscriptTitleEntry {
        path,
        stamp: now,
        offset,
        titles: titles.clone(),
    };
    transcript_titles_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, entry);
    titles
}

#[cfg(test)]
pub(crate) fn claude_transcript_titles(
    keep: &Path,
    session: &str,
) -> (Option<String>, Option<String>) {
    claude_transcript_titles_inner(keep, session, true)
}

fn name_of_in_keep_inner(
    keep: &Path,
    provider: Provider,
    session: &str,
    titles: Titles<'_>,
    allow_walk: bool,
) -> (String, &'static str) {
    let home = home_of(keep);
    if provider == Provider::Claude {
        let first = claude_registry_name(&home, session);
        let cached;
        let titles = if first.is_none() && titles.rename.is_none() && titles.ai_title.is_none() {
            cached = claude_transcript_titles_inner(keep, session, allow_walk);
            Titles {
                rename: cached.0.as_deref(),
                ai_title: cached.1.as_deref(),
            }
        } else {
            titles
        };
        return release_claude_name(first, titles)
            .or_else(|| dream_session_name(&home, session).map(|n| (n, "dream")))
            .unwrap_or_else(|| (fallback_name(provider, session), "fallback"));
    }
    name_of(&home, provider, session, titles)
}

/// Like [`name_of`], falling back to the session's Claude transcript `/rename` / `ai-title`
/// when `titles` is empty and no session registry file exists. Never fails.
pub(crate) fn name_of_in_keep(
    keep: &Path,
    provider: Provider,
    session: &str,
    titles: Titles<'_>,
) -> (String, &'static str) {
    name_of_in_keep_inner(keep, provider, session, titles, true)
}

/// Cache-only variant of [`name_of_in_keep`] for hot hook paths: never walks transcript dirs.
pub(crate) fn name_of_in_keep_cached(
    keep: &Path,
    provider: Provider,
    session: &str,
    titles: Titles<'_>,
) -> (String, &'static str) {
    name_of_in_keep_inner(keep, provider, session, titles, false)
}

fn release_claude_name(
    first: Option<String>,
    titles: Titles<'_>,
) -> Option<(String, &'static str)> {
    first
        .map(|name| (name, "registry"))
        .or_else(|| {
            titles
                .rename
                .and_then(clean_name)
                .map(|name| (name, "rename"))
        })
        .or_else(|| {
            titles
                .ai_title
                .and_then(clean_name)
                .map(|name| (name, "ai_title"))
        })
}

/// A session's name and where it came from. Never fails.
pub fn name_of(
    home: &Path,
    provider: Provider,
    session: &str,
    titles: Titles<'_>,
) -> (String, &'static str) {
    let found = match provider {
        Provider::Claude => release_claude_name(claude_registry_name(home, session), titles),
        Provider::Codex => codex_thread_name(home, session).map(|n| (n, "thread_name")),
        Provider::Pi => None,
        Provider::Agy => agy_title(home, session),
    };
    name_with_fallback(home, provider, session, found)
}

fn name_with_fallback(
    home: &Path,
    provider: Provider,
    session: &str,
    found: Option<(String, &'static str)>,
) -> (String, &'static str) {
    found
        .or_else(|| {
            dream_session_name(home, &dream_session_key(provider, session))
                .or_else(|| dream_session_name(home, bare(session)))
                .map(|n| (n, "dream"))
        })
        .unwrap_or_else(|| (fallback_name(provider, session), "fallback"))
}

/// One file's modified time and length: what a cached read is keyed by.
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaudeNameSource {
    User(Option<i64>),
    Derived(Option<i64>),
    Auto,
    Other,
}

/// What one Claude Code session file says: `(sessionId, name, source)`, or `None` for a miss.
type ClaudeEntry = Option<(String, String, ClaudeNameSource)>;

#[derive(Default)]
struct ClaudeCache {
    files: HashMap<PathBuf, ((SystemTime, u64), ClaudeEntry)>,
}

fn claude_cache() -> &'static Mutex<ClaudeCache> {
    static CACHE: OnceLock<Mutex<ClaudeCache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn parse_claude_session(raw: &[u8]) -> ClaudeEntry {
    let v: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let sid = v["sessionId"].as_str().filter(|s| !s.is_empty())?;
    let name = v["name"].as_str().and_then(clean_name)?;
    let revision = v["nameSince"].as_i64().filter(|r| *r >= 0);
    let source = match v["nameSource"].as_str() {
        Some("user") => ClaudeNameSource::User(revision),
        Some("derived") => ClaudeNameSource::Derived(revision),
        Some("auto") => ClaudeNameSource::Auto,
        _ => ClaudeNameSource::Other,
    };
    Some((sid.to_owned(), name, source))
}

fn claude_registry_dir(home: &Path) -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map_or_else(|| home.join(".claude"), PathBuf::from)
        .join("sessions")
}

/// Re-read changed registry files and drop vanished files from the cache.
fn claude_entries(home: &Path) -> Vec<(PathBuf, (SystemTime, u64), ClaudeEntry)> {
    let dir = claude_registry_dir(home);
    let Ok(read) = std::fs::read_dir(&dir) else {
        return vec![];
    };
    let paths: Vec<PathBuf> = read
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    let mut cache = claude_cache().lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let Some(now) = stamp(&path) else { continue };
        let entry = match cache.files.get(&path) {
            Some((at, entry)) if *at == now => entry.clone(),
            _ => {
                let entry = std::fs::read(&path)
                    .ok()
                    .and_then(|raw| parse_claude_session(&raw));
                cache.files.insert(path.clone(), (now, entry.clone()));
                entry
            }
        };
        out.push((path, now, entry));
    }
    let kept: HashSet<&PathBuf> = out.iter().map(|(p, _, _)| p).collect();
    cache
        .files
        .retain(|p, _| !p.starts_with(&dir) || kept.contains(p));
    out
}

/// The Claude Code registry name for `session`, if a session file names it.
pub fn claude_registry_name(home: &Path, session: &str) -> Option<String> {
    claude_entries(home)
        .into_iter()
        .filter_map(|(_, _, e)| e)
        .find(|(sid, _, _)| sid == session)
        .map(|(_, name, _)| name)
}

/// The Claude Code registry names `session` with `nameSource: "derived"` (its own name, which a
/// held dream name may show over on the masthead).
pub fn claude_name_derived(home: &Path, session: &str) -> bool {
    claude_entries(home)
        .into_iter()
        .filter_map(|(_, _, e)| e)
        .any(|(sid, _, source)| sid == session && matches!(source, ClaudeNameSource::Derived(_)))
}

#[path = "session_handles.rs"]
mod session_handles;
pub use session_handles::ClaudeHandle;
pub(crate) use session_handles::NameLookup;
pub(crate) use session_handles::{apply_to_roster, capture_claude_handle};

/// Session files under `<claude_dir>/sessions` that do not parse or carry no `sessionId` and
/// `name`, counted once per file per process: Claude Code rewrites these files on every status
/// change, so a per-version count would grow without bound. The daemon adds the count to
/// `aux_schema_miss:cc_session_name` beside its history ingest.
pub fn new_claude_name_misses(claude_dir: &Path) -> usize {
    static SEEN: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    let Some(home) = claude_dir.parent() else {
        return 0;
    };
    let mut seen = SEEN
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    claude_entries(home)
        .into_iter()
        .filter(|(_, _, entry)| entry.is_none())
        .filter(|(path, _, _)| seen.insert(path.clone()))
        .count()
}

/// Bump `aux_schema_miss:cc_session_name` by the session files that changed into a miss since
/// the last call. Best effort.
pub fn count_claude_name_misses(storage: &crate::storage::Storage, claude_dir: &Path) {
    let misses = new_claude_name_misses(claude_dir);
    if misses > 0 {
        let _ = storage.bump_aux_counter_by("cc_session_name", misses);
    }
}

#[derive(Default)]
struct CodexCache {
    at: Option<(PathBuf, (SystemTime, u64))>,
    names: Arc<HashMap<String, String>>,
}

/// One roster observes one index version. The next roster still checks the file's stamp.
fn codex_thread_names(home: &Path) -> Option<Arc<HashMap<String, String>>> {
    static CACHE: OnceLock<Mutex<CodexCache>> = OnceLock::new();
    let path = home.join(".codex/session_index.jsonl");
    let now = stamp(&path)?;
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if cache.at.as_ref() != Some(&(path.clone(), now)) {
        let text = std::fs::read_to_string(&path).ok()?;
        let mut names = HashMap::new();
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            if let (Some(id), Some(name)) = (
                v["id"].as_str(),
                v["thread_name"].as_str().and_then(clean_name),
            ) {
                names.insert(id.to_owned(), name);
            }
        }
        cache.at = Some((path, now));
        cache.names = Arc::new(names);
    }
    Some(Arc::clone(&cache.names))
}

/// The Codex thread name for `id`, from `<home>/.codex/session_index.jsonl`.
pub fn codex_thread_name(home: &Path, id: &str) -> Option<String> {
    codex_thread_names(home)?.get(id).cloned()
}

/// The current Codex lead's ID and live title, for panes viewing another session in the room.
pub(crate) fn codex_lead_title(keep: &Path, room: &str) -> Option<(String, Option<String>)> {
    let lead = lead::record(keep, room).ok()??.lead;
    if lead.provider != Provider::Codex {
        return None;
    }
    let title = codex_thread_name(&home_of(keep), &lead.session);
    Some((lead.session, title))
}

/// The agy conversation title (then agent name) for `id`, opened read-only.
fn agy_title(home: &Path, id: &str) -> Option<(String, &'static str)> {
    type Kept = HashMap<(PathBuf, String), (Instant, Option<(String, &'static str)>)>;
    static CACHE: OnceLock<Mutex<Kept>> = OnceLock::new();
    let path = home.join(".gemini/antigravity-cli/conversation_summaries.db");
    let key = (path.clone(), id.to_owned());
    let cache = CACHE.get_or_init(Default::default);
    let kept = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .filter(|(at, _)| at.elapsed() < AGY_KEEP)
        .map(|(_, found)| found.clone());
    if let Some(found) = kept {
        return found;
    }
    let found = path.exists().then(|| read_agy_title(&path, id)).flatten();
    let mut kept = cache.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() > 256 {
        kept.clear();
    }
    kept.insert(key, (Instant::now(), found.clone()));
    found
}

fn read_agy_title(path: &Path, id: &str) -> Option<(String, &'static str)> {
    use rusqlite::{Connection, OpenFlags, OptionalExtension};
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(Duration::from_millis(50)).ok()?;
    let (title, agent): (String, String) = conn
        .query_row(
            "SELECT title, agent_name FROM conversation_summaries WHERE conversation_id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten()?;
    clean_name(&title)
        .map(|n| (n, "title"))
        .or_else(|| clean_name(&agent).map(|n| (n, "agent_name")))
}

/// The model family a model id names, for the sheet and the node map.
pub(crate) fn model_word(model: &str) -> String {
    let lower = model.to_ascii_lowercase();
    if lower.contains("orchestrator") && lower.contains("neon") {
        return "Neon Orchestrator".into();
    }
    [
        "Orchestrator",
        "Neon",
        "Astra",
        "Sol",
        "Luna",
        "Opus",
        "Sonnet",
        "Haiku",
        "Fable",
        "Hydrogen",
        "Carbon",
        "Argon",
        "Mini",
        "Flash",
    ]
    .into_iter()
    .find(|w| lower.contains(&w.to_ascii_lowercase()))
    .map_or_else(
        || super::item::truncate_utf8(model.trim(), 24).to_owned(),
        str::to_owned,
    )
}

/// A Claude session's context use from its usage file (`<keep>/usage/<sid>.json`).
fn claude_ctx(keep: &Path, session: &str, now: f64) -> Option<u32> {
    if !crate::companion::paths::valid_id(session) {
        return None;
    }
    let v = crate::companion::paths::read_json(
        &keep
            .join(crate::companion::usage::FOLDER)
            .join(format!("{session}.json")),
    );
    if v["at"].as_f64().is_some_and(|at| now - at > CTX_FRESH_SECS) {
        return None;
    }
    let ctx = &v["context"];
    let percent = match (ctx["tokens"].as_f64(), ctx["window"].as_f64()) {
        (Some(t), Some(w)) if t > 0. && w > 0. => Some(t / w * 100.),
        _ => ctx["percent"].as_f64().filter(|p| *p > 0.),
    }?;
    Some(percent.clamp(0., 100.).round() as u32)
}

/// Context use, as a whole percent, from tokens and the window.
pub fn percent_of(tokens: f64, window: f64) -> Option<u32> {
    (tokens > 0. && window > 0.).then(|| (tokens / window * 100.).clamp(0., 100.).round() as u32)
}

/// Codex sessions' newest context readings in the room (`context_state` items).
fn codex_ctx(db: &BridgeStore, room: &str, now: f64) -> HashMap<String, (f64, f64)> {
    db.with_conn(|c| {
        let mut stmt = c.prepare(
            "SELECT origin_session, data, observed_at FROM bridge_items
             WHERE room = ?1 AND expires_at > ?2 AND kind = 'context_state'
               AND origin_provider = 'codex' AND observed_at <= ?2
             ORDER BY observed_at DESC, seq DESC",
        )?;
        let mut out = HashMap::new();
        for row in stmt.query_map(rusqlite::params![room, now], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, f64>(2)?,
            ))
        })? {
            let (session, data, at) = row?;
            if let Some(p) = serde_json::from_str::<serde_json::Value>(&data)
                .ok()
                .and_then(|v| v["pct"].as_f64())
            {
                out.entry(session).or_insert((at, p));
            }
        }
        Ok(out)
    })
    .unwrap_or_default()
}

// `standing::active_turns` owns the shared open-turn definition for `team` and `election`.

/// Compare each distinct worktree with the room's root once per build. Identical spellings
/// need no filesystem lookup; equivalent spellings (e.g. `/var` and `/private/var`) still match.
struct WorktreeMatches<'a> {
    root: &'a str,
    canonical_root: Option<PathBuf>,
    compared: HashMap<String, bool>,
}

impl<'a> WorktreeMatches<'a> {
    fn new(root: &'a str) -> Self {
        Self {
            root,
            canonical_root: None,
            compared: HashMap::new(),
        }
    }

    fn same_dir(&mut self, path: &str) -> bool {
        if path == self.root {
            return true;
        }
        if let Some(&same) = self.compared.get(path) {
            return same;
        }
        let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let root = self.root;
        let canonical = self.canonical_root.get_or_insert_with(|| real(root));
        let same = real(path).as_path() == canonical.as_path();
        self.compared.insert(path.to_owned(), same);
        same
    }
}

/// Strip the pane's `codex:`/`agy:` prefix from a session id.
pub fn bare(session: &str) -> &str {
    crate::companion::paths::vendor_session(session).map_or(session, |(_, id)| id)
}

pub(crate) fn dream_session_key(provider: Provider, session: &str) -> std::borrow::Cow<'_, str> {
    if provider == Provider::Claude || crate::companion::paths::vendor_session(session).is_some() {
        session.into()
    } else {
        format!("{}:{session}", provider.as_str()).into()
    }
}

/// The term, the lead, who led before, a worker, and an election: when, and whether it is over.
#[cfg(feature = "rune-native")]
pub type LeadReceipt = (
    u64,
    String,
    Option<String>,
    Option<String>,
    Option<(f64, bool)>,
);

/// Everything the roster needs that the caller already knows about the asking session.
#[derive(Debug, Clone, Copy, Default)]
pub struct Viewer<'a> {
    /// The asking session (bare or `codex:`/`agy:`-prefixed); empty for nobody.
    pub session: &'a str,
    /// Its vendor when the caller knows it; else read from the prefix (none: Claude).
    pub provider: Option<Provider>,
    pub titles: Titles<'a>,
    /// The asking session's context use, when the caller measured it (the pane's figure).
    pub ctx_percent: Option<u32>,
}

impl Viewer<'_> {
    fn provider_or_prefix(&self) -> Provider {
        self.provider.unwrap_or_else(|| {
            crate::companion::paths::vendor_session(self.session).map_or(Provider::Claude, |p| p.0)
        })
    }
}

/// A worker run behind a team member. The run id is the uuid v5 of its task item
/// (`run_state::run_id`), so `task_item` joins the ledger exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRef {
    pub id: String,
    pub label: String,
    pub lane: String,
    pub task_item: Option<String>,
}

/// One run as the roster reads it: what the run registry says, and whether it is live or
/// ended recently enough to stay on the sheet (the edge reads processes and file times).
#[derive(Debug, Clone)]
pub struct RunRow {
    pub run: RunRef,
    pub provider: Provider,
    /// The run's conversation (its session id), else its run id.
    pub session: String,
    pub worktree: String,
    pub model: String,
    pub live: bool,
}

/// What a session's own files say, read at the edge: its name, context use and model.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub claude_handle: Option<ClaudeHandle>,
    pub name: String,
    pub name_source: &'static str,
    pub ctx_percent: Option<u32>,
    pub model: Option<String>,
}

/// Everything the roster is built from: the store's rows, the lead record and the runs.
#[derive(Debug, Clone, Default)]
pub struct RosterInput {
    /// Live peers (dead agent processes already dropped).
    pub peers: Vec<store::SessionRecord>,
    /// The room's lead and its model, from the lead record.
    pub lead: Option<(super::item::Origin, Option<String>)>,
    /// Runs in the room, live or ended under `ENDED_RUN_SECS` ago.
    pub runs: Vec<RunRow>,
    /// Sessions with an open turn.
    pub busy: HashSet<String>,
}

/// The room's team, lead first, then the asking session, then peers, then workers. The lead
/// record counts even when its session is no live peer: the room always has a lead. Reads the
/// store, the lead record, the run registry and the name sources, then builds with [`build`].
pub fn roster(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    viewer: Viewer<'_>,
    now: f64,
) -> Result<Vec<TeamMember>> {
    roster_for_view(keep, db, room, viewer, now, true)
}

pub(crate) fn roster_for_view(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    viewer: Viewer<'_>,
    now: f64,
    observe: bool,
) -> Result<Vec<TeamMember>> {
    roster_with_walk(
        &NameLookup::with_transcripts(keep, observe),
        db,
        room,
        viewer,
        now,
        true,
    )
}

/// The pane has already read the registry for its Bridge card. Use that same snapshot for
/// the team instead of reading every run a second time.
pub(crate) fn roster_for_view_with_runs(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    viewer: Viewer<'_>,
    now: f64,
    observe: bool,
    runs: &run_state::ViewRuns,
) -> Result<Vec<TeamMember>> {
    roster_with_runs(
        &NameLookup::with_transcripts(keep, observe),
        db,
        room,
        viewer,
        now,
        true,
        Some(runs),
    )
}

/// Cache-only variant of [`roster`] for hot hook paths: never walks transcript dirs.
pub(crate) fn roster_cached(
    keep: &Path,
    db: &BridgeStore,
    room: &str,
    viewer: Viewer<'_>,
    now: f64,
) -> Result<Vec<TeamMember>> {
    roster_with_walk(&NameLookup::new(keep), db, room, viewer, now, false)
}

pub(super) fn roster_with_walk(
    lookup: &NameLookup<'_>,
    db: &BridgeStore,
    room: &str,
    viewer: Viewer<'_>,
    now: f64,
    allow_walk: bool,
) -> Result<Vec<TeamMember>> {
    roster_with_runs(lookup, db, room, viewer, now, allow_walk, None)
}

fn roster_with_runs(
    lookup: &NameLookup<'_>,
    db: &BridgeStore,
    room: &str,
    viewer: Viewer<'_>,
    now: f64,
    allow_walk: bool,
    runs: Option<&run_state::ViewRuns>,
) -> Result<Vec<TeamMember>> {
    let keep = lookup.keep;
    let me = bare(viewer.session);
    let peers = db
        .with_conn(|c| store::room_peers(c, room, now))?
        .into_iter()
        .filter(|p| {
            p.session == me
                || p.agent_pid
                    .is_none_or(|pid| scope::is_agent_process_alive(pid, p.agent_started_at))
        })
        .collect();
    let lead = if allow_walk {
        lead::room_roles(keep, room)
            .0
            .map(|info| (info.origin, info.model))
    } else if scope::is_enabled(keep) {
        lead::record(keep, room).ok().flatten().map(|record| {
            let origin = record.lead;
            let model = (origin.provider == Provider::Claude)
                .then(|| lead::identity::claude_model_from_usage_cache(keep, &origin.session))
                .flatten()
                .or_else(|| record.info.and_then(|info| info.model))
                .or_else(|| lead::identity::load(db, &origin).ok()?.model);
            (origin, model)
        })
    } else {
        None
    };
    let codex = codex_ctx(db, room, now);
    let owned;
    let rows: &[run_state::Run] = match runs {
        Some(runs) => runs,
        None => {
            owned = run_state::list(keep).unwrap_or_default();
            &owned
        }
    };
    let runs = rows
        .iter()
        .filter(|r| r.room == room)
        .filter_map(|r| {
            let live = lead::in_progress(r);
            let fresh = live
                || runs
                    .and_then(|view| view.modified.get(&r.id).copied())
                    .unwrap_or_else(|| {
                        stamp(&run_state::registry(keep).join(&r.id).join("state.json"))
                            .map(|(at, _)| at)
                    })
                    .and_then(|at| at.elapsed().ok())
                    .is_some_and(|age| age.as_secs_f64() < ENDED_RUN_SECS);
            fresh.then(|| RunRow {
                session: r.conversation.clone().unwrap_or_else(|| r.id.clone()),
                run: RunRef {
                    task_item: (!r.task_key.is_empty()).then(|| {
                        super::item::item_id(
                            &r.room,
                            &r.lead.session,
                            super::item::ItemKind::Task,
                            &r.task_key,
                        )
                    }),
                    id: r.id.clone(),
                    label: r.label.clone(),
                    lane: r.lane.clone(),
                },
                provider: r.provider,
                worktree: r.worktree.to_string_lossy().into_owned(),
                model: r.model.clone(),
                live,
            })
        })
        .collect();
    let input = RosterInput {
        peers,
        lead,
        runs,
        busy: super::standing::active_turns(db, room, now).unwrap_or_default(),
    };
    let home = home_of(keep);
    let codex_titles = std::cell::OnceCell::new();
    let facts = |provider: Provider, session: &str, titles: Titles<'_>| {
        let ((name, source), claude_handle) = if provider == Provider::Claude {
            let (address, handle) = lookup.claude(session, titles);
            (address, Some(handle))
        } else if provider == Provider::Codex {
            let found = codex_titles
                .get_or_init(|| codex_thread_names(&home))
                .as_ref()
                .and_then(|names| names.get(session))
                .cloned()
                .map(|name| (name, "thread_name"));
            (name_with_fallback(&home, provider, session, found), None)
        } else {
            (name_of(&home, provider, session, titles), None)
        };
        let (ctx_percent, model) = match provider {
            Provider::Claude => (
                claude_ctx(keep, session, now),
                if allow_walk {
                    lead::identity::current_claude_model(keep, session)
                } else {
                    lead::identity::claude_model(
                        keep,
                        session,
                        lead::identity::TranscriptLookup::Cached,
                    )
                },
            ),
            Provider::Codex => (
                codex
                    .get(session)
                    .filter(|(at, _)| now - at <= CTX_FRESH_SECS)
                    .map(|(_, p)| p.clamp(0., 100.).round() as u32),
                None,
            ),
            Provider::Pi => (None, None),
            Provider::Agy => (None, None),
        };
        Facts {
            claude_handle,
            name,
            name_source: source,
            ctx_percent,
            model,
        }
    };
    Ok(build(&input, viewer, &facts))
}

/// The roster from its inputs and per-build worktree comparisons. `facts` names a session and
/// reads its context.
pub fn build(
    input: &RosterInput,
    viewer: Viewer<'_>,
    facts: &dyn Fn(Provider, &str, Titles<'_>) -> Facts,
) -> Vec<TeamMember> {
    let me = bare(viewer.session);
    let busy = &input.busy;
    let root = input
        .peers
        .iter()
        .map(|p| p.worktree.as_str())
        .min_by_key(|w| w.len())
        .unwrap_or("");
    let mut worktrees = WorktreeMatches::new(root);
    let mut positions = HashMap::<String, usize>::new();
    let mut out: Vec<TeamMember> = Vec::new();
    let mut member = |provider: Provider, session: &str, worktree: &str, model: Option<&str>| {
        let you = !me.is_empty() && session == me;
        let titles = if you {
            viewer.titles
        } else {
            Titles::default()
        };
        let Facts {
            claude_handle,
            name,
            name_source: source,
            ctx_percent,
            model: own_model,
        } = facts(provider, session, titles);
        let ctx_percent = if you && viewer.ctx_percent.is_some() {
            viewer.ctx_percent
        } else {
            ctx_percent
        };
        let model = own_model
            .filter(|m| !m.trim().is_empty())
            .or_else(|| model.map(str::to_owned));
        TeamMember {
            claude_handle,
            send_name: (source == "registry").then(|| name.clone()),
            name,
            name_source: source.into(),
            provider: provider.as_str().into(),
            model: model.as_deref().map(model_word).unwrap_or_default(),
            session: session.to_owned(),
            role: ROLE_PEER.into(),
            you,
            ctx_percent,
            state: if busy.contains(session) {
                "busy"
            } else {
                "idle"
            }
            .into(),
            worktree: if worktree.is_empty() || worktrees.same_dir(worktree) {
                String::new()
            } else {
                worktree.to_owned()
            },
            run: None,
            shown: None,
        }
    };
    let mut add = |out: &mut Vec<TeamMember>,
                   provider: Provider,
                   session: &str,
                   worktree: &str,
                   model: Option<&str>| {
        if session.is_empty() {
            return None;
        }
        if let Some(&index) = positions.get(session) {
            return Some(index);
        }
        let index = out.len();
        out.push(member(provider, session, worktree, model));
        positions.insert(session.to_owned(), index);
        Some(index)
    };
    if let Some((lead, model)) = &input.lead {
        if let Some(index) = add(
            &mut out,
            lead.provider,
            &lead.session,
            &lead.worktree,
            model.as_deref(),
        ) {
            out[index].role = ROLE_LEAD.into();
        }
    }
    for p in &input.peers {
        let _ = add(&mut out, p.provider, &p.session, &p.worktree, None);
    }
    for row in &input.runs {
        if let Some(index) = add(
            &mut out,
            row.provider,
            &row.session,
            &row.worktree,
            Some(&row.model),
        ) {
            let m = &mut out[index];
            if m.role != ROLE_LEAD {
                m.role = ROLE_WORKER.into();
            }
            m.run = Some(row.run.clone());
            m.state = if row.live { "running" } else { "ended" }.into();
            if m.name_source == "fallback" {
                if let Some(label) = clean_name(&row.run.label) {
                    m.name = label;
                    m.name_source = "run_label".into();
                }
            }
        }
    }
    // The asking session is in its own team, enrolled or not.
    if !me.is_empty() && !out.iter().any(|m| m.you) {
        let provider = viewer.provider_or_prefix();
        let _ = add(&mut out, provider, me, "", None);
    }
    sort(&mut out);
    out
}

/// Lead first, then you, then peers, then workers; a stable order inside each.
pub fn sort(members: &mut [TeamMember]) {
    members.sort_by_key(|m| {
        if m.is_lead() {
            0
        } else if m.you {
            1
        } else if m.role == ROLE_PEER {
            2
        } else {
            3
        }
    });
}

/// The asking session alone: its team when the bridge is off or it is in no room.
pub fn solo(home: &Path, viewer: Viewer<'_>) -> TeamMember {
    solo_for_view(home, viewer, true)
}

pub(crate) fn solo_for_view(home: &Path, viewer: Viewer<'_>, observe: bool) -> TeamMember {
    let provider = viewer.provider_or_prefix();
    let session = bare(viewer.session);
    let ((name, source), claude_handle) = if provider == Provider::Claude {
        let keep = home.join(".claude-self-reflect/csr-companion");
        let entries = session_handles::registry(home);
        let (address, handle) =
            session_handles::names(&keep, &entries, session, viewer.titles, false, observe);
        (address, Some(handle))
    } else {
        (name_of(home, provider, session, viewer.titles), None)
    };
    TeamMember {
        claude_handle,
        send_name: (source == "registry").then(|| name.clone()),
        name,
        name_source: source.into(),
        provider: provider.as_str().into(),
        session: session.into(),
        role: ROLE_PEER.into(),
        you: true,
        ctx_percent: viewer.ctx_percent,
        state: "busy".into(),
        ..TeamMember::default()
    }
}

/// How a pasted row says to reach a session by its name: Claude Code's `SendMessage` tool.
const REACH_SEND_MESSAGE: &str = "SendMessage";
/// How a pasted row says to reach a session by its bridge address: the `to` field of
/// `csr_bridge_publish`, which takes the exact session id.
const REACH_BRIDGE: &str = "csr_bridge_publish to=<address>";
/// A worker run that has no conversation yet is listed under its run id, which is no enrolled
/// bridge session, so nothing can be delivered to it.
const REACH_NONE: &str = "none yet (the run has no session id)";

impl TeamMember {
    /// What reaches this session, and the tool that takes it. A Claude session whose name came
    /// from the registry is reached by that name (what `SendMessage` takes); every other session,
    /// Claude without a registry name included, by its bridge address: the exact session id
    /// `csr_bridge_publish` accepts as `to` (the bridge never resolves a name). A worker run
    /// listed only by its run id has neither.
    pub fn address(&self) -> (&str, &'static str) {
        match self.send_name.as_deref() {
            Some(name) if self.provider == "claude" => (name, REACH_SEND_MESSAGE),
            _ if self.run.as_ref().is_some_and(|r| r.id == self.session) => ("", REACH_NONE),
            _ => (&self.session, REACH_BRIDGE),
        }
    }
}

/// The roster as plain text for a sheet, a header line then one line per session, all
/// tab-separated: `name vendor role session-id address reach-with`. The `address` column is the
/// one to use to reach the session, with the tool named in `reach-with`.
pub fn copy_text(members: &[TeamMember]) -> String {
    let mut out = String::from(
        "name\tvendor\trole\tsession-id\taddress (use this column to reach the session)\treach-with\n",
    );
    for m in members {
        let (address, reach) = m.address();
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{address}\t{reach}\n",
            m.name,
            m.vendor(),
            m.role_word(),
            m.session,
        ));
    }
    out
}

/// Show the room team and remember any newer Claude handles it observes.
pub fn run_cli(keep: &Path, cwd: Option<&Path>, session: Option<&str>, json: bool) -> Result<()> {
    let now = store::now_secs();
    let dir = cwd
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let mut viewer = Viewer {
        session: session.unwrap_or(""),
        ..Viewer::default()
    };
    let room = scope::is_enabled(keep)
        .then(|| scope::resolve_room(&dir, Instant::now() + crate::process::GIT_TIMEOUT))
        .flatten()
        .map(|(room, _)| room);
    let db_path = store::default_path(keep);
    let db = db_path
        .exists()
        .then(|| BridgeStore::open_read_only(&db_path))
        .transpose()?;
    if viewer.provider.is_none()
        && crate::companion::paths::vendor_session(viewer.session).is_none()
        && !viewer.session.is_empty()
    {
        if let Some(rec) = db
            .as_ref()
            .and_then(|d| d.session_by_id(bare(viewer.session)).ok().flatten())
        {
            viewer.provider = Some(rec.provider);
        }
    }
    let mut members = match (&room, &db) {
        (Some(room), Some(db)) => roster(keep, db, room, viewer, now)?,
        _ if !viewer.session.is_empty() => vec![solo(&home_of(keep), viewer)],
        _ => vec![],
    };
    apply_to_roster(&mut members);
    if json {
        let out = serde_json::json!({
            "room": room,
            "bridge": scope::is_enabled(keep),
            "team": members,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }
    match &room {
        Some(room) => println!("Team of room {room}: {} sessions", members.len()),
        None if !scope::is_enabled(keep) => println!("Bridge off: no room team."),
        None => println!("No bridge room for {}.", dir.display()),
    }
    for m in &members {
        let model = if m.model.is_empty() {
            String::new()
        } else {
            format!(" · {}", m.model)
        };
        println!(
            "{:<24} {}{model:<10} {:<6} {:<7} {:<8} {}{}",
            m.name,
            m.vendor(),
            m.role_word(),
            m.ctx_label(),
            m.state,
            m.session,
            m.run
                .as_ref()
                .map(|r| format!("  run {} ({})", r.id, r.label))
                .unwrap_or_default()
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "team_tests.rs"]
mod tests;
