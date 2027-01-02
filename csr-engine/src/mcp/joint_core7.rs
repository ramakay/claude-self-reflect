//! Development-only joint passage and thread ranking kernel.
//! Inputs are standardized features. No raw transcripts, model calls or I/O.
//! The caller must have applied provenance, validity, permissions and scope.
use std::collections::{HashMap, HashSet};

pub struct Candidate<'a> {
    pub thread: usize,
    pub features: &'a [f64],
    pub may_promote: bool,
    pub literal: bool,
}

/// Keep the first two displayed passages plus all protected literal matches.
/// Rank the remainder using the sum of evidence within each thread. The
/// original display page must be first in rows, in order. Return row indices.
pub fn select(rows: &[Candidate<'_>], weights: &[f64], limit: usize) -> Option<Vec<usize>> {
    if weights.is_empty()
        || rows.len() < limit
        || limit == 0
        || !weights.iter().all(|v| v.is_finite())
    {
        return None;
    }
    let mut chosen = Vec::with_capacity(limit);
    let mut seen = HashSet::new();
    for (i, r) in rows.iter().take(limit).enumerate() {
        if !seen.insert(r.thread) {
            return None;
        }
        if i < 2 || r.literal {
            chosen.push(i);
        }
    }
    if chosen.len() == limit {
        return Some(chosen);
    }
    seen.clear();
    seen.extend(chosen.iter().map(|&i| rows[i].thread));
    let mut maxima = HashMap::<usize, f64>::new();
    let mut scores = Vec::with_capacity(rows.len());
    for row in rows {
        if row.features.len() != weights.len() {
            return None;
        }
        let score = weights
            .iter()
            .zip(row.features)
            .map(|(a, b)| a * b)
            .sum::<f64>();
        if !score.is_finite() {
            return None;
        }
        let top = maxima.entry(row.thread).or_insert(score);
        *top = top.max(score);
        scores.push(score);
    }
    // Two passes avoid overflow and keep ties in original candidate order.
    let mut mass = HashMap::new();
    for (row, &x) in rows.iter().zip(&scores) {
        *mass.entry(row.thread).or_insert(0.) += (x - maxima[&row.thread]).exp();
    }
    let mut order = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if i >= limit && !r.may_promote {
            continue;
        }
        let value = scores[i] + mass[&r.thread].ln();
        if !value.is_finite() {
            return None;
        }
        order.push((i, value));
    }
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (i, _) in order {
        if seen.insert(rows[i].thread) {
            chosen.push(i);
        }
        if chosen.len() == limit {
            return Some(chosen);
        }
    }
    None
}
