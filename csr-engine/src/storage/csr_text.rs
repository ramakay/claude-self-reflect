//! How much of the record is Self-Reflect's own text: the count `status` shows.
//!
//! [`Storage::contamination_census`] reads the text of every chunk. `status --deep` and the scrub
//! ask for that. The daemon did so every ten minutes: three minutes of reading on a store of 2
//! million chunks, with its one connection held. It keeps a [`Tally`] instead: every chunk is read
//! once, then only the rows that changed ([`Storage::tally_csr_text`]).
//!
//! The changes come from `embedding_changes`, which triggers of the store itself write, so a chunk
//! that an older program adds, replaces or removes is seen too. What they do not see is a chunk
//! whose author or text changes while its vector stays. For that everything is read anew after
//! [`RECOUNT_DAYS`].
use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::{
    embedding_changes, ContaminationCensus, ContaminationMeasurement, Storage,
    CONTAMINATION_META_KEY,
};
use crate::import::contamination::{self, could_contain_emission, first_reason, labelable};
use crate::provenance::Speaker;

const TALLY_META_KEY: &str = "contamination_tally_v2";
/// Changed rows looked at before the reader rests: a few milliseconds of work.
const SLICE: usize = 50;
/// Chunks read before the reader rests, while all of them are read.
const SCAN_SLICE: i64 = 1_000;
const REST: Duration = Duration::from_millis(20);
/// Slices between two writes of the tally, so that a long count goes on after a restart.
const SAVE_EVERY: usize = 100;
/// How long a count of every chunk is gone on from.
const RECOUNT_DAYS: i64 = 7;

/// The chunks known to hold CSR text, as of a place in the log of changed rows.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Tally {
    /// The last change taken in (`embedding_changes.seq`).
    cursor: i64,
    /// Each labelled chunk and its conversation.
    labels: BTreeMap<String, String>,
    /// The last chunk read (`rowid`) while all of them are read. What changes behind it stands in
    /// the log after `cursor`, which is where the log ended when the reading began.
    reading: Option<i64>,
    /// When every chunk had been read.
    read_at: Option<chrono::DateTime<chrono::Utc>>,
}

type Row = (String, Option<String>, String, Option<String>);
/// The first reason a chunk is labelled for.
fn reason((_, source, content, author): &Row) -> Option<contamination::ContaminationReason> {
    if !could_contain_emission(content) {
        return None;
    }
    let author = author.as_deref().and_then(|a| a.parse::<Speaker>().ok());
    labelable(source.as_deref(), author)
        .then(|| first_reason(content))
        .flatten()
}
fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}
const ROW: &str = "SELECT c.conversation_id, c.source, c.content, p.author
     FROM chunks c LEFT JOIN chunk_provenance p ON p.chunk_id = c.id";

impl Tally {
    /// The kept tally, or a new one that starts with every chunk: when none is kept, when the kept
    /// one is too old, or when the log ends before it (a store that was put back from a copy).
    fn kept_or_new(
        conn: &Connection,
        kept: Option<Self>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Self> {
        let latest = embedding_changes::latest_seq(conn)?;
        let fresh = |tally: &Self| {
            let age = tally.read_at.map(|at| now.signed_duration_since(at));
            tally.reading.is_some()
                || age.is_some_and(|age| {
                    (chrono::Duration::zero()..chrono::Duration::days(RECOUNT_DAYS)).contains(&age)
                })
        };
        Ok(kept
            .filter(|tally| tally.cursor <= latest && fresh(tally))
            .unwrap_or(Self {
                cursor: latest,
                reading: Some(0),
                ..Self::default()
            }))
    }
    /// Read the next [`SCAN_SLICE`] of all chunks. False: that was the last of them.
    fn read(&mut self, conn: &Connection) -> Result<bool> {
        let Some(last) = self.reading else {
            return Ok(false);
        };
        let mut author = conn.prepare_cached(AUTHOR)?;
        let mut chunks = conn.prepare_cached(
            "SELECT conversation_id, source, content, id, rowid FROM chunks
             WHERE rowid > ?1 ORDER BY rowid LIMIT ?2",
        )?;
        let mut rows = chunks.query([last, SCAN_SLICE])?;
        let mut next = None;
        while let Some(r) = rows.next()? {
            next = Some(r.get(4)?);
            if let Some((id, conversation, _)) = labelled(r, &mut author)? {
                self.labels.insert(id, conversation);
            }
        }
        self.reading = next;
        if next.is_none() {
            self.read_at = Some(chrono::Utc::now());
        }
        Ok(next.is_some())
    }
    /// Take in the next [`SLICE`] changes. False: there were none.
    fn step(&mut self, conn: &Connection) -> Result<bool> {
        let mut changes = conn.prepare_cached(
            "SELECT seq, id, kind FROM embedding_changes WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        )?;
        let changes: Vec<(i64, String, i64)> = changes
            .query_map(rusqlite::params![self.cursor, SLICE as i64], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut chunk = conn.prepare_cached(&format!("{ROW} WHERE c.id = ?1"))?;
        for (seq, id, kind) in &changes {
            self.cursor = *seq;
            if *kind != 0 {
                continue;
            }
            self.labels.remove(id);
            let Some(found) = chunk.query_row([id], row).optional()? else {
                continue;
            };
            if reason(&found).is_some() {
                self.labels.insert(id.clone(), found.0);
            }
        }
        Ok(!changes.is_empty())
    }
    fn measured(&self, total_conversations: usize) -> ContaminationMeasurement {
        let conversations: std::collections::BTreeSet<&String> = self.labels.values().collect();
        measurement(conversations.len(), self.labels.len(), total_conversations)
    }
}

const AUTHOR: &str = "SELECT author FROM chunk_provenance WHERE chunk_id = ?1 LIMIT 1";

/// Id, conversation and reason of a chunk that is labelled, from a row that begins with its
/// conversation, source, text and id. The author is asked only of the few with such an opening.
fn labelled(
    r: &rusqlite::Row,
    author: &mut rusqlite::Statement,
) -> Result<Option<(String, String, contamination::ContaminationReason)>> {
    if !could_contain_emission(r.get_ref(2)?.as_str()?) {
        return Ok(None);
    }
    let id: String = r.get(3)?;
    let author = author.query_row([&id], |a| a.get(0)).optional()?.flatten();
    let row: Row = (r.get(0)?, r.get(1)?, r.get(2)?, author);
    Ok(reason(&row).map(|reason| (id, row.0, reason)))
}

fn measurement(conversations: usize, chunks: usize, total: usize) -> ContaminationMeasurement {
    ContaminationMeasurement {
        conversations,
        chunks,
        total_conversations: total,
        pct: match total {
            0 => 0.0,
            _ => conversations as f64 / total as f64 * 100.0,
        },
        last_measured: chrono::Utc::now().to_rfc3339(),
    }
}
/// Conversations with a chunk, one index step for each instead of one for each chunk.
fn conversations(conn: &Connection) -> Result<usize> {
    let count: i64 = conn.query_row(
        "WITH RECURSIVE seen(id) AS (
             SELECT MIN(conversation_id) FROM chunks
             UNION ALL
             SELECT (SELECT MIN(conversation_id) FROM chunks WHERE conversation_id > seen.id)
             FROM seen WHERE seen.id IS NOT NULL)
         SELECT COUNT(id) FROM seen",
        [],
        |r| r.get(0),
    )?;
    Ok(count as usize)
}

impl Storage {
    /// Every conversation and chunk the CSR text detector labels, over the
    /// whole population. Reads chunk text, source and author only: no evidence
    /// tables and no source transcript. A chunk with none of the formatters'
    /// openings skips the detector; plans, Codex rollouts and pure tool output
    /// are never labeled (they quote CSR, they are not it).
    pub fn contamination_census(&self) -> Result<ContaminationCensus> {
        Ok(self.with_connection(census)?.0)
    }

    /// The conversations the census labels, with the first reason: what the
    /// status badge counts and the scrub plan lists.
    pub fn contaminated_conversations(&self) -> Result<Vec<(String, String)>> {
        Ok(self.contamination_census()?.conversations)
    }

    /// The full census, kept for `status`, with its labels for the daemon to go on from.
    pub fn refresh_contamination_cache(&self) -> Result<ContaminationMeasurement> {
        let (cursor, (census, labels)) =
            self.with_connection(|conn| Ok((embedding_changes::latest_seq(conn)?, census(conn)?)))?;
        let measured = measurement(
            census.conversations.len(),
            census.chunks,
            census.total_conversations,
        );
        if !self.with_connection(|conn| Ok(conn.is_readonly("main")?))? {
            let tally = Tally {
                cursor,
                labels,
                reading: None,
                read_at: Some(chrono::Utc::now()),
            };
            self.set_meta(TALLY_META_KEY, &serde_json::to_string(&tally)?)?;
            self.set_meta(CONTAMINATION_META_KEY, &serde_json::to_string(&measured)?)?;
        }
        Ok(measured)
    }

    pub fn cached_contamination(&self) -> Result<Option<ContaminationMeasurement>> {
        self.get_meta(CONTAMINATION_META_KEY)?
            .map(|json| serde_json::from_str(&json).map_err(Into::into))
            .transpose()
    }

    /// Bring the kept count up to now: only the text of rows that changed since is read, through
    /// `reader`, a slice at a time. `go_on` is asked between slices. While every chunk is read the
    /// last figure stays as it is, with its date.
    pub(crate) fn tally_csr_text(
        &self,
        reader: &Self,
        go_on: impl Fn() -> bool,
    ) -> Result<Option<ContaminationMeasurement>> {
        let kept = self.get_meta(TALLY_META_KEY)?;
        let kept = kept.and_then(|json| serde_json::from_str(&json).ok());
        let now = chrono::Utc::now();
        let mut tally = reader.with_connection(|conn| Tally::kept_or_new(conn, kept, now))?;
        let save = |tally: &Tally| self.set_meta(TALLY_META_KEY, &serde_json::to_string(tally)?);
        let mut slices = 0;
        while reader.with_connection(|conn| Ok(tally.read(conn)? || tally.step(conn)?))? {
            slices += 1;
            if slices % SAVE_EVERY == 0 {
                save(&tally)?;
            }
            if !go_on() {
                save(&tally)?;
                return Ok(None);
            }
            std::thread::sleep(REST);
        }
        let measured = tally.measured(reader.with_connection(conversations)?);
        save(&tally)?;
        self.set_meta(CONTAMINATION_META_KEY, &serde_json::to_string(&measured)?)?;
        Ok(Some(measured))
    }
}

/// Every chunk, as the store holds them. Conversation by conversation, each row is somewhere else
/// in the file: on a store of 63 GB that read over 190 GB, the same pages again and again.
const EVERY_CHUNK: &str = "SELECT conversation_id, source, content, id FROM chunks ORDER BY rowid";

/// The census and the labels it stands on: chunk and conversation.
fn census(conn: &Connection) -> Result<(ContaminationCensus, BTreeMap<String, String>)> {
    let mut author = conn.prepare(AUTHOR)?;
    let mut statement = conn.prepare(EVERY_CHUNK)?;
    // Each conversation, and the reason of its first labelled chunk.
    let mut seen: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut labels = BTreeMap::new();
    let mut rows = statement.query([])?;
    while let Some(r) = rows.next()? {
        let conversation = r.get_ref(0)?.as_str()?;
        if !seen.contains_key(conversation) {
            seen.insert(conversation.to_string(), None);
        }
        if let Some((id, conversation, reason)) = labelled(r, &mut author)? {
            if let Some(first) = seen.get_mut(&conversation) {
                first.get_or_insert_with(|| reason.as_str().to_string());
            }
            labels.insert(id, conversation);
        }
    }
    let census = ContaminationCensus {
        total_conversations: seen.len(),
        chunks: labels.len(),
        conversations: seen
            .into_iter()
            .filter_map(|(conversation, reason)| Some((conversation, reason?)))
            .collect(),
    };
    Ok((census, labels))
}
