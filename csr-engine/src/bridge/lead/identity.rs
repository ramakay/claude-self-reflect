use super::*;
use rusqlite::{params, OptionalExtension};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct LeadInfo {
    pub origin: Origin,
    pub harness: String,
    pub model: Option<String>,
    pub role: String,
    #[serde(default)]
    pub label: String,
}

pub(crate) fn label(provider: Provider, model: Option<&str>) -> String {
    let harness = harness(provider);
    let Some(model) = model.and_then(safe_model) else {
        return harness.to_owned();
    };
    format!("{harness} ({})", family(&model).unwrap_or(&model))
}

/// The model family a model id names (`claude-fable-5-2` is Fable), when it names one.
fn family(model: &str) -> Option<&'static str> {
    let lower = model.to_ascii_lowercase();
    [
        "Orchestrator",
        "Neon",
        "Carbon",
        "Helium",
        "Hydrogen",
        "Argon",
        "Astra",
        "Sol",
        "Luna",
        "Opus",
        "Sonnet",
        "Haiku",
        "Fable",
        "Flash",
    ]
    .into_iter()
    .find(|word| {
        lower
            .split(|c: char| !c.is_alphanumeric())
            .any(|s| s == word.to_ascii_lowercase())
    })
}

pub(super) fn has_family(model: &str) -> bool {
    family(model).is_some()
}

pub(crate) fn format_node_label(
    provider: Provider,
    model: Option<&str>,
    role: Option<&str>,
) -> String {
    let base = label(provider, model);
    match role.map(str::trim).filter(|s| !s.is_empty()) {
        Some(role) => format!("{base} · {role}"),
        None => base,
    }
}

pub(crate) fn harness(provider: Provider) -> &'static str {
    match provider {
        Provider::Pi => "Pi",
        Provider::Agy => "AGY",
        Provider::Codex => "Codex",
        Provider::Claude => "Claude Code",
    }
}

pub(super) fn safe_model(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 96
        || !raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".:/_- ".contains(&c))
    {
        return None;
    }
    let (clean, hits) = super::super::sanitize::sanitize_summary(raw).ok()?;
    (hits == 0).then_some(clean)
}

pub(super) fn safe_effort(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > 32
        || !trimmed
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return None;
    }
    Some(trimmed)
}

#[cfg(test)]
thread_local! {
    static OBSERVE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(in crate::bridge) fn observe(
    db: &BridgeStore,
    origin: &Origin,
    model: Option<&str>,
) -> Result<()> {
    #[cfg(test)]
    OBSERVE_CALLS.with(|c| c.set(c.get() + 1));
    let Some(model) = model.and_then(safe_model) else {
        return Ok(());
    };
    db.with_conn(|c| {
        c.execute(
            "INSERT INTO bridge_session_models(session,model) VALUES (?1,?2)
            ON CONFLICT(session) DO UPDATE SET model=excluded.model WHERE model!=excluded.model",
            params![origin.session, model],
        )?;
        Ok(())
    })
}

fn epoch_to_ms(t: f64) -> Option<i64> {
    if !t.is_finite() || t <= 0.0 {
        return None;
    }
    if t >= 1e14 {
        Some((t / 1000.0).round() as i64)
    } else if t >= 1e11 {
        Some(t.round() as i64)
    } else {
        Some((t * 1000.0).round() as i64)
    }
}

pub(crate) fn usage_claude_model(keep: &Path, session: &str) -> Option<(String, Option<i64>)> {
    if !crate::companion::paths::valid_id(session) {
        return None;
    }
    let path = keep
        .join(crate::companion::usage::FOLDER)
        .join(format!("{session}.json"));
    let v = crate::companion::paths::read_json(&path);
    let model = v["model"]["id"]
        .as_str()
        .or_else(|| v["model"]["display_name"].as_str())
        .or_else(|| v["model"].as_str())
        .and_then(safe_model)?;
    let at_ms = v["at"].as_f64().and_then(epoch_to_ms);
    Some((model, at_ms))
}

pub(crate) fn recover_claude_from_usage(keep: &Path, session: &str) -> Option<String> {
    usage_claude_model(keep, session).map(|(model, _)| model)
}

/// Model recorded in the usage cache, without discovering a transcript.
pub(in crate::bridge) fn claude_model_from_usage_cache(
    keep: &Path,
    session: &str,
) -> Option<String> {
    recover_claude_from_usage(keep, session)
        .filter(|model| has_family(model) || model.starts_with("claude-"))
}

/// How much of a transcript's end is read for its newest assistant facts.
const TAIL_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct TranscriptTailFacts {
    pub model: Option<String>,
    pub model_at_ms: Option<i64>,
    pub effort: Option<String>,
    pub cache_class: super::lease::CacheClass,
}

fn entry_timestamp_ms(v: &serde_json::Value) -> Option<i64> {
    if let Some(ts) = v["timestamp"].as_str() {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(ts) {
            return Some(dt.timestamp_millis());
        }
    }
    v["timestamp"].as_f64().and_then(epoch_to_ms)
}

fn token_count(value: &serde_json::Value) -> u64 {
    value
        .as_u64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|n| n.is_finite() && *n > 0.0)
                .map(|n| n as u64)
        })
        .unwrap_or(0)
}

/// The newest non-sidechain assistant entry's `message.model`, top-level `effort`, and cache
/// creation TTL class in the end of the transcript at `path`. `<synthetic>` entries are skipped.
pub(super) fn transcript_tail_facts(path: &Path) -> Result<TranscriptTailFacts> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))?;
    let mut bytes = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
    let mut facts = TranscriptTailFacts::default();
    for line in bytes.rsplit(|c| *c == b'\n') {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if v["type"] != "assistant" || v["isSidechain"] == true {
            continue;
        }
        if v["message"]["model"].as_str() == Some("<synthetic>") {
            continue;
        }
        if facts.model.is_none() {
            if let Some(model) = v["message"]["model"].as_str().and_then(safe_model) {
                facts.model = Some(model);
                facts.model_at_ms = entry_timestamp_ms(&v);
            }
        }
        if facts.effort.is_none() {
            facts.effort = v["effort"].as_str().and_then(safe_effort);
        }
        if facts.cache_class == super::lease::CacheClass::Unknown {
            let creation = &v["message"]["usage"]["cache_creation"];
            if token_count(&creation["ephemeral_1h_input_tokens"]) > 0 {
                facts.cache_class = super::lease::CacheClass::OneHour;
            } else if token_count(&creation["ephemeral_5m_input_tokens"]) > 0 {
                facts.cache_class = super::lease::CacheClass::FiveMin;
            }
        }
        if facts.model.is_some()
            && facts.effort.is_some()
            && facts.cache_class != super::lease::CacheClass::Unknown
        {
            break;
        }
    }
    Ok(facts)
}

/// The newest assistant entry's `message.model` in the end of the transcript at `path`. A
/// `<synthetic>` entry (Claude Code's own placeholder, not a model) is skipped.
fn transcript_tail_model(path: &Path) -> Result<Option<String>> {
    Ok(transcript_tail_facts(path)?.model)
}

pub(super) fn claude_transcript_model(projects: &Path, session: &str) -> Result<Option<String>> {
    if !crate::companion::paths::valid_id(session) {
        return Ok(None);
    }
    let crate::mcp::tools::ConversationLookup::Found(path, _) =
        crate::mcp::tools::find_conversation_file(projects, session, None)
    else {
        return Ok(None);
    };
    transcript_tail_model(&path)
}

/// One transcript tail already read: the file as it was then (size and time) and its tail facts.
struct TailRead {
    path: PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
    facts: TranscriptTailFacts,
}

type TailKey = (PathBuf, String);

/// The pane draws about once a second and finding a transcript lists every project folder, so a
/// transcript is read again only when its size or time moved. This is a memo of reads, never a
/// table of which session runs which model.
static TAIL_READS: std::sync::Mutex<BTreeMap<TailKey, TailRead>> =
    std::sync::Mutex::new(BTreeMap::new());

#[cfg(test)]
std::thread_local! {
    pub(in crate::bridge) static MODEL_TRANSCRIPT_WALKS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

/// The session's transcript file: the first project folder that holds `<session>.jsonl`.
fn find_transcript(keep: &Path, session: &str) -> Option<PathBuf> {
    #[cfg(test)]
    MODEL_TRANSCRIPT_WALKS.with(|c| c.set(c.get() + 1));
    projects_dirs(keep)
        .into_iter()
        .filter(|d| d.is_dir())
        .find_map(
            |dir| match crate::mcp::tools::find_conversation_file(&dir, session, None) {
                crate::mcp::tools::ConversationLookup::Found(path, _) => Some(path),
                _ => None,
            },
        )
}

/// Briefs may reuse a verified cached tail, but only full readers discover transcripts.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::bridge) enum TranscriptLookup {
    Cached,
    Discover,
}

pub(super) fn transcript_facts_now(keep: &Path, session: &str) -> TranscriptTailFacts {
    transcript_facts(keep, session, TranscriptLookup::Discover)
}

pub(super) fn transcript_facts(
    keep: &Path,
    session: &str,
    lookup: TranscriptLookup,
) -> TranscriptTailFacts {
    if !crate::companion::paths::valid_id(session) {
        return TranscriptTailFacts::default();
    }
    let key = (keep.to_path_buf(), session.to_owned());
    let known = TAIL_READS.lock().ok().and_then(|reads| {
        reads
            .get(&key)
            .map(|r| (r.path.clone(), r.len, r.modified, r.facts.clone()))
    });
    // A working session writes its transcript all the time: a file that is still where it was
    // is read again from its own path, and the project folders are searched only for a new one.
    let path = match known {
        Some((path, len, modified, facts)) => match std::fs::metadata(&path) {
            Ok(meta) if meta.len() == len && meta.modified().ok() == modified => return facts,
            Ok(_) => Some(path),
            Err(_) => None,
        },
        None => None,
    };
    if lookup == TranscriptLookup::Cached {
        return TranscriptTailFacts::default();
    }
    let Some(path) = path.or_else(|| find_transcript(keep, session)) else {
        return TranscriptTailFacts::default();
    };
    let Ok(meta) = std::fs::metadata(&path) else {
        return TranscriptTailFacts::default();
    };
    let facts = transcript_tail_facts(&path).unwrap_or_default();
    if let Ok(mut reads) = TAIL_READS.lock() {
        reads.insert(
            key,
            TailRead {
                path,
                len: meta.len(),
                modified: meta.modified().ok(),
                facts: facts.clone(),
            },
        );
    }
    facts
}

/// The model a Claude session is on right now, read from its own files each time and never kept
/// in a table. In order: the usage file's model (the host's `session.model`, written on every
/// measurement) when it names a model family and is strictly newer than the newest dated
/// transcript assistant entry (or when no transcript model exists), then the newest assistant
/// entry in the session's transcript, then a usage model that names no family but is a full
/// `claude-` id. An alias such as `default` would be drawn as if it were a model name, so it
/// never stands. None when no file has one: no model is guessed.
pub(super) fn current_claude_model_with_source(
    keep: &Path,
    session: &str,
    lookup: TranscriptLookup,
) -> (Option<String>, &'static str, TranscriptTailFacts) {
    if !crate::companion::paths::valid_id(session) {
        return (None, "none", TranscriptTailFacts::default());
    }
    let usage = usage_claude_model(keep, session);
    let tail = transcript_facts(keep, session, lookup);
    let usage_is_newer = matches!(
        (usage.as_ref().and_then(|(_, at)| *at), tail.model_at_ms),
        (Some(u_ms), Some(t_ms)) if u_ms > t_ms
    );
    match usage {
        Some((model, _))
            if family(&model).is_some() && (tail.model.is_none() || usage_is_newer) =>
        {
            (Some(model), "usage file", tail)
        }
        other => {
            if let Some(model) = tail.model.clone() {
                (Some(model), "transcript tail", tail)
            } else if let Some((model, _)) = other.filter(|(m, _)| m.starts_with("claude-")) {
                (Some(model), "usage file", tail)
            } else {
                (None, "none", tail)
            }
        }
    }
}

pub(crate) fn current_claude_model(keep: &Path, session: &str) -> Option<String> {
    claude_model(keep, session, TranscriptLookup::Discover)
}

pub(in crate::bridge) fn claude_model(
    keep: &Path,
    session: &str,
    lookup: TranscriptLookup,
) -> Option<String> {
    current_claude_model_with_source(keep, session, lookup).0
}

pub(super) fn projects_dirs(keep: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data) = keep.parent() {
        if let Some(home) = data.parent() {
            dirs.push(home.join(".claude/projects"));
        }
        dirs.push(data.join("projects"));
    }
    if let Some(home) = dirs::home_dir() {
        let p = home.join(".claude/projects");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs
}

pub(super) fn recover_claude_with_keep(
    db: &BridgeStore,
    keep: Option<&Path>,
    projects: Option<&Path>,
    origin: &Origin,
) -> Result<Option<String>> {
    if origin.provider != Provider::Claude {
        return Ok(None);
    }
    if let Some(model) = load(db, origin)?.model {
        return Ok(Some(model));
    }
    let mut found = None;
    if let Some(projects) = projects {
        found = claude_transcript_model(projects, &origin.session)
            .ok()
            .flatten();
    }
    if found.is_none() {
        if let Some(keep) = keep {
            for dir in projects_dirs(keep) {
                if dir.is_dir() {
                    if let Some(model) = claude_transcript_model(&dir, &origin.session)
                        .ok()
                        .flatten()
                    {
                        found = Some(model);
                        break;
                    }
                }
            }
        }
    }
    if found.is_none() {
        if let Some(keep) = keep {
            found = recover_claude_from_usage(keep, &origin.session);
        }
    }
    if let Some(ref model) = found {
        if !db.is_read_only() {
            let _ = observe(db, origin, Some(model));
        }
    }
    Ok(found)
}

pub(in crate::bridge) fn load(db: &BridgeStore, origin: &Origin) -> Result<LeadInfo> {
    let model: Option<String> = db.with_conn(|c| {
        Ok(c.query_row(
            "SELECT model FROM bridge_session_models WHERE session=?",
            [&origin.session],
            |r| r.get(0),
        )
        .optional()?)
    })?;
    Ok(LeadInfo {
        origin: origin.clone(),
        harness: harness(origin.provider).into(),
        role: "lead".into(),
        label: label(origin.provider, model.as_deref()),
        model,
    })
}

pub(crate) fn load_with_keep(
    keep: &Path,
    db: &BridgeStore,
    projects: Option<&Path>,
    origin: &Origin,
) -> Result<LeadInfo> {
    let mut info = load(db, origin)?;
    if origin.provider != Provider::Claude {
        return Ok(info);
    }
    // What the session runs now beats a stored row, which may be from before a `/model` switch.
    let live = current_claude_model(keep, &origin.session);
    let model = match live {
        Some(model) => Some(model),
        None if info.model.is_none() => recover_claude_with_keep(db, Some(keep), projects, origin)?,
        None => None,
    };
    if let Some(model) = model {
        info.label = label(origin.provider, Some(&model));
        info.model = Some(model);
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn r2_f4_recover_claude_on_read_only_store_skips_model_cache_write() {
        let dir = tempfile::tempdir().unwrap();
        let keep = dir.path().join("keep");
        let db_path = crate::bridge::store::default_path(&keep);
        let usage_dir = keep.join(crate::companion::usage::FOLDER);
        std::fs::create_dir_all(&usage_dir).unwrap();
        std::fs::write(
            usage_dir.join("s-ro-model.json"),
            r#"{"model":{"id":"claude-opus-4-6"}}"#,
        )
        .unwrap();
        {
            let rw = BridgeStore::open(&db_path).unwrap();
            crate::bridge::store::explicit_join(
                &rw,
                "r_test",
                &Origin {
                    provider: Provider::Claude,
                    session: "s-ro-model".into(),
                    worktree: "/repo".into(),
                },
                None,
                100.0,
            )
            .unwrap();
        }
        let ro = BridgeStore::open_read_only(&db_path).unwrap();
        let origin = Origin {
            provider: Provider::Claude,
            session: "s-ro-model".into(),
            worktree: "/repo".into(),
        };
        OBSERVE_CALLS.with(|c| c.set(0));
        let model = recover_claude_with_keep(&ro, Some(&keep), None, &origin).unwrap();
        assert_eq!(model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(
            OBSERVE_CALLS.with(std::cell::Cell::get),
            0,
            "recover_claude_with_keep must not call observe on a read-only store"
        );
    }

    #[test]
    fn s4_model_label_stale_usage_file_yields_to_newer_transcript() {
        let t0 = 1_792_000_000.0; // 2026-10-14T17:46:40Z
        let write_pair = |usage: serde_json::Value, transcript_ts: Option<&str>, model: &str| {
            let tmp = tempfile::tempdir().unwrap();
            let keep = tmp.path().join("data/keep");
            let projects = tmp.path().join("data/projects/fixture");
            let sid = uuid::Uuid::new_v4().to_string();
            std::fs::create_dir_all(keep.join("usage")).unwrap();
            std::fs::write(
                keep.join("usage").join(format!("{sid}.json")),
                usage.to_string(),
            )
            .unwrap();
            std::fs::create_dir_all(&projects).unwrap();
            let mut entry = json!({
                "type": "assistant",
                "message": { "role": "assistant", "model": model, "content": [] }
            });
            if let Some(ts) = transcript_ts {
                entry["timestamp"] = json!(ts);
            }
            std::fs::write(projects.join(format!("{sid}.jsonl")), format!("{entry}\n")).unwrap();
            current_claude_model(&keep, &sid)
        };

        // Usage file says opus at t0, transcript assistant entry says fable at t0+60 -> Fable.
        let stale = write_pair(
            json!({"at": t0, "model": {"id": "claude-opus-5-5"}}),
            Some("2026-10-14T17:47:40Z"),
            "claude-fable-5-2",
        );
        assert_eq!(stale.as_deref(), Some("claude-fable-5-2"));
        assert_eq!(
            label(Provider::Claude, stale.as_deref()),
            "Claude Code (Fable)"
        );

        // Usage file newer than transcript (t0+60 vs t0) -> usage file's model wins.
        let newer = write_pair(
            json!({"at": t0 + 60.0, "model": {"id": "claude-opus-5-5"}}),
            Some("2026-10-14T17:46:40Z"),
            "claude-fable-5-2",
        );
        assert_eq!(newer.as_deref(), Some("claude-opus-5-5"));

        // Equal timestamps -> transcript wins.
        let equal = write_pair(
            json!({"at": t0, "model": {"id": "claude-opus-5-5"}}),
            Some("2026-10-14T17:46:40Z"),
            "claude-fable-5-2",
        );
        assert_eq!(equal.as_deref(), Some("claude-fable-5-2"));

        // Undated usage file vs dated transcript -> transcript wins.
        let undated = write_pair(
            json!({"model": {"id": "claude-opus-5-5"}}),
            Some("2026-10-14T17:46:40Z"),
            "claude-fable-5-2",
        );
        assert_eq!(undated.as_deref(), Some("claude-fable-5-2"));
    }

    #[test]
    fn s4_review_numeric_ms_and_missing_timestamp_transcripts() {
        let t0_secs = 1_792_000_000.0;
        let t0_ms: i64 = 1_792_000_000_000;
        let write_pair = |usage: serde_json::Value,
                          transcript_ts: Option<serde_json::Value>,
                          model: &str| {
            let tmp = tempfile::tempdir().unwrap();
            let keep = tmp.path().join("data/keep");
            let projects = tmp.path().join("data/projects/fixture");
            let sid = uuid::Uuid::new_v4().to_string();
            std::fs::create_dir_all(keep.join("usage")).unwrap();
            std::fs::write(
                keep.join("usage").join(format!("{sid}.json")),
                usage.to_string(),
            )
            .unwrap();
            std::fs::create_dir_all(&projects).unwrap();
            let mut entry = json!({
                "type": "assistant",
                "message": { "role": "assistant", "model": model, "content": [] }
            });
            if let Some(ts) = transcript_ts {
                entry["timestamp"] = ts;
            }
            std::fs::write(projects.join(format!("{sid}.jsonl")), format!("{entry}\n")).unwrap();
            current_claude_model(&keep, &sid)
        };

        // Numeric ms transcript at t0 vs usage file at t0+60s -> usage file is genuinely newer.
        let newer_usage = write_pair(
            json!({"at": t0_secs + 60.0, "model": {"id": "claude-opus-5-5"}}),
            Some(json!(t0_ms)),
            "claude-fable-5-2",
        );
        assert_eq!(
            newer_usage.as_deref(),
            Some("claude-opus-5-5"),
            "numeric ms transcript at t0 must not defeat usage at t0+60s"
        );

        // Numeric ms transcript at t0+60s vs usage file at t0 -> transcript is newer.
        let newer_tx = write_pair(
            json!({"at": t0_secs, "model": {"id": "claude-opus-5-5"}}),
            Some(json!(t0_ms + 60_000)),
            "claude-fable-5-2",
        );
        assert_eq!(newer_tx.as_deref(), Some("claude-fable-5-2"));

        // Missing or malformed transcript timestamp + dated usage -> transcript wins.
        for bad_ts in [None, Some(json!("not-a-timestamp"))] {
            let got = write_pair(
                json!({"at": t0_secs, "model": {"id": "claude-opus-5-5"}}),
                bad_ts,
                "claude-fable-5-2",
            );
            assert_eq!(
                got.as_deref(),
                Some("claude-fable-5-2"),
                "transcript with missing/malformed timestamp must beat dated usage"
            );
        }
    }
}
