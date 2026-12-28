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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::ConversationChunk;

    const OURS: &str = "CSR engine ready (degraded mode).";

    fn put(storage: &Storage, id: &str, conversation: &str, content: &str) {
        let chunk = ConversationChunk {
            id: id.into(),
            conversation_id: conversation.into(),
            project_name: "p".into(),
            timestamp: "2026-12-25T00:00:00Z".into(),
            content: content.into(),
            message_count: 1,
            summary: None,
            author: Speaker::User,
            seq: 0,
            is_sidechain: false,
        };
        storage.insert_chunk(&chunk, &[0.1; 4]).unwrap();
    }
    fn counts(m: &ContaminationMeasurement) -> (usize, usize, usize) {
        (m.conversations, m.chunks, m.total_conversations)
    }
    /// The kept count, brought up to now, beside a census of every chunk.
    fn both(storage: &Storage) -> [(usize, usize, usize); 2] {
        let kept = storage.tally_csr_text(storage, || true).unwrap().unwrap();
        let census = storage.contamination_census().unwrap();
        assert_eq!(storage.cached_contamination().unwrap(), Some(kept.clone()));
        let all = census.conversations.len();
        [
            counts(&kept),
            (all, census.chunks, census.total_conversations),
        ]
    }

    /// Conversations lie across each other in the store. The census reads it from end to end and
    /// gives them in their order, each with the reason of its first labelled chunk.
    #[test]
    fn the_census_reads_the_store_from_end_to_end() {
        let storage = Storage::open_memory().unwrap();
        let recap = "[[CSR:RECAP v1]] story";
        for (id, conversation, content) in [
            ("1", "b", "plain"),
            ("2", "a", OURS),
            ("3", "c", "plain"),
            ("4", "b", OURS),
            ("5", "a", recap),
            ("6", "b", recap),
        ] {
            put(&storage, id, conversation, content);
        }
        let census = storage.contamination_census().unwrap();
        let reason = "degraded_status".to_string();
        let expected = [("a".to_string(), reason.clone()), ("b".to_string(), reason)];
        assert_eq!(census.conversations, expected);
        assert_eq!(census.total_conversations, 3);
        let plan: String = storage
            .with_connection(|conn| {
                let explain = format!("EXPLAIN QUERY PLAN {EVERY_CHUNK}");
                Ok(conn.query_row(&explain, [], |r| r.get(3))?)
            })
            .unwrap();
        assert_eq!(plan, "SCAN chunks", "no index, and nothing to sort");
    }

    #[test]
    fn the_kept_count_is_the_census_after_every_kind_of_change() {
        let storage = Storage::open_memory().unwrap();
        assert_eq!(both(&storage), [(0, 0, 0); 2]);
        for i in 0..120 {
            let content = if i % 10 == 3 { OURS } else { "ordinary work" };
            put(&storage, &format!("c{i}"), &format!("v{}", i % 7), content);
        }
        let [kept, census] = both(&storage);
        assert_eq!(kept, census);
        assert_eq!(kept.1, 12);
        // More of a conversation, one chunk that loses its words, one that gets some, one gone.
        put(&storage, "d1", "v3", OURS);
        put(&storage, "d2", "new", OURS);
        put(&storage, "c3", "v3", "scrubbed");
        put(&storage, "c4", "v4", OURS);
        storage
            .with_connection(|conn| {
                conn.execute("DELETE FROM chunk_embeddings WHERE chunk_id = 'c13'", [])?;
                Ok(conn.execute("DELETE FROM chunks WHERE id = 'c13'", [])?)
            })
            .unwrap();
        let [kept, census] = both(&storage);
        assert_eq!(kept, census);
        // `status --deep` counts anew, and the daemon goes on from there.
        let deep = storage.refresh_contamination_cache().unwrap();
        assert_eq!(counts(&deep), census);
        put(&storage, "e1", "v5", OURS);
        let [kept, census] = both(&storage);
        assert_eq!(kept, census);
    }

    /// Text that was counted, or that never changes, is not read again.
    #[test]
    fn only_rows_that_changed_are_read() {
        let storage = Storage::open_memory().unwrap();
        for i in 0..200 {
            put(&storage, &format!("c{i}"), "v", OURS);
        }
        both(&storage);
        // The words of an old row change behind the log's back: nobody reads them.
        let quiet = "UPDATE chunks SET content = 'other words' WHERE id = 'c5'";
        storage
            .with_connection(|conn| Ok(conn.execute(quiet, [])?))
            .unwrap();
        put(&storage, "late", "v", OURS);
        let [kept, census] = both(&storage);
        assert_eq!((kept.1, census.1), (201, 200));
    }

    fn tally(storage: &Storage) -> Tally {
        let json = storage.get_meta(TALLY_META_KEY).unwrap().unwrap();
        serde_json::from_str(&json).unwrap()
    }
    fn keep(storage: &Storage, tally: &Tally) {
        let json = serde_json::to_string(tally).unwrap();
        storage.set_meta(TALLY_META_KEY, &json).unwrap();
    }
    fn sql(storage: &Storage, statement: &str) {
        storage
            .with_connection(|conn| Ok(conn.execute(statement, [])?))
            .unwrap();
    }

    /// The first run after an upgrade: the figure of the older daemon names no chunks, so it is
    /// not gone on from. A chunk it had counted may be replaced or gone.
    #[test]
    fn a_figure_without_its_chunks_is_counted_anew() {
        let storage = Storage::open_memory().unwrap();
        for id in ["a1", "a2", "a3"] {
            put(&storage, id, "old", OURS);
        }
        storage.refresh_contamination_cache().unwrap();
        let forget = "DELETE FROM meta WHERE key LIKE 'contamination_tally%'";
        sql(&storage, forget);
        put(&storage, "a1", "old", OURS);
        put(&storage, "a2", "old", "scrubbed");
        put(&storage, "b1", "new", OURS);
        let [kept, census] = both(&storage);
        assert_eq!(kept, census);
        assert_eq!(kept, (2, 3, 2));
    }

    /// The daemon ends in the middle of its count, and rows it has read change before it goes on.
    #[test]
    fn a_count_that_was_cut_off_goes_on_and_ends_right() {
        let storage = Storage::open_memory().unwrap();
        let rows = SCAN_SLICE * 3 + 7;
        for i in 0..rows {
            let content = if i % 400 == 1 { OURS } else { "work" };
            put(&storage, &format!("c{i}"), &format!("v{}", i % 11), content);
        }
        let asked = std::cell::Cell::new(0);
        let once = || {
            asked.set(asked.get() + 1);
            asked.get() < 2
        };
        assert!(storage.tally_csr_text(&storage, once).unwrap().is_none());
        assert_eq!(tally(&storage).reading, Some(SCAN_SLICE * 2));
        assert!(storage.cached_contamination().unwrap().is_none());
        put(&storage, "c1", "v1", "scrubbed");
        put(&storage, "c2", "v2", OURS);
        put(&storage, &format!("c{}", rows - 1), "v3", OURS);
        put(&storage, "new", "v12", OURS);
        let [kept, census] = both(&storage);
        assert_eq!(kept, census);
        assert_eq!((kept.1, tally(&storage).reading), (10, None));
    }

    /// A program of an older version adds, replaces and removes chunks with its own statements.
    #[test]
    fn what_another_program_writes_is_counted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("csr-engine.db");
        let storage = Storage::open(&path).unwrap();
        for i in 0..5 {
            put(&storage, &format!("c{i}"), "v", OURS);
        }
        both(&storage);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(&format!(
            "PRAGMA recursive_triggers=OFF;
             INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
                 VALUES ('x1', 'other', 'p', '2026-12-25T00:00:00Z', '{OURS}', 1);
             INSERT INTO chunk_embeddings (chunk_id, embedding) VALUES ('x1', x'00');
             UPDATE chunks SET content = 'plain' WHERE id = 'c1';
             INSERT OR REPLACE INTO chunk_embeddings (chunk_id, embedding) VALUES ('c1', x'01');
             DELETE FROM chunk_embeddings WHERE chunk_id = 'c2';
             DELETE FROM chunk_provenance WHERE chunk_id = 'c2';
             DELETE FROM chunks WHERE id = 'c2';"
        ))
        .unwrap();
        let [kept, census] = both(&storage);
        assert_eq!(kept, census);
        assert_eq!(kept, (2, 4, 2));
    }

    /// What the log of changes cannot show is right again after a week, or when the store was put
    /// back from a copy whose log is shorter.
    #[test]
    fn everything_is_read_anew_after_a_week_or_on_a_shorter_log() {
        let storage = Storage::open_memory().unwrap();
        for i in 0..5 {
            put(&storage, &format!("c{i}"), "v", OURS);
        }
        both(&storage);
        let quiet = |id: &str| {
            let change = format!("UPDATE chunks SET content = 'other' WHERE id = '{id}'");
            sql(&storage, &change);
        };
        quiet("c1");
        let mut old = tally(&storage);
        let days = |n| Some(chrono::Utc::now() - chrono::Duration::days(n));
        old.read_at = days(RECOUNT_DAYS - 1);
        keep(&storage, &old);
        let [kept, census] = both(&storage);
        assert_eq!((kept.1, census.1), (5, 4), "not seen yet");
        old.read_at = days(RECOUNT_DAYS);
        keep(&storage, &old);
        let [kept, census] = both(&storage);
        assert_eq!((kept.1, census.1), (4, 4));
        quiet("c2");
        let mut ahead = tally(&storage);
        ahead.cursor += 1_000;
        keep(&storage, &ahead);
        let [kept, census] = both(&storage);
        assert_eq!((kept.1, census.1), (3, 3));
    }
}
