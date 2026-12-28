//! Exact scoring of a small allowed set inside a USearch generation.
//!
//! A project-scoped search asks the graph for ever more neighbours until enough
//! of them are allowed. For a project of a few hundred chunks in a store of
//! millions that ends in a search for every vector there is, which takes
//! seconds. Reading the allowed vectors by key takes milliseconds and misses
//! none of them. `CSR_SCOPED_EXACT=0` goes back to the graph.
use std::collections::HashSet;

use hnsw_rs::prelude::{DistCosine, Distance};

use super::{GenServe, SearchResult, GEN_DIMS};

/// Largest allowed set scored vector by vector. A bigger set is dense enough
/// for the graph search to fill a page from its first fetches.
const MAX_ALLOWED: usize = 20_000;

impl GenServe {
    /// Every live chunk of `allowed` the generation holds that scores at least
    /// `min_score`, best first. `None` when the set is too large to read or a
    /// vector could not be read: the caller then searches the graph.
    pub(super) fn exact_allowed(
        &self,
        query_vec: &[f32],
        min_score: f32,
        allowed: Option<&HashSet<String>>,
    ) -> Option<Vec<SearchResult>> {
        let allowed = allowed.filter(|ids| ids.len() <= MAX_ALLOWED)?;
        if std::env::var("CSR_SCOPED_EXACT").as_deref() == Ok("0") {
            return None;
        }
        let ids = self.gen.ids();
        let mut vector = vec![0.0_f32; GEN_DIMS];
        let mut found = Vec::new();
        for id in allowed {
            if self.shadow.contains(id) {
                continue;
            }
            let Some(row) = ids.row_of(id) else {
                continue;
            };
            if !self.gen.read_vector(row, &mut vector) {
                return None;
            }
            let score = 1.0 - DistCosine {}.eval(&vector, query_vec);
            if score >= min_score {
                found.push(SearchResult {
                    id: id.clone(),
                    score,
                });
            }
        }
        // The set has no order of its own, so equal scores fall back to the id.
        found.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        Some(found)
    }
}
