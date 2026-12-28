//! Files stored Codex and agy rows under the project a search from the
//! session's folder looks in. Builds before this used the last part of that
//! folder, so a session run in `repo/sub` was filed as `sub`.
//!
//! Only `chunks.project_name` changes: full text, vectors and generations are
//! keyed by chunk, and their triggers watch `content` and `timestamp`. A
//! conversation whose folder is unknown keeps its rows. Rows move in small
//! transactions, and a half-moved conversation records where it goes, so a
//! stop at any point ends in one project even when the rollout is gone by then.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;

use super::RolloutReader;
use crate::search::cross_project::resolve_project_from_cwd;
use crate::storage::{queries, sidechain_provenance::begin_immediate, Storage};

/// When the last pass that reached every Codex conversation began. A later
/// pass reads only what was imported since: an older build on the same store
/// still files by the last part of the folder.
pub(crate) const DONE_KEY: &str = "session_project_repair_v1";
/// `<source>:<conversation>` of a move that is not finished, with its project.
const MOVING_KEY: &str = "session_project_move:";
pub(crate) const BATCH_ROWS: usize = 500;
/// Between two full batches, so another writer can take the database.
const BATCH_PAUSE: Duration = Duration::from_millis(5);
const AGY_WORKSPACE_KEY: &str = "agent_workspace:agy:";
const CODEX: &str = "codex_rollout";
const AGY: &str = "agy_conversation";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stats {
    pub conversations_moved: usize,
    pub rows_moved: usize,
    /// Conversations left as they are because no folder is known for them.
    pub unknown_folder: usize,
}

/// Move one conversation's rows to `project`. Returns the rows moved and
/// whether `stop`, asked after each full batch, ended the move early.
pub(crate) fn relabel(
    storage: &Storage,
    conversation: &str,
    source: &str,
    project: &str,
    stop: &mut dyn FnMut() -> bool,
) -> Result<(usize, bool)> {
    move_rows(storage, conversation, source, project, false, stop)
}

/// [`relabel`], or with `resumed` the rest of a move the store recorded. That
/// move ends at once when another process finished it or gave it a new target.
fn move_rows(
    storage: &Storage,
    conversation: &str,
    source: &str,
    project: &str,
    resumed: bool,
    stop: &mut dyn FnMut() -> bool,
) -> Result<(usize, bool)> {
    let moving = format!("{MOVING_KEY}{source}:{conversation}");
    let settled = storage.with_connection(|conn| {
        Ok(conn
            .prepare_cached(
                "SELECT NOT EXISTS(SELECT 1 FROM chunks WHERE conversation_id = ?2
                                   AND source = ?3 AND project_name <> ?1)
                    AND NOT EXISTS(SELECT 1 FROM meta WHERE key = ?4)",
            )?
            .query_row([project, conversation, source, &moving], |row| {
                row.get::<_, bool>(0)
            })?)
    })?;
    if settled {
        return Ok((0, false));
    }
    let mut moved = 0;
    loop {
        let rows = storage.with_connection(|conn| {
            let tx = begin_immediate(conn)?;
            if resumed && queries::get_meta(&tx, &moving)?.as_deref() != Some(project) {
                return Ok(0);
            }
            let rows = tx
                .prepare_cached(
                    "UPDATE chunks SET project_name = ?1 WHERE rowid IN (
                         SELECT rowid FROM chunks WHERE conversation_id = ?2
                         AND source = ?3 AND project_name <> ?1 LIMIT ?4)",
                )?
                .execute(rusqlite::params![
                    project,
                    conversation,
                    source,
                    BATCH_ROWS as i64
                ])?;
            if rows == BATCH_ROWS {
                queries::set_meta(&tx, &moving, project)?;
            } else {
                tx.execute("DELETE FROM meta WHERE key = ?1", [&moving])?;
            }
            tx.commit()?;
            Ok(rows)
        })?;
        moved += rows;
        if rows < BATCH_ROWS {
            return Ok((moved, false));
        }
        if stop() {
            return Ok((moved, true));
        }
        std::thread::sleep(BATCH_PAUSE);
    }
}

/// One pass over the Codex and agy conversations. A stopped pass goes on at
/// the same conversation on the next [`Pass::run`], so it ends however short
/// the time between two stops is.
#[derive(Debug, Default)]
pub(crate) struct Pass {
    pub stats: Stats,
    began: Option<String>,
    codex_done: bool,
    /// The first conversation not done yet, of Codex and then of agy.
    next: String,
}

impl Pass {
    /// Run until every conversation is done (`true`) or `stop` ends it
    /// (`false`). `codex` allows reading rollout files. A database error ends
    /// the pass without the done mark; a folder nobody knows does not.
    pub(crate) fn run(
        &mut self,
        storage: &Storage,
        codex: bool,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<bool> {
        for (key, project) in meta_under(storage, MOVING_KEY)? {
            let Some((source, conversation)) = key.split_once(':') else {
                continue;
            };
            let _operation = storage.operation_lock()?;
            let moved = move_rows(storage, conversation, source, &project, true, stop)?;
            if !self.count(moved) || stop() {
                return Ok(false);
            }
        }
        if codex && !self.codex_done {
            let began = self
                .began
                .get_or_insert_with(|| chrono::Utc::now().to_rfc3339())
                .clone();
            for (conversation, paths) in rollouts_to_check(storage)?.split_off(&self.next) {
                let project = rollout_project(&conversation, &paths);
                if !self.file(storage, conversation, CODEX, project, stop)? {
                    return Ok(false);
                }
            }
            storage.set_meta(DONE_KEY, &began)?;
            self.codex_done = true;
            self.next.clear();
        }
        for (id, folder) in meta_under(storage, AGY_WORKSPACE_KEY)? {
            let conversation = format!("agy:{id}");
            if conversation < self.next {
                continue;
            }
            let project = resolve_project_from_cwd(&folder);
            if !self.file(storage, conversation, AGY, project, stop)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// File one conversation, then ask `stop`. `false` ends this run; the next
    /// one begins at `self.next`.
    fn file(
        &mut self,
        storage: &Storage,
        conversation: String,
        source: &str,
        project: Option<String>,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<bool> {
        let mut whole = true;
        match project {
            None => self.stats.unknown_folder += 1,
            Some(project) => {
                let _operation = storage.operation_lock()?;
                whole = self.count(relabel(storage, &conversation, source, &project, stop)?);
            }
        }
        self.next = conversation;
        if whole {
            // The first name after this one.
            self.next.push('\0');
        }
        Ok(whole && !stop())
    }

    /// Add one move to the counts. Whether it was finished.
    fn count(&mut self, (rows, stopped): (usize, bool)) -> bool {
        self.stats.rows_moved += rows;
        self.stats.conversations_moved += usize::from(rows > 0 && !stopped);
        !stopped
    }
}

/// Every Codex conversation, or those imported since the last whole pass
/// began, with all their rollout paths: two that disagree count as unknown.
fn rollouts_to_check(storage: &Storage) -> Result<BTreeMap<String, Vec<String>>> {
    let since = storage.get_meta(DONE_KEY)?.unwrap_or_default();
    storage.with_connection(|conn| {
        let mut stmt = conn.prepare(
            "SELECT conversation_id, file_path FROM import_state
             WHERE conversation_id IN (
                 SELECT conversation_id FROM import_state
                 WHERE conversation_id >= 'codex:' AND conversation_id < 'codex;'
                   AND (?1 = '' OR imported_at IS NULL
                        OR datetime(imported_at) >= datetime(?1)))
             ORDER BY file_path",
        )?;
        let mut rows = stmt.query([since])?;
        let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
        while let Some(row) = rows.next()? {
            found.entry(row.get(0)?).or_default().push(row.get(1)?);
        }
        Ok(found)
    })
}

/// `(rest of the key, value)` for every meta row under `prefix`, which ends
/// in `:`.
fn meta_under(storage: &Storage, prefix: &str) -> Result<Vec<(String, String)>> {
    storage.with_connection(|conn| {
        // ';' sorts right after ':', which closes the prefix range.
        let end = format!("{};", prefix.trim_end_matches(':'));
        let mut stmt =
            conn.prepare("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2 ORDER BY key")?;
        let rows = stmt
            .query_map([prefix, end.as_str()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|(key, value)| (key[prefix.len()..].to_string(), value))
            .collect())
    })
}

/// The project of the folder a conversation's rollout header names. `None`
/// when no rollout is left, none names a folder, the file now holds another
/// session, or two files of one session disagree. The transcript mirror keeps
/// message rows only, so it cannot answer this.
fn rollout_project(conversation: &str, recorded: &[String]) -> Option<String> {
    let mut found: Option<String> = None;
    for path in recorded.iter().filter_map(|path| locate(Path::new(path))) {
        let Some((id, Some(folder))) = header(&path) else {
            continue;
        };
        if conversation.strip_prefix("codex:") != Some(id.as_str()) {
            continue;
        }
        let Some(project) = resolve_project_from_cwd(&folder) else {
            continue;
        };
        if found.as_ref().is_some_and(|other| *other != project) {
            return None;
        }
        found = Some(project);
    }
    found
}

/// The recorded rollout, its compressed or plain twin, or the copy Codex moved
/// to `archived_sessions`.
pub(crate) fn locate(recorded: &Path) -> Option<PathBuf> {
    let name = recorded.file_name()?.to_str()?;
    let plain = name.strip_suffix(".zst").unwrap_or(name);
    let packed = format!("{plain}.zst");
    let archived = recorded
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "sessions"))
        .and_then(Path::parent)
        .map(|home| home.join("archived_sessions"));
    let mut candidates = vec![
        recorded.to_path_buf(),
        recorded.with_file_name(plain),
        recorded.with_file_name(&packed),
    ];
    if let Some(archived) = archived {
        candidates.push(archived.join(plain));
        candidates.push(archived.join(&packed));
    }
    candidates.into_iter().find(|path| path.is_file())
}

/// The session id and folder of a rollout, parsed as the importer parses them,
/// reading no further than the line that completes the pair. The id falls back
/// to the file name only when the whole file names none: a folder can come
/// before the id, and the id then may be another session's.
fn header(path: &Path) -> Option<(String, Option<String>)> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader: Box<dyn BufRead> = if path.extension().is_some_and(|ext| ext == "zst") {
        Box::new(BufReader::new(zstd::stream::read::Decoder::new(file).ok()?))
    } else {
        Box::new(BufReader::new(file))
    };
    let mut state = RolloutReader::new();
    let mut line = Vec::new();
    while state.cwd.is_none() || state.conversation_id.is_none() {
        line.clear();
        if reader.read_until(b'\n', &mut line).ok()? == 0 {
            break;
        }
        state
            .read_rows(path, &mut line.as_slice(), false, true, None, &mut |_| {
                Ok(())
            })
            .ok()?;
    }
    let id = state.id(path).to_string();
    Some((id, state.cwd))
}

#[cfg(test)]
#[path = "session_project_repair_tests.rs"]
mod tests;
