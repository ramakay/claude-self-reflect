//! The keyword score of a piece, as the method the search follows computes it
//! (Lance, as Lucene):
//!
//! score = sum over the phrases i of the query of
//!   ln(1 + (N - n_i + 0.5) / (n_i + 0.5)) * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * len / avg))
//!
//! N is the rows of the keyword index, n_i those that hold phrase i, tf how
//! often it stands in this row, len the words the index holds for the piece
//! without the filler of the store's questions, avg the mean of len. SQLite's
//! own `bm25()` weighs words and length in another way, so the same rows come
//! out in another order.
//!
//! The lengths are kept in blocks of the index database, changed in the same
//! transaction as the keyword index. `score_fts5` computes the score.
//!
//! Which filler list applies follows from the store's model, and a new store
//! chooses its model only after its words are in. Until then the lengths are
//! kept by both lists, so that choosing reads no text again.

use std::collections::btree_map::Entry;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::super::{language, words};

#[path = "score_fts5.rs"]
mod fts5;
pub(super) use fts5::register;

/// Pieces whose lengths share one row.
const BLOCK: i64 = 4096;
/// Where the blocks of the second list stand while a store keeps both.
const SECOND: i64 = 1 << 40;
pub(super) const TABLE: &str =
    "CREATE TABLE IF NOT EXISTS lens(block INTEGER PRIMARY KEY, len BLOB NOT NULL);";
/// Says which filler list the lengths follow; without it there are none to
/// read.
const LIST: &str = "lens";
/// Says that the lengths of every piece are kept by both lists: the English one
/// in the first blocks, that of many languages in the second.
const BOTH: &str = "lens_both";

/// Every piece's length by its number: 0 means no row of that number, else the
/// length and one.
#[derive(Default)]
pub(super) struct Lengths {
    held: Vec<u16>,
    rows: u64,
    words: u64,
}

impl Lengths {
    pub(super) fn of(&self, id: i64) -> Option<u32> {
        let held = *self.held.get(usize::try_from(id).ok()?)?;
        u32::from(held).checked_sub(1)
    }

    pub(super) fn rows(&self) -> u64 {
        self.rows
    }

    pub(super) fn average(&self) -> f64 {
        self.words as f64 / self.rows.max(1) as f64
    }
}

/// The lengths of one connection, read when a search first needs them and
/// forgotten when the connection changes the index.
pub(super) type Cache = Arc<Mutex<Option<Arc<Lengths>>>>;

fn meta(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
        .optional()?)
}

fn set_meta(db: &Connection, key: &str, value: &str) -> Result<()> {
    db.execute(
        "INSERT INTO meta(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        [key, value],
    )?;
    Ok(())
}

/// The name of the filler list the questions of a store use.
fn list_of(embedder: &str) -> Option<&'static str> {
    match embedder {
        language::AUTO => None,
        language::MANY => Some("many"),
        _ => Some("english"),
    }
}

/// Whether the lengths a search reads are there.
pub(super) fn there(db: &Connection) -> Result<bool> {
    Ok(meta(db, LIST)?.is_some())
}

/// Read the lengths, if the cache does not hold them.
pub(super) fn load(db: &Connection, cache: &Cache) -> Result<()> {
    let mut held = cache.lock().map_err(|_| anyhow::anyhow!("lengths lock"))?;
    if held.is_some() {
        return Ok(());
    }
    meta(db, LIST)?
        .context("the keyword index has no word lengths yet; the next build pass fills them")?;
    let mut lengths = Lengths::default();
    let mut stmt =
        db.prepare_cached("SELECT block, len FROM lens WHERE block < ?1 ORDER BY block")?;
    let mut rows = stmt.query([SECOND])?;
    while let Some(row) = rows.next()? {
        let at = usize::try_from(row.get::<_, i64>(0)? * BLOCK)?;
        let bytes = row.get_ref(1)?.as_blob()?;
        lengths.held.resize(at + bytes.len() / 2, 0);
        for (slot, pair) in lengths.held[at..].iter_mut().zip(bytes.as_chunks::<2>().0) {
            *slot = u16::from_le_bytes(*pair);
        }
    }
    for held in lengths.held.iter().filter(|held| **held > 0) {
        lengths.rows += 1;
        lengths.words += u64::from(*held - 1);
    }
    *held = Some(Arc::new(lengths));
    Ok(())
}

pub(super) fn forget(cache: &Cache) {
    if let Ok(mut held) = cache.lock() {
        *held = None;
    }
}

/// What a store keeps of a piece's length.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lists {
    /// Nothing yet: a store an earlier build left, until a pass counts it.
    Neither,
    English,
    Many,
    Both,
}

/// Lengths that change within one transaction, written before it commits.
pub(super) struct Changes {
    lists: Lists,
    blocks: BTreeMap<i64, Vec<u8>>,
}

impl Changes {
    /// For the index as `db` holds it.
    pub(super) fn begin(db: &Connection) -> Result<Self> {
        let lists = match meta(db, LIST)?.as_deref() {
            Some("many") => Lists::Many,
            Some(_) => Lists::English,
            None if meta(db, BOTH)?.is_some() => Lists::Both,
            None => Lists::Neither,
        };
        Ok(Self {
            lists,
            blocks: BTreeMap::new(),
        })
    }

    /// The stored value of piece `id`: 0, or its length and one.
    fn put(&mut self, db: &Connection, second: bool, id: i64, held: u16) -> Result<()> {
        let block = id.div_euclid(BLOCK) + if second { SECOND } else { 0 };
        let bytes = match self.blocks.entry(block) {
            Entry::Occupied(found) => found.into_mut(),
            Entry::Vacant(slot) => {
                let found: Option<Vec<u8>> = db
                    .prepare_cached("SELECT len FROM lens WHERE block=?1")?
                    .query_row([block], |r| r.get(0))
                    .optional()?;
                let mut found = found.unwrap_or_default();
                found.resize(usize::try_from(BLOCK)? * 2, 0);
                slot.insert(found)
            }
        };
        let at = usize::try_from(id.rem_euclid(BLOCK))? * 2;
        bytes[at..at + 2].copy_from_slice(&held.to_le_bytes());
        Ok(())
    }

    /// Note the new piece `id` of this text.
    pub(super) fn add(&mut self, db: &Connection, id: i64, text: &str) -> Result<()> {
        if self.lists == Lists::Neither {
            return Ok(());
        }
        let [english, many] = words::telling_lengths(text)
            .map(|length| u16::try_from(length.saturating_add(1)).unwrap_or(u16::MAX));
        match self.lists {
            Lists::English => self.put(db, false, id, english),
            Lists::Many => self.put(db, false, id, many),
            Lists::Both => {
                self.put(db, false, id, english)?;
                self.put(db, true, id, many)
            }
            Lists::Neither => Ok(()),
        }
    }

    /// Note that piece `id` is gone.
    pub(super) fn remove(&mut self, db: &Connection, id: i64) -> Result<()> {
        if self.lists == Lists::Neither {
            return Ok(());
        }
        self.put(db, false, id, 0)?;
        if self.lists == Lists::Both {
            self.put(db, true, id, 0)?;
        }
        Ok(())
    }

    pub(super) fn write(self, db: &Connection) -> Result<()> {
        for (block, bytes) in self.blocks {
            db.prepare_cached(
                "INSERT INTO lens(block, len) VALUES(?1, ?2)
                 ON CONFLICT(block) DO UPDATE SET len=excluded.len",
            )?
            .execute(params![block, bytes])?;
        }
        Ok(())
    }
}

/// An index that holds nothing yet and has no model to name its list: from
/// here its lengths are kept by both lists.
pub(super) fn begin_new(db: &Connection, embedder: &str) -> Result<()> {
    let empty: bool = db.query_row("SELECT NOT EXISTS(SELECT 1 FROM pieces)", [], |r| r.get(0))?;
    if empty && list_of(embedder).is_none() && meta(db, LIST)?.is_none() {
        set_meta(db, BOTH, "1")?;
    }
    Ok(())
}

/// Count every piece of the index again from its stored text.
fn count_again(
    db: &Connection,
    changes: &mut Changes,
    text: fn(&[u8]) -> Result<String>,
) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT p.id, p.start, p.stop, b.id, b.text FROM pieces p
         JOIN bodies b ON b.id=p.body ORDER BY p.body",
    )?;
    let mut rows = stmt.query([])?;
    let mut body: Option<(i64, String)> = None;
    while let Some(row) = rows.next()? {
        let (id, start, stop): (i64, usize, usize) = (
            row.get(0)?,
            usize::try_from(row.get::<_, i64>(1)?)?,
            usize::try_from(row.get::<_, i64>(2)?)?,
        );
        let of: i64 = row.get(3)?;
        if body.as_ref().is_none_or(|(held, _)| *held != of) {
            body = Some((of, text(row.get_ref(4)?.as_blob()?)?));
        }
        let piece = body
            .as_ref()
            .and_then(|(_, whole)| whole.get(start..stop))
            .context("a piece outside its text")?;
        changes.add(db, id, piece)?;
    }
    Ok(())
}

/// Make the lengths a search reads those of `embedder`'s filler list. Nothing
/// to do when they are. A store that kept both lists drops the other; one that
/// has no lengths, or those of the other list, is counted again from the stored
/// text. No vector and no keyword row is touched. A store that has not chosen
/// its model yet waits.
pub(super) fn fit(
    db: &Connection,
    embedder: &str,
    text: fn(&[u8]) -> Result<String>,
) -> Result<()> {
    let Some(name) = list_of(embedder) else {
        return Ok(());
    };
    if meta(db, LIST)?.as_deref() == Some(name) {
        return Ok(());
    }
    // No other transaction of this connection is open here.
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let kept_both = meta(&tx, LIST)?.is_none() && meta(&tx, BOTH)?.is_some();
    if kept_both && name == "many" {
        tx.execute("DELETE FROM lens WHERE block < ?1", [SECOND])?;
        tx.execute("UPDATE lens SET block = block - ?1", [SECOND])?;
    } else if kept_both {
        tx.execute("DELETE FROM lens WHERE block >= ?1", [SECOND])?;
    } else {
        tx.execute("DELETE FROM lens", [])?;
        let mut changes = Changes {
            lists: if name == "many" {
                Lists::Many
            } else {
                Lists::English
            },
            blocks: BTreeMap::new(),
        };
        count_again(&tx, &mut changes, text)?;
        changes.write(&tx)?;
    }
    set_meta(&tx, LIST, name)?;
    tx.execute("DELETE FROM meta WHERE key=?1", [BOTH])?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
#[path = "score_tests.rs"]
mod tests;
