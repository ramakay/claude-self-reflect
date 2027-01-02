//! Co-edit ledger backfill (WCR Phase 4a internal-binding gate).
//!
//! `code_evolution` is the session↔file co-edit ledger that feeds the B3
//! `coedit:<weight>` corpus-witness tier in `extraction::resolver` (see
//! `resolver::coedit_weight`, which joins `code_evolution` on
//! `(session_id, file_path)`). Live rows come from the `PostToolUse` hook
//! (`hooks::post_tool_use::track_code_evolution`), which only started
//! existing partway through this project's history — sessions before that
//! hook shipped (or that ran with an older binary) have zero co-edit rows,
//! starving B3 of corpus evidence for those projects.
//!
//! This module replays the *entire* on-disk JSONL conversation history and
//! reconstructs the same rows the live hook would have written, so B3 has
//! full corpus coverage regardless of when a session happened.
//!
//! Column conventions mirror `hooks::post_tool_use::track_code_evolution`
//! exactly:
//! - `session_id` column actually holds the **conversation id** (JSONL
//!   filename stem — see `post_tool_use::conv_id_for`'s doc comment), not a
//!   raw `sessionId` field. The reinstatement graph walk and B3 co-edit join
//!   both key on conversation id.
//! - `project_name` is resolved from the edited file's own path (the
//!   directory immediately after `.../projects/` in the file's parent
//!   chain), matching `hooks::post_tool_use::resolve_project_for_hook`'s
//!   primary path. Live-hook fallbacks (`CLAUDE_PROJECT_DIR` /
//!   `MCP_CLIENT_CWD` env vars) have no historical replay equivalent; the
//!   closest substitute is the JSONL record's own `cwd` field, used only
//!   when the file-path derivation comes up empty.
//! - `file_path` is canonicalized via `extraction::repo_path::canonical_repo_path_cold`
//!   (the cache-free spelling, so a long replay names a file the same way
//!   every time) before storage. This is a deliberate *improvement* over the live hook
//!   (which currently stores the raw tool-input path): B3's `coedit_weight`
//!   query (`extraction::resolver::canon_path` /
//!   `extraction::resolver::coedit_weight`) canonicalizes its own query
//!   paths before comparing against `code_evolution.file_path`, so
//!   uncanonicalized rows silently fail to join whenever a worktree-relative
//!   path differs from the canonical one. Backfilled rows canonicalize up
//!   front so the join always lines up.
//! - `functions_added` / `functions_removed` / `types_added` / `types_removed`
//!   / `imports_added` / `imports_removed` are left at the schema default
//!   `'[]'` — this backfill reconstructs co-edit *ledger* signal only (which
//!   sessions touched which files), not AST diffs. `import::backfill`
//!   (`csr-engine codegraph backfill`) handles full graph reconstruction
//!   separately.
//! - `language` uses the same extension → language mapping as the hook
//!   (`hooks::post_tool_use::detect_language`).
//!
//! Tool coverage: `Edit`, `Write`, `MultiEdit` (matches the live hook) plus
//! `NotebookEdit` (not currently tracked live, but explicitly in-scope for
//! this backfill for broader co-edit coverage). `NotebookEdit`'s tool input
//! uses `notebook_path` rather than `file_path`; both keys are checked.
//!
//! `Bash`: one event per file the command wrote, read by the parser the live
//! hook uses (`hooks::bash_writes`), against the `cwd` the transcript row
//! carries. The row's `tool_name` is `Bash`. A call whose `tool_result` came
//! back an error is dropped, and so is a file no longer on disk. Same
//! idempotency as the edit rows. [`backfill_coedit_once`] runs the replay once
//! per database for the daemon and setup, once the installed hook records Bash.
//!
//! Idempotency: `id` is deterministic —
//! `"bf-" + sha256(session_id|file_path|timestamp)[..16 hex chars]` — and
//! insertion is `INSERT OR IGNORE` against the `id` PRIMARY KEY. Re-running
//! this backfill inserts 0 new rows the second time. Existing rows are never
//! modified — only new ids are ever inserted.
//!
//! The live hook's rows carry `evo_` ids, so the id cannot tell them from a
//! replayed event. Instead, an event is skipped (and counted as
//! `already_live`) when `code_evolution` already holds a non-`bf-` row for
//! the same (session, file, tool). Those triples are read once per run.
//!
//! Rollback: `DELETE FROM code_evolution WHERE id LIKE 'bf-%';` removes every
//! row this module ever wrote, and nothing else.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use anyhow::Result;
use sha2::{Digest, Sha256};

use crate::hooks::post_tool_use::detect_language;
use crate::import::{discover_projects, list_conversation_jsonl_files};
use crate::storage::Storage;

/// Deterministic-id prefix for every row this backfill writes. Used both to
/// build ids and, via `DELETE FROM code_evolution WHERE id LIKE 'bf-%'`, to
/// roll the whole backfill back cleanly.
pub const BACKFILL_ID_PREFIX: &str = "bf-";

/// Tool names this backfill extracts co-edit events from.
const TRACKED_TOOLS: [&str; 4] = ["Edit", "Write", "MultiEdit", "NotebookEdit"];

/// Skip any single JSONL line larger than this (malformed / pathological
/// giant tool_use blobs) rather than paying to parse it.
const MAX_LINE_BYTES: usize = 1024 * 1024; // 1MB

/// One reconstructed co-edit event: a single tool_use call that touched one
/// file, ready to become one `code_evolution` row.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CoeditEvent {
    /// Conversation id (JSONL filename stem) — stored in the `session_id`
    /// column, matching the live hook's convention.
    conv_id: String,
    project_name: String,
    file_path: String,
    language: &'static str,
    tool_name: String,
    timestamp: String,
    /// The `tool_use` block's id, kept for a Bash event so a call whose
    /// `tool_result` came back an error can be dropped.
    tool_use_id: Option<String>,
    /// For an event read from `<sid>/subagents/agent-<id>.jsonl`: the
    /// transcript's file stem. `conv_id` is then the parent `<sid>`, which is
    /// where the live hook files a subagent's edits. The stem goes into the
    /// row id so a parent event and a subagent event with the same file and
    /// timestamp stay two rows.
    agent: Option<String>,
}

/// Per-project counts for a `backfill-coedit` run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectCoeditStats {
    /// `--dry-run` only: rows that don't exist yet and would be inserted.
    pub would_insert: usize,
    /// Real run only: rows newly inserted.
    pub inserted: usize,
    /// Rows that already existed (no-op either way — idempotency signal).
    pub skipped: usize,
    /// Events dropped because the live hook already wrote a row for the same
    /// (session, file, tool). Counted in both dry and real runs.
    pub already_live: usize,
}

/// Meta key set once [`backfill_coedit_once`] has replayed the whole history
/// with the Bash reader. The first backfill (Edit/Write only) never set one, so
/// transcripts replayed before the Bash path existed are replayed again by this
/// pass; rows already present are skipped by id.
///
/// This was `coedit_bash_backfill_v1`. That pass ran as soon as a daemon came
/// up on the new binary, before `hook install --apply` had put `Bash` in the
/// PostToolUse matcher, so the Bash edits made between the two never reached
/// file history and the marker said the job was done. `v2` makes those
/// installs run the pass once more, now that it waits for the hook; the ids
/// are deterministic, so the rerun inserts only what is missing.
pub const BASH_BACKFILL_META_KEY: &str = "coedit_bash_backfill_v2";

/// Outcome of a `backfill-coedit` run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoeditBackfillStats {
    /// JSONL conversation files scanned.
    pub files_scanned: usize,
    /// Edit/Write/MultiEdit/NotebookEdit tool_use events found across all files.
    pub events_found: usize,
    /// Per-project breakdown, keyed by resolved `project_name` (possibly "").
    pub per_project: BTreeMap<String, ProjectCoeditStats>,
    /// The same counts keyed by tool (`Edit`, `Write`, `Bash`, ...).
    pub per_tool: BTreeMap<String, ProjectCoeditStats>,
    /// Row inserts that failed (a locked database, say). A run with any of
    /// these is not a complete replay.
    pub insert_errors: usize,
    /// Project folders that could not be listed and transcripts that could not be
    /// read (a transcript that vanished mid-run does not count). History skipped
    /// this way is not replayed, so a run with any of these is not complete either.
    pub read_errors: usize,
    /// Subagent transcripts (`<sid>/subagents/agent-*.jsonl`) scanned.
    pub subagent_files: usize,
    /// Events read from subagent transcripts, and what became of them. They
    /// are also counted in the totals above.
    pub subagent_events: usize,
    pub subagent_inserted: usize,
    pub subagent_already_live: usize,
}

impl CoeditBackfillStats {
    /// Every folder was listed, every transcript read and every insert landed.
    pub fn complete(&self) -> bool {
        self.insert_errors == 0 && self.read_errors == 0
    }

    /// Total across all projects, in `(would_insert, inserted, skipped)` order.
    pub fn totals(&self) -> (usize, usize, usize) {
        self.per_project.values().fold((0, 0, 0), |acc, p| {
            (
                acc.0 + p.would_insert,
                acc.1 + p.inserted,
                acc.2 + p.skipped,
            )
        })
    }

    /// Events the live hook had already recorded, across all projects.
    pub fn already_live_total(&self) -> usize {
        self.per_project.values().map(|p| p.already_live).sum()
    }

    /// Human-readable per-project + totals summary.
    pub fn format_text(&self, dry_run: bool) -> String {
        let mode = if dry_run { " (dry-run, no writes)" } else { "" };
        let mut out = format!(
            "CSR co-edit ledger backfill{mode}\n\
             ───────────────────────────────\n\
             files scanned : {}\n\
             events found  : {}\n\
             already live  : {} (the hook wrote a row for the same session, file and tool)\n\n",
            self.files_scanned,
            self.events_found,
            self.already_live_total(),
        );
        let (t_would, t_inserted, t_skipped) = self.totals();
        if dry_run {
            out.push_str(
                "project                                  would_insert  already_present\n",
            );
            out.push_str(
                "-----------------------------------------------------------------------\n",
            );
            for (project, stats) in &self.per_project {
                let label = if project.is_empty() {
                    "(unresolved)"
                } else {
                    project
                };
                out.push_str(&format!(
                    "{:<40} {:>12}  {:>15}\n",
                    label, stats.would_insert, stats.skipped
                ));
            }
            out.push_str(
                "-----------------------------------------------------------------------\n",
            );
            out.push_str(&format!(
                "{:<40} {:>12}  {:>15}\n",
                "TOTAL", t_would, t_skipped
            ));
        } else {
            out.push_str("project                                  inserted      skipped\n");
            out.push_str("-----------------------------------------------------------------\n");
            for (project, stats) in &self.per_project {
                let label = if project.is_empty() {
                    "(unresolved)"
                } else {
                    project
                };
                out.push_str(&format!(
                    "{:<40} {:>12}  {:>11}\n",
                    label, stats.inserted, stats.skipped
                ));
            }
            out.push_str("-----------------------------------------------------------------\n");
            out.push_str(&format!(
                "{:<40} {:>12}  {:>11}\n",
                "TOTAL", t_inserted, t_skipped
            ));
        }
        out
    }
}

/// Whose rows a transcript's events are, from its place under the project
/// directory: `<sid>.jsonl` is session `<sid>`; `<sid>/subagents/<agent>.jsonl`
/// is a subagent of `<sid>`, which is where the live hook files its edits.
/// Any other nested `.jsonl` is not a conversation transcript.
fn transcript_owner(project_dir: &Path, path: &Path) -> Option<(String, Option<String>)> {
    let rel = path.strip_prefix(project_dir).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let stem = |name: &str| name.strip_suffix(".jsonl").map(str::to_string);
    match parts.as_slice() {
        [name] => stem(name).map(|sid| (sid, None)),
        [sid, dir, name] if dir == "subagents" => {
            stem(name).map(|agent| (sid.clone(), Some(agent)))
        }
        _ => None,
    }
}

/// `/private/tmp/x` and `/tmp/x` name one file on macOS (`/tmp`, `/var` and
/// `/etc` are symlinks into `/private`). Drop the prefix so the two spellings
/// compare equal.
fn fold_private(path: &str) -> String {
    for dir in ["tmp", "var", "etc"] {
        if let Some(rest) = path.strip_prefix("/private/") {
            if rest == dir || rest.starts_with(&format!("{dir}/")) {
                return format!("/{rest}");
            }
        }
    }
    path.to_string()
}

/// Deterministic backfill row id: `"bf-" + sha256(session_id|file_path|timestamp)[..16 hex]`.
fn backfill_id(session_id: &str, file_path: &str, timestamp: &str) -> String {
    let digest = Sha256::digest(format!("{session_id}|{file_path}|{timestamp}").as_bytes());
    let mut hex = String::with_capacity(16);
    for b in digest.iter() {
        hex.push_str(&format!("{b:02x}"));
        if hex.len() >= 16 {
            break;
        }
    }
    hex.truncate(16);
    format!("{BACKFILL_ID_PREFIX}{hex}")
}

/// Extract the file path a tool_use `input` object targets. `Edit` / `Write`
/// / `MultiEdit` use `file_path`; `NotebookEdit` uses `notebook_path`.
fn extract_target_path(tool_name: &str, input: &serde_json::Value) -> Option<String> {
    let key = if tool_name == "NotebookEdit" {
        "notebook_path"
    } else {
        "file_path"
    };
    input
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Resolve `project_name` for a historical event the same way the live hook
/// resolves it for a live one: primarily from the edited file's own path
/// (walk up to the directory right after `.../projects/`), falling back to
/// the JSONL record's own `cwd` field when the file path itself doesn't
/// contain a `projects` component (the closest historical substitute for the
/// live hook's `CLAUDE_PROJECT_DIR` / `MCP_CLIENT_CWD` fallbacks, neither of
/// which have a replay equivalent). A temp path skips the file step, as in
/// the live hook: a scratch file takes its session's project, not its
/// folder name.
fn resolve_project_for_backfill(file_path: &str, record_cwd: Option<&str>) -> String {
    if let Some(parent) = Path::new(file_path)
        .parent()
        .filter(|p| !crate::codemap::identity::is_temp_path(p))
    {
        let parent_str = parent.to_string_lossy();
        if let Some(p) = crate::search::cross_project::resolve_project_from_cwd(&parent_str) {
            if !p.is_empty() {
                return p;
            }
        }
    }
    if let Some(cwd) = record_cwd {
        if let Some(p) = crate::search::cross_project::resolve_project_from_cwd(cwd) {
            if !p.is_empty() {
                return p;
            }
        }
    }
    String::new()
}

/// The events a Bash `tool_use` makes: one per existing file its command wrote
/// (`hooks::bash_writes`, the parser the live hook uses), resolved against the
/// cwd the transcript row carried. Bounded like the live hook: a file outside
/// any repository, or a credential / vendored path, is not recorded. The file
/// must still be on disk — the parser reads literal paths out of the command
/// text, and a file that is gone cannot be told from a path that was never
/// written.
fn bash_events(
    input: &serde_json::Value,
    tool_use_id: Option<&str>,
    record_cwd: Option<&str>,
    conv_id: &str,
    timestamp: &str,
) -> Vec<CoeditEvent> {
    let Some(command) = input.get("command").and_then(|c| c.as_str()) else {
        return Vec::new();
    };
    let cwd = Path::new(record_cwd.unwrap_or(""));
    let mut events = Vec::new();
    for written in crate::hooks::bash_writes::bash_writes(command, cwd) {
        if !written.is_file() {
            continue;
        }
        let raw_path = written.to_string_lossy().to_string();
        let project_name = resolve_project_for_backfill(&raw_path, record_cwd);
        let canonical = crate::extraction::repo_path::canonical_repo_path_cold(&written);
        let file_path = canonical.to_string_lossy().to_string();
        if crate::hooks::post_tool_use::is_unrecordable_path(&file_path) {
            continue;
        }
        let language = detect_language(&file_path);
        // The live hook's presence-row bound for a file it cannot parse.
        if language.is_empty()
            && crate::extraction::repo_root::repo_root_for_file(&file_path).is_none()
        {
            continue;
        }
        events.push(CoeditEvent {
            conv_id: conv_id.to_string(),
            project_name,
            file_path,
            language,
            tool_name: "Bash".to_string(),
            timestamp: timestamp.to_string(),
            tool_use_id: tool_use_id.map(str::to_string),
            agent: None,
        });
    }
    events
}

/// Stream one JSONL conversation file line-by-line and extract every
/// Edit/Write/MultiEdit/NotebookEdit tool_use call, and every file a Bash
/// tool_use wrote, as a `CoeditEvent`. A Bash call whose `tool_result` is an
/// error wrote nothing the user kept and is dropped. Malformed / oversized
/// lines (and lines that are not UTF-8) are skipped silently; a read that fails
/// part-way is an error, so the caller does not mark the file done.
fn extract_events(path: &Path, conv_id: &str) -> Result<Vec<CoeditEvent>> {
    let file = File::open(path)?;
    extract_events_from(BufReader::new(file), conv_id)
}

/// `extract_events` over any reader, so a read that fails part-way can be tested.
fn extract_events_from(reader: impl BufRead, conv_id: &str) -> Result<Vec<CoeditEvent>> {
    let mut events = Vec::new();
    let mut failed_calls: std::collections::HashSet<String> = std::collections::HashSet::new();

    for line_result in reader.lines() {
        let line = match line_result {
            Ok(l) => l,
            // A line that is not UTF-8 is a malformed line: its bytes are consumed and the
            // next read goes on. Any other error is a failed read, and the same call
            // returns it again: stop, so the caller counts it and writes no done marker.
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => continue,
            Err(e) => return Err(e.into()),
        };
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > MAX_LINE_BYTES {
            continue;
        }
        let parsed: serde_json::Value = match sonic_rs::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };

        if parsed.get("type").and_then(|t| t.as_str()) == Some("user") {
            let results = parsed
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_array());
            for item in results.into_iter().flatten() {
                let is_failed = item.get("type").and_then(|t| t.as_str()) == Some("tool_result")
                    && item.get("is_error").and_then(|e| e.as_bool()) == Some(true);
                if let Some(id) = item
                    .get("tool_use_id")
                    .and_then(|i| i.as_str())
                    .filter(|_| is_failed)
                {
                    failed_calls.insert(id.to_string());
                }
            }
            continue;
        }
        if parsed.get("type").and_then(|t| t.as_str()) != Some("assistant") {
            continue;
        }
        let timestamp = match parsed.get("timestamp").and_then(|t| t.as_str()) {
            Some(t) => t.to_string(),
            None => continue, // no timestamp — can't build a deterministic id
        };
        let record_cwd = parsed.get("cwd").and_then(|c| c.as_str());

        let content = match parsed
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_array())
        {
            Some(c) => c,
            None => continue,
        };

        for item in content {
            if item.get("type").and_then(|t| t.as_str()) != Some("tool_use") {
                continue;
            }
            let tool_name = match item.get("name").and_then(|n| n.as_str()) {
                Some(n) if TRACKED_TOOLS.contains(&n) || n == "Bash" => n,
                _ => continue,
            };
            let input = match item.get("input") {
                Some(i) => i,
                None => continue,
            };
            if tool_name == "Bash" {
                let id = item.get("id").and_then(|i| i.as_str());
                events.extend(bash_events(input, id, record_cwd, conv_id, &timestamp));
                continue;
            }
            let raw_path = match extract_target_path(tool_name, input) {
                Some(p) => p,
                None => continue,
            };

            let project_name = resolve_project_for_backfill(&raw_path, record_cwd);
            let canonical =
                crate::extraction::repo_path::canonical_repo_path_cold(Path::new(&raw_path));
            let file_path = canonical.to_string_lossy().to_string();
            let language = detect_language(&file_path);
            // The replay stores what the live hook would: a file it cannot parse
            // only inside a repository and off its credential and vendored
            // paths, so no memory notes or scratch text.
            if language.is_empty()
                && (crate::hooks::post_tool_use::is_unrecordable_path(&file_path)
                    || crate::extraction::repo_root::repo_root_for_file(&file_path).is_none())
            {
                continue;
            }

            events.push(CoeditEvent {
                conv_id: conv_id.to_string(),
                project_name,
                file_path,
                language,
                tool_name: tool_name.to_string(),
                timestamp: timestamp.clone(),
                tool_use_id: None,
                agent: None,
            });
        }
    }

    // The result row follows its call, so the failures are only known now.
    events.retain(|e| {
        e.tool_use_id
            .as_deref()
            .is_none_or(|id| !failed_calls.contains(id))
    });
    Ok(events)
}

/// Is `error` a reason history went unread? A file or folder that is gone
/// (`NotFound`) is not: there is nothing left to replay.
fn is_read_failure(error: &anyhow::Error) -> bool {
    !error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Backfill the `code_evolution` co-edit ledger from every JSONL conversation
/// under `projects_dir`. `dry_run` parses + counts everything but writes
/// nothing (existence checks are still read-only lookups, so dry-run counts
/// correctly exclude rows that already exist).
pub fn backfill_coedit(
    storage: &Storage,
    projects_dir: &Path,
    dry_run: bool,
) -> Result<CoeditBackfillStats> {
    let mut stats = CoeditBackfillStats::default();
    // Loaded once. A (session, file, tool) the live hook already recorded is
    // not replayed: the hook's rows carry `evo_` ids, so the `bf-` id alone
    // would let every one of them be inserted a second time. The hook's
    // spelling of a path outside any repository is not fixed (its process
    // asks `canonical_repo_path` more than once, and the first answer is the
    // raw path while the later ones are symlink-resolved), so both sides are
    // compared with the macOS `/private` prefix folded away.
    let live: HashSet<(String, String, String)> = storage
        .code_evolution_live_triples()?
        .into_iter()
        .map(|(session, file, tool)| (session, fold_private(&file), tool))
        .collect();

    // Enumerate every JSONL file across every project dir. The project name
    // `discover_projects` returns (derived from the JSONL directory name) is
    // NOT what we store — see module doc — we only use it here to walk files.
    let projects = discover_projects(projects_dir)?;
    // (transcript, session id the rows belong to, subagent file stem)
    let mut files: Vec<(PathBuf, String, Option<String>)> = Vec::new();
    for (dir, _dir_project_name) in &projects {
        match list_conversation_jsonl_files(dir) {
            Ok(jsonls) => {
                for path in jsonls {
                    if let Some((sid, agent)) = transcript_owner(dir, &path) {
                        files.push((path, sid, agent));
                    }
                }
            }
            Err(e) => {
                stats.read_errors += usize::from(is_read_failure(&e));
                eprintln!("CSR coedit-backfill: cannot list {} ({e})", dir.display());
            }
        }
    }
    files.sort();

    for (path, conv_id, agent) in &files {
        stats.files_scanned += 1;
        stats.subagent_files += usize::from(agent.is_some());

        let mut events = match extract_events(path, conv_id) {
            Ok(e) => e,
            Err(e) => {
                stats.read_errors += usize::from(is_read_failure(&e));
                eprintln!("CSR coedit-backfill: skip {} ({e})", path.display());
                continue;
            }
        };
        for ev in &mut events {
            ev.agent = agent.clone();
        }

        for ev in events {
            stats.events_found += 1;
            stats.subagent_events += usize::from(ev.agent.is_some());
            // Top-level ids are unchanged. A subagent event adds its
            // transcript's stem, so it cannot collide with a parent event.
            let id = match &ev.agent {
                Some(stem) => backfill_id(
                    &format!("{}|{stem}", ev.conv_id),
                    &ev.file_path,
                    &ev.timestamp,
                ),
                None => backfill_id(&ev.conv_id, &ev.file_path, &ev.timestamp),
            };
            let mut delta = ProjectCoeditStats::default();

            if live.contains(&(
                ev.conv_id.clone(),
                fold_private(&ev.file_path),
                ev.tool_name.clone(),
            )) {
                delta.already_live = 1;
            } else if dry_run {
                match storage.code_evolution_id_exists(&id) {
                    Ok(true) => delta.skipped = 1,
                    Ok(false) => delta.would_insert = 1,
                    Err(e) => eprintln!("CSR coedit-backfill: exists-check error for {id} ({e})"),
                }
            } else {
                // Repo identity (WP2 Stage 1, H8 finding): stable across
                // cwd/session boundaries, unlike `project_name` — never
                // overwrites it.
                let repo_root = crate::extraction::repo_root::repo_root_for_file(&ev.file_path);

                match storage.insert_code_evolution_backfill(
                    &id,
                    &ev.conv_id,
                    &ev.project_name,
                    &ev.file_path,
                    ev.language,
                    &ev.tool_name,
                    &ev.timestamp,
                    repo_root.as_deref(),
                ) {
                    Ok(true) => delta.inserted = 1,
                    Ok(false) => delta.skipped = 1,
                    Err(e) => {
                        stats.insert_errors += 1;
                        eprintln!("CSR coedit-backfill: insert error for {id} ({e})");
                    }
                }
            }

            if ev.agent.is_some() {
                stats.subagent_inserted += delta.inserted;
                stats.subagent_already_live += delta.already_live;
            }
            for entry in [
                stats
                    .per_project
                    .entry(ev.project_name.clone())
                    .or_default(),
                stats.per_tool.entry(ev.tool_name.clone()).or_default(),
            ] {
                entry.would_insert += delta.would_insert;
                entry.inserted += delta.inserted;
                entry.skipped += delta.skipped;
                entry.already_live += delta.already_live;
            }
        }
    }

    Ok(stats)
}

/// What [`backfill_coedit_once`] did on this call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BashReplay {
    /// The marker was already set.
    Done,
    /// The installed hook config does not record Bash yet; nothing ran and the
    /// marker is unset.
    WaitingOnHook,
    /// The pass ran. The marker is set only if no insert failed and no folder or
    /// transcript went unread.
    Ran(CoeditBackfillStats),
}

impl BashReplay {
    /// The stats of a pass that ran.
    pub fn stats(self) -> Option<CoeditBackfillStats> {
        match self {
            BashReplay::Ran(stats) => Some(stats),
            _ => None,
        }
    }
}

/// Replay the whole history once per database: the pass that fills in the
/// files Bash calls wrote before the live hook read them. It runs only once
/// the hook config in `settings_path` records Bash, since a pass that finishes
/// earlier would leave every Bash edit made before the hook is installed
/// missing for good; until then it defers and the next call checks again. The
/// marker is set only after a run with no failed insert and no unread folder or
/// transcript, so a locked database or a file made readable later is retried on
/// the next call; rows are keyed by a deterministic id, so a
/// retry inserts only what is missing.
pub fn backfill_coedit_once(
    storage: &Storage,
    projects_dir: &Path,
    settings_path: &Path,
) -> Result<BashReplay> {
    if storage.get_meta(BASH_BACKFILL_META_KEY)?.is_some() {
        return Ok(BashReplay::Done);
    }
    if !crate::hooks::install::post_tool_use_records_bash(settings_path) {
        return Ok(BashReplay::WaitingOnHook);
    }
    let stats = backfill_coedit(storage, projects_dir, false)?;
    if stats.complete() {
        storage.set_meta(BASH_BACKFILL_META_KEY, &chrono::Utc::now().to_rfc3339())?;
    }
    Ok(BashReplay::Ran(stats))
}

/// Where the replay stands, for `status`: `done`, `waiting_on_hook` (the hook
/// config does not record Bash yet, so file history lacks Bash edits) or
/// `pending` (the hook is in place and the daemon has not run the pass yet).
pub fn bash_replay_state(storage: &Storage, settings_path: &Path) -> &'static str {
    if storage
        .get_meta(BASH_BACKFILL_META_KEY)
        .ok()
        .flatten()
        .is_some()
    {
        "done"
    } else if crate::hooks::install::post_tool_use_records_bash(settings_path) {
        "pending"
    } else {
        "waiting_on_hook"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn edit_line(file_path: &str, timestamp: &str) -> String {
        serde_json::json!({
            "type": "assistant",
            "timestamp": timestamp,
            "sessionId": "sess-1",
            "cwd": "/Users/me/projects/demo",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "name": "Edit",
                    "input": {
                        "file_path": file_path,
                        "old_string": "",
                        "new_string": "fn foo() {}\n"
                    }
                }]
            }
        })
        .to_string()
    }

    fn bash_line(command: &str, id: &str, timestamp: &str) -> String {
        serde_json::json!({
            "type": "assistant",
            "timestamp": timestamp,
            "cwd": "/Users/me/projects/demo",
            "message": {
                "content": [{
                    "type": "tool_use",
                    "id": id,
                    "name": "Bash",
                    "input": {"command": command, "description": "edit"}
                }]
            }
        })
        .to_string()
    }

    fn write_jsonl(dir: &Path, name: &str, lines: &[String]) -> PathBuf {
        let proj = dir.join("-Users-me-projects-demo");
        std::fs::create_dir_all(&proj).unwrap();
        let jsonl = proj.join(name);
        let mut f = std::fs::File::create(&jsonl).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        jsonl
    }

    /// A temp "repository" with two files a Bash command can name.
    fn repo_with_files() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        let rs = repo.path().join("lib.rs");
        let yml = repo.path().join("ci.yml");
        std::fs::write(&rs, "fn a() {}\n").unwrap();
        std::fs::write(&yml, "name: x\n").unwrap();
        (repo, rs, yml)
    }

    /// A row the way the live hook writes it: an `evo_` id.
    fn hook_row(storage: &Storage, session: &str, file: &Path, tool: &str) {
        let stored = crate::extraction::repo_path::canonical_repo_path(file);
        assert!(storage
            .insert_code_evolution_backfill(
                &format!("evo_{session}_{tool}_{}", file.display()),
                session,
                "demo",
                &stored.to_string_lossy(),
                "rust",
                tool,
                "2026-01-01T00:00:00.000Z",
                None,
            )
            .unwrap());
    }

    fn tool_counts(storage: &Storage) -> Vec<(String, i64)> {
        storage
            .with_connection(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT tool_name, COUNT(*) FROM code_evolution
                     WHERE id LIKE 'bf-%' GROUP BY 1 ORDER BY 1",
                )?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
            })
            .unwrap()
    }

    #[test]
    fn a_session_file_and_tool_the_hook_already_recorded_is_not_replayed() {
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, rs, yml) = repo_with_files();
        let corpus = tmp.path().join("corpus");
        write_jsonl(
            &corpus,
            "conv-live.jsonl",
            &[
                edit_line(&rs.to_string_lossy(), "2026-01-01T00:00:01.000Z"),
                edit_line(&rs.to_string_lossy(), "2026-01-01T00:00:02.000Z"),
                bash_line(
                    &format!("sed -i '' 's/a/b/' {}", rs.display()),
                    "toolu_f",
                    "2026-01-01T00:00:03.000Z",
                ),
                bash_line(
                    &format!("echo y >> {}", yml.display()),
                    "toolu_g",
                    "2026-01-01T00:00:04.000Z",
                ),
            ],
        );
        let storage = Storage::open_memory().unwrap();
        hook_row(&storage, "conv-live", &rs, "Edit");

        let dry = backfill_coedit(&storage, &corpus, true).unwrap();
        assert_eq!(dry.events_found, 4);
        assert_eq!(dry.already_live_total(), 2, "both Edits");
        assert_eq!(dry.totals(), (2, 0, 0));

        let first = backfill_coedit(&storage, &corpus, false).unwrap();
        assert_eq!(first.totals(), (0, 2, 0), "the two Bash rows");
        assert_eq!(first.already_live_total(), 2);
        assert_eq!(tool_counts(&storage), vec![("Bash".to_string(), 2)]);

        let second = backfill_coedit(&storage, &corpus, false).unwrap();
        assert_eq!(second.totals(), (0, 0, 2), "a second pass inserts nothing");
        assert_eq!(second.already_live_total(), 2);
        assert_eq!(tool_counts(&storage), vec![("Bash".to_string(), 2)]);
    }

    /// `<project>/<sid>/<sub>/<name>`, the way a subagent transcript sits.
    fn write_nested(dir: &Path, sid: &str, sub: &str, name: &str, lines: &[String]) {
        let nested = dir.join("-Users-me-projects-demo").join(sid).join(sub);
        std::fs::create_dir_all(&nested).unwrap();
        let mut f = std::fs::File::create(nested.join(name)).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
    }

    fn bf_rows(storage: &Storage) -> Vec<(String, String, String)> {
        storage
            .with_connection(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT session_id, tool_name, file_path FROM code_evolution
                     WHERE id LIKE 'bf-%' ORDER BY file_path, id",
                )?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
                rows.collect::<rusqlite::Result<_>>().map_err(Into::into)
            })
            .unwrap()
    }

    #[test]
    fn subagent_transcripts_are_replayed_under_the_parent_session() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, rs, yml) = repo_with_files();
        let other = repo.path().join("notes.md");
        std::fs::write(&other, "x").unwrap();
        let corpus = tmp.path().join("corpus");
        let ts = "2026-01-01T00:00:00.000Z";
        write_jsonl(
            &corpus,
            "sid-1.jsonl",
            &[bash_line(
                &format!("sed -i '' s/a/b/ {}", rs.display()),
                "t1",
                ts,
            )],
        );
        write_nested(
            &corpus,
            "sid-1",
            "subagents",
            "agent-a1.jsonl",
            &[bash_line(&format!("echo y >> {}", yml.display()), "t2", ts)],
        );
        // Not a conversation transcript: ignored.
        write_nested(
            &corpus,
            "sid-1",
            "tool-results",
            "agent-zz.jsonl",
            &[bash_line(
                &format!("echo y >> {}", other.display()),
                "t3",
                ts,
            )],
        );
        let storage = Storage::open_memory().unwrap();

        let first = backfill_coedit(&storage, &corpus, false).unwrap();
        assert_eq!(first.files_scanned, 2);
        assert_eq!(first.subagent_files, 1);
        assert_eq!(first.subagent_events, 1);
        assert_eq!(first.subagent_inserted, 1);
        assert_eq!(first.totals(), (0, 2, 0));
        let rows = bf_rows(&storage);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(
            rows.iter().all(|r| r.0 == "sid-1" && r.1 == "Bash"),
            "{rows:?}"
        );
        assert!(rows.iter().any(|r| r.2.ends_with("ci.yml")));
        assert!(rows.iter().any(|r| r.2.ends_with("lib.rs")));

        let second = backfill_coedit(&storage, &corpus, false).unwrap();
        assert_eq!(second.totals(), (0, 0, 2), "a rerun adds nothing");
    }
}
