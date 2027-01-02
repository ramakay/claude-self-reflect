//! Dream backfill — Stage 0 (`.plans/dream-backfill-design.md` §3 "Stage 0",
//! with the D3/D4 round-2 deltas from §8 folded in, since that section
//! overrides §3-6 wherever they conflict).
//!
//! Materializes `episode_index`, a refreshable flat projection over the
//! `reflections` rows that carry schema-v2 episode JSON
//! (`hooks::stop::Episode`). `hooks::stop::store_episode` remains the writer
//! of record for episode content; this module never touches `reflections`,
//! it only reads it and rebuilds a query-shaped cache so the (future)
//! pair-generator / rank / adjudicate / verify stages can scan one flat
//! table instead of re-parsing every reflection's JSON on every pass.
//!
//! [`refresh_episode_index`] is the entry point later stages should call: it
//! runs [`materialize_episode_index`] (base columns, `INSERT OR REPLACE`
//! keyed by `episode_id` — full-row idempotent refresh) and then
//! [`fill_aliveness`] (D3 aliveness columns, always recomputed fresh against
//! current git state) in sequence, so a caller never observes a
//! partially-stale row. The two are also exposed separately for narrower
//! callers and for testing.
//!
//! `episode.prev_episode_id` (see `hooks::stop::pick_prev_episode`) holds
//! another episode's `session_id`, **not** a `reflections.id` /
//! `episode_index.episode_id` — despite the field's name, for rows the
//! current hooks write. Imported/historical corpora (and any row written
//! before this convention was settled) can instead carry the descendant's
//! `episode_id` directly in this field. [`prev_chain_pairs`] joins on
//! EITHER domain (`session_id` OR `episode_id`) for exactly that reason; see
//! its own doc comment.

use crate::process::CommandDeadline;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

/// A fully materialized `episode_index` row.
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeIndexRow {
    pub episode_id: String,
    pub session_id: String,
    pub project: String,
    pub ts: String,
    pub outcome: String,
    pub request: String,
    pub completed: String,
    pub next_steps: Option<String>,
    pub blockers: Option<String>,
    pub todo_count: i64,
    pub files_json: String,
    pub anchors_json: String,
    pub prev_episode_id: Option<String>,
}

/// Subset of `hooks::stop::Episode` this module actually reads. A local,
/// module-private struct rather than importing `hooks::stop::Episode`
/// directly — same convention as `storage::dream_items::EpisodeRecord` /
/// `storage::dream_report`'s `EpisodeJson` (each reader takes only the
/// fields it needs, `#[serde(default)]` so a v1-shaped or partially-absent
/// field never fails deserialization).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EpisodeRecord {
    session_id: String,
    project: String,
    timestamp: String,
    request: String,
    completed: String,
    next_steps: Option<String>,
    blockers: Option<String>,
    outcome: String,
    files_modified: Vec<String>,
    todos: Vec<EpisodeTodo>,
    prev_episode_id: Option<String>,
    anchors: Vec<EpisodeAnchor>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EpisodeTodo {
    #[allow(dead_code)] // kept for shape-fidelity with the source JSON; not read yet
    content: String,
    status: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
struct EpisodeAnchor {
    file: String,
    node_kind: String,
    name: String,
    body_hash: String,
}

/// Outcome of a [`materialize_episode_index`] run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaterializeStats {
    /// Rows matching the schema-v2 predicate that were considered.
    pub scanned: usize,
    /// Rows successfully upserted into `episode_index`.
    pub upserted: usize,
    /// Rows that matched the predicate but failed to deserialize as episode
    /// JSON (a corrupt or unexpectedly-shaped row) — skipped, not fatal.
    pub skipped_invalid: usize,
}

/// Outcome of a [`fill_aliveness`] run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AlivenessStats {
    pub episodes_scanned: usize,
    /// Episodes whose aliveness resolved to `(None, None)` — no touched file
    /// resolved to a locally-present git repo.
    pub episodes_unresolved: usize,
}

/// Full Stage 0 refresh: base columns, then aliveness. See the module doc
/// for why these always run together.
pub fn refresh_episode_index(conn: &Connection) -> Result<(MaterializeStats, AlivenessStats)> {
    refresh_episode_index_at(conn, chrono::Utc::now().timestamp())
}

/// Injectable-clock variant of [`refresh_episode_index`] (round-4 F-R1).
pub fn refresh_episode_index_at(
    conn: &Connection,
    now_unix: i64,
) -> Result<(MaterializeStats, AlivenessStats)> {
    let materialize = materialize_episode_index(conn)?;
    let aliveness = fill_aliveness_at(conn, now_unix)?;
    Ok((materialize, aliveness))
}

/// Count of non-completed todos in an episode — the "unfinished work" signal
/// Stage 1's seed condition (design §3 Stage 1: `outcome ∈ (partial, failed)
/// OR todo_count > 0`) reads. A todo the episode itself marked `completed`
/// is not open work; `hooks::stop::extract_episode` already drops
/// `status == "deleted"` items before persisting, so every row reaching here
/// is a live todo in some non-completed state.
fn open_todo_count(todos: &[EpisodeTodo]) -> i64 {
    todos.iter().filter(|t| t.status != "completed").count() as i64
}

/// Materialize `episode_index` base columns from `reflections` rows carrying
/// schema-v2 episode JSON. `INSERT OR REPLACE` keyed by `episode_id` — a
/// full-row replace, so a re-run is idempotent and, on a row whose episode
/// content changed since the last refresh, reflects the new content exactly
/// (never a stale merge of old and new fields). Aliveness columns are left
/// at their table default (`NULL`) by this pass; call [`fill_aliveness`]
/// (or [`refresh_episode_index`]) afterward to populate them.
///
/// The `json_valid(content) AND json_extract(content, '$.schema') = 'v2'`
/// predicate is the same one already used by `dream::threads`,
/// `journal::composer`, `storage::dream_items` and `storage::dream_clusters`
/// to select episode reflections — reused here rather than invented fresh.
pub fn materialize_episode_index(conn: &Connection) -> Result<MaterializeStats> {
    super::artifact_provenance::atomic_write(conn, materialize_episode_index_inner)
}

pub(crate) fn projection_matches_source(conn: &Connection, id: &str) -> Result<bool> {
    let source: Option<(String, String)> = conn
        .query_row(
            "SELECT content,timestamp FROM reflections WHERE id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((content, ts)) = source else {
        return Ok(false);
    };
    let Ok(record) = serde_json::from_str::<EpisodeRecord>(&content) else {
        return Ok(false);
    };
    let expected = EpisodeIndexRow {
        episode_id: id.into(),
        session_id: record.session_id,
        project: record.project.clone(),
        ts: if record.timestamp.trim().is_empty() {
            ts
        } else {
            record.timestamp
        },
        outcome: record.outcome,
        request: record.request,
        completed: record.completed,
        next_steps: record.next_steps.filter(|s| !s.trim().is_empty()),
        blockers: record.blockers.filter(|s| !s.trim().is_empty()),
        todo_count: open_todo_count(&record.todos),
        files_json: serde_json::to_string(&record.files_modified)?,
        anchors_json: serde_json::to_string(&record.anchors)?,
        prev_episode_id: record.prev_episode_id.filter(|s| !s.trim().is_empty()),
    };
    Ok(load_project_rows(conn, &record.project)?
        .iter()
        .any(|row| row == &expected))
}

fn materialize_episode_index_inner(conn: &Connection) -> Result<MaterializeStats> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare(
            "SELECT id, content, timestamp FROM reflections
             WHERE json_valid(content)
               AND json_extract(content, '$.schema') = 'v2'",
        )?;
        let collected = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        collected
    };

    let mut stats = MaterializeStats {
        scanned: rows.len(),
        upserted: 0,
        skipped_invalid: 0,
    };

    let mut upsert = conn.prepare(
        "INSERT OR REPLACE INTO episode_index (
            episode_id, session_id, project, ts, outcome, request, completed,
            next_steps, blockers, todo_count, files_json, anchors_json,
            prev_episode_id, refreshed_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, datetime('now'))",
    )?;

    for (id, content, reflection_ts) in rows {
        let Ok(record) = serde_json::from_str::<EpisodeRecord>(&content) else {
            stats.skipped_invalid += 1;
            continue;
        };

        // `ts` resolution mirrors `storage::dream_items::EpisodeRow::origin_ts`:
        // the episode's own `timestamp` field when non-blank, else the
        // reflection row's own `timestamp` (import/store time).
        let ts = if record.timestamp.trim().is_empty() {
            reflection_ts
        } else {
            record.timestamp.clone()
        };

        let files_json = serde_json::to_string(&record.files_modified)?;
        let anchors_json = serde_json::to_string(&record.anchors)?;
        let todo_count = open_todo_count(&record.todos);
        let prev_episode_id = record
            .prev_episode_id
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .cloned();
        let next_steps = record
            .next_steps
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .cloned();
        let blockers = record
            .blockers
            .as_ref()
            .filter(|s| !s.trim().is_empty())
            .cloned();

        upsert.execute(params![
            id,
            record.session_id,
            record.project,
            ts,
            record.outcome,
            record.request,
            record.completed,
            next_steps,
            blockers,
            todo_count,
            files_json,
            anchors_json,
            prev_episode_id,
        ])?;
        let parent = super::artifact_provenance::artifact_input(
            conn,
            super::artifact_provenance::ArtifactKind::Reflection,
            &id,
        )?;
        super::artifact_provenance::record_stored_inputs(
            conn,
            super::artifact_provenance::ArtifactKind::EpisodeIndex,
            &id,
            &super::artifact_provenance::InputEnvelope::new(vec![parent]),
        )?;
        stats.upserted += 1;
    }

    Ok(stats)
}

/// A `git -C <repo_root>` command with any ambient `GIT_*` environment
/// stripped — same rationale and pattern as `extraction::repo_root::
/// git_toplevel` / `import::backfill::git_at`, duplicated locally per this
/// codebase's convention of keeping each storage submodule's small git
/// helpers dependency-free of its siblings.
fn git_at(repo_root: &str) -> Command {
    let mut cmd = Command::new("git");
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&k);
        }
    }
    cmd.arg("-C").arg(repo_root);
    cmd
}

/// Is `rel` present in the repo's HEAD tree? `Some(false)` is a real,
/// resolved answer ("checked, and it is not there" — a deleted file);
/// `None` means the question could not be asked at all (no `git` binary, no
/// HEAD commit, spawn failure) and must propagate as "unresolvable", never
/// collapse into `false`.
fn git_present_at_head(repo_root: &str, rel: &str) -> Option<bool> {
    let spec = format!("HEAD:{rel}");
    let output = git_at(repo_root)
        .arg("cat-file")
        .arg("-e")
        .arg(&spec)
        .output_with_deadline(crate::process::GIT_TIMEOUT)
        .ok()?;
    Some(output.status.success())
}

/// Unix seconds of the most recent commit's **committer** date touching
/// `rel` (D6: committer date, never author date) — `git log -1
/// --format=%ct -- <rel>`, the exact command the design (§3 Stage 0 / §8
/// D3) specifies. `None` when `git` cannot answer or `rel` has no history
/// (never committed, or the repo has no commits at all).
fn git_last_committer_ts(repo_root: &str, rel: &str) -> Option<i64> {
    let output = git_at(repo_root)
        .arg("log")
        .arg("-1")
        .arg("--format=%ct")
        .arg("--")
        .arg(rel)
        .output_with_deadline(crate::process::GIT_TIMEOUT)
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<i64>().ok()
}

/// Per-file aliveness: `(present_at_head, days_since_last_touch)`. `None`
/// for both when `file`'s directory does not resolve to a locally-present
/// git repo (`extraction::repo_root::repo_root_for_file`) or when `file`
/// does not sit under that repo's root — absence of evidence, not a claim
/// of deadness.
fn file_aliveness(file: &str, now_unix: i64) -> (Option<bool>, Option<i64>) {
    let Some(repo_root) = crate::extraction::repo_root::repo_root_for_file(file) else {
        return (None, None);
    };
    let Ok(rel) = Path::new(file).strip_prefix(&repo_root) else {
        return (None, None);
    };
    let rel = rel.to_string_lossy();
    if rel.is_empty() {
        return (None, None);
    }

    let present = git_present_at_head(&repo_root, &rel);
    let touched_at = git_last_committer_ts(&repo_root, &rel);
    let days_since = touched_at.map(|ts| (now_unix.saturating_sub(ts)).max(0) / 86_400);
    (present, days_since)
}

/// Aggregate per-file aliveness into one episode-level reading.
///
/// `present_at_head`: `true` if ANY touched file is still live at HEAD (one
/// surviving instance of the pattern is enough to call the episode's claim
/// "still present"), `false` only when every file that resolved an answer
/// resolved to "gone", and `None` when nothing resolved at all.
///
/// `days_since_last_touch`: the MINIMUM across files — the freshest touch is
/// the strongest "this is still alive" signal, which is what the D1 now-hook
/// gate and the D3 alive-if-touched-<45d rule both want.
fn aggregate_aliveness(per_file: &[(Option<bool>, Option<i64>)]) -> (Option<bool>, Option<i64>) {
    let mut any_present = false;
    let mut any_known_presence = false;
    let mut min_days: Option<i64> = None;

    for (present, days) in per_file {
        if let Some(p) = present {
            any_known_presence = true;
            any_present |= *p;
        }
        if let Some(d) = days {
            min_days = Some(min_days.map_or(*d, |m| m.min(*d)));
        }
    }

    let present_at_head = any_known_presence.then_some(any_present);
    (present_at_head, min_days)
}

/// Fill `episode_index.present_at_head` / `days_since_last_touch` (D3) for
/// every row currently in the table, from CURRENT git state — always
/// recomputed, never merged with a prior value, so a repeat call reflects
/// commits made since the last one. Shells out to git per distinct file
/// touched across the whole table, cached once per absolute file path for
/// the duration of this call (an absolute path already disambiguates
/// project, so no separate project key is needed in the cache).
pub fn fill_aliveness(conn: &Connection) -> Result<AlivenessStats> {
    fill_aliveness_at(conn, chrono::Utc::now().timestamp())
}

/// Injectable-clock variant (round-4 review F-R1: `days_since_last_touch`
/// flows into obsolescence classification, so Stage 0 must honor the same
/// pinned `now` the later stages already accept).
pub fn fill_aliveness_at(conn: &Connection, now_unix: i64) -> Result<AlivenessStats> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT episode_id, files_json FROM episode_index")?;
        let collected = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        collected
    };

    let mut cache: HashMap<String, (Option<bool>, Option<i64>)> = HashMap::new();
    let mut stats = AlivenessStats {
        episodes_scanned: rows.len(),
        episodes_unresolved: 0,
    };

    let mut update = conn.prepare(
        "UPDATE episode_index SET present_at_head = ?1, days_since_last_touch = ?2
         WHERE episode_id = ?3",
    )?;

    for (episode_id, files_json) in rows {
        let files: Vec<String> = serde_json::from_str(&files_json).unwrap_or_default();
        let per_file: Vec<(Option<bool>, Option<i64>)> = files
            .iter()
            .map(|f| {
                *cache
                    .entry(f.clone())
                    .or_insert_with(|| file_aliveness(f, now_unix))
            })
            .collect();

        let (present_at_head, days_since_last_touch) = aggregate_aliveness(&per_file);
        if present_at_head.is_none() && days_since_last_touch.is_none() {
            stats.episodes_unresolved += 1;
        }

        update.execute(params![
            present_at_head.map(|b| b as i64),
            days_since_last_touch,
            episode_id,
        ])?;
    }

    Ok(stats)
}

/// TODO(dream-backfill build stage 2+): near-duplicate merge (design §3
/// Stage 0) — `cos(vec) > 0.95` within the same project between adjacent
/// sessions (a resume) should collapse to the latest episode, recording the
/// merged ids. Deferred: needs episode vectors ([`episode_vectors`]) paired
/// with a defined "adjacent session" ordering that no caller exercises yet.
/// Returns its input unchanged until implemented — never silently drops or
/// reorders rows.
pub fn merge_near_duplicates(rows: Vec<EpisodeIndexRow>) -> Vec<EpisodeIndexRow> {
    rows
}

/// Transitive closure of the `prev_episode_id` chain, scoped to one project
/// (design §8 D4: "prev-chain is a gate, not a bonus" — chain-reachable
/// seeds are marked picked up BEFORE scoring, no similarity bonus).
///
/// **Domain note:** despite its name, `episode_index.prev_episode_id` holds
/// another episode's `session_id` (see `hooks::stop::pick_prev_episode`),
/// not a `reflections.id` / `episode_index.episode_id`. Each session
/// produces at most one live episode row (`hooks::stop::store_episode`
/// deletes any prior episode for the same session before inserting), so
/// `session_id` is a valid join key back to exactly one `episode_id` — the
/// recursive term below joins `e.prev_episode_id = c.session_id`
/// deliberately, not `= c.episode_id`.
///
/// Returns `(root_episode_id, descendant_episode_id)` pairs: `descendant`
/// continues, directly or transitively, from `root`'s session. Reflexive
/// pairs (`root_episode_id == episode_id`) are excluded — a genuine cycle in
/// malformed `prev_episode_id` data walks back to its own root, but that
/// fact carries no scoring signal, only the real descendants do. A depth cap
/// (`MAX_CHAIN_DEPTH`) bounds the walk — real chains are a handful of
/// resumes long, and the cap exists purely so a malformed cyclic
/// `prev_episode_id` (corrupt data, not a shape the hook itself can
/// currently produce) terminates the query instead of growing it without
/// bound.
///
/// **Dual-domain join (P1):** the recursive term matches `e.prev_episode_id`
/// against EITHER `c.session_id` (the convention `hooks::stop::
/// pick_prev_episode` writes) OR `c.episode_id` (a domain some
/// imported/historical rows carry instead — see the module doc). Matching
/// only `session_id` silently produces an empty chain for the latter shape,
/// which both loses a real continuation AND lets `unfinished::scan_unfinished`
/// wrongly treat the seed as "never picked up". `DISTINCT` plus
/// `MAX_CHAIN_DEPTH` already bound the OR-join's extra row multiplication,
/// and [`storage::witness_verdicts`] fitting (via `fit_tau_over_corpus`,
/// which also calls this function) inherits the fix for free.
const MAX_CHAIN_DEPTH: i64 = 200;

pub fn prev_chain_pairs(conn: &Connection, project: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE chain(root_episode_id, episode_id, session_id, prev_episode_id, depth) AS (
            SELECT episode_id, episode_id, session_id, prev_episode_id, 0
            FROM episode_index
            WHERE project = ?1
            UNION ALL
            SELECT c.root_episode_id, e.episode_id, e.session_id, e.prev_episode_id, c.depth + 1
            FROM episode_index e
            JOIN chain c
              ON e.prev_episode_id = c.session_id
              OR e.prev_episode_id = c.episode_id
            WHERE e.project = ?1 AND c.depth < ?2
        )
        SELECT DISTINCT root_episode_id, episode_id FROM chain
        WHERE depth > 0 AND root_episode_id != episode_id",
    )?;
    let rows = stmt.query_map(params![project, MAX_CHAIN_DEPTH], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}

/// `episode_index.episode_id -> vector` for every currently-materialized
/// episode. Vectors are a straight 1:1 join to `reflection_embeddings`
/// (`reflection_embeddings.reflection_id` is that table's PRIMARY KEY and
/// `episode_id IS reflections.id`) — no pooling stage exists or is needed
/// (design §8, "REJECTED — F9 vector-count claim"). Decoding reuses
/// `storage::queries::load_all_reflection_vectors`'s existing little-endian
/// f32 blob decode rather than re-implementing it here.
pub fn episode_vectors(conn: &Connection) -> Result<Vec<(String, Vec<f32>)>> {
    let episode_ids: HashSet<String> = {
        let mut stmt = conn.prepare("SELECT episode_id FROM episode_index")?;
        let collected = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        collected
    };
    let all = super::queries::load_all_reflection_vectors(conn)?;
    Ok(all
        .into_iter()
        .filter(|(id, _)| episode_ids.contains(id))
        .collect())
}

/// Read back every materialized `episode_index` row for `project`, ordered
/// by `ts`. Used by `projection_matches_source` and tests — later pipeline
/// stages are expected to query narrower slices (`WHERE outcome IN (...)`,
/// etc.) directly.
pub(crate) fn load_project_rows(conn: &Connection, project: &str) -> Result<Vec<EpisodeIndexRow>> {
    let mut stmt = conn.prepare(
        "SELECT episode_id, session_id, project, ts, outcome, request, completed,
                next_steps, blockers, todo_count, files_json, anchors_json, prev_episode_id
         FROM episode_index WHERE project = ?1 ORDER BY ts ASC",
    )?;
    let rows = stmt.query_map(params![project], |row| {
        Ok(EpisodeIndexRow {
            episode_id: row.get(0)?,
            session_id: row.get(1)?,
            project: row.get(2)?,
            ts: row.get(3)?,
            outcome: row.get(4)?,
            request: row.get(5)?,
            completed: row.get(6)?,
            next_steps: row.get(7)?,
            blockers: row.get(8)?,
            todo_count: row.get(9)?,
            files_json: row.get(10)?,
            anchors_json: row.get(11)?,
            prev_episode_id: row.get(12)?,
        })
    })?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(Into::into)
}
