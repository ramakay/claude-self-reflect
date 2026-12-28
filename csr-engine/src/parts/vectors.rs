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

#[cfg(test)]
mod tests {
    use super::*;

    /// A direction that differs for every seed.
    fn direction(seed: u64) -> Vec<f32> {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut out: Vec<f32> = (0..DIMS)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % 2001) as f32 / 1000.0 - 1.0
            })
            .collect();
        crate::embeddings::onnx_embed::l2_normalize(&mut out);
        out
    }

    fn filled(dir: &Path, rows: usize) -> (VectorFile, Vec<Vec<f32>>) {
        let file = VectorFile::open(dir, true).unwrap();
        let vectors: Vec<Vec<f32>> = (0..rows).map(|i| direction(i as u64 + 1)).collect();
        let heads: Vec<(i64, Head)> = (0..rows)
            .map(|i| (i as i64 + 1, Head::new(i as u32 % 7, 1 + (i % 2) as u8)))
            .collect();
        file.describe(&heads).unwrap();
        let written: Vec<(i64, &[f32])> = vectors
            .iter()
            .enumerate()
            .map(|(i, v)| (i as i64 + 1, v.as_slice()))
            .collect();
        file.embed(&written).unwrap();
        (file, vectors)
    }

    #[test]
    fn a_scan_agrees_with_full_numbers_and_with_any_thread_count() {
        let dir = tempfile::tempdir().unwrap();
        let (file, vectors) = filled(dir.path(), 6_000);
        let question = direction(99_999);
        let mut truth: Vec<(f32, i64)> = vectors
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let dot = v.iter().zip(&question).map(|(a, b)| a * b).sum();
                (dot, i as i64 + 1)
            })
            .collect();
        truth.sort_by(|a, b| b.0.total_cmp(&a.0));
        let heads = file.heads().unwrap();
        let one = file
            .nearest(&heads, std::slice::from_ref(&question), 30, 1, 1, |_| {
                Some(0)
            })
            .unwrap();
        let four = file
            .nearest(&heads, &[question], 30, 1, 4, |_| Some(0))
            .unwrap();
        assert_eq!(one, four);
        let found: Vec<i64> = one[0][0].iter().map(|row| row.id).collect();
        let kept = truth[..30].iter().filter(|(_, id)| found.contains(id));
        assert!(kept.count() >= 29, "8 bits may swap only the last places");
        assert!((one[0][0][0].score - truth[0].0).abs() < 0.003);
    }

    #[test]
    fn lanes_filters_and_deletes_hold() {
        let dir = tempfile::tempdir().unwrap();
        let (file, vectors) = filled(dir.path(), 400);
        file.forget(&[41]).unwrap();
        let heads = file.heads().unwrap();
        assert!(heads.get(41).is_none() && heads.get(0).is_none() && heads.get(401).is_none());
        let ask = [vectors[40].clone(), vectors[8].clone()];
        let found = file
            .nearest(&heads, &ask, 5, 2, 2, |head| {
                (head.conv == 1).then_some(usize::from(head.kind) - 1)
            })
            .unwrap();
        for row in found.iter().flatten().flatten() {
            assert_eq!(heads.get(row.id).unwrap().conv, 1);
            assert_ne!(row.id, 41);
        }
        // Row 9 is index 8: conversation 1, first kind, and its own nearest.
        assert_eq!(found[1][0][0].id, 9);
        assert!(found[1][0][0].score > 0.999);
        assert!(found[1][1].iter().all(|row| row.id % 2 == 0));
    }

    #[test]
    fn a_piece_without_a_vector_is_known_but_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let (file, vectors) = filled(dir.path(), 10);
        file.describe(&[(11, Head::new(3, 1)), (12, Head::new(3, 1))])
            .unwrap();
        let ids = |file: &VectorFile| -> Vec<i64> {
            let heads = file.heads().unwrap();
            assert!(heads.get(12).is_some());
            file.nearest(&heads, &[vectors[4].clone()], 20, 1, 1, |_| Some(0))
                .unwrap()[0][0]
                .iter()
                .map(|row| row.id)
                .collect()
        };
        assert_eq!(ids(&file).len(), 10);
        file.copy(5, 12).unwrap();
        assert_eq!(ids(&file)[..2], [5, 12], "equal scores keep the lower id");
    }

    #[test]
    fn a_vector_that_is_not_a_vector_is_refused() {
        assert!(record(&[0.5; 3]).is_err());
        assert!(record(&[f32::INFINITY; DIMS]).is_err());
        assert!(Asked::new(&[0.0; DIMS]).is_err());
    }
}
