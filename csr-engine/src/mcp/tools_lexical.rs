use crate::format::EnrichedResult;
use crate::import::ConversationChunk;
use std::collections::HashSet;

const WITNESS_ROWS: usize = 8;
const WITNESS_BODY_BYTES: usize = 8192;
const STOPWORDS: &str = "a an the and or but if as at by for from in into of on to up with about after before between over under through out off than then again once here there when where why how all any both each few more most other some such no nor only own same so too very can will just should now i me my myself we our ours ourselves you your yours yourself yourselves he him his himself she her hers herself it its itself they them their theirs themselves what which who whom this that these those am is are was were be been being have has had having do does did doing not could would may might must shall";
const SPANISH_STOPWORDS: &str = "a al algo ante aquel aquella aquellos aquellas así aunque bajo cada como con cual cuando de del donde el él ella ellas ello ellos en entre era eran es esa esas ese eso esos esta está estaban estamos están estar estas este esto estos fue fueron ha han hasta hay la las le les lo los más me mi mis mucho muy nada ni nos nosotros o os otra otro para pero poco por porque pues que qué quien se ser si sí sin sobre son su sus te tiene todo tu tus un una unas uno unos usted ustedes ya yo";

pub(super) fn is_japanese(c: char) -> bool {
    matches!(
        c,
        '\u{3041}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ff66}'..='\u{ff9f}'
    )
}

pub(super) fn weak_lexical(query: &str, witnessed: bool) -> bool {
    !witnessed && (query.split_whitespace().take(4).count() == 4 || query.chars().any(is_japanese))
}

fn words(text: &str, bytes: usize, limit: usize) -> impl Iterator<Item = &str> {
    let delimiter = |c: char| !c.is_alphanumeric() && c != '_';
    let end = text.floor_char_boundary(bytes.min(text.len()));
    let prefix = &text[..end];
    let whole = if end == text.len() {
        prefix
    } else {
        &prefix[..prefix.rfind(delimiter).unwrap_or(0)]
    };
    whole.split(delimiter).filter(|s| !s.is_empty()).take(limit)
}

/// Keep the fusion order and the BM25 witness window. Prefix promotions may
/// lead fusion, but only their original BM25 rank can earn a witness slot.
pub(super) fn rank_keywords(
    chunks: &[(ConversationChunk, usize, f64)],
    reflections: &[(String, usize, f64)],
    prefixes: &[String],
) -> (Vec<String>, Vec<String>) {
    let mut ranking: Vec<_> = chunks
        .iter()
        .map(|(chunk, ordinal, bm25)| (chunk.id.as_str(), *ordinal, *bm25))
        .chain(
            reflections
                .iter()
                .map(|(id, ordinal, bm25)| (id.as_str(), *ordinal, *bm25)),
        )
        .collect();
    ranking.sort_by(|left, right| {
        left.2
            .total_cmp(&right.2)
            .then_with(|| left.1.cmp(&right.1))
            .then_with(|| left.0.cmp(right.0))
    });
    let mut seen = HashSet::new();
    let witness = ranking
        .iter()
        .map(|(id, _, _)| *id)
        .filter(|id| seen.insert(*id))
        .take(WITNESS_ROWS)
        .map(str::to_owned)
        .collect();
    seen.clear();
    let fusion = prefixes
        .iter()
        .map(String::as_str)
        .chain(ranking.into_iter().map(|(id, _, _)| id))
        .filter(|id| seen.insert(*id))
        .map(str::to_owned)
        .collect();
    (fusion, witness)
}

/// Match a bounded phrase against eligible BM25 hits. For short or unspaced
/// Japanese, require the complete query in the witness's text.
pub(super) fn phrase_witness<'a>(
    query: &str,
    fts: &'a [String],
    rows: &[EnrichedResult],
    eligible: impl Fn(&EnrichedResult) -> bool,
) -> Option<&'a String> {
    let (tokens, substantive): (Vec<_>, Vec<_>) = words(query, 2048, 128)
        .map(|raw| {
            let word = raw.to_lowercase();
            let substantive = word.len() >= 2
                && !STOPWORDS.split_ascii_whitespace().any(|stop| stop == word)
                && !(raw == word
                    && SPANISH_STOPWORDS
                        .split_ascii_whitespace()
                        .any(|stop| stop == word));
            (word, substantive)
        })
        .unzip();
    let rows: Vec<_> = fts
        .iter()
        .take(WITNESS_ROWS)
        .filter_map(|id| {
            let row = rows.iter().find(|r| r.chunk.id == *id)?;
            eligible(row).then_some((id, row.chunk.content.as_str()))
        })
        .collect();
    let query = query.trim();
    if query.len() <= 2048
        && query.split_whitespace().take(4).count() < 4
        && query.chars().filter(|&c| is_japanese(c)).take(2).count() == 2
    {
        if let Some((id, _)) = rows.iter().find(|(_, body)| {
            let end = body.floor_char_boundary(WITNESS_BODY_BYTES.min(body.len()));
            body[..end].contains(query)
        }) {
            return Some(*id);
        }
    }
    let bodies: Vec<_> = rows
        .into_iter()
        .map(|(id, body)| {
            let tokens = words(body, WITNESS_BODY_BYTES, 512)
                .map(str::to_lowercase)
                .collect::<Vec<_>>();
            (id, tokens)
        })
        .collect();
    for length in (4..=WITNESS_ROWS.min(tokens.len())).rev() {
        let spaces = length - 1;
        let phrases: HashSet<_> = tokens
            .windows(length)
            .zip(substantive.windows(length))
            .filter(|(span, flags)| {
                flags.iter().filter(|&&v| v).count() >= 2
                    && span.iter().map(String::len).sum::<usize>() + spaces >= 18
            })
            .map(|(span, _)| span)
            .collect();
        if !phrases.is_empty() {
            if let Some((id, _)) = bodies
                .iter()
                .find(|(_, body)| body.windows(length).any(|span| phrases.contains(span)))
            {
                return Some(*id);
            }
        }
    }
    None
}
