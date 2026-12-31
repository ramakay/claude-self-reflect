//! Rewrite text stored before the current scrubber knew its secret patterns.
//! Scan rowid windows without a write lock. A write transaction owns the
//! changes it describes and the durable cursor; clean windows yield in memory.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

use cut::{Cut, Run};

use crate::redact::{self, SecretCounts};
use crate::storage::{
    artifact_provenance, queries, sidechain_provenance::begin_immediate, Storage,
};

#[path = "secret_cut.rs"]
mod cut;

pub(crate) const BATCH: usize = 2_000;
const CHECKPOINT_ROWS: usize = 100_000;
const TABLES: &[(&str, &[&str])] = &[
    ("chunks", &["content", "summary"]),
    ("reflections", &["content"]),
    ("rerank_reaction_labels", &["next_user_text"]),
    (
        "reaction_shadow_scores",
        &["previous_human_request", "assistant_tail", "human_turn"],
    ),
    ("meta", &["value"]),
];

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Counts {
    pub texts_changed: usize,
    pub by_table: BTreeMap<String, TableCounts>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct TableCounts {
    pub texts_changed: usize,
    pub by_kind: BTreeMap<String, usize>,
}

impl Counts {
    fn changed(&mut self, table: &str, hits: &SecretCounts) {
        self.texts_changed += 1;
        let table = self.by_table.entry(table.to_string()).or_default();
        table.texts_changed += 1;
        for (kind, count) in hits.nonzero() {
            *table.by_kind.entry(kind.to_string()).or_default() += count;
        }
    }

    fn add(&mut self, other: &Self) {
        self.texts_changed += other.texts_changed;
        for (name, counts) in &other.by_table {
            let table = self.by_table.entry(name.clone()).or_default();
            table.texts_changed += counts.texts_changed;
            for (kind, count) in &counts.by_kind {
                *table.by_kind.entry(kind.clone()).or_default() += count;
            }
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
struct Position {
    table: usize,
    after: Option<i64>,
}

impl Position {
    fn done(self) -> bool {
        self.table >= TABLES.len()
    }
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    #[serde(flatten)]
    position: Position,
    counts: Counts,
}

fn key(hash: &str) -> String {
    format!("secret_sweep:{hash}")
}

fn read_state(conn: &Connection, hash: &str) -> Result<State> {
    match queries::get_meta(conn, &key(hash))? {
        Some(raw) => Ok(serde_json::from_str(&raw)?),
        None => Ok(State::default()),
    }
}

fn load(storage: &Storage, hash: &str) -> Result<State> {
    storage.with_connection(|conn| read_state(conn, hash))
}

#[derive(Debug, Default, Serialize)]
pub struct SweepStatus {
    pub done: bool,
    pub texts_changed: usize,
    pub disabled: bool,
}

pub fn status(storage: &Storage) -> Result<SweepStatus> {
    let state = load(storage, &redact::rules_fingerprint())?;
    Ok(SweepStatus {
        done: state.position.done(),
        texts_changed: state.counts.texts_changed,
        disabled: redact::scrub_disabled(),
    })
}

pub(crate) struct Batch {
    pub(crate) done: bool,
    pub(crate) counts: Counts,
}

fn clean_text(table: &str, value: &str, hits: &mut SecretCounts) -> Option<String> {
    if table == "meta" {
        // Decode first, so escaped characters and quotes are kept valid.
        let mut json = serde_json::from_str::<serde_json::Value>(value).ok()?;
        redact::redact_content_secrets(&mut json, hits);
        return (!hits.is_empty()).then(|| json.to_string());
    }
    if !redact::may_hold_secret(value) {
        return None;
    }
    match redact::redact_secrets_counted(value, hits) {
        std::borrow::Cow::Owned(clean) => Some(clean),
        _ => None,
    }
}

/// New story and ledger writes use the same decoded-string scrub as the pass.
pub(crate) fn clean_meta_for_write<'a>(key: &str, value: &'a str) -> std::borrow::Cow<'a, str> {
    if !redact::scrub_disabled()
        && (key.starts_with("story_map:") || key.starts_with("shift_ledger:"))
    {
        if let Some(clean) = clean_text("meta", value, &mut SecretCounts::default()) {
            return std::borrow::Cow::Owned(clean);
        }
    }
    std::borrow::Cow::Borrowed(value)
}

struct ChangedRow {
    rowid: i64,
    id: Option<String>,
    cells: Vec<ChangedCell>,
}

struct ChangedCell {
    column: &'static str,
    old: String,
    next: String,
    hits: SecretCounts,
}

struct Window {
    table: &'static str,
    end: Position,
    scanned: usize,
    table_end: bool,
    changed: Vec<ChangedRow>,
}

impl Window {
    fn preview(&self) -> Counts {
        let mut counts = Counts::default();
        for row in &self.changed {
            for cell in &row.cells {
                counts.changed(self.table, &cell.hits);
            }
        }
        counts
    }
}

/// One bounded rowid window, including clean rows so the cursor never skips a
/// match. Empty tables are passed together, without a checkpoint for each one.
/// It passes `limit` to the end of a long message, whose chunks are read together: both sides of
/// each cut are then written in one transaction, and a restart never finds one side cleaned.
fn scan(conn: &Connection, mut position: Position, limit: usize) -> Result<Window> {
    while let Some(&(table, columns)) = TABLES.get(position.table) {
        let identity = match table {
            "chunks" | "reflections" => "id",
            "meta" => "key",
            _ => "NULL",
        };
        let filter = if table == "meta" {
            " AND (key GLOB 'story_map:*' OR key GLOB 'shift_ledger:*')"
        } else {
            ""
        };
        let cursor = if position.after.is_some() {
            "rowid > ?1"
        } else {
            "?1 IS NULL"
        };
        let thread = if table == "chunks" {
            "conversation_id"
        } else {
            "NULL"
        };
        let sql = format!("SELECT rowid,{identity},{thread},{} FROM {table} WHERE {cursor}{filter} ORDER BY rowid", columns.join(","));
        let mut changed = Vec::new();
        let mut scanned = 0;
        let was_in_table = position.after.is_some();
        let mut run = Run::default();
        let mut statement = conn.prepare(&sql)?;
        let mut rows = statement.query([position.after])?;
        let table_end = loop {
            let full = run.last().filter(|cut| cut.is_full());
            if scanned >= limit && full.is_none() {
                break false;
            }
            let Some(row) = rows.next()? else {
                break true;
            };
            let thread: Option<String> = row.get(2)?;
            let goes_on = full.is_some_and(|cut| cut.is_of(thread.as_deref()));
            if scanned >= limit && !goes_on {
                break false;
            }
            scanned += 1;
            let rowid: i64 = row.get(0)?;
            position.after = Some(rowid);
            let mut cells = Vec::new();
            for (i, &column) in columns.iter().enumerate() {
                let value = row.get_ref(i + 3)?;
                let is_chunk_text = table == "chunks" && column == "content";
                if is_chunk_text || matches!(value, rusqlite::types::ValueRef::Null) {
                    continue;
                }
                let value = value.as_str()?;
                let mut hits = SecretCounts::default();
                if let Some(next) = clean_text(table, value, &mut hits).filter(|next| next != value)
                {
                    cells.push(ChangedCell {
                        column,
                        old: value.to_owned(),
                        next,
                        hits,
                    });
                }
            }
            let id: Option<String> = row.get(1)?;
            let row_change = ChangedRow { rowid, id, cells };
            if table == "chunks" {
                let here = Cut::new(row_change, thread, row.get(3)?);
                run.push(here, goes_on, &mut changed);
            } else if !row_change.cells.is_empty() {
                changed.push(row_change);
            }
        };
        run.finish(&mut changed);
        if table_end {
            position.table += 1;
            position.after = None;
        }
        if scanned == 0 && !was_in_table {
            continue;
        }
        return Ok(Window {
            table,
            end: position,
            scanned,
            table_end,
            changed,
        });
    }
    Ok(Window {
        table: "",
        end: position,
        scanned: 0,
        table_end: true,
        changed: Vec::new(),
    })
}

/// Apply the candidates from the read window. A concurrent write to a cell
/// wins; a replaced row with the same rowid must also agree on its identity.
fn write_window(conn: &Connection, window: Window) -> Result<Counts> {
    let table = window.table;
    let identity = match table {
        "chunks" | "reflections" => "id IS ?4",
        "meta" => "key IS ?4",
        _ => "?4 IS NULL",
    };
    let mut counts = Counts::default();
    for row in window.changed {
        // A conversation's summary stands on each of its chunks. Where only that changed, the
        // chunk's own text, and the evidence that points into it, are as they were.
        let mut body_changed = false;
        for cell in row.cells {
            let column = cell.column;
            let sql = format!(
                "UPDATE {table} SET {column}=?2 WHERE rowid=?1 AND {column} IS ?3 AND {identity}"
            );
            if conn.execute(&sql, params![row.rowid, cell.next, cell.old, row.id])? > 0 {
                counts.changed(table, &cell.hits);
                body_changed |= column != "summary";
            }
        }
        if let Some(id) = row.id.as_ref().filter(|_| body_changed) {
            if table == "chunks" {
                let content: String =
                    conn.query_row("SELECT content FROM chunks WHERE id=?1", [id], |r| r.get(0))?;
                queries::write_chunk_postings(conn, id, &content)?;
                conn.execute("DELETE FROM chunk_spans WHERE chunk_id=?1", [id])?;
                conn.execute(
                    "UPDATE chunks SET min_trust=0,tool_result_share=NULL WHERE id=?1",
                    [id],
                )?;
                // Let the provenance cursor see the chunk again even if it
                // already passed its id. A vector sync may reread the same vector.
                conn.execute(
                    "INSERT INTO embedding_changes(kind,id,invalidate) VALUES(0,?1,1)
                    ON CONFLICT(kind,id) DO UPDATE SET seq=excluded.seq,invalidate=1",
                    [id],
                )?;
                artifact_provenance::lower_from(conn, &[("chunk", id)], &[])?;
            } else if table == "reflections" {
                // The stored artifact ranges refer to the former body.
                conn.execute("DELETE FROM artifact_derivations WHERE artifact_kind='reflection' AND artifact_id=?1", [id])?;
                conn.execute("UPDATE reflections SET min_trust=0 WHERE id=?1", [id])?;
                artifact_provenance::lower_from(conn, &[("reflection", id)], &[])?;
            }
        }
    }
    Ok(counts)
}

/// Merge rather than overwrite a second sweeper's progress and counts.
fn save(conn: &Connection, hash: &str, position: Position, counts: &Counts) -> Result<Position> {
    let mut state = read_state(conn, hash)?;
    if state.position < position || counts.texts_changed > 0 {
        state.position = state.position.max(position);
        state.counts.add(counts);
        queries::set_meta(conn, &key(hash), &serde_json::to_string(&state)?)?;
    }
    Ok(state.position)
}

/// One running pass. The cursor stays here between clean windows, and a new
/// process resumes from the most recent durable position.
pub(crate) struct Sweep {
    hash: String,
    position: Position,
    saved: Position,
    since_save: usize,
}

impl Sweep {
    pub(crate) fn new(storage: &Storage) -> Result<Self> {
        Self::for_hash(storage, redact::rules_fingerprint())
    }

    fn for_hash(storage: &Storage, hash: String) -> Result<Self> {
        let position = load(storage, &hash)?.position;
        Ok(Self {
            hash,
            position,
            saved: position,
            since_save: 0,
        })
    }

    pub(crate) fn step(&mut self, storage: &Storage, limit: usize) -> Result<Batch> {
        if redact::scrub_disabled() || self.position.done() {
            return Ok(Batch {
                done: true,
                counts: Counts::default(),
            });
        }
        let window = storage.with_connection(|conn| scan(conn, self.position, limit))?;
        self.finish_window(storage, window)
    }

    fn finish_window(&mut self, storage: &Storage, window: Window) -> Result<Batch> {
        let end = window.end;
        let scanned = self.since_save + window.scanned;
        let checkpoint = window.table_end || end.done() || scanned >= CHECKPOINT_ROWS;
        let (counts, durable) = if !window.changed.is_empty() || checkpoint {
            storage.with_connection(|conn| {
                let tx = begin_immediate(conn)?;
                let counts = write_window(&tx, window)?;
                let durable = if checkpoint || counts.texts_changed > 0 {
                    Some(save(&tx, &self.hash, end, &counts)?)
                } else {
                    None
                };
                tx.commit()?;
                Ok((counts, durable))
            })?
        } else {
            (Counts::default(), None)
        };
        self.position = end;
        self.since_save = scanned;
        if let Some(durable) = durable {
            self.position = durable;
            self.saved = durable;
            self.since_save = 0;
        }
        Ok(Batch {
            done: self.position.done(),
            counts,
        })
    }

    pub(crate) fn flush(&mut self, storage: &Storage) -> Result<()> {
        if self.position == self.saved || redact::scrub_disabled() {
            return Ok(());
        }
        let durable = storage.with_connection(|conn| {
            let tx = begin_immediate(conn)?;
            let durable = save(&tx, &self.hash, self.position, &Counts::default())?;
            tx.commit()?;
            Ok(durable)
        })?;
        self.position = durable;
        self.saved = durable;
        self.since_save = 0;
        Ok(())
    }
}

pub fn run(storage: &Storage, dry_run: bool) -> Result<Counts> {
    if redact::scrub_disabled() {
        return Ok(Counts::default());
    }
    let mut preview = Position::default();
    let mut sweep = if dry_run {
        None
    } else {
        Some(Sweep::new(storage)?)
    };
    let mut counts = Counts::default();
    while !redact::scrub_disabled() {
        let next = if let Some(sweep) = sweep.as_mut() {
            sweep.step(storage, BATCH)?
        } else {
            let window = storage.with_connection(|conn| scan(conn, preview, BATCH))?;
            preview = window.end;
            Batch {
                done: preview.done(),
                counts: window.preview(),
            }
        };
        counts.add(&next.counts);
        if next.done {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(counts)
}

pub fn command(path: &Path, dry_run: bool) -> Result<()> {
    if redact::scrub_disabled() {
        println!("Secret scrub is disabled.");
        return Ok(());
    }
    let storage = if dry_run {
        Storage::open_read_only(path)?
    } else {
        Storage::open(path)?
    };
    let counts = run(&storage, dry_run)?;
    println!("{}", serde_json::to_string_pretty(&counts)?);
    Ok(())
}

#[cfg(test)]
#[path = "secret_sweep_tests.rs"]
mod tests;
