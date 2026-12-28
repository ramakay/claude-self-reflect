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
#[cfg(test)]
mod tests {
    use super::*;
    fn row(t: usize, x: &[f64]) -> Candidate<'_> {
        Candidate {
            thread: t,
            features: x,
            may_promote: true,
            literal: false,
        }
    }
    #[test]
    fn pins_originals_and_preserves_quotes() {
        let mut rows = [
            row(0, &[-4.]),
            row(1, &[-3.]),
            row(2, &[-2.]),
            row(3, &[-1.]),
            row(4, &[5.]),
            row(4, &[6.]),
        ];
        rows[2].literal = true;
        assert_eq!(select(&rows, &[1.], 4), Some(vec![0, 1, 2, 5]));
        rows[5].may_promote = false;
        assert_eq!(select(&rows, &[1.], 4), Some(vec![0, 1, 2, 4]));
    }
    #[test]
    fn repeated_support_counts_but_no_duplicate_slots() {
        let rows = [
            row(1, &[0.]),
            row(2, &[0.]),
            row(3, &[1001.]),
            row(4, &[1000.5]),
            row(4, &[1000.5]),
        ];
        assert_eq!(select(&rows, &[1.], 3), Some(vec![0, 1, 3]));
        assert_eq!(select(&rows, &[1.], 4), Some(vec![0, 1, 3, 2]));
    }
    #[test]
    fn bad_input_falls_back() {
        let bad = [row(1, &[1.]), row(2, &[0.]), row(3, &[f64::NAN])];
        assert!(select(&bad, &[1.], 3).is_none());
        assert!(select(&bad, &[1., 2.], 3).is_none());
        let dup = [row(0, &[1.]), row(0, &[2.])];
        assert!(select(&dup, &[1.], 2).is_none());
    }
}
