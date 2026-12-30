//! The message-part index on disk: its own folder, its own database.
//!
//! Nothing here touches the main database. `bodies` holds every part of every
//! message whole, `pieces` cuts them for the models, `words` is the keyword
//! index of the pieces, and [`VectorFile`] holds their vectors. A piece id is
//! never used twice, so a record left over from a stopped write is never read
//! as another piece.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::cut;
use super::vectors::{Head, VectorFile};
use super::words;
use super::{Kind, PartSettings, Role, Turn};

/// The keyword score and the word lengths it reads.
#[path = "score.rs"]
mod score;

/// Raise it when the stored form changes: the index is then built again.
pub(super) const FORMAT: &str = "1";

/// How long a builder waits for another connection.
const WRITE_WAIT: Duration = Duration::from_secs(30);

pub(super) const WORDS_TABLE: &str = "CREATE VIRTUAL TABLE IF NOT EXISTS words USING fts5(
    text, content='', contentless_delete=1, tokenize='porter unicode61 remove_diacritics 2');";

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS convs(
    id INTEGER PRIMARY KEY, conversation_id TEXT NOT NULL UNIQUE, project TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sources(
    id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, conv INTEGER NOT NULL, stamp TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS sources_conv ON sources(conv);
CREATE TABLE IF NOT EXISTS bodies(
    id INTEGER PRIMARY KEY, conv INTEGER NOT NULL, seq INTEGER NOT NULL, block INTEGER NOT NULL,
    kind INTEGER NOT NULL, role INTEGER NOT NULL, turn INTEGER NOT NULL, at TEXT NOT NULL,
    source INTEGER NOT NULL, byte INTEGER NOT NULL, mark BLOB NOT NULL, same INTEGER NOT NULL,
    text BLOB NOT NULL, UNIQUE(conv, seq, block));
CREATE INDEX IF NOT EXISTS bodies_turn ON bodies(conv, turn, seq) WHERE turn > 0;
CREATE INDEX IF NOT EXISTS bodies_same ON bodies(same);
CREATE TABLE IF NOT EXISTS pieces(
    id INTEGER PRIMARY KEY AUTOINCREMENT, body INTEGER NOT NULL,
    start INTEGER NOT NULL, stop INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS pieces_body ON pieces(body);
";

/// One part of one message, as the transcript reader hands it over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartRow {
    /// The message's place in its conversation, as the importer counts it.
    pub seq: u32,
    /// The part's place in its message.
    pub block: u32,
    pub kind: Kind,
    pub role: Role,
    pub turn: Turn,
    pub at: String,
    /// Byte offset of the transcript line the part comes from.
    pub byte: u64,
    pub text: String,
}

/// A stored part, read back.
#[derive(Clone, Debug)]
pub struct Body {
    pub id: i64,
    pub conv: i64,
    pub seq: i64,
    pub block: i64,
    pub kind: Kind,
    pub role: Role,
    pub turn: Turn,
    pub at: String,
    pub same: i64,
    pub text: String,
}

/// A piece with the part it was cut from.
#[derive(Clone, Debug)]
pub struct Piece {
    pub id: i64,
    pub start: usize,
    pub stop: usize,
    pub body: std::sync::Arc<Body>,
}

impl Piece {
    pub fn text(&self) -> &str {
        self.body.text.get(self.start..self.stop).unwrap_or("")
    }

    /// Whether the piece is the whole part.
    pub fn is_whole(&self) -> bool {
        self.text().len() == self.body.text.trim().len()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Written {
    pub added: usize,
    pub kept: usize,
    pub removed: usize,
    pub pieces: usize,
}

pub struct PartStore {
    db: Connection,
    pub vectors: VectorFile,
    lengths: score::Cache,
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join(super::DIR)
}

/// Text of 512 bytes or more is compressed; the first byte says which it is.
fn pack(text: &str) -> Result<Vec<u8>> {
    if text.len() >= 512 {
        let mut out = vec![1];
        out.extend(zstd::bulk::compress(text.as_bytes(), 3)?);
        if out.len() < text.len() {
            return Ok(out);
        }
    }
    let mut out = Vec::with_capacity(text.len() + 1);
    out.push(0);
    out.extend_from_slice(text.as_bytes());
    Ok(out)
}

fn unpack(bytes: &[u8]) -> Result<String> {
    let (&form, rest) = bytes.split_first().context("an empty stored text")?;
    Ok(String::from_utf8(if form == 1 {
        zstd::stream::decode_all(rest)?
    } else {
        rest.to_vec()
    })?)
}

fn mark(row: &PartRow) -> [u8; 16] {
    let mut hash = blake3::Hasher::new();
    let head = format!(
        "{}\0{}\0{}\0{}\0{}\0",
        row.kind as u8, row.role as u8, row.turn as u8, row.at, row.byte
    );
    hash.update(head.as_bytes());
    hash.update(row.text.as_bytes());
    let mut out = [0; 16];
    out.copy_from_slice(&hash.finalize().as_bytes()[..16]);
    out
}

/// The same number for the same text.
pub(super) fn same_text(text: &str) -> i64 {
    let hash = blake3::hash(text.trim().as_bytes());
    let mut head = [0; 8];
    head.copy_from_slice(&hash.as_bytes()[..8]);
    i64::from_le_bytes(head)
}

const BODY: &str = "b.id, b.conv, b.seq, b.block, b.kind, b.role, b.turn, b.at, b.same, b.text";

fn read_body(row: &rusqlite::Row<'_>, from: usize) -> Result<Body> {
    Ok(Body {
        id: row.get(from)?,
        conv: row.get(from + 1)?,
        seq: row.get(from + 2)?,
        block: row.get(from + 3)?,
        kind: Kind::from_u8(row.get(from + 4)?),
        role: Role::from_u8(row.get(from + 5)?),
        turn: Turn::from_u8(row.get(from + 6)?),
        at: row.get(from + 7)?,
        same: row.get(from + 8)?,
        text: unpack(row.get_ref(from + 9)?.as_blob()?)?,
    })
}

impl PartStore {
    /// Open the index for a question. `None` when there is none.
    pub fn open_read(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("parts.db");
        if !path.try_exists()? {
            return Ok(None);
        }
        let db = Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch("PRAGMA query_only=1; PRAGMA cache_size=-65536;")?;
        let lengths = score::Cache::default();
        score::register(&db, lengths.clone())?;
        // One snapshot for as long as this handle lives: it begins with the
        // first read and ends when the handle is dropped, on every way out. A
        // search reads lengths, keyword rows and pieces in turn, and what a
        // builder commits meanwhile must not stand in one and not another.
        db.execute_batch("BEGIN DEFERRED")?;
        Ok(Some(Self {
            db,
            vectors: VectorFile::open(dir, false)?,
            lengths,
        }))
    }

    /// Open one index file in `dir` for its rows only, changing nothing.
    pub(super) fn open_aside(dir: &Path, file: &Path) -> Result<Self> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
        Ok(Self {
            db: Connection::open_with_flags(file, flags)?,
            vectors: VectorFile::open(dir, false)?,
            lengths: score::Cache::default(),
        })
    }

    /// Open the index to write it. One built with other settings is emptied
    /// first: its pieces and vectors do not fit these. A pass asks
    /// `aside::make_way` before, which keeps what only that index holds.
    pub fn open_write(dir: &Path, settings: &PartSettings) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        let stamp = settings.index_stamp(FORMAT);
        let mut store = Self::open_files(dir)?;
        if store.meta("stamp")?.is_some_and(|held| held != stamp) {
            drop(store);
            for name in [
                "parts.db",
                "parts.db-wal",
                "parts.db-shm",
                "heads.bin",
                "vectors.bin",
            ] {
                match std::fs::remove_file(dir.join(name)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
            store = Self::open_files(dir)?;
        }
        store.set_meta("stamp", &stamp)?;
        score::begin_new(&store.db, &settings.embedder)?;
        store.fit_lengths(&settings.embedder)?;
        if held_pieces(&store.db)?.is_none() {
            let count = "SELECT count(*) FROM pieces";
            let count: i64 = store.db.query_row(count, [], |r| r.get(0))?;
            hold_pieces(&store.db, count)?;
        }
        Ok(store)
    }

    /// Whether the pieces have the lengths the keyword score reads. A store an
    /// earlier build left has none until a pass fills them: it answers no
    /// question yet.
    pub fn lengths_ready(&self) -> Result<bool> {
        score::there(&self.db)
    }

    /// Give every piece the length the keyword score reads, counted the way
    /// `embedder`'s questions drop filler. Nothing to do when they are so.
    pub(super) fn fit_lengths(&self, embedder: &str) -> Result<()> {
        score::fit(&self.db, embedder, unpack)?;
        score::forget(&self.lengths);
        Ok(())
    }

    fn open_files(dir: &Path) -> Result<Self> {
        let db = Connection::open(dir.join("parts.db"))?;
        db.busy_timeout(WRITE_WAIT)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-131072;",
        )?;
        db.execute_batch(TABLES)?;
        db.execute_batch(WORDS_TABLE)?;
        db.execute_batch(score::TABLE)?;
        let lengths = score::Cache::default();
        score::register(&db, lengths.clone())?;
        Ok(Self {
            db,
            vectors: VectorFile::open(dir, true)?,
            lengths,
        })
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO meta(key, value) VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    /// Whether the index answers: it was cut and embedded as `settings` asks,
    /// and every source is in its words. A piece still without its vector is
    /// found by its words.
    pub fn serves(&self, settings: &PartSettings) -> Result<bool> {
        Ok(
            self.meta("stamp")?.as_deref() == Some(settings.index_stamp(FORMAT).as_str())
                && (self.words_complete()? || self.vectors_complete()?)
                && self.lengths_ready()?,
        )
    }

    /// Whether a pass has read every source.
    pub fn words_complete(&self) -> Result<bool> {
        Ok(self.meta("words")?.as_deref() == Some("1"))
    }

    /// Whether a pass has given every piece its vector.
    pub fn vectors_complete(&self) -> Result<bool> {
        Ok(self.meta("complete")?.as_deref() == Some("1"))
    }

    pub fn pending_sources(&self) -> Result<usize> {
        Ok(self
            .meta(super::source_pace::PENDING)?
            .and_then(|s| s.parse().ok())
            .unwrap_or(0))
    }

    /// Until a pass has given every piece its vector, how many have one, in
    /// percent of the pieces by their numbers.
    pub fn vectors_share(&self) -> Result<Option<usize>> {
        if self.vectors_complete()? {
            return Ok(None);
        }
        let newest: i64 =
            self.db
                .query_row("SELECT coalesce(max(id), 0) FROM pieces", [], |r| r.get(0))?;
        if newest <= 0 {
            return Ok(None);
        }
        let done = self.embedded_to()?.clamp(0, newest);
        Ok(Some(usize::try_from(done * 100 / newest)?))
    }

    // ------------------------------------------------------------ writing

    /// The number of a conversation, filed under `project` from now on.
    pub fn conversation(&self, conversation_id: &str, project: &str) -> Result<i64> {
        Ok(self.db.query_row(
            "INSERT INTO convs(conversation_id, project) VALUES(?1, ?2)
             ON CONFLICT(conversation_id) DO UPDATE SET project=excluded.project RETURNING id",
            [conversation_id, project],
            |r| r.get(0),
        )?)
    }

    pub fn source_stamp(&self, path: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT stamp FROM sources WHERE path=?1", [path], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Every conversation the index holds, with its number and project.
    pub fn conversations(&self) -> Result<Vec<(i64, String, String)>> {
        let mut stmt = self
            .db
            .prepare("SELECT id, conversation_id, project FROM convs")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The texts of a conversation, each as [`same_text`] numbers it.
    pub(super) fn texts_of(&self, conv: i64) -> Result<std::collections::HashSet<i64>> {
        let sql = "SELECT DISTINCT same FROM bodies WHERE conv=?1";
        let mut stmt = self.db.prepare_cached(sql)?;
        let rows = stmt.query_map([conv], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Replace what `path` holds by the rows `read` hands over, in one
    /// transaction. Rows that did not change keep their pieces and vectors.
    pub fn write_source(
        &mut self,
        path: &str,
        stamp: &str,
        conv: i64,
        settings: &PartSettings,
        read: impl FnOnce(&mut dyn FnMut(PartRow) -> Result<()>) -> Result<()>,
    ) -> Result<Written> {
        self.write_rows(path, stamp, conv, settings, true, read)
    }

    /// The part rows of a conversation as they are stored, in order.
    pub(super) fn rows_of(&self, conv: i64) -> Result<Vec<PartRow>> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {BODY}, b.byte FROM bodies b WHERE b.conv=?1 ORDER BY b.seq, b.block"
        ))?;
        let mut rows = stmt.query([conv])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            let body = read_body(r, 0)?;
            out.push(PartRow {
                seq: u32::try_from(body.seq)?,
                block: u32::try_from(body.block)?,
                kind: body.kind,
                role: body.role,
                turn: body.turn,
                at: body.at,
                byte: r.get::<_, i64>(10)? as u64,
                text: body.text,
            });
        }
        Ok(out)
    }

    /// Whether the conversation was read from some source.
    pub(super) fn has_source(&self, conv: i64) -> Result<bool> {
        let sql = "SELECT EXISTS(SELECT 1 FROM sources WHERE conv=?1 AND stamp<>'')";
        let mut stmt = self.db.prepare_cached(sql)?;
        Ok(stmt.query_row([conv], |r| r.get(0))?)
    }

    /// Put everything written so far into the database file itself, on the disk.
    /// `false`: a search that began before held it up for `wait`.
    pub(super) fn settled(&self, wait: Duration) -> Result<bool> {
        self.db.busy_timeout(wait)?;
        let sql = "PRAGMA wal_checkpoint(FULL)";
        let busy = self.db.query_row(sql, [], |r| r.get::<_, i64>(0));
        self.db.busy_timeout(WRITE_WAIT)?;
        if busy? != 0 {
            return Ok(false);
        }
        // SQLite's own sync leaves the bytes in the drive's cache on a Mac; this
        // one empties the cache too.
        let file = self.db.path().context("an index in a file")?;
        std::fs::File::open(file)?.sync_all()?;
        Ok(true)
    }

    /// For tests: from now on there is no room for another page, or again there is.
    #[cfg(test)]
    pub(super) fn full(&self, yes: bool) {
        let pages: i64 = if yes {
            let count = self.db.query_row("PRAGMA page_count", [], |r| r.get(0));
            count.unwrap()
        } else {
            1 << 30
        };
        let sql = format!("PRAGMA max_page_count = {pages}");
        let _: i64 = self.db.query_row(&sql, [], |r| r.get(0)).unwrap();
    }

    /// [`Self::write_source`]. `twins`: leave out a message the transcript has
    /// twice; rows that were stored before are taken as they are.
    pub(super) fn write_rows(
        &mut self,
        path: &str,
        stamp: &str,
        conv: i64,
        settings: &PartSettings,
        twins: bool,
        read: impl FnOnce(&mut dyn FnMut(PartRow) -> Result<()>) -> Result<()>,
    ) -> Result<Written> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let source: i64 = tx.query_row(
            "INSERT INTO sources(path, conv, stamp) VALUES(?1, ?2, '')
             ON CONFLICT(path) DO UPDATE SET conv=excluded.conv RETURNING id",
            params![path, conv],
            |r| r.get(0),
        )?;
        let mut held: HashMap<(u32, u32), (i64, Vec<u8>)> = HashMap::new();
        {
            let mut stmt =
                tx.prepare_cached("SELECT seq, block, id, mark FROM bodies WHERE conv=?1")?;
            let mut rows = stmt.query([conv])?;
            while let Some(r) = rows.next()? {
                held.insert((r.get(0)?, r.get(1)?), (r.get(2)?, r.get(3)?));
            }
        }
        let mut done = Written::default();
        let before = held_pieces(&tx)?;
        let mut gone = Vec::new();
        let mut heads = Vec::new();
        let mut lengths = score::Changes::begin(&tx)?;
        // Codex writes one message twice, as an item and as an event.
        let mut twin: Option<(Kind, Role, i64, u32)> = None;
        read(&mut |row| {
            let same = same_text(&row.text);
            let is_twin = twins
                && row.kind == Kind::Text
                && twin
                    .replace((row.kind, row.role, same, row.seq))
                    .is_some_and(|(kind, role, text, seq)| {
                        (kind, role, text) == (row.kind, row.role, same) && seq != row.seq
                    });
            if is_twin {
                return Ok(());
            }
            let mark = mark(&row);
            if let Some((id, old)) = held.remove(&(row.seq, row.block)) {
                if old == mark {
                    done.kept += 1;
                    return Ok(());
                }
                remove_body(&tx, id, &mut gone, &mut lengths)?;
                done.removed += 1;
            }
            let ranges = cut::pieces(&row.text, settings.piece_chars, settings.overlap_chars);
            if ranges.is_empty() {
                return Ok(());
            }
            tx.prepare_cached(
                "INSERT INTO bodies(conv, seq, block, kind, role, turn, at, source, byte, mark, same, text)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )?
            .execute(params![
                conv,
                row.seq,
                row.block,
                row.kind as u8,
                row.role as u8,
                row.turn as u8,
                row.at,
                source,
                row.byte as i64,
                &mark[..],
                same,
                pack(&row.text)?
            ])?;
            let body = tx.last_insert_rowid();
            let head = Head::new(u32::try_from(conv)?, row.kind as u8);
            for (start, stop) in ranges {
                tx.prepare_cached("INSERT INTO pieces(body, start, stop) VALUES(?1, ?2, ?3)")?
                    .execute(params![body, start as i64, stop as i64])?;
                let id = tx.last_insert_rowid();
                tx.prepare_cached("INSERT INTO words(rowid, text) VALUES(?1, ?2)")?
                    .execute(params![id, words::indexed(&row.text[start..stop])])?;
                lengths.add(&tx, id, &row.text[start..stop])?;
                heads.push((id, head));
                done.pieces += 1;
            }
            done.added += 1;
            Ok(())
        })?;
        for (id, _) in held.into_values() {
            remove_body(&tx, id, &mut gone, &mut lengths)?;
            done.removed += 1;
        }
        lengths.write(&tx)?;
        tx.execute(
            "UPDATE sources SET stamp=?2 WHERE id=?1",
            params![source, stamp],
        )?;
        if let Some(before) = before {
            hold_pieces(&tx, before + done.pieces as i64 - gone.len() as i64)?;
        }
        self.vectors.describe(&heads)?;
        tx.commit()?;
        score::forget(&self.lengths);
        self.vectors.forget(&gone)?;
        Ok(done)
    }

    /// Take a conversation out of the index.
    pub fn forget_conversation(&mut self, conv: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut gone = Vec::new();
        let ids: Vec<i64> = tx
            .prepare_cached("SELECT id FROM bodies WHERE conv=?1")?
            .query_map([conv], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let before = held_pieces(&tx)?;
        let mut lengths = score::Changes::begin(&tx)?;
        for id in ids {
            remove_body(&tx, id, &mut gone, &mut lengths)?;
        }
        lengths.write(&tx)?;
        if let Some(before) = before {
            hold_pieces(&tx, before - gone.len() as i64)?;
        }
        tx.execute("DELETE FROM sources WHERE conv=?1", [conv])?;
        tx.execute("DELETE FROM convs WHERE id=?1", [conv])?;
        // Hidden first: a stop before the commit hides rows the next pass
        // deletes, a stop after it leaves nothing to show.
        self.vectors.forget(&gone)?;
        tx.commit()?;
        score::forget(&self.lengths);
        Ok(())
    }

    /// Every piece up to this id has its vector.
    pub fn embedded_to(&self) -> Result<i64> {
        Ok(self
            .meta("embedded_to")?
            .and_then(|v| v.parse().ok())
            .unwrap_or(0))
    }

    /// How many pieces wait for a vector.
    pub fn waiting(&self) -> Result<usize> {
        let count: i64 = self.db.query_row(
            "SELECT count(*) FROM pieces WHERE id>?1",
            [self.embedded_to()?],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(count)?)
    }

    /// The next pieces that wait for a vector, in id order.
    pub fn next_waiting(&self, after: i64, limit: usize) -> Result<Vec<Piece>> {
        self.pieces_where(
            "p.id>?1 ORDER BY p.id LIMIT ?2",
            params![after, limit as i64],
        )
    }

    /// A piece embedded before with exactly this text, if its part is known.
    pub fn embedded_twin(&self, piece: &Piece, upto: i64) -> Result<Option<i64>> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT p.id FROM bodies b JOIN pieces p ON p.body=b.id
                 WHERE b.same=?1 AND b.id<>?2 AND p.start=?3 AND p.stop=?4 AND p.id<=?5 LIMIT 1",
            )?
            .query_row(
                params![
                    piece.body.same,
                    piece.body.id,
                    piece.start as i64,
                    piece.stop as i64,
                    upto
                ],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// Merge the keyword index into one tree. Worth it after a large build.
    pub fn optimize(&self) -> Result<()> {
        self.db
            .execute("INSERT INTO words(words) VALUES('optimize')", [])?;
        self.db
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;")?;
        Ok(())
    }

    // ------------------------------------------------------------ reading

    fn pieces_where(&self, filter: &str, values: impl rusqlite::Params) -> Result<Vec<Piece>> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT p.id, p.start, p.stop, {BODY} FROM pieces p JOIN bodies b ON b.id=p.body WHERE {filter}"
        ))?;
        let mut rows = stmt.query(values)?;
        let mut out: Vec<Piece> = Vec::new();
        while let Some(r) = rows.next()? {
            let body: i64 = r.get(3)?;
            // Pieces of one part follow each other: read its text once.
            let body = match out.last().filter(|last| last.body.id == body) {
                Some(last) => std::sync::Arc::clone(&last.body),
                None => std::sync::Arc::new(read_body(r, 3)?),
            };
            out.push(Piece {
                id: r.get(0)?,
                start: usize::try_from(r.get::<_, i64>(1)?)?,
                stop: usize::try_from(r.get::<_, i64>(2)?)?,
                body,
            });
        }
        Ok(out)
    }

    /// The pieces of `ids` that still exist, by id.
    pub fn pieces(&self, ids: &[i64]) -> Result<HashMap<i64, Piece>> {
        let wanted = serde_json::to_string(ids)?;
        Ok(self
            .pieces_where(
                "p.id IN (SELECT value FROM json_each(?1)) ORDER BY p.body",
                [wanted],
            )?
            .into_iter()
            .map(|piece| (piece.id, piece))
            .collect())
    }

    /// Walk every piece that matches an FTS5 query, with its score (higher is
    /// better), in no order.
    pub fn matches(&self, query: &str, mut take: impl FnMut(i64, f32)) -> Result<()> {
        score::load(&self.db, &self.lengths)?;
        let mut stmt = self
            .db
            .prepare_cached("SELECT rowid, partscore(words) FROM words WHERE words MATCH ?1")?;
        let mut rows = stmt.query([query])?;
        while let Some(r) = rows.next()? {
            take(r.get(0)?, r.get::<_, f64>(1)? as f32);
        }
        Ok(())
    }

    /// Conversation id and project of a conversation number.
    pub fn conversation_of(&self, conv: i64) -> Result<Option<(String, String)>> {
        Ok(self
            .db
            .prepare_cached("SELECT conversation_id, project FROM convs WHERE id=?1")?
            .query_row([conv], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    /// The nearest message of a turn kind at or before, or after, `seq`.
    pub fn turn_near(&self, conv: i64, turn: Turn, side: Side, seq: i64) -> Result<Option<i64>> {
        let sql = match side {
            Side::UpTo => {
                "SELECT max(seq) FROM bodies INDEXED BY bodies_turn WHERE turn>0 AND conv=?1 AND turn=?2 AND seq<=?3"
            }
            Side::After => {
                "SELECT min(seq) FROM bodies INDEXED BY bodies_turn WHERE turn>0 AND conv=?1 AND turn=?2 AND seq>?3"
            }
        };
        Ok(self
            .db
            .prepare_cached(sql)?
            .query_row(params![conv, turn as u8, seq], |r| r.get(0))?)
    }

    /// The spoken parts of one message, in order.
    pub fn spoken(&self, conv: i64, seq: i64) -> Result<Vec<Body>> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {BODY} FROM bodies b WHERE b.conv=?1 AND b.seq=?2 AND b.turn>0 ORDER BY b.block"
        ))?;
        let mut rows = stmt.query([conv, seq])?;
        let mut out = Vec::new();
        while let Some(r) = rows.next()? {
            out.push(read_body(r, 0)?);
        }
        Ok(out)
    }

    /// All the saved parts of the named message and the surrounding messages.
    pub(crate) fn message_range(&self, conv: i64, seq: i64, around: i64) -> Result<Vec<Body>> {
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {BODY} FROM bodies b WHERE b.conv=?1 AND b.seq BETWEEN ?2 AND ?3
             ORDER BY b.seq, b.block"
        ))?;
        let mut rows = stmt.query(params![
            conv,
            seq.saturating_sub(around),
            seq.saturating_add(around)
        ])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(read_body(row, 0)?);
        }
        Ok(out)
    }

    /// Where a piece comes from: transcript, line, message, block and range.
    pub fn place_of(&self, piece: i64) -> Result<serde_json::Value> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT s.path, b.byte, b.seq, b.block, p.start, p.stop, b.kind
                 FROM pieces p JOIN bodies b ON b.id=p.body JOIN sources s ON s.id=b.source
                 WHERE p.id=?1",
            )?
            .query_row([piece], |r| {
                Ok(serde_json::json!({
                    "path": r.get::<_, String>(0)?,
                    "byte": r.get::<_, i64>(1)?,
                    "seq": r.get::<_, i64>(2)?,
                    "block": r.get::<_, i64>(3)?,
                    "start": r.get::<_, i64>(4)?,
                    "stop": r.get::<_, i64>(5)?,
                    "kind": Kind::from_u8(r.get(6)?).label(),
                }))
            })?)
    }

    /// Conversations, pieces, and pieces that wait for a vector, without going
    /// through all pieces.
    pub(super) fn reach(&self) -> Result<(usize, usize, usize)> {
        let count = |sql: &str| -> Result<i64> { Ok(self.db.query_row(sql, [], |r| r.get(0))?) };
        let pieces = match held_pieces(&self.db)? {
            Some(held) => held,
            None => count("SELECT count(*) FROM pieces")?,
        };
        let conversations = count("SELECT count(*) FROM convs")?;
        let of = usize::try_from;
        Ok((of(conversations)?, of(pieces)?, self.waiting()?))
    }

    /// For tests: the kept number of pieces.
    #[cfg(test)]
    pub(super) fn kept_pieces(&self) -> Option<i64> {
        held_pieces(&self.db).unwrap()
    }

    /// The stamp of every source by its path.
    pub(super) fn stamps(&self) -> Result<HashMap<String, String>> {
        let mut stmt = self.db.prepare("SELECT path, stamp FROM sources")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn counts(&self) -> Result<serde_json::Value> {
        let one = |sql: &str| -> Result<i64> { Ok(self.db.query_row(sql, [], |r| r.get(0))?) };
        Ok(serde_json::json!({
            "conversations": one("SELECT count(*) FROM convs")?,
            "sources": one("SELECT count(*) FROM sources")?,
            "parts": one("SELECT count(*) FROM bodies")?,
            "pieces": one("SELECT count(*) FROM pieces")?,
            "waiting": self.waiting()?,
            "complete": self.vectors_complete()? && self.pending_sources()? == 0,
        }))
    }
}

/// The key of the number of pieces, kept so that no pass counts millions of them. Its
/// value is the number and the newest piece's id: an older version writes pieces
/// without it, and then the id is another one.
const PIECES: &str = "pieces_held";

const NEWEST_PIECE: &str = "SELECT coalesce(max(id), 0) FROM pieces";

/// The kept number of pieces. `None`: there is none, or it is not of these pieces.
fn held_pieces(db: &Connection) -> Result<Option<i64>> {
    let held: Option<String> = db
        .prepare_cached("SELECT value FROM meta WHERE key=?1")?
        .query_row([PIECES], |r| r.get(0))
        .optional()?;
    let newest: i64 = db
        .prepare_cached(NEWEST_PIECE)?
        .query_row([], |r| r.get(0))?;
    Ok(held.and_then(|held| {
        let (count, at) = held.split_once(' ')?;
        (at.parse() == Ok(newest)).then(|| count.parse().ok())?
    }))
}

fn hold_pieces(db: &Connection, count: i64) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO meta(key, value)
         VALUES(?1, ?2 || ' ' || (SELECT coalesce(max(id), 0) FROM pieces))
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
    )?
    .execute(params![PIECES, count])?;
    Ok(())
}

/// Which side of a message to look on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    UpTo,
    After,
}

fn remove_body(
    tx: &Transaction<'_>,
    id: i64,
    gone: &mut Vec<i64>,
    lengths: &mut score::Changes,
) -> Result<()> {
    let pieces: Vec<i64> = tx
        .prepare_cached("SELECT id FROM pieces WHERE body=?1")?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for piece in &pieces {
        tx.prepare_cached("DELETE FROM words WHERE rowid=?1")?
            .execute([piece])?;
        lengths.remove(tx, *piece)?;
    }
    tx.prepare_cached("DELETE FROM pieces WHERE body=?1")?
        .execute([id])?;
    tx.prepare_cached("DELETE FROM bodies WHERE id=?1")?
        .execute([id])?;
    gone.extend(pieces);
    Ok(())
}
