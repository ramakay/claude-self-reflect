//! The vectors of the pieces, one fixed record per piece id, read whole.
//!
//! There is no graph. A scan is exact, so any filter (kind of part, project) is
//! free, a delete is one byte and nothing has to be rebuilt. `heads` says what
//! each record is; `vectors` holds 384 numbers in 8 bits after their length.
//! A record becomes visible when its head says so, and heads are written after
//! the vectors, so a stop in between leaves an unused record, never a wrong one.

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;

use anyhow::{ensure, Context, Result};

pub const DIMS: usize = 384;
const HEAD: usize = 8;
const RECORD: usize = 4 + DIMS;
/// Records one thread reads at a time: about one megabyte.
const BLOCK: usize = 2_700;
const LIVE: u8 = 1;
const EMBEDDED: u8 = 2;

/// What a record is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Head {
    pub conv: u32,
    pub kind: u8,
    flags: u8,
}

impl Head {
    pub fn new(conv: u32, kind: u8) -> Self {
        Self {
            conv,
            kind,
            flags: LIVE,
        }
    }

    pub fn is_live(self) -> bool {
        self.flags & LIVE != 0
    }

    pub fn is_embedded(self) -> bool {
        self.flags & (LIVE | EMBEDDED) == LIVE | EMBEDDED
    }

    fn read(bytes: &[u8]) -> Self {
        Self {
            conv: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
            kind: bytes[4],
            flags: bytes[5],
        }
    }

    fn bytes(self) -> [u8; HEAD] {
        let conv = self.conv.to_le_bytes();
        [
            conv[0], conv[1], conv[2], conv[3], self.kind, self.flags, 0, 0,
        ]
    }
}

/// Every head, read in one go. Its place is the piece id.
pub struct Heads(Vec<u8>);

impl Heads {
    /// The head of piece `id`, unless it is deleted or was never written.
    pub fn get(&self, id: i64) -> Option<Head> {
        let at = usize::try_from(id).ok()?.checked_mul(HEAD)?;
        let head = Head::read(self.0.get(at..at + HEAD)?);
        head.is_live().then_some(head)
    }

    fn len(&self) -> usize {
        self.0.len() / HEAD
    }
}

/// One found piece. A higher score is nearer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Near {
    pub id: i64,
    pub score: f32,
}

/// The best `depth` rows seen, best first; equal scores keep the lower id.
pub(super) struct Best {
    depth: usize,
    rows: Vec<Near>,
}

impl Best {
    pub(super) fn new(depth: usize) -> Self {
        Self {
            depth,
            rows: Vec::with_capacity(depth + 1),
        }
    }

    pub(super) fn offer(&mut self, row: Near) {
        let before = |a: &Near, b: &Near| {
            a.score.total_cmp(&b.score).is_gt() || (a.score == b.score && a.id < b.id)
        };
        if self.depth == 0
            || (self.rows.len() == self.depth && !before(&row, &self.rows[self.depth - 1]))
        {
            return;
        }
        let at = self.rows.partition_point(|held| before(held, &row));
        self.rows.insert(at, row);
        self.rows.truncate(self.depth);
    }

    pub(super) fn into_rows(self) -> Vec<Near> {
        self.rows
    }
}

pub struct VectorFile {
    heads: File,
    vectors: File,
}

/// `vector` in 8 bits, after the inverse of the length those 8 bits have.
fn record(vector: &[f32]) -> Result<[u8; RECORD]> {
    ensure!(vector.len() == DIMS, "a vector of {} numbers", vector.len());
    let peak = vector.iter().fold(0f32, |peak, x| peak.max(x.abs()));
    ensure!(peak.is_finite(), "a vector that is not finite");
    let mut out = [0u8; RECORD];
    if peak == 0.0 {
        return Ok(out);
    }
    let mut square = 0i32;
    for (slot, x) in out[4..].iter_mut().zip(vector) {
        let short = (x / peak * 127.0).round() as i8;
        square += i32::from(short) * i32::from(short);
        *slot = short as u8;
    }
    out[..4].copy_from_slice(&(1.0 / (square as f32).sqrt()).to_le_bytes());
    Ok(out)
}

/// A question's vector in whole numbers small enough that 384 products fit.
struct Asked {
    values: [i16; DIMS],
    inverse: f32,
}

impl Asked {
    fn new(vector: &[f32]) -> Result<Self> {
        ensure!(vector.len() == DIMS, "a vector of {} numbers", vector.len());
        let peak = vector.iter().fold(0f32, |peak, x| peak.max(x.abs()));
        ensure!(peak.is_finite() && peak > 0.0, "an empty question vector");
        let mut values = [0i16; DIMS];
        let mut square = 0f64;
        for (slot, x) in values.iter_mut().zip(vector) {
            *slot = (x / peak * 8191.0).round() as i16;
            square += f64::from(*slot) * f64::from(*slot);
        }
        Ok(Self {
            values,
            inverse: (1.0 / square.sqrt()) as f32,
        })
    }

    fn score(&self, record: &[u8]) -> f32 {
        let inverse = f32::from_le_bytes([record[0], record[1], record[2], record[3]]);
        let dot: i32 = self
            .values
            .iter()
            .zip(&record[4..RECORD])
            .map(|(a, b)| i32::from(*a) * i32::from(*b as i8))
            .sum();
        dot as f32 * self.inverse * inverse
    }
}

fn read_up_to(file: &File, out: &mut Vec<u8>, at: u64, len: usize) -> Result<()> {
    out.resize(len, 0);
    let mut held = 0;
    while held < len {
        match file.read_at(&mut out[held..], at + held as u64)? {
            0 => break,
            n => held += n,
        }
    }
    out.truncate(held);
    Ok(())
}

impl VectorFile {
    pub fn open(dir: &Path, write: bool) -> Result<Self> {
        let file = |name: &str| {
            let path = dir.join(name);
            OpenOptions::new()
                .read(true)
                .write(write)
                .create(write)
                .truncate(false)
                .open(&path)
                .with_context(|| format!("open {}", path.display()))
        };
        Ok(Self {
            heads: file("heads.bin")?,
            vectors: file("vectors.bin")?,
        })
    }

    pub fn heads(&self) -> Result<Heads> {
        let len = usize::try_from(self.heads.metadata()?.len())? / HEAD * HEAD;
        let mut bytes = Vec::new();
        read_up_to(&self.heads, &mut bytes, 0, len)?;
        Ok(Heads(bytes))
    }

    /// Say what the pieces are. They have no vector yet.
    pub fn describe(&self, rows: &[(i64, Head)]) -> Result<()> {
        for run in rows.chunk_by(|a, b| a.0 + 1 == b.0) {
            let bytes: Vec<u8> = run.iter().flat_map(|(_, head)| head.bytes()).collect();
            self.heads
                .write_all_at(&bytes, u64::try_from(run[0].0)? * HEAD as u64)?;
        }
        Ok(())
    }

    /// Take pieces out of every later search.
    pub fn forget(&self, ids: &[i64]) -> Result<()> {
        for &id in ids {
            self.heads
                .write_all_at(&[0; HEAD], u64::try_from(id)? * HEAD as u64)?;
        }
        Ok(())
    }

    /// Store vectors, make sure they are on the disk, then show them. A piece
    /// that was deleted meanwhile stays deleted.
    pub fn embed(&self, rows: &[(i64, &[f32])]) -> Result<()> {
        for run in rows.chunk_by(|a, b| a.0 + 1 == b.0) {
            let mut bytes = Vec::with_capacity(run.len() * RECORD);
            for (_, vector) in run {
                bytes.extend_from_slice(&record(vector)?);
            }
            self.vectors
                .write_all_at(&bytes, u64::try_from(run[0].0)? * RECORD as u64)?;
        }
        self.vectors.sync_data()?;
        for (id, _) in rows {
            let at = u64::try_from(*id)? * HEAD as u64;
            let mut bytes = [0u8; HEAD];
            self.heads.read_exact_at(&mut bytes, at)?;
            let mut head = Head::read(&bytes);
            if head.is_live() {
                head.flags |= EMBEDDED;
                self.heads.write_all_at(&head.bytes(), at)?;
            }
        }
        Ok(())
    }

    /// The stored bytes of one vector, to give to another piece of equal text.
    pub fn copy(&self, from: i64, to: i64) -> Result<()> {
        let mut bytes = [0u8; RECORD];
        self.vectors
            .read_exact_at(&mut bytes, u64::try_from(from)? * RECORD as u64)?;
        self.vectors
            .write_all_at(&bytes, u64::try_from(to)? * RECORD as u64)?;
        let at = u64::try_from(to)? * HEAD as u64;
        let mut bytes = [0u8; HEAD];
        self.heads.read_exact_at(&mut bytes, at)?;
        let mut head = Head::read(&bytes);
        if head.is_live() {
            head.flags |= EMBEDDED;
            self.heads.write_all_at(&head.bytes(), at)?;
        }
        Ok(())
    }

    pub fn sync(&self) -> Result<()> {
        self.vectors.sync_data()?;
        self.heads.sync_data()?;
        Ok(())
    }

    /// For each question and each lane the nearest `depth` pieces. `lane` puts
    /// a head in a lane below `lanes`, or leaves it out.
    pub fn nearest(
        &self,
        heads: &Heads,
        questions: &[Vec<f32>],
        depth: usize,
        lanes: usize,
        threads: usize,
        lane: impl Fn(Head) -> Option<usize> + Sync,
    ) -> Result<Vec<Vec<Vec<Near>>>> {
        let asked = questions
            .iter()
            .map(|vector| Asked::new(vector))
            .collect::<Result<Vec<_>>>()?;
        let empty = || -> Vec<Vec<Best>> {
            let row = || (0..lanes).map(|_| Best::new(depth)).collect();
            (0..asked.len()).map(|_| row()).collect()
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        let blocks = heads.len().div_ceil(BLOCK);
        let work = || -> Result<Vec<Vec<Best>>> {
            let mut best = empty();
            let mut bytes = Vec::new();
            loop {
                let block = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if block >= blocks {
                    return Ok(best);
                }
                let first = block * BLOCK;
                let last = (first + BLOCK).min(heads.len());
                let lane_of = |id: usize| {
                    let head = Head::read(&heads.0[id * HEAD..(id + 1) * HEAD]);
                    head.is_embedded().then(|| lane(head)).flatten()
                };
                // A block that holds nothing asked for is not read.
                let Some(from) = (first..last).find(|&id| lane_of(id).is_some()) else {
                    continue;
                };
                read_up_to(
                    &self.vectors,
                    &mut bytes,
                    (from * RECORD) as u64,
                    (last - from) * RECORD,
                )?;
                for (id, record) in (from..last).zip(bytes.as_chunks::<RECORD>().0) {
                    let Some(at) = lane_of(id) else { continue };
                    for (question, rows) in asked.iter().zip(&mut best) {
                        rows[at].offer(Near {
                            id: id as i64,
                            score: question.score(record),
                        });
                    }
                }
            }
        };
        let parts = std::thread::scope(|scope| {
            let running: Vec<_> = (1..threads.max(1)).map(|_| scope.spawn(work)).collect();
            let mut parts = vec![work()];
            parts.extend(running.into_iter().map(|thread| {
                thread
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("a vector scan stopped")))
            }));
            parts
        });
        let mut merged = empty();
        for part in parts {
            for (rows, found) in merged.iter_mut().zip(part?) {
                for (best, lane) in rows.iter_mut().zip(found) {
                    lane.into_rows().into_iter().for_each(|row| best.offer(row));
                }
            }
        }
        Ok(merged
            .into_iter()
            .map(|rows| rows.into_iter().map(Best::into_rows).collect())
            .collect())
    }
}
