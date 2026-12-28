//! Which conversations a pass has to look at.
//!
//! A pass runs whenever the store moved, which is every half minute while someone
//! works. Asking each conversation for its newest chunk read 800 MB of a store
//! with 10,000 of them, for a few new rows in one. So a pass keeps how far it got
//! ([`Seen`], in the index's own `meta`) and the next one looks at:
//!
//! - the conversations of chunks the change log names since then, also when a
//!   chunk was written again in its old place, and of chunks with a higher number,
//! - transcripts whose date or size is not the one they were read with,
//! - what changed within the last hour, because a mirror is written a little later
//!   than the chunks,
//! - notes the log names,
//! - and a few conversations more, in turn, so that all have been looked at anew
//!   after [`ROUND_HOURS`]. That finds what was changed without a trace.
//!
//! Everything is looked at when there is no such mark, when the log does not go on
//! from it, when sessions were filed under another project, and when a chunk is gone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use super::build::{is_transcript, note_of, transcript_stamp, Known, EXTRACTOR};
use super::follow::SESSIONS_FILED_AT;
use super::store::PartStore;
use crate::storage::Storage;

const SEEN: &str = "seen";
/// All conversations have had their turn after this long.
const ROUND_HOURS: i64 = 8;
/// The most that take their turn in one pass.
const MOST: usize = 2_000;
/// A changed conversation is looked at by every pass for this long.
const AGAIN_FOR_MINUTES: i64 = 60;
/// With more changes than this, looking at everything costs no more.
const MANY: i64 = 10_000;

/// How far the passes have looked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Seen {
    /// The last change of the store's log, and its highest chunk number.
    seq: i64,
    newest_row: i64,
    /// When sessions were last filed under another project.
    filed: String,
    /// How transcripts were read: with another number all are read again.
    extractor: u32,
    looked_at: DateTime<Utc>,
    /// The last conversation that had its turn.
    #[serde(default)]
    place: String,
    /// What changed lately, and when that was seen.
    #[serde(default)]
    lately: BTreeMap<String, DateTime<Utc>>,
}

/// What a pass looks at.
pub(super) struct Look {
    /// Newest first.
    pub(super) known: Vec<Known>,
    /// Chunks of these changed: they are read again though their stamp is the same.
    pub(super) anew: HashSet<String>,
    /// These left the main database.
    pub(super) gone: HashSet<String>,
    /// `known` is all there is: what is not in it has left.
    pub(super) all: bool,
    next: Seen,
}

impl Seen {
    fn now(db: &Connection, now: DateTime<Utc>) -> Result<Self> {
        let one = |sql: &str| -> Result<i64> { Ok(db.query_row(sql, [], |r| r.get(0))?) };
        Ok(Self {
            seq: one("SELECT coalesce(max(seq), 0) FROM embedding_changes")?,
            newest_row: one("SELECT coalesce(max(rowid), 0) FROM chunks")?,
            filed: db.query_row(
                "SELECT coalesce((SELECT value FROM meta WHERE key = ?1), '')",
                [SESSIONS_FILED_AT],
                |r| r.get(0),
            )?,
            extractor: EXTRACTOR,
            looked_at: now,
            place: String::new(),
            lately: BTreeMap::new(),
        })
    }

    /// Whether the store is the one that was seen, a little later.
    fn goes_on_to(&self, now: &Self) -> bool {
        (self.seq..=self.seq + MANY).contains(&now.seq)
            && self.newest_row <= now.newest_row
            && (&self.filed, self.extractor) == (&now.filed, now.extractor)
    }
}

/// What a pass looks at in the main database. `held`: the index in `dir` fits the
/// settings, and no older one waits beside it. `least`: how many conversations take
/// their turn at least.
pub(super) fn look(
    storage: &Storage,
    dir: &Path,
    held: bool,
    now: DateTime<Utc>,
    least: usize,
) -> Result<Look> {
    let lane = storage.open_read_lane()?;
    let storage = lane.as_ref().unwrap_or(storage);
    let index = if held { Index::open(dir)? } else { None };
    storage.with_connection(|db| {
        if let Some(index) = &index {
            if let Some(look) = since(db, index, now, least)? {
                return Ok(look);
            }
        }
        // The mark first: what changes from here on belongs to the next pass.
        let mut next = Seen::now(db, now)?;
        let known = super::build::known(db)?;
        for one in &known {
            let newest = DateTime::parse_from_rfc3339(&one.newest);
            if newest.is_ok_and(|at| lately(at.to_utc(), now)) {
                next.lately.insert(one.conversation_id.clone(), now);
            }
        }
        Ok(Look {
            known,
            anew: HashSet::new(),
            gone: HashSet::new(),
            all: true,
            next,
        })
    })
}

fn lately(at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    now.signed_duration_since(at).abs() < Duration::minutes(AGAIN_FOR_MINUTES)
}

/// What the index says of itself.
struct Index {
    seen: Seen,
    stamps: HashMap<String, String>,
    conversations: BTreeSet<String>,
}

impl Index {
    fn open(dir: &Path) -> Result<Option<Self>> {
        let Some(store) = PartStore::open_read(dir)? else {
            return Ok(None);
        };
        let seen = store.meta(SEEN)?;
        let Some(seen) = seen.and_then(|json| serde_json::from_str(&json).ok()) else {
            return Ok(None);
        };
        let conversations = store.conversations()?.into_iter().map(|(_, id, _)| id);
        Ok(Some(Self {
            seen,
            stamps: store.stamps()?,
            conversations: conversations.collect(),
        }))
    }
}

/// What changed since the mark. `None`: that cannot be said, or a chunk is gone.
fn since(db: &Connection, index: &Index, now: DateTime<Utc>, least: usize) -> Result<Option<Look>> {
    let seen = &index.seen;
    let mut next = Seen::now(db, now)?;
    if !seen.goes_on_to(&next) {
        return Ok(None);
    }
    let Some((anew, mut noted)) = logged(db, seen, &next)? else {
        return Ok(None);
    };
    let still = seen.lately.iter().filter(|(_, at)| lately(**at, now));
    next.lately = still
        .map(|(id, at)| (id.clone(), *at))
        .chain(anew.iter().map(|id| (id.clone(), now)))
        .collect();
    let mut ids: BTreeSet<String> = next.lately.keys().cloned().collect();

    let mut files = super::build::files(db)?;
    for (id, file) in &files {
        let moved = |stamp: String| index.stamps.get(&*file.to_string_lossy()) != Some(&stamp);
        if is_transcript(id, file) && transcript_stamp(file).is_some_and(moved) {
            ids.insert(id.clone());
        }
    }
    let gone = turn(db, index, &mut next, least, &mut ids, &mut noted)?;

    let mut look = Look {
        known: Vec::new(),
        anew,
        gone,
        all: false,
        next,
    };
    let mut newest = db.prepare(super::build::NEWEST)?;
    for id in ids {
        let last = newest.query_row([&id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
        if let Some(last) = last.optional()? {
            let file: Option<PathBuf> = files.remove(&id);
            look.known.push(Known::conversation(id, last, file));
        } else if index.conversations.contains(&id) {
            look.gone.insert(id);
        }
    }
    for id in noted {
        match note_of(db, &id)? {
            Some(note) => look.known.push(note),
            None if index.conversations.contains(&id) => drop(look.gone.insert(id)),
            None => {}
        }
    }
    super::build::newest_first(&mut look.known);
    Ok(Some(look))
}

/// The conversations and the notes the log names between two marks. `None`: a chunk
/// it names is gone, and nothing says whose it was.
fn logged(
    db: &Connection,
    from: &Seen,
    to: &Seen,
) -> Result<Option<(HashSet<String>, BTreeSet<String>)>> {
    let (mut conversations, mut notes) = (HashSet::new(), BTreeSet::new());
    let mut log = db.prepare(
        "SELECT d.kind, d.id, (SELECT c.conversation_id FROM chunks c WHERE d.kind = 0 AND c.id = d.id)
         FROM embedding_changes d WHERE d.seq > ?1 AND d.seq <= ?2",
    )?;
    let mut rows = log.query([from.seq, to.seq])?;
    while let Some(r) = rows.next()? {
        let id: String = r.get(1)?;
        if r.get::<_, i64>(0)? != 0 {
            notes.insert(id);
        } else if let Some(conversation) = r.get(2)? {
            conversations.insert(conversation);
        } else {
            return Ok(None);
        }
    }
    // By their numbers: over the index on conversations this reads all of it.
    let mut above = db.prepare(
        "SELECT conversation_id FROM chunks NOT INDEXED WHERE rowid > ?1 AND rowid <= ?2",
    )?;
    let ids = above.query_map([from.newest_row, to.newest_row], |r| r.get::<_, String>(0))?;
    for id in ids {
        conversations.insert(id?);
    }
    Ok(Some((conversations, notes)))
}

/// The next conversations in turn: as many as the time since the last pass is of the
/// round, `least` at least. Returns those of the index that left the database.
fn turn(
    db: &Connection,
    index: &Index,
    next: &mut Seen,
    least: usize,
    ids: &mut BTreeSet<String>,
    noted: &mut BTreeSet<String>,
) -> Result<HashSet<String>> {
    let seen = &index.seen;
    next.place.clone_from(&seen.place);
    let passed = next.looked_at.signed_duration_since(seen.looked_at);
    let share = passed.num_seconds().max(0) as f64 / Duration::hours(ROUND_HOURS).as_seconds_f64();
    let count = (share * index.conversations.len() as f64).ceil() as usize;
    let count = count.max(least).min(MOST);
    if count == 0 {
        return Ok(HashSet::new());
    }
    let mut step =
        db.prepare("SELECT min(conversation_id) FROM chunks WHERE conversation_id > ?1")?;
    let (from, mut at) = (seen.place.clone(), seen.place.clone());
    let mut here = BTreeSet::new();
    let mut end = false;
    while here.len() < count {
        let Some(id) = step.query_row(params![at], |r| r.get::<_, Option<String>>(0))? else {
            end = true;
            break;
        };
        at.clone_from(&id);
        here.insert(id);
    }
    let mut gone = HashSet::new();
    for id in index.conversations.range(from.clone()..) {
        if *id == from || here.contains(id) {
            continue;
        }
        if !end && *id > at {
            break;
        }
        // A note stands among the conversations under its own id.
        if note_of(db, id)?.is_some() {
            noted.insert(id.clone());
        } else {
            gone.insert(id.clone());
        }
    }
    ids.extend(here);
    next.place = if end { String::new() } else { at };
    Ok(gone)
}

impl Look {
    /// One could not be read: the next passes try it again.
    pub(super) fn failed(&mut self, id: &str) {
        self.next.lately.insert(id.to_owned(), self.next.looked_at);
    }

    /// Keep how far this pass looked. Only when all of it was read: a pass that was
    /// stopped or killed leaves the old mark, and the next one looks at it all again.
    pub(super) fn done(&self, store: &PartStore) -> Result<()> {
        store.set_meta(SEEN, &serde_json::to_string(&self.next)?)
    }
}

#[cfg(test)]
#[path = "changed_tests.rs"]
mod tests;
