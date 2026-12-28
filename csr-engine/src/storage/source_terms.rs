//! Bounded lexical anchors for recovering source passages from transcript-heavy
//! search results. Every returned term consists only of alphanumeric characters.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

const QUERY_LIMIT: usize = 4096;
const BODY_LIMIT: usize = 12_000;
const TERM_LIMIT: usize = 60;
const PAIR_LIMIT: usize = 12;

const STOP: &str = "a an the and or but if for with from after before over about same are was were been this that these those you your our what when where which whose why how who does did can could would should may have had has been will should give tell show check remember previous earlier last please remind asked into some more then than their there here just much also while again other only first still really without during through between using since under after later came them against read";

fn stopwords() -> &'static HashSet<&'static str> {
    static WORDS: OnceLock<HashSet<&'static str>> = OnceLock::new();
    WORDS.get_or_init(|| STOP.split_ascii_whitespace().collect())
}

fn folded(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .flat_map(char::to_lowercase)
        .collect()
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
}

fn terms(text: &str) -> Vec<&str> {
    words(text)
        .filter(|word| (4..=36).contains(&word.chars().count()) && !stopwords().contains(word))
        .take(TERM_LIMIT)
        .collect()
}

fn add_pair<'a>(pairs: &mut Vec<(&'a str, &'a str)>, a: &'a str, b: &'a str) {
    if pairs.len() < PAIR_LIMIT
        && a != b
        && !pairs
            .iter()
            .any(|&(x, y)| (x == a && y == b) || (x == b && y == a))
    {
        pairs.push((a, b));
    }
}

/// Stopwords and punctuation divide noun-phrase candidates. An underscore is
/// a word character for these boundaries, but not a retained term character.
fn phrase_segments(text: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut run_start = None;
    for (index, c) in text
        .char_indices()
        .chain(std::iter::once((text.len(), '\0')))
    {
        if c.is_alphanumeric() || c == '_' {
            run_start.get_or_insert(index);
            continue;
        }
        if let Some(word_start) = run_start.take() {
            if stopwords().contains(&text[word_start..index]) {
                segments.push(&text[start..word_start]);
                start = index;
            }
        }
        if matches!(c, ',' | ':' | ';' | '?' | '!' | '.') {
            segments.push(&text[start..index]);
            start = index + c.len_utf8();
        }
    }
    segments.push(&text[start..]);
    segments
}

/// First twelve distinct unordered content-word pairs. Adjacencies around
/// repeated concepts have priority, followed by phrase and broad adjacencies.
pub(crate) fn pairs(query: &str) -> Vec<(String, String)> {
    let query = folded(query, QUERY_LIMIT);
    let tokens = terms(&query);
    let mut counts = HashMap::new();
    for token in &tokens {
        *counts.entry(*token).or_insert(0usize) += 1;
    }

    let mut pairs = Vec::new();
    for (index, &word) in tokens.iter().enumerate() {
        if counts[word] < 2 {
            continue;
        }
        if let Some(&next) = tokens.get(index + 1) {
            add_pair(&mut pairs, word, next);
        }
        if index > 0 {
            add_pair(&mut pairs, tokens[index - 1], word);
        }
    }
    for segment in phrase_segments(&query) {
        let part = terms(segment);
        for pair in part.windows(2) {
            add_pair(&mut pairs, pair[0], pair[1]);
        }
    }
    for pair in tokens.windows(2) {
        add_pair(&mut pairs, pair[0], pair[1]);
    }
    pairs
        .into_iter()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect()
}

/// Five-word omission windows from the beginning, thirds/midpoint, and end
/// of a long query. These are plain phrases; the caller supplies FTS quoting.
pub(crate) fn omissions(query: &str) -> Vec<String> {
    let query = folded(query, QUERY_LIMIT);
    let tokens: Vec<_> = words(&query).collect();
    if tokens.len() < 12 {
        return Vec::new();
    }
    let mut starts = vec![0, tokens.len() / 3, tokens.len() / 2, tokens.len() - 5];
    starts.sort_unstable();
    starts.dedup();
    starts
        .into_iter()
        .map(|start| tokens[start..start + 5].join(" "))
        .collect()
}

fn stem(token: &str) -> std::borrow::Cow<'_, str> {
    if token.chars().count() > 5 {
        if let Some(base) = token.strip_suffix("ies") {
            return format!("{base}y").into();
        }
    }
    if token.chars().count() > 4 && !["ss", "us", "is"].iter().any(|s| token.ends_with(s)) {
        return token.strip_suffix('s').unwrap_or(token).into();
    }
    token.into()
}

// Use intent only to break near ties between independently eligible
// passages in the same conversation. Never assume that newer means better.
pub(super) fn wants_proposal(query: &str) -> Option<bool> {
    let q = query.to_lowercase();
    let t: Vec<_> = words(&q).collect();
    if t.iter().any(|w| {
        matches!(
            *w,
            "final"
                | "finally"
                | "agreed"
                | "settle"
                | "settled"
                | "landed"
                | "resolution"
                | "decided"
                | "shipped"
                | "chosen"
                | "adopted"
                | "ultimately"
        )
    }) || t.windows(2).any(|p| p == ["ended", "up"])
    {
        return Some(false);
    }
    (t.iter()
        .any(|w| matches!(*w, "original" | "initial" | "earliest"))
        || t.windows(2).any(|p| {
            matches!(
                p,
                ["first", "proposal" | "suggestion"] | ["originally" | "initially", "proposed"]
            )
        }))
    .then_some(true)
}

fn proposal(body: &str) -> bool {
    let body = folded(body, BODY_LIMIT);
    let t: Vec<_> = words(&body).take(16).collect();
    t.iter().any(|w| {
        matches!(
            *w,
            "initial"
                | "initially"
                | "original"
                | "originally"
                | "earlier"
                | "proposed"
                | "planned"
                | "suggested"
        )
    }) || t.windows(2).any(|p| {
        matches!(
            p,
            [
                "first",
                "design" | "approach" | "proposal" | "suggestion" | "draft"
            ]
        )
    })
}

pub(super) fn prefer(intent: Option<bool>, old: (&str, usize), new: (&str, usize)) -> bool {
    new.1 + 1 >= old.1
        && intent.is_some_and(|want| proposal(old.0) != want && proposal(new.0) == want)
}

#[test]
fn proposal_intent_breaks_only_close_ties() {
    let early = ("First proposal was a fresh copy.", 5);
    let late = ("The deployed code uses incremental sync.", 4);
    assert!(prefer(
        wants_proposal("What did we finally use?"),
        early,
        late
    ));
    assert!(prefer(
        wants_proposal("What was the initial idea?"),
        late,
        early
    ));
    assert!(!prefer(wants_proposal("How does it work?"), early, late));
    assert!(!prefer(Some(false), early, (late.0, 3)));
    assert_eq!(
        overlap("boundaries documents status", "boundary document statu"),
        2
    );
}

/// Number of distinct retained query terms occurring as whole words in the
/// first twelve thousand Unicode characters of the body.
pub(crate) fn overlap(query: &str, body: &str) -> usize {
    let query = folded(query, QUERY_LIMIT);
    let body = folded(body, BODY_LIMIT);
    let query_terms: HashSet<_> = terms(&query).into_iter().map(stem).collect();
    let body_terms: HashSet<_> = words(&body).map(stem).collect();
    query_terms.intersection(&body_terms).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|&(a, b)| (a.to_owned(), b.to_owned()))
            .collect()
    }

    #[test]
    fn repeated_terms_and_phrase_boundaries_match_reference() {
        let query = "Compare Alpha systems and Beta models: ALPHA latency, Beta latency; source evidence reliability.";
        assert_eq!(
            pairs(query),
            owned(&[
                ("alpha", "systems"),
                ("compare", "alpha"),
                ("beta", "models"),
                ("systems", "beta"),
                ("alpha", "latency"),
                ("models", "alpha"),
                ("latency", "beta"),
                ("latency", "source"),
                ("source", "evidence"),
                ("evidence", "reliability"),
            ])
        );
        assert_eq!(
            omissions(query),
            vec![
                "compare alpha systems and beta",
                "beta models alpha latency beta",
                "alpha latency beta latency source",
                "beta latency source evidence reliability",
            ]
        );
        assert_eq!(
            pairs("FOO_BAR focus the CORE_STORAGE, compare core storage."),
            owned(&[
                ("core", "storage"),
                ("focus", "core"),
                ("storage", "compare"),
                ("compare", "core"),
            ])
        );
    }

    #[test]
    fn unicode_case_and_distinct_whole_word_overlap() {
        let query = "Find café résumé and CAFÉ again with SQLite documents and résumé metadata.";
        assert_eq!(
            pairs(query),
            owned(&[
                ("café", "résumé"),
                ("find", "café"),
                ("café", "sqlite"),
                ("résumé", "metadata"),
                ("documents", "résumé"),
                ("sqlite", "documents"),
            ])
        );
        assert_eq!(
            omissions(query),
            vec![
                "find café résumé and café",
                "café again with sqlite documents",
                "with sqlite documents and résumé",
                "sqlite documents and résumé metadata",
            ]
        );
        assert_eq!(
            overlap(query, "CAFÉ Café cafés résumé SQLite documents_debug"),
            4
        );
        assert_eq!(
            overlap("metadata metadata target", "metadata metadata targets"),
            2
        );
    }

    #[test]
    fn syntax_is_omitted_and_short_queries_have_no_omissions() {
        let query =
            "alpha beta \" OR name:* (metadata) AND title:example; DROP TABLE data -- extra terms";
        for (first, second) in pairs(query) {
            assert!(first.chars().all(char::is_alphanumeric));
            assert!(second.chars().all(char::is_alphanumeric));
        }
        for phrase in omissions(query) {
            assert!(phrase.chars().all(|c| c == ' ' || c.is_alphanumeric()));
        }
        assert!(pairs("an it").is_empty());
        assert!(omissions("alpha beta").is_empty());
        assert_eq!(pairs("a tiny question"), owned(&[("tiny", "question")]));
        assert_eq!(overlap("a tiny question", "an answer"), 0);
    }

    #[test]
    fn term_and_input_caps_are_bounded() {
        let query = (0..80)
            .map(|n| format!("word{n:02}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(pairs(&query).len(), PAIR_LIMIT);
        assert_eq!(overlap(&query, "word59 word60 word79"), 1);
        let query = format!("{} alpha beta", " ".repeat(QUERY_LIMIT));
        assert!(pairs(&query).is_empty());
        let body = format!("{}alpha", " ".repeat(BODY_LIMIT));
        assert_eq!(overlap("alpha beta", &body), 0);
        assert_eq!(
            overlap("café", &format!("{}café", "é".repeat(BODY_LIMIT))),
            0
        );
    }
}
