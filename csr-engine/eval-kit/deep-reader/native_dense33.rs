//! Native scoped MiniLM dot-product ranks. No models, storage, or transport.

use std::cmp::Ordering;
use std::fmt;

pub const DENSE_DIM: usize = 384;
pub const MAX_DENSE_ROWS: usize = 1_000_000;
const MAX_QUERIES: usize = 4;
const DENSE_LIMIT: usize = 200;
const UNIT_NORM_SQUARED_TOLERANCE: f32 = 0.001;

/// Handles are row offsets into the caller's unique, authorized corpus ordering.
/// `dense_ranks` aligns with available query vectors; `semantic` is the complete
/// eligible ordering by the arithmetic mean of their dot products.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DenseRanks {
    pub dense_ranks: Vec<Vec<usize>>,
    pub semantic: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenseError {
    TooManyRows,
    InvalidRowShape,
    InvalidQueryShape,
    InvalidRowVector(usize),
    InvalidQueryVector(usize),
}

impl fmt::Display for DenseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyRows => write!(f, "scoped dense row count exceeds {MAX_DENSE_ROWS}"),
            Self::InvalidRowShape => write!(
                f,
                "row vectors and eligibility must align at dimension {DENSE_DIM}"
            ),
            Self::InvalidQueryShape => write!(
                f,
                "expected one to four {DENSE_DIM}-dimensional query vectors"
            ),
            Self::InvalidRowVector(row) => {
                write!(f, "scoped row vector {row} must be finite and unit length")
            }
            Self::InvalidQueryVector(row) => {
                write!(f, "query vector {row} must be finite and unit length")
            }
        }
    }
}

impl std::error::Error for DenseError {}

// Fixed-width independent accumulators reduce dependency chains during the
// dot product. 384 is divisible by 8; shape validation precedes every call.
#[inline]
fn dot384(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0.0f32; 8];
    for (a, b) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for lane in 0..8 {
            lanes[lane] = a[lane].mul_add(b[lane], lanes[lane]);
        }
    }
    let left = (lanes[0] + lanes[1]) + (lanes[2] + lanes[3]);
    let right = (lanes[4] + lanes[5]) + (lanes[6] + lanes[7]);
    left + right
}

fn unit_vector(vector: &[f32]) -> bool {
    let norm = dot384(vector, vector);
    norm.is_finite() && (norm - 1.0).abs() <= UNIT_NORM_SQUARED_TOLERANCE
}

struct ScoredRow {
    handle: usize,
    scores: [f32; MAX_QUERIES],
    mean: f32,
}

fn descending(a: f32, b: f32, a_handle: usize, b_handle: usize) -> Ordering {
    // Finite, unit-length inputs make these dot products finite. The explicit
    // numeric comparison makes signed zeros tie and the row handle breaks ties.
    b.partial_cmp(&a)
        .expect("finite dot products")
        .then_with(|| a_handle.cmp(&b_handle))
}

/// Rank authorized row-major 384d unit `f32` vectors for one to four available
/// query embeddings. The caller must align every row with the same scoped
/// order as DeepReader and independently authorize/scrub its records and queries.
/// Ineligible rows never enter a ranking or its vector-content validation; the
/// complete row matrix shape is still checked. Positional handles are unique by
/// construction. No partial result is returned for malformed participating vectors.
pub fn rank_dense(
    row_vectors: &[f32],
    eligible: &[bool],
    query_vectors: &[f32],
) -> Result<DenseRanks, DenseError> {
    if eligible.len() > MAX_DENSE_ROWS {
        return Err(DenseError::TooManyRows);
    }
    if eligible.len().checked_mul(DENSE_DIM) != Some(row_vectors.len()) {
        return Err(DenseError::InvalidRowShape);
    }
    if query_vectors.is_empty()
        || query_vectors.len() > MAX_QUERIES * DENSE_DIM
        || query_vectors.len() % DENSE_DIM != 0
    {
        return Err(DenseError::InvalidQueryShape);
    }
    let queries: Vec<_> = query_vectors.chunks_exact(DENSE_DIM).collect();
    for (index, query) in queries.iter().enumerate() {
        if !unit_vector(query) {
            return Err(DenseError::InvalidQueryVector(index));
        }
    }

    let mut scored = Vec::with_capacity(eligible.iter().filter(|&&yes| yes).count());
    for (handle, row) in row_vectors.chunks_exact(DENSE_DIM).enumerate() {
        if !eligible[handle] {
            continue;
        }
        if !unit_vector(row) {
            return Err(DenseError::InvalidRowVector(handle));
        }
        let mut scores = [0.0; MAX_QUERIES];
        for (query, &vector) in queries.iter().enumerate() {
            scores[query] = dot384(row, vector);
        }
        let mean = scores[..queries.len()].iter().copied().sum::<f32>() / queries.len() as f32;
        scored.push(ScoredRow {
            handle,
            scores,
            mean,
        });
    }

    let mut dense_ranks = Vec::with_capacity(queries.len());
    let mut order: Vec<usize> = (0..scored.len()).collect();
    for query in 0..queries.len() {
        order.clear();
        order.extend(0..scored.len());
        let compare = |&a: &usize, &b: &usize| {
            descending(
                scored[a].scores[query],
                scored[b].scores[query],
                scored[a].handle,
                scored[b].handle,
            )
        };
        if order.len() > DENSE_LIMIT {
            order.select_nth_unstable_by(DENSE_LIMIT, compare);
            order.truncate(DENSE_LIMIT);
        }
        order.sort_unstable_by(compare);
        dense_ranks.push(order.iter().map(|&index| scored[index].handle).collect());
    }
    order.clear();
    order.extend(0..scored.len());
    order.sort_unstable_by(|&a, &b| {
        descending(
            scored[a].mean,
            scored[b].mean,
            scored[a].handle,
            scored[b].handle,
        )
    });
    let semantic = order
        .into_iter()
        .map(|index| scored[index].handle)
        .collect();
    Ok(DenseRanks {
        dense_ranks,
        semantic,
    })
}

#[cfg(test)]
#[path = "native_dense33_tests.rs"]
mod tests;
