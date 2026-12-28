//! Retrieval on one caller-authorized project snapshot. No network, hooks or background jobs.
//! Construct only after an explicit deep-search request. The owner of the snapshot must
//! prefilter and scrub all records, including primary rows, and authorize each callback.
//! Discard this object on index generation, consent, project or permission changes.
pub mod deep_reader;
mod escalation;
mod native_dense33;
mod native_fts33;
mod weighted;
use deep_reader::{parse_indices, DeepReader, Handle, Passage};
use native_dense33::{rank_dense, DENSE_DIM};
use native_fts33::NativeFts;
use std::collections::{HashMap, HashSet};

pub struct ScopedSearch<'a> {
    planner: DeepReader<'a>,
    rows: &'a [Passage<'a>],
    fts: NativeFts,
    eligible: Vec<bool>,
    vectors: &'a [f32],
    by_id: HashMap<&'a str, usize>,
}
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Disabled,
    Local,
    Guarded,
    Unavailable,
    InvalidFirst,
    FirstOnly,
    Both,
}
#[derive(Debug)]
pub struct Pages<'a> {
    pub original: Vec<&'a str>,
    pub deep: Vec<&'a str>,
    pub outcome: Outcome,
}
/// Reader transport handles anonymization, model choice, cancellation and timeouts.
/// Returned offsets refer only to the supplied menu. Return None on failure.
/// The caller supplies a fresh blind permutation for the second stage.
pub trait Readers {
    fn ask(&mut self, stage: usize, query: &str, menu: &[Handle]) -> Option<String>;
    fn permutation(&mut self, count: usize) -> Option<Vec<usize>>;
}

// The local one-reader experiment treats underscores as word boundaries.
// The historical two-pass protocol keeps its original tokenization.
fn literal_overlap(q: &str, page: &[usize], docs: &[&str]) -> bool {
    let tokens = |s: &str| {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let words = tokens(q);
    let k = words.len().min(4);
    k < 3
        || page.iter().any(|&i| {
            tokens(docs[i])
                .windows(k)
                .any(|w| words.windows(k).any(|v| v == w))
        })
}
#[test]
fn protects_underscored_literals() {
    assert!(literal_overlap(
        "where did csr_engine reload everything",
        &[0],
        &["did csr engine reload"]
    ));
    assert!(!literal_overlap(
        "where did csr_engine reload everything",
        &[0],
        &["wrong text"]
    ));
}

impl<'a> ScopedSearch<'a> {
    /// Vectors must be row-major, keyed to the same snapshot and ID order.
    pub fn new(
        rows: &'a [Passage<'a>],
        vectors: &'a [f32],
        vector_ids: &[&str],
    ) -> Result<Self, &'static str> {
        if rows.len() != vector_ids.len()
            || rows.len().checked_mul(DENSE_DIM) != Some(vectors.len())
            || rows
                .iter()
                .zip(vector_ids)
                .any(|(row, id)| row.id.is_empty() || row.id != *id)
        {
            return Err("corpus/vector identity mismatch");
        }
        let planner = DeepReader::new(rows).map_err(|_| "duplicate source ID")?;
        let fts = NativeFts::new(
            rows.iter()
                .enumerate()
                .map(|(i, row)| (i, row.text, row.eligible)),
        )
        .map_err(|_| "local full-text index unavailable")?;
        Ok(Self {
            planner,
            rows,
            fts,
            eligible: rows.iter().map(|r| r.eligible).collect(),
            vectors,
            by_id: rows.iter().enumerate().map(|(i, r)| (r.id, i)).collect(),
        })
    }
    /// Input primary IDs and session handles come from a trusted typed search result.
    /// No reader call occurs on missing bindings, malformed inputs or literal matches.
    /// A caller receiving Err should preserve its original unmodified response.
    /// An optional candidate list can narrow supplements, never expand access.
    /// Results are passages and may share a conversation. Original groups stay intact.
    #[allow(clippy::too_many_arguments)]
    pub fn local_or_bounded(
        &self,
        enabled: bool,
        one_reader: bool,
        candidates: Option<&[&str]>,
        primary: &[(&str, usize)],
        queries: &[&str],
        embeddings: &[f32],
        readers: &mut impl Readers,
    ) -> Result<Pages<'a>, &'static str> {
        if primary.len() != 5 {
            return Err("expected five primary IDs");
        }
        let mut page = Vec::new();
        for &(key, session) in primary {
            let h = *self.by_id.get(key).ok_or("unbound primary ID")?;
            if self.rows[h].session != session || page.contains(&h) {
                return Err("invalid primary binding");
            }
            page.push(h);
        }
        let sources = |v: &[Handle]| v.iter().map(|&h| self.rows[h].id).collect::<Vec<_>>();
        let result = |ids: &[Handle], outcome| {
            Ok(Pages {
                original: sources(&page),
                deep: sources(ids),
                outcome,
            })
        };
        if !enabled {
            return result(&page, Outcome::Disabled);
        }
        if !(1..=4).contains(&queries.len())
            || queries
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 8192)
            || embeddings.is_empty()
            || embeddings.len() % DENSE_DIM != 0
            || embeddings.len() / DENSE_DIM != queries.len()
        {
            return result(&page, Outcome::Unavailable);
        }
        let Ok(lex) = self.fts.rank_queries(queries) else {
            return result(&page, Outcome::Unavailable);
        };
        let Ok(ranks) = rank_dense(self.vectors, &self.eligible, embeddings) else {
            return result(&page, Outcome::Unavailable);
        };
        let docs = self.rows.iter().map(|row| row.text).collect::<Vec<_>>();
        let restricted;
        let admitted = if let Some(allowed) = candidates {
            if allowed.len() > 4096 {
                return Err("excessive candidate list");
            }
            let mut mask = vec![false; self.rows.len()];
            for id in allowed {
                let &i = self.by_id.get(id).ok_or("unknown candidate")?;
                mask[i] = self.eligible[i];
            }
            restricted = mask;
            &restricted
        } else {
            &self.eligible
        };
        let Some(ranked) =
            weighted::select(queries[0], &page, &docs, admitted, &lex, &ranks.dense_ranks)
        else {
            return result(&page, Outcome::Unavailable);
        };
        if !one_reader {
            return result(&ranked[..5], Outcome::Local);
        }
        let mut outcome = Outcome::Guarded;
        let ids = escalation::escalate(
            true,
            literal_overlap(queries[0], &page, &docs),
            &page,
            &ranked,
            |menu| {
                outcome = Outcome::InvalidFirst;
                let reply = readers.ask(1, queries[0], menu)?;
                let mut picks = parse_indices(&reply, menu.len())?;
                // Host readers may abstain or select fewer than five.
                for i in 0..5 {
                    if picks.len() == 5 {
                        break;
                    }
                    if !picks.contains(&i) {
                        picks.push(i)
                    }
                }
                outcome = Outcome::FirstOnly;
                Some(picks)
            },
        );
        result(&ids, outcome)
    }

    pub fn search(
        &self,
        enabled: bool,
        primary: &[(&str, usize)],
        queries: &[&str],
        embeddings: &[f32],
        readers: &mut impl Readers,
    ) -> Result<Pages<'a>, &'static str> {
        if primary.len() != 5 {
            return Err("expected five primary IDs");
        }
        let mut page = Vec::new();
        for &(key, session) in primary {
            let h = *self.by_id.get(key).ok_or("unbound primary ID")?;
            if self.rows[h].session != session || page.contains(&h) {
                return Err("invalid primary binding");
            }
            page.push(h);
        }
        let sources = |v: &[Handle]| v.iter().map(|&h| self.rows[h].id).collect::<Vec<_>>();
        let result = |ids: &[Handle], outcome| {
            Ok(Pages {
                original: sources(&page),
                deep: sources(ids),
                outcome,
            })
        };
        if !enabled {
            return result(&page, Outcome::Disabled);
        }
        if !(1..=4).contains(&queries.len())
            || queries
                .iter()
                .any(|s| s.trim().is_empty() || s.len() > 8192)
            || embeddings.is_empty()
            || embeddings.len() % DENSE_DIM != 0
            || embeddings.len() / DENSE_DIM > queries.len()
        {
            return result(&page, Outcome::Unavailable);
        }
        if self.planner.diverse_page(&page).ok().flatten().is_none()
            || self.planner.blocked(queries[0], &page)
        {
            return result(&page, Outcome::Guarded);
        }
        let Ok(lex) = self.fts.rank_queries(queries) else {
            return result(&page, Outcome::Unavailable);
        };
        let Ok(ranks) = rank_dense(self.vectors, &self.eligible, embeddings) else {
            return result(&page, Outcome::Unavailable);
        };
        let Ok(first) = self
            .planner
            .first_fused(queries[0], &page, &lex, &ranks.dense_ranks)
        else {
            return result(&page, Outcome::Unavailable);
        };
        if first.len() == 5 {
            return result(&page, Outcome::Guarded);
        }
        let Some(picked) = readers
            .ask(1, queries[0], &first)
            .and_then(|s| parse_indices(&s, first.len()))
        else {
            return result(&page, Outcome::InvalidFirst);
        };
        let seeds = self
            .planner
            .choose(&first, &picked)
            .map_err(|_| "invalid seed selection")?;
        let Ok(second) =
            self.planner
                .second(&first, &picked, &lex, &ranks.dense_ranks, &ranks.semantic)
        else {
            return result(&seeds, Outcome::FirstOnly);
        };
        if second.len() == 5 {
            return result(&seeds, Outcome::FirstOnly);
        }
        let Some(order) = readers.permutation(second.len()) else {
            return result(&seeds, Outcome::FirstOnly);
        };
        if order.len() != second.len()
            || order.iter().any(|&i| i >= second.len())
            || order.iter().collect::<HashSet<_>>().len() != second.len()
        {
            return result(&seeds, Outcome::FirstOnly);
        }
        let shuffled: Vec<Handle> = order.iter().map(|&i| second[i]).collect();
        let Some(answer) = readers
            .ask(2, queries[0], &shuffled)
            .and_then(|s| parse_indices(&s, second.len()))
        else {
            return result(&seeds, Outcome::FirstOnly);
        };
        let mapped = answer.iter().map(|&i| order[i]).collect::<Vec<_>>();
        let ordered = self
            .planner
            .choose(&second, &mapped)
            .map_err(|_| "invalid second selection")?;
        result(&ordered, Outcome::Both)
    }
}

pub mod bounded_reader;
#[cfg(test)]
#[path = "search33_tests.rs"]
mod search_tests;
