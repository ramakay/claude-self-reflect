//! Exact cosine scoring of the mutable generation delta. Cache row norms on
//! mutation and keep only potentially winning hits as the scan progresses.

use super::{GenServe, SearchResult, GEN_DIMS};
use std::collections::HashSet;

pub(super) fn norm_squared(vector: &[f32]) -> f64 {
    // The same products and precision as anndists' DistCosine.
    vector.iter().map(|v| (v * v) as f64).sum()
}

fn dot(a: &[f32], b: &[f32]) -> f64 {
    // Each product rounds to f32 before being accumulated in f64, as in
    // DistCosine. Independent lanes allow vectorization of the exact scan.
    let mut sums = [0.0f64; 8];
    let (a, a_tail) = a.as_chunks::<8>();
    let (b, b_tail) = b.as_chunks::<8>();
    for (a, b) in a.iter().zip(b) {
        for (sum, (a, b)) in sums.iter_mut().zip(a.iter().zip(b)) {
            *sum += (a * b) as f64;
        }
    }
    sums.into_iter().sum::<f64>()
        + a_tail
            .iter()
            .zip(b_tail)
            .map(|(a, b)| (a * b) as f64)
            .sum::<f64>()
}

fn score(vector: &[f32], query: &[f32], row_norm: f64, query_norm: f64) -> f32 {
    if row_norm > 0.0 && query_norm > 0.0 {
        let distance = 1.0 - dot(vector, query) / (row_norm * query_norm).sqrt();
        assert!(distance >= -0.00002);
        1.0 - distance.max(0.0) as f32
    } else {
        // Match DistCosine's zero-norm behavior.
        1.0
    }
}

fn trim(results: &mut Vec<SearchResult>, limit: usize) -> Option<f32> {
    // Stable ties retain the generation's hits and earlier delta rows first.
    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    results.truncate(limit);
    (results.len() == limit).then(|| results[limit - 1].score)
}

pub(super) fn merge(
    serve: &GenServe,
    query: &[f32],
    limit: usize,
    min_score: f32,
    allowed: Option<&HashSet<String>>,
    mut results: Vec<SearchResult>,
) -> Vec<SearchResult> {
    let query_norm = norm_squared(query);
    let mut cutoff = trim(&mut results, limit);
    for (row, id) in serve.delta_ids.iter().enumerate() {
        if allowed.is_some_and(|ids| !ids.contains(id)) {
            continue;
        }
        let vector = &serve.delta_vecs[row * GEN_DIMS..(row + 1) * GEN_DIMS];
        let score = score(vector, query, serve.delta_norms[row], query_norm);
        if score >= min_score && cutoff.is_none_or(|worst| score > worst) {
            results.push(SearchResult {
                id: id.clone(),
                score,
            });
            if results.len() >= limit.saturating_mul(2) {
                cutoff = trim(&mut results, limit);
            }
        }
    }
    trim(&mut results, limit);
    results
}
