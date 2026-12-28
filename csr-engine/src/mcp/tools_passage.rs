use std::collections::{HashMap, HashSet};

use super::EnrichedResult;

#[derive(Clone, Copy)]
struct Passage<'a> {
    id: &'a str,
    conversation: &'a str,
    text: &'a str,
}

pub(super) fn terms(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| word.chars().count() >= 3 || word.chars().all(|c| c.is_numeric()))
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .filter(|word| {
            !matches!(
                word.as_str(),
                "the"
                    | "and"
                    | "for"
                    | "was"
                    | "are"
                    | "has"
                    | "had"
                    | "have"
                    | "that"
                    | "this"
                    | "with"
                    | "from"
                    | "what"
                    | "when"
                    | "where"
                    | "which"
                    | "who"
                    | "does"
                    | "did"
                    | "how"
                    | "can"
                    | "could"
                    | "would"
                    | "should"
                    | "our"
                    | "your"
                    | "you"
                    | "their"
                    | "they"
                    | "them"
                    | "there"
                    | "here"
                    | "about"
                    | "into"
                    | "were"
                    | "will"
                    | "been"
                    | "not"
                    | "but"
            )
        })
        .collect()
}

fn ranks(ids: &[String]) -> HashMap<&str, f64> {
    let mut result = HashMap::with_capacity(ids.len());
    for (index, id) in ids.iter().enumerate() {
        result
            .entry(id.as_str())
            .or_insert_with(|| 1.0 / ((index + 1) as f64).sqrt());
    }
    result
}

struct QueryTerms {
    words: HashSet<String>,
    weights: HashMap<String, f64>,
    bigrams: HashSet<(String, String)>,
}

impl QueryTerms {
    fn new(query: &str) -> Self {
        let tokens = terms(query);
        Self {
            bigrams: tokens
                .windows(2)
                .map(|pair| (pair[0].clone(), pair[1].clone()))
                .collect(),
            words: tokens.into_iter().collect(),
            weights: HashMap::new(),
        }
    }

    fn weight(&self, word: &str) -> f64 {
        self.weights.get(word).copied().unwrap_or(1.0)
    }

    fn set_weights<'a>(&mut self, texts: impl IntoIterator<Item = &'a [String]>) {
        let mut n = 0;
        let mut df: HashMap<String, usize> = HashMap::new();
        for tokens in texts {
            n += 1;
            let present: HashSet<_> = tokens
                .iter()
                .filter(|token| self.words.contains(*token))
                .collect();
            for token in present {
                *df.entry(token.clone()).or_default() += 1;
            }
        }
        if n == 0 {
            return;
        }
        self.weights = self
            .words
            .iter()
            .map(|word| {
                let frequency = df.get(word).copied().unwrap_or(0);
                (word.clone(), (1.0 + n as f64 / (1 + frequency) as f64).ln())
            })
            .collect();
    }

    fn coverage(&self, tokens: &[String]) -> f64 {
        let words: HashSet<_> = tokens
            .iter()
            .filter(|token| self.words.contains(*token))
            .collect();
        let bigrams: HashSet<_> = tokens
            .windows(2)
            .filter_map(|pair| self.bigrams.get(&(pair[0].clone(), pair[1].clone())))
            .collect();
        let mut matched: Vec<_> = words.into_iter().collect();
        matched.sort_unstable();
        let numerator: f64 = matched.into_iter().map(|word| self.weight(word)).sum();
        // Use a fixed token order for floating point accumulation.
        let mut query_words: Vec<_> = self.words.iter().collect();
        query_words.sort_unstable();
        let denominator: f64 = query_words.into_iter().map(|word| self.weight(word)).sum();
        let unigram = if denominator > 0.0 {
            numerator / denominator
        } else {
            0.0
        };
        unigram + bigrams.len() as f64 / self.bigrams.len().max(1) as f64
    }
}

struct Group<'a> {
    chosen: &'a str,
    candidates: Vec<(&'a str, f64)>,
}

fn select_passages<'a>(
    query: &str,
    ranked: &'a [String],
    grouped: &'a [String],
    passages: impl IntoIterator<Item = Passage<'a>>,
    keys: &'a HashMap<String, String>,
    eligible: impl Fn(&str) -> bool,
    demoted: impl Fn(&str) -> bool,
) -> (Vec<String>, Vec<String>) {
    let original = ranks(ranked);
    let ce = ranks(grouped);
    let mut query = QueryTerms::new(query);
    let rows: HashMap<_, _> = passages.into_iter().map(|row| (row.id, row)).collect();

    let scope = |id: &str| {
        let row = rows.get(id)?;
        let key = keys.get(id)?;
        Some((key.as_str(), row.conversation))
    };
    let mut groups: Vec<_> = grouped
        .iter()
        .map(|id| Group {
            chosen: id.as_str(),
            candidates: Vec::new(),
        })
        .collect();
    let mut by_scope = HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        if let Some(key) = scope(group.chosen) {
            by_scope.entry(key).or_insert(index);
        }
    }

    // Process candidates in original rerank order, then CE-only additions.
    // Stable sorting below retains this order for exact score ties.
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for id in ranked.iter().chain(grouped) {
        let id = id.as_str();
        if !seen.insert(id) || !eligible(id) {
            continue;
        }
        let Some(&index) = scope(id).and_then(|key| by_scope.get(&key)) else {
            continue;
        };
        candidates.push((id, index, terms(rows[id].text)));
    }

    query.set_weights(candidates.iter().map(|(_, _, tokens)| tokens.as_slice()));
    for (id, index, tokens) in candidates {
        let score = 1.5 * original.get(id).copied().unwrap_or(0.0)
            + ce.get(id).copied().unwrap_or(0.0)
            + 1.5 * query.coverage(&tokens).powi(2);
        groups[index].candidates.push((id, score));
    }

    for group in &mut groups {
        group.candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        // The CE shortlist can contain only a demoted row for a session
        // that still has a valid sibling in the wider ranked pool.
        if eligible(group.chosen) || demoted(group.chosen) {
            if let Some(&(id, _)) = group.candidates.first() {
                group.chosen = id;
            }
        }
    }

    // Replace passages in place, preserving every session position.
    let selected = groups.iter().map(|group| group.chosen.to_owned()).collect();
    // Follow-up pages draw from all conversations, so a long thread
    // cannot bury stronger passages in later sessions. Break ties by
    // session order and then the original within-session order.
    if super::multiquery_recall::passage_offset().is_some()
        || super::multiquery_recall::include_evidence()
    {
        let mut remaining: Vec<_> = groups
            .into_iter()
            .flat_map(|group| group.candidates)
            .collect();
        remaining.sort_by(|a, b| b.1.total_cmp(&a.1));
        return (
            selected,
            remaining.into_iter().map(|(id, _)| id.to_owned()).collect(),
        );
    }
    if !super::independent::enabled() && !crate::mcp::stage_probe::is_active() && !cfg!(test) {
        return (selected, Vec::new());
    }
    let mut emitted = HashSet::new();
    let probe = groups
        .iter()
        .flat_map(|group| group.candidates.iter().map(|&(id, _)| id))
        .filter(|id| emitted.insert(*id))
        .map(str::to_owned)
        .collect();
    (selected, probe)
}

pub(super) fn select(
    query: &str,
    ranked: &[String],
    grouped: &[String],
    rows: &[EnrichedResult],
    keys: &HashMap<String, String>,
    eligible: impl Fn(&str) -> bool,
    demoted: impl Fn(&str) -> bool,
) -> (Vec<String>, Vec<String>) {
    let passages = rows.iter().map(|row| Passage {
        id: &row.chunk.id,
        conversation: &row.chunk.conversation_id,
        text: &row.chunk.content,
    });
    select_passages(query, ranked, grouped, passages, keys, eligible, demoted)
}

// Use the original question to recognize literal support. The alternate
// wordings contribute through their independent MiniLM hit lists only.
fn literal_terms(input: &str) -> Vec<String> {
    const STOP: &str = "a an the and or but if of to in on at by for with from as is are was were be been being it its this that these those there here what which who whom whose when where why how do does did done can could should would will shall may might must i me my we our you your he she they them their his her not no yes so than then too very just also about into over under again more most some any all each other such only own same few both up down out off once while during before after above below between through until against because have has had having get got make made use used using";
    static WORDS: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    let words = WORDS.get_or_init(|| STOP.split_ascii_whitespace().collect());
    input
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.chars().count() >= 2)
        .map(str::to_lowercase)
        .filter(|w| !words.contains(w.as_str()))
        .map(|mut w| {
            if w.len() > 4 && w.ends_with('s') && !w.ends_with("ss") {
                w.pop();
            }
            w
        })
        .collect()
}

fn thread_votes<'a>(
    pages: &[Vec<String>],
    groups: &'a HashMap<&str, &str>,
) -> HashMap<&'a str, f64> {
    let mut votes = HashMap::new();
    for page in pages {
        let mut seen = HashSet::new();
        for id in page {
            if let Some(&group) = groups.get(id.as_str()) {
                if seen.insert(group) {
                    *votes.entry(group).or_default() +=
                        6.0 / (5 + seen.len()) as f64 / pages.len() as f64;
                }
            }
        }
    }
    votes
}

pub(super) fn rerank_sessions(
    query: &str,
    pages: &[Vec<String>],
    picked: &mut [String],
    rows: &[EnrichedResult],
    keys: &HashMap<String, String>,
    allowed: &HashSet<&str>,
) {
    if pages.len() < 2 || allowed.is_empty() {
        return;
    }
    let group = |id: &str| keys.get(id).map(String::as_str);
    let groups: HashMap<_, _> = allowed
        .iter()
        .filter_map(|&id| Some((id, group(id)?)))
        .collect();
    let votes = thread_votes(pages, &groups);
    if votes.is_empty() {
        return;
    }
    let tokens = literal_terms(query);
    let words: HashSet<_> = tokens.iter().map(String::as_str).collect();
    let pairs: HashSet<_> = tokens
        .windows(2)
        .map(|p| (p[0].as_str(), p[1].as_str()))
        .collect();
    let mut support: HashMap<&str, f64> = HashMap::new();
    for row in rows {
        let Some(&key) = groups.get(row.chunk.id.as_str()) else {
            continue;
        };
        let text = literal_terms(&row.chunk.content);
        let hits: HashSet<_> = text
            .iter()
            .map(String::as_str)
            .filter(|w| words.contains(w))
            .collect();
        let adjacent: HashSet<_> = text
            .windows(2)
            .map(|p| (p[0].as_str(), p[1].as_str()))
            .filter(|p| pairs.contains(p))
            .collect();
        let ratio = hits.len() as f64 / words.len().max(1) as f64
            + adjacent.len() as f64 / pairs.len().max(1) as f64;
        let best = support.entry(key).or_default();
        *best = best.max(ratio);
    }
    // Only eligible representatives can trade places. Keep the original
    // ordering for ties, along with all excluded or protected slots.
    let mut scored: Vec<_> = picked
        .iter()
        .enumerate()
        .filter_map(|(i, id)| {
            let &key = groups.get(id.as_str())?;
            let score = 2.0 * votes.get(key).copied().unwrap_or_default()
                + 1.0 / ((i + 1) as f64).sqrt()
                + 1.5 * support.get(key).copied().unwrap_or_default().powi(2);
            Some((id.clone(), score))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (slot, (id, _)) in picked
        .iter_mut()
        .filter(|id| groups.contains_key(id.as_str()))
        .zip(scored)
    {
        *slot = id;
    }
}

#[cfg(test)]
#[test]
fn thread_votes_count_each_session_once_per_variant() {
    let groups = HashMap::from([("a", "x"), ("b", "x"), ("c", "y")]);
    let pages = vec![
        vec!["a".into(), "b".into(), "unknown".into(), "c".into()],
        vec!["c".into()],
    ];
    let votes = thread_votes(&pages, &groups);
    assert_eq!(votes.len(), 2);
    assert_eq!(votes["x"], 0.5);
    assert_eq!(votes["y"], 0.5 + 3.0 / 7.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(input: &[&str]) -> Vec<String> {
        input.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn improves_same_session_passage_without_moving_sessions() {
        let data = [
            ("old", "s0", "other", "g0"),
            ("same", "s0", "exact alpha 42", "g0"),
            ("wrong", "other", "exact alpha 42", "g0"),
            ("b", "s1", "other", "g1"),
            ("c", "s2", "other", "g2"),
            ("d", "s3", "other", "g3"),
            ("e", "s4", "other", "g4"),
            ("ea", "s4", "exact alpha 42", "g4"),
            ("f", "s5", "other", "g5"),
            ("fa", "s5", "exact alpha 42", "g5"),
        ];
        let rows = data.iter().map(|&(id, conversation, text, _)| Passage {
            id,
            conversation,
            text,
        });
        let keys = data
            .iter()
            .map(|&(id, _, _, key)| (id.into(), key.into()))
            .collect();
        let ranked = ids(&["old", "same", "wrong", "b", "c", "d", "e", "ea", "f", "fa"]);
        let grouped = ids(&["old", "b", "c", "d", "e", "f"]);
        let (picked, probe) = select_passages(
            "exact alpha 42",
            &ranked,
            &grouped,
            rows,
            &keys,
            |id| id != "e",
            |_| false,
        );
        assert_eq!(picked, ids(&["same", "b", "c", "d", "e", "fa"]));
        assert_eq!(&probe[..2], ids(&["same", "old"]));
        assert!(!probe.contains(&"wrong".to_owned()));
        assert!(!probe.contains(&"e".to_owned()));
        assert!(probe.contains(&"ea".to_owned()));
        assert_eq!(probe.len(), probe.iter().collect::<HashSet<_>>().len());
    }

    #[test]
    fn demotion_cannot_hide_an_eligible_sibling_or_credit_another_conversation() {
        let rows = [
            Passage {
                id: "bad",
                conversation: "a",
                text: "query",
            },
            Passage {
                id: "other",
                conversation: "b",
                text: "query",
            },
            Passage {
                id: "valid",
                conversation: "a",
                text: "answer",
            },
            Passage {
                id: "protected",
                conversation: "c",
                text: "query",
            },
        ];
        let keys = rows
            .iter()
            .map(|r| (r.id.to_owned(), "shared".to_owned()))
            .collect();
        let (picked, pool) = select_passages(
            "query",
            &ids(&["other", "valid"]),
            &ids(&["bad", "protected"]),
            rows,
            &keys,
            |id| matches!(id, "valid" | "other"),
            |id| id == "bad",
        );
        assert_eq!(picked, ids(&["valid", "protected"]));
        assert_eq!(pool, ids(&["valid"]));
    }

    #[test]
    fn empty_query_has_no_lexical_bonus() {
        assert_eq!(QueryTerms::new("and the").coverage(&terms("anything")), 0.0);
        assert_eq!(
            QueryTerms::new("alpha beta").coverage(&terms("beta alpha")),
            1.0
        );
        assert_eq!(
            QueryTerms::new("alpha beta").coverage(&terms("alpha beta")),
            2.0
        );
    }
}
