//! PreCompact hook — snapshots the compact anchor before compaction.
//!
//! 1. For a main session, reads the transcript with the importer's parser (no
//!    embedding, no chunk writes, so no wait on the daemon) and files the compact
//!    snapshot the post-compact recap reads. A subagent's PreCompact files nothing.
//! 2. Triggers one dream cycle (all sessions).
//!
//! The hook does not index the transcript: the file survives compaction, and the
//! daemon's watcher and the Stop worker at the end of every turn import it.
//!
//! The session's story is written after the compaction instead, by SessionStart, from the
//! summary Claude Code writes as it compacts: that needs no model call.
//!
//! Exits 0 on every path. It prints one thing, and only when the veto below holds:
//! `{"decision":"block","reason":...}`, which stops an idle auto-compaction that
//! would collide with the companion's own. Every other path prints nothing.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;

use super::turn_marks::TurnMarks;
use super::HookInput;
use crate::companion::app::state::{BAND_HIGH, BAND_LOW};
use crate::companion::paths::Paths;
use crate::engine::Engine;

/// A turn is not in flight once the last Stop is this much older than now.
const IDLE_AFTER: Duration = Duration::from_secs(30);
/// The companion mod's marker must be younger than this to count as armed.
const MARKER_LIFE: Duration = Duration::from_secs(5 * 60);
/// One veto per session per this long.
const VETO_COOLDOWN: Duration = Duration::from_secs(10 * 60);

/// The PreCompact veto (00-design.md, "Rule for the rewrite", S10 PASS).
///
/// True only when ALL hold:
/// - `trigger == "auto"`;
/// - no turn is in flight: the last Stop is later than the last
///   UserPromptSubmit, and that Stop is older than 30 s;
/// - the companion mod is loaded and armed (`mod_armed`);
/// - context is inside the band (`in_band`);
/// - no veto fired for this session in the last 10 min.
///
/// A missing mark, a clock that runs backwards or any doubt is `false`.
pub fn decide_veto(
    input: &HookInput,
    marks: &TurnMarks,
    mod_armed: bool,
    in_band: bool,
    now: SystemTime,
) -> bool {
    if input.trigger.as_deref() != Some("auto") {
        return false;
    }
    let (Some(last_prompt), Some(last_stop)) = (marks.last_prompt, marks.last_stop) else {
        return false;
    };
    if last_stop <= last_prompt {
        return false;
    }
    match now.duration_since(last_stop) {
        Ok(idle) if idle > IDLE_AFTER => {}
        _ => return false,
    }
    if !mod_armed || !in_band {
        return false;
    }
    match marks.last_veto {
        None => true,
        Some(veto) => now
            .duration_since(veto)
            .is_ok_and(|since| since > VETO_COOLDOWN),
    }
}

/// Seconds since the epoch of a marker's `at` (seconds or milliseconds, a
/// number or a numeric string, as `companion::sources::compacting_info` reads
/// it). `None` when it is absent or not a time.
fn marker_at(marker: &serde_json::Value) -> Option<f64> {
    let at = marker["at"]
        .as_f64()
        .or_else(|| marker["at"].as_str().and_then(|text| text.parse().ok()))?;
    let at = if at > 1e11 { at / 1000. } else { at };
    (at.is_finite() && at > 0.).then_some(at)
}

/// Whether the companion mod is loaded and armed for this session: its
/// `compacting/<sid>.json` marker, or its `compact-plan/<sid>.json` plan (any
/// state but `none`, which is the mod taking the plan down), is younger than
/// 5 min. Read-only; the companion owns both files.
pub fn mod_armed(paths: &Paths, session_id: &str, now: SystemTime) -> bool {
    let now_secs = now
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_secs_f64())
        .unwrap_or_default();
    let young = |folder: &str, plan: bool| -> bool {
        let Some(file) = paths.kept_file(folder, session_id) else {
            return false;
        };
        let marker = crate::companion::paths::read_json(&file);
        if !marker.is_object() || (plan && marker["state"].as_str() == Some("none")) {
            return false;
        }
        marker_at(&marker).is_some_and(|at| {
            let age = now_secs - at;
            (0. ..=MARKER_LIFE.as_secs_f64()).contains(&age)
        })
    };
    young("compacting", false) || young("compact-plan", true)
}

/// Whether the session's last measured context is inside the companion's band.
/// Reads the transcript the way the companion does and writes nothing.
fn context_in_band(paths: &Paths, session_id: &str) -> bool {
    let mut session = crate::companion::session::Session::new(session_id);
    session.read_transcript(paths);
    session.data["main"]
        .as_array()
        .and_then(|turns| turns.last())
        .and_then(|turn| turn[1].as_f64())
        .is_some_and(|context| (BAND_LOW..=BAND_HIGH).contains(&context))
}

/// Run the veto for this input; on `true` print the block and mark it.
/// Any error is `false`, so the hook falls through to its usual exit 0.
fn veto_and_mark(input: &HookInput, engine: &Engine) -> bool {
    use std::io::Write;

    // The rule has no subagent exemption: a subagent's PreCompact carries the
    // parent's session id and is judged on the parent's marks.
    let Some(session_id) = input.session_id.as_deref().filter(|id| !id.is_empty()) else {
        return false;
    };
    if input.trigger.as_deref() != Some("auto") {
        return false;
    }
    let now = SystemTime::now();
    let marks = super::turn_marks::read(engine.data_dir(), session_id);
    let paths = Paths::from_env();
    // Cheap facts first: the transcript is read only when every other
    // condition already holds.
    let armed = mod_armed(&paths, session_id, now);
    let precheck = decide_veto(input, &marks, armed, true, now);
    if !precheck {
        return false;
    }
    let in_band = context_in_band(&paths, session_id);
    if !decide_veto(input, &marks, armed, in_band, now) {
        return false;
    }
    let reason = "CSR is holding this idle auto-compaction: the companion compacts this \
                  session at a seam instead.";
    let body = serde_json::json!({"decision": "block", "reason": reason});
    let mut out = std::io::stdout().lock();
    if writeln!(out, "{body}").and_then(|()| out.flush()).is_err() {
        return false;
    }
    super::turn_marks::mark_veto(engine.data_dir(), session_id);
    true
}

/// Only compact recaps consume this snapshot. The Stop episode remains the
/// source of the first-task anchor for startup, resume and other sessions.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct CompactSnapshot {
    /// The anchor the snapshot's `completions` and `completions_untied` are
    /// relative to (the episode's `anchor_request` at PreCompact). A snapshot
    /// written before this field existed carries `None` and never matches.
    #[serde(default)]
    pub anchor_request: Option<String>,
    pub anchor: Option<super::stop::CompactAnchor>,
    /// The session's last typed ask when the snapshot was taken, `None` when
    /// there was none. It travels with the anchor: an ask saved with an older
    /// task must not be shown after a newer one. A snapshot written before
    /// this field existed reads as no ask.
    #[serde(default)]
    pub latest_ask: Option<String>,
    /// The transcript position this snapshot read (`Episode::watermark`),
    /// recorded the same way the Stop episode records its own. The overlay
    /// applies only when it is clearly ahead of the stored episode's.
    #[serde(default)]
    pub watermark: Option<String>,
    pub completions: Vec<super::stop::CompletionReceipt>,
    pub completions_untied: bool,
    /// The receipts produced under `anchor_request` (`Episode::anchor_receipts`).
    /// A snapshot written before this field existed carries `None`.
    #[serde(default)]
    pub anchor_receipts: Option<Vec<usize>>,
}

/// The conversation rows the compact snapshot is built from: the rows the importer
/// hands its observer, read with the importer's own parser. Nothing is embedded or
/// stored, so this never waits on the daemon; the parsed chunks are dropped.
fn transcript_rows(input: &HookInput, cwd: &Path) -> Vec<serde_json::Value> {
    let Some(canonical) = super::validated_transcript_path(input) else {
        return Vec::new();
    };
    let project = super::hook_project_name(cwd);
    let mut rows = Vec::new();
    let mut observe = |row: &serde_json::Value| {
        // Progress payloads dominate large transcripts and contain no recap
        // evidence. Keep only the row types used by the episode extractor.
        if matches!(
            row.get("type").and_then(|v| v.as_str()),
            Some("user" | "human" | "assistant" | "system")
        ) {
            rows.push(row.clone());
        }
    };
    if let Err(error) = crate::import::parse_jsonl_file_resuming(
        &canonical,
        &project,
        None,
        Some(&mut observe),
        None,
    ) {
        eprintln!("CSR: transcript parse failed (non-fatal): {error}");
    }
    rows
}

/// The snapshot of this session's transcript as it is now, and the key it is filed under. It
/// needs no store. None: a subagent's compaction, or a transcript with nothing in it.
pub(super) fn snapshot(input: &HookInput, cwd: &Path) -> Option<(String, String)> {
    // A subagent's PreCompact carries the PARENT's session id: the snapshot below would
    // be filed under the parent and feed its next compact recap with the subagent's rows.
    if let Some(agent_type) = input.subagent() {
        super::log_subagent_skip("precompact", cwd, &agent_type);
        return None;
    }
    let session_id = input.session_id.as_deref()?;
    let rows = transcript_rows(input, cwd);
    if rows.is_empty() {
        return None;
    }
    let (sanitized, _) = crate::import::sanitize_messages_for_search(&rows);
    let episode = super::stop::extract_episode_from_messages(&sanitized, &rows, session_id, "");
    let snapshot = CompactSnapshot {
        anchor_request: episode.anchor_request,
        anchor: episode.compact_anchor,
        latest_ask: episode.latest_ask,
        watermark: episode.watermark,
        completions: episode.completions,
        completions_untied: episode.completions_untied,
        anchor_receipts: episode.anchor_receipts,
    };
    let json = serde_json::to_string(&snapshot).ok()?;
    Some((format!("compact_anchor:{session_id}"), json))
}

/// Handle the precompact hook.
/// Always returns Ok(()): a failure here never blocks compaction (E-1 fix).
pub async fn handle(input: &HookInput, engine: &Engine, cwd: &Path) -> Result<()> {
    // A vetoed compaction does not happen, so there is no snapshot to take and
    // no consolidation boundary to dream on. Every other path is unchanged.
    if veto_and_mark(input, engine) {
        return Ok(());
    }
    if let Some((key, json)) = snapshot(input, cwd) {
        if let Err(error) = engine.storage().set_meta(&key, &json) {
            eprintln!("CSR: compact anchor refresh failed (non-fatal): {error}");
        }
    }

    // v10: a compaction is a natural consolidation boundary. Trigger exactly
    // one dream cycle over the already-indexed corpus, detached and
    // fire-and-forget, so it never blocks compaction. It advertises the live
    // "dreaming" statusline marker for its duration and self-skips if a dream
    // is already running (marker guard in `dream::run_dream_marked`).
    // Independent of the idle-gated daemon cadence — a compaction is an
    // explicit trigger. Opt out with CSR_NO_DREAM_ON_COMPACT / CSR_NO_DREAMING.
    crate::dream::spawn_detached_compact_dream();

    Ok(())
}
