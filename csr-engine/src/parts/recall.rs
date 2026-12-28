//! Find the pieces that answer a question.
//!
//! Each kind of part is searched on its own: the nearest vectors and the best
//! keyword rows, joined by reciprocal rank. The pool takes every kind's first
//! row, then every kind's second, so a store full of tool output cannot crowd
//! out the sentence that answers. The re-ranker reads the pool and the best
//! rows are the hits. Search, join and shares follow funes 1.14.0
//! (`src/commands/recall.rs`, Apache License 2.0).

use std::collections::{HashMap, HashSet};

use anyhow::{ensure, Result};

use super::models::Loaded;
use super::store::{PartStore, Piece};
use super::vectors::{Best, Head, Near};
use super::{language, words, Kind, PartSettings};

/// Fewest words of a question that are looked up side by side. Shorter runs are
/// common text.
const PHRASE_WORDS: usize = 4;
/// Rows one literal lookup reads, and conversations beyond which a literal is
/// boilerplate that points nowhere.
const LITERAL_ROWS: usize = 64;
const LITERAL_CONVERSATIONS: usize = 8;

/// What is asked.
pub struct Question<'a> {
    pub text: &'a str,
    /// Other wordings of the same question.
    pub others: &'a [String],
    /// Strings the caller remembers letter by letter.
    pub literals: &'a [String],
    pub limit: usize,
}

/// Which conversations take part. `None`: every one.
pub type Scope<'a> = Option<&'a dyn Fn(&str, &str) -> bool>;

/// Drops rows that must not be shown, given a batch of candidates. Returns the
/// ids to drop.
pub type Screen<'a> = &'a dyn Fn(&PartStore, &[Piece]) -> Result<HashSet<i64>>;

#[derive(Clone, Debug)]
pub struct Hit {
    pub piece: Piece,
    /// 0 to 1 when a re-ranker read it, else its joined rank score.
    pub score: f32,
    /// It holds one of the caller's strings, or the whole question.
    pub literal: bool,
}

/// The stages of one search, to compare with another build of the method.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Trace {
    /// `(stage, wording, group, rank, piece, score)`. The question is wording 0.
    /// A piece that several wordings found has a row for each of them.
    pub rows: Vec<(&'static str, usize, usize, usize, i64, f32)>,
}

#[derive(Debug, Default)]
pub struct Found {
    /// The whole pool, best first. The page shows the head of it.
    pub hits: Vec<Hit>,
    /// Whether a re-ranker gave the scores.
    pub reranked: bool,
    /// The scope is so small that `hits` holds every piece of it.
    pub all: bool,
    pub search_ms: u64,
    pub model_ms: u64,
    pub trace: Trace,
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// Join ranked lists: a row earns `1 / (constant + rank)` in each list that
/// holds it. The best `keep` rows, ties by id.
fn join(lists: &[Vec<Near>], constant: usize, keep: usize) -> Vec<Near> {
    let mut scores: HashMap<i64, f32> = HashMap::new();
    for list in lists {
        for (rank, row) in list.iter().enumerate() {
            *scores.entry(row.id).or_insert(0.0) += 1.0 / (rank as f32 + constant as f32);
        }
    }
    let mut rows: Vec<Near> = scores
        .into_iter()
        .map(|(id, score)| Near { id, score })
        .collect();
    rows.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.id.cmp(&b.id)));
    rows.truncate(keep);
    rows
}

/// One wording's pool from its lists, one list a group. Every list's first row,
/// then every list's second, up to `keep`; the list of a group with
/// `turns[group]` above one puts in that many at a time. Rows of one round go
/// by score. A list that runs out leaves its places to the others.
fn share(lists: Vec<Vec<Near>>, turns: &[usize], keep: usize) -> Vec<Near> {
    let mut rows: Vec<(usize, Near)> = lists
        .into_iter()
        .enumerate()
        .flat_map(|(group, rows)| {
            let each = turns.get(group).copied().unwrap_or(1).max(1);
            let rows = rows.into_iter().enumerate();
            rows.map(move |(rank, row)| (rank / each, row))
        })
        .collect();
    // Stable twice: equal scores keep the order of the lists.
    rows.sort_by(|a, b| b.1.score.total_cmp(&a.1.score));
    rows.sort_by_key(|(round, _)| *round);
    rows.into_iter().map(|(_, row)| row).take(keep).collect()
}

/// A row of the pool and the number of the wording that found it. The question
/// itself is number 0.
type Read = (Near, usize);

/// Every wording's first row, then every wording's second. A row that two
/// wordings found stands here for each of them.
fn in_turns(pools: Vec<Vec<Near>>) -> Vec<Read> {
    let mut rows: Vec<(usize, Read)> = pools
        .into_iter()
        .enumerate()
        .flat_map(|(wording, rows)| {
            let rows = rows.into_iter().enumerate();
            rows.map(move |(rank, row)| (rank, (row, wording)))
        })
        .collect();
    rows.sort_by_key(|(rank, _)| *rank);
    rows.into_iter().map(|(_, read)| read).collect()
}

/// The first place of every row.
fn once(rows: &mut Vec<Read>) {
    let mut taken = HashSet::new();
    rows.retain(|(row, _)| taken.insert(row.id));
}

fn rows_of(rows: &[Read]) -> Vec<Near> {
    rows.iter().map(|(row, _)| *row).collect()
}

/// `text` with every run of white space as one space, in lower case.
fn folded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.extend(word.chars().flat_map(char::to_lowercase));
    }
    out
}

/// A search over one index with one set of models.
pub struct Search<'a> {
    pub store: &'a PartStore,
    pub models: &'a Loaded,
    pub settings: &'a PartSettings,
    pub threads: usize,
}

impl Search<'_> {
    pub fn run(
        &self,
        question: &Question<'_>,
        scope: Scope<'_>,
        screen: Screen<'_>,
    ) -> Result<Found> {
        let mut found = Found::default();
        let mut asked = vec![question.text];
        asked.extend(question.others.iter().map(String::as_str));
        let began = std::time::Instant::now();
        let vectors = self.models.embedder.questions(&asked)?;
        ensure!(vectors.len() == asked.len(), "a question has no vector");
        found.model_ms = began.elapsed().as_millis() as u64;

        let began = std::time::Instant::now();
        let heads = self.store.vectors.heads()?;
        let open = self.open_conversations(scope)?;
        let groups = self.settings.shares.len();
        let lane = |head: Head| -> Option<usize> {
            let inside = open
                .as_ref()
                .is_none_or(|open| open.get(head.conv as usize) == Some(&true));
            inside
                .then(|| self.settings.group_of(Kind::from_u8(head.kind)))
                .flatten()
        };
        let depth = self.settings.depth;
        let near =
            self.store
                .vectors
                .nearest(&heads, &vectors, depth, groups, self.threads, lane)?;
        // One list for each wording and group. Another wording gets turns of its
        // own: summed with the question's lists its best rows would lose to rows
        // that merely stand in all of them.
        let mut joined: Vec<Vec<Near>> = Vec::with_capacity(asked.len() * groups);
        // A list of vectors that is not full holds all there is of its group.
        let all_near = near.iter().flatten().all(|rows| rows.len() < depth);
        for (wording, (text, near)) in asked.iter().zip(near).enumerate() {
            let mut best: Vec<Best> = (0..groups).map(|_| Best::new(depth)).collect();
            let many = self.settings.embedder == language::MANY;
            if let Some(query) = words::any_of(&words::question(text, many)) {
                self.store.matches(&query, |id, score| {
                    if let Some(at) = heads.get(id).and_then(lane) {
                        best[at].offer(Near { id, score });
                    }
                })?;
            }
            for (group, (near, words)) in near.into_iter().zip(best).enumerate() {
                let words = words.into_rows();
                for (stage, rows) in [("vector", &near), ("keyword", &words)] {
                    let rows = rows.iter().map(|row| (*row, wording));
                    note(&mut found.trace, stage, group, rows);
                }
                joined.push(join(&[near, words], self.settings.rank_constant, depth));
            }
        }

        let (literal, told) = self.literals(question, &heads, &lane)?;
        let mut wanted: Vec<i64> = joined.iter().flatten().map(|row| row.id).collect();
        wanted.extend(literal.iter().map(|row| row.id));
        let mut pieces = self.store.pieces(&wanted)?;
        let all: Vec<Piece> = pieces.values().cloned().collect();
        let dropped = screen(self.store, &all)?;
        pieces.retain(|id, _| !dropped.contains(id));
        let standing = |rows: Vec<Near>| -> Vec<Near> {
            rows.into_iter()
                .filter(|row| pieces.contains_key(&row.id))
                .collect()
        };
        // Every wording fills a pool of its own, and its rows are read against
        // it: a row that answers another wording can look poor beside the
        // question's own words. Each other wording adds a few rows to read, and
        // all of them share the sum.
        let rows = self.settings.pool.max(question.limit)
            + self.settings.wording_rows * question.others.len();
        let each = rows.div_ceil(asked.len());
        let mut lists = joined.into_iter().map(standing);
        let pools = asked
            .iter()
            .map(|_| {
                let lists = lists.by_ref().take(groups).collect();
                share(lists, &self.settings.share_rows, each)
            })
            .collect();
        let mut reads = in_turns(pools);
        note(&mut found.trace, "joined", 0, reads.iter().copied());
        let mut pool = reads.clone();
        once(&mut pool);
        let known: HashSet<i64> = pool.iter().map(|(row, _)| row.id).collect();
        // No wording found these, so the question reads them.
        let more = standing(literal).into_iter();
        let more = more.filter(|row| !known.contains(&row.id));
        let more: Vec<Read> = more.map(|row| (row, 0)).collect();
        reads.extend(&more);
        pool.extend(more);
        found.all = all_near && pool.len() == pieces.len();
        found.search_ms = began.elapsed().as_millis() as u64;

        let began = std::time::Instant::now();
        let mut pool = if pool.len() > question.limit {
            self.rerank(&asked, reads, &pieces, &mut found)?
        } else {
            rows_of(&pool)
        };
        found.model_ms += began.elapsed().as_millis() as u64;
        // A row that holds what the caller quoted leads, when few do.
        pool.sort_by_key(|row| !told.leads.contains(&row.id));
        found.hits = pool
            .into_iter()
            .filter_map(|row| {
                Some(Hit {
                    piece: pieces.get(&row.id)?.clone(),
                    score: row.score,
                    literal: told.holds.contains(&row.id),
                })
            })
            .collect();
        Ok(found)
    }

    /// The rows in the re-ranker's order, scores from 0 to 1. Each is read
    /// against the wording that found it, and keeps its best score when several
    /// did. With two steps the first model orders the rows and the second reads
    /// the best of them, each against its best wording; the rest follow in the
    /// first one's order with no score.
    fn rerank(
        &self,
        asked: &[&str],
        reads: Vec<Read>,
        pieces: &HashMap<i64, Piece>,
        found: &mut Found,
    ) -> Result<Vec<Near>> {
        let read = |model: &dyn super::models::Reranker, mut rows: Vec<Read>| {
            for (number, wording) in asked.iter().enumerate() {
                let mut own: Vec<&mut Near> = rows
                    .iter_mut()
                    .filter_map(|(row, by)| (*by == number).then_some(row))
                    .collect();
                if own.is_empty() {
                    continue;
                }
                let texts: Vec<&str> = own.iter().map(|row| pieces[&row.id].text()).collect();
                let scores = model.score(wording, &texts)?;
                ensure!(scores.len() == texts.len(), "a piece has no score");
                for (row, score) in own.iter_mut().zip(scores) {
                    row.score = score;
                }
            }
            // Stable: equal scores keep the order they came in.
            rows.sort_by(|(a, _), (b, _)| b.score.total_cmp(&a.score));
            Ok(rows)
        };
        let (mut head, mut rest) = (reads, Vec::new());
        if let (Some(first), Some(_)) = (&self.models.first, &self.models.reranker) {
            head = read(first.as_ref(), head)?;
            note(&mut found.trace, "first", 0, head.iter().copied());
            once(&mut head);
            rest = head.split_off(self.settings.second_rows.min(head.len()));
        }
        if let Some(reranker) = &self.models.reranker {
            head = read(reranker.as_ref(), head)?;
            note(&mut found.trace, "reranked", 0, head.iter().copied());
            once(&mut head);
            found.reranked = true;
            head.iter_mut()
                .for_each(|(row, _)| row.score = sigmoid(row.score));
            rest.iter_mut().for_each(|(row, _)| row.score = 0.0);
            head.append(&mut rest);
        }
        once(&mut head);
        Ok(rows_of(&head))
    }

    /// By conversation number, whether it takes part. `None`: all do.
    fn open_conversations(&self, scope: Scope<'_>) -> Result<Option<Vec<bool>>> {
        let Some(inside) = scope else {
            return Ok(None);
        };
        let mut open = Vec::new();
        for (number, id, project) in self.store.conversations()? {
            let number = usize::try_from(number)?;
            if open.len() <= number {
                open.resize(number + 1, false);
            }
            open[number] = inside(&id, &project);
        }
        Ok(Some(open))
    }

    /// The pieces that hold one of the caller's strings, or the whole question,
    /// letter by letter (case and white space aside).
    fn literals(
        &self,
        question: &Question<'_>,
        heads: &super::vectors::Heads,
        lane: &impl Fn(Head) -> Option<usize>,
    ) -> Result<(Vec<Near>, Literals)> {
        let mut told = Literals::default();
        let mut rows: Vec<Near> = Vec::new();
        let whole = (words::different(question.text).len() >= PHRASE_WORDS)
            .then_some(question.text)
            .into_iter();
        for (literal, is_asked) in question
            .literals
            .iter()
            .map(|text| (text.as_str(), true))
            .chain(whole.map(|text| (text, false)))
        {
            let (Some(query), sought) = (words::phrase(literal), folded(literal)) else {
                continue;
            };
            let mut best = Best::new(LITERAL_ROWS);
            self.store.matches(&query, |id, score| {
                if heads.get(id).and_then(lane).is_some() {
                    best.offer(Near { id, score });
                }
            })?;
            let near = best.into_rows();
            let ids: Vec<i64> = near.iter().map(|row| row.id).collect();
            let pieces = self.store.pieces(&ids)?;
            let held: Vec<(Near, i64)> = near
                .into_iter()
                .filter_map(|row| {
                    let piece = pieces.get(&row.id)?;
                    folded(piece.text())
                        .contains(&sought)
                        .then_some((row, piece.body.conv))
                })
                .collect();
            let conversations: HashSet<i64> = held.iter().map(|(_, conv)| *conv).collect();
            told.holds.extend(held.iter().map(|(row, _)| row.id));
            if conversations.len() <= LITERAL_CONVERSATIONS {
                // The best row of each conversation, at most half the page.
                let mut seen = HashSet::new();
                let leads = held.iter().filter(|(_, conv)| seen.insert(*conv));
                told.leads.extend(
                    leads
                        .take(question.limit.div_ceil(2))
                        .map(|(row, _)| row.id),
                );
            }
            // A string many hold still gets a chance with the re-ranker.
            let kept = if is_asked { LITERAL_CONVERSATIONS } else { 3 };
            for (row, _) in held.into_iter().take(kept) {
                if rows.iter().all(|known| known.id != row.id) {
                    rows.push(Near {
                        id: row.id,
                        score: 0.0,
                    });
                }
            }
        }
        // A lead that the cut above left out is still wanted.
        for &id in &told.leads {
            if rows.iter().all(|known| known.id != id) {
                rows.push(Near { id, score: 0.0 });
            }
        }
        rows.sort_by_key(|row| row.id);
        Ok((rows, told))
    }
}

#[derive(Default)]
struct Literals {
    holds: HashSet<i64>,
    leads: HashSet<i64>,
}

fn note(
    trace: &mut Trace,
    stage: &'static str,
    group: usize,
    rows: impl IntoIterator<Item = Read>,
) {
    let rows = rows.into_iter().enumerate();
    trace.rows.extend(
        rows.map(|(rank, (row, wording))| (stage, wording, group, rank, row.id, row.score)),
    );
}

#[cfg(test)]
#[path = "recall_tests.rs"]
mod tests;
