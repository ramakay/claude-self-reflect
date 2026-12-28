use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;

pub struct Input<'a> {
    pub text: &'a str,
    pub thread: usize,
    pub role: &'a str,
    /// One-based ranks in rerank, hnsw_fetch, ce_rerank, passage_pool, passage_selected.
    /// Zero denotes absence.
    pub ranks: [usize; 5],
}

const STOP: &str = "a an the and or but if of to in on at by for with from as is are was were be been being it its this that these those there here what which who whom whose when where why how do does did done can could should would will shall may might must i me my we our you your he she they them their his her not no yes so than then too very just also about into over under again more most some any all each other such only own same few both up down out off once while during before after above below between through until against because have has had having get got make made use used using";

fn lowercase(text: &str) -> Cow<'_, str> {
    if !text.is_ascii() {
        Cow::Owned(text.to_lowercase())
    } else if text.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(text.to_ascii_lowercase())
    } else {
        Cow::Borrowed(text)
    }
}

fn tokenize_lowercase<'a>(
    text: &'a str,
    stop: &'a HashSet<&'a str>,
) -> impl Iterator<Item = &'a str> + 'a {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(move |word| word.len() >= 2 && !stop.contains(word))
        .map(|word| {
            if word.len() > 4 && word.ends_with('s') && !word.ends_with("ss") {
                &word[..word.len() - 1]
            } else {
                word
            }
        })
}

#[cfg(test)]
fn tokenize(text: &str, stop: &HashSet<&str>) -> Vec<String> {
    tokenize_lowercase(&lowercase(text), stop)
        .map(str::to_owned)
        .collect()
}

fn words<'a>(tokens: &[&'a str]) -> BTreeSet<&'a str> {
    tokens.iter().copied().collect()
}

fn bigrams<'a>(tokens: &[&'a str]) -> BTreeSet<(&'a str, &'a str)> {
    tokens.windows(2).map(|w| (w[0], w[1])).collect()
}

struct DocHits<'a> {
    words: BTreeSet<&'a str>,
    bigrams: usize,
    token_count: usize,
}

/// Retain only query and variant words and query bigrams. Borrow the canonical
/// query spelling so the document lowercase buffer can be discarded immediately.
fn document_hits<'a>(
    text: &str,
    stop: &HashSet<&str>,
    relevant: &HashSet<&'a str>,
    query_bigrams: &BTreeSet<(&'a str, &'a str)>,
) -> DocHits<'a> {
    let text = lowercase(text);
    let mut words = BTreeSet::new();
    let mut bigrams = BTreeSet::new();
    let mut token_count = 0;
    let mut previous = None;
    for token in tokenize_lowercase(&text, stop) {
        token_count += 1;
        let current = relevant.get(token).copied();
        if let Some(word) = current {
            words.insert(word);
            if let Some(previous_word) = previous {
                let pair = (previous_word, word);
                if query_bigrams.contains(&pair) {
                    bigrams.insert(pair);
                }
            }
        }
        // Irrelevant tokens still break adjacency. Tokens filtered by the
        // stop-word rule never reach this loop, as in the original bigrams.
        previous = current;
    }
    DocHits {
        words,
        bigrams: bigrams.len(),
        token_count,
    }
}

fn fraction<T: Ord>(query: &BTreeSet<T>, doc: &BTreeSet<T>) -> f64 {
    query.intersection(doc).count() as f64 / query.len().max(1) as f64
}

fn rank(rank: usize) -> f64 {
    if rank == 0 {
        0.0
    } else {
        1.0 / (rank as f64).sqrt()
    }
}

fn is_word(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

// Python re.I treats these four non-ASCII characters as ASCII letters, too.
fn folded(c: char) -> char {
    match c {
        '\u{0130}' | '\u{0131}' => 'i',
        '\u{017f}' => 's',
        '\u{212a}' => 'k',
        _ => c.to_ascii_lowercase(),
    }
}

fn has_phrase(text: &str, phrases: &[&str]) -> bool {
    if text.is_ascii() {
        let is_word = |b: u8| b == b'_' || b.is_ascii_alphanumeric();
        let bytes = text.as_bytes();
        let mut previous_word = false;
        for (start, &byte) in bytes.iter().enumerate() {
            let current_word = is_word(byte);
            if current_word
                && !previous_word
                && phrases.iter().any(|phrase| {
                    let end = start + phrase.len();
                    end <= bytes.len()
                        && (end == bytes.len() || !is_word(bytes[end]))
                        && bytes[start..end].eq_ignore_ascii_case(phrase.as_bytes())
                })
            {
                return true;
            }
            previous_word = current_word;
        }
        return false;
    }
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().any(|(start, c)| {
        is_word(*c)
            && (start == 0 || !is_word(chars[start - 1]))
            && phrases.iter().any(|phrase| {
                let end = start + phrase.len();
                end <= chars.len()
                    && (end == chars.len() || !is_word(chars[end]))
                    && chars[start..end]
                        .iter()
                        .copied()
                        .map(folded)
                        .eq(phrase.chars())
            })
    })
}

fn python_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}')
}

/// Columnwise population mean/std normalization, matching the page scorer.
fn normalize<const N: usize>(
    rows: &[[f64; N]],
    indices: &[usize],
    offset: f64,
    bound: f64,
) -> Vec<[f64; N]> {
    if indices.is_empty() {
        return Vec::new();
    }
    let mut mean = [0.0; N];
    let mut std = [0.0; N];
    let count = indices.len() as f64;
    for &index in indices {
        for c in 0..N {
            mean[c] += rows[index][c];
        }
    }
    for value in &mut mean {
        *value /= count;
    }
    for &index in indices {
        for c in 0..N {
            std[c] += (rows[index][c] - mean[c]).powi(2);
        }
    }
    for value in &mut std {
        *value = (*value / count).sqrt();
    }
    indices
        .iter()
        .map(|&index| {
            std::array::from_fn(|c| {
                ((rows[index][c] - mean[c]) / (offset + std[c])).clamp(-bound, bound)
            })
        })
        .collect()
}

/// Produces role8.py's 22 page-relative, 22 within-thread and 6 group features.
/// Rows are in deduplicated pool order, starting with up to five base passages.
pub fn features(query: &str, variants: &[&str], rows: &[Input<'_>]) -> Vec<([f64; 50], bool)> {
    if rows.is_empty() {
        return Vec::new();
    }
    static STOP_WORDS: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let stop = STOP_WORDS.get_or_init(|| STOP.split_whitespace().collect());
    let query_lowercase = lowercase(query);
    let query_tokens: Vec<_> = tokenize_lowercase(&query_lowercase, stop).collect();
    let main = words(&query_tokens);
    let query_bigrams = bigrams(&query_tokens);
    let anchors: BTreeSet<&str> = main
        .iter()
        .copied()
        .filter(|w| w.contains('_') || w.bytes().any(|c| c.is_ascii_digit()))
        .collect();
    let variant_lowercase: Vec<_> = variants.iter().map(|q| lowercase(q)).collect();
    let variant_sets: Vec<BTreeSet<&str>> = variant_lowercase
        .iter()
        .map(|text| tokenize_lowercase(text, stop).collect())
        .collect();
    let relevant: HashSet<&str> = main
        .iter()
        .chain(variant_sets.iter().flatten())
        .copied()
        .collect();
    let hits: Vec<_> = rows
        .iter()
        .map(|row| document_hits(row.text, stop, &relevant, &query_bigrams))
        .collect();
    let weights: BTreeMap<&str, f64> = main
        .iter()
        .map(|&w| {
            let df = hits.iter().filter(|hit| hit.words.contains(w)).count();
            (w, ((rows.len() + 1) as f64 / (df + 1) as f64).ln())
        })
        .collect();
    let total_weight = weights.values().sum::<f64>().max(0.01);
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut prior = BTreeMap::new();
    let mut literal = Vec::with_capacity(rows.len());
    let mut f = Vec::with_capacity(rows.len());
    for (j, row) in rows.iter().enumerate() {
        groups.entry(row.thread).or_default().push(j);
        let in_base = j < 5;
        if in_base {
            prior.insert(row.thread, rank(j + 1));
        }
        let doc = &hits[j].words;
        let bigram_fraction = hits[j].bigrams as f64 / query_bigrams.len().max(1) as f64;
        literal.push(bigram_fraction >= 0.4);
        let (mut area_max, mut area_sum) = (0.0_f64, 0.0);
        for variant in &variant_sets {
            let area = fraction(variant, doc);
            area_max = area_max.max(area);
            area_sum += area;
        }
        let area_mean = area_sum / variant_sets.len().max(1) as f64;
        let char_len = row.text.chars().count();
        let prefix_end = row
            .text
            .char_indices()
            .nth(160)
            .map_or(row.text.len(), |(i, _)| i);
        f.push([
            0.0,
            fraction(&main, doc),
            bigram_fraction,
            fraction(&anchors, doc),
            main.intersection(doc).map(|w| weights[w]).sum::<f64>() / total_weight,
            area_max,
            area_mean,
            rank(row.ranks[0]),
            rank(row.ranks[1]),
            rank(row.ranks[2]),
            rank(row.ranks[3]),
            rank(row.ranks[4]),
            in_base as u8 as f64,
            (row.role == "assistant") as u8 as f64,
            (row.role == "mixed") as u8 as f64,
            (row.role == "tool") as u8 as f64,
            (row.role == "user") as u8 as f64,
            (char_len as f64 / 800.0).min(1.0),
            row.text.trim_end_matches(python_space).ends_with('?') as u8 as f64,
            has_phrase(
                row.text,
                &[
                    "decided",
                    "fixed",
                    "landed",
                    "merged",
                    "solution",
                    "completed",
                    "recommend",
                    "because",
                    "resolved",
                    "shipped",
                ],
            ) as u8 as f64,
            has_phrase(
                &row.text[..prefix_end],
                &["will", "plan", "intend", "going to"],
            ) as u8 as f64,
            main.intersection(doc).count() as f64 / hits[j].token_count.max(1) as f64,
        ]);
    }
    let mut centered = vec![[0.0; 22]; rows.len()];
    let mut extra = vec![[0.0; 6]; rows.len()];
    for (thread, indices) in &groups {
        let block = normalize(&f, indices, 0.05, 2.0);
        let max_at = |c: usize| indices.iter().map(|&j| f[j][c]).fold(0.0_f64, f64::max);
        let aggregate = [
            prior.get(thread).copied().unwrap_or(0.0),
            (1.0 + indices.len() as f64).ln(),
            max_at(0),
            max_at(1),
            max_at(7),
            max_at(9),
        ];
        for (&j, row) in indices.iter().zip(block) {
            centered[j] = row.map(|x| 0.6 * x);
            extra[j] = aggregate;
        }
    }
    let all: Vec<usize> = (0..rows.len()).collect();
    let a = normalize(&f, &all, 0.03, 2.5);
    let z = normalize(&extra, &all, 0.03, 2.5);
    (0..rows.len())
        .map(|j| {
            let mut result = [0.0; 50];
            result[..22].copy_from_slice(&a[j]);
            result[22..44].copy_from_slice(&centered[j]);
            result[44..].copy_from_slice(&z[j]);
            (result, literal[j])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenization_matches_stop_filter_and_plural_rule() {
        let stop = STOP.split_whitespace().collect();
        assert_eq!(
            tokenize("the Boxes box SS axes cross A 1234 two _ab Ångström", &stop),
            ["boxe", "box", "ss", "axes", "cross", "1234", "two", "_ab", "ngstr"]
        );
    }

    #[test]
    fn document_hits_preserve_adjacency_stemming_and_token_count() {
        let stop = STOP.split_whitespace().collect();
        let relevant = HashSet::from(["alpha", "beta", "boxe", "kelvin"]);
        let query_bigrams = BTreeSet::from([("alpha", "beta"), ("beta", "boxe")]);
        let hits = document_hits(
            "Alpha filler BETA alpha and BETA beta Boxes KELVIN",
            &stop,
            &relevant,
            &query_bigrams,
        );
        assert_eq!(
            hits.words,
            BTreeSet::from(["alpha", "beta", "boxe", "kelvin"])
        );
        assert_eq!(hits.bigrams, 2);
        assert_eq!(hits.token_count, 8);

        let broken = document_hits("alpha filler beta", &stop, &relevant, &query_bigrams);
        assert_eq!(broken.bigrams, 0);
        let repeats = document_hits("alpha beta alpha beta", &stop, &relevant, &query_bigrams);
        assert_eq!(repeats.bigrams, 1);
    }

    #[test]
    fn phrase_boundaries_and_whitespace() {
        assert!(has_phrase("fixed, WILL;", &["fixed"]));
        assert!(!has_phrase("unfixed _fixed fixed9", &["fixed"]));
        assert!(has_phrase("ſhipped", &["shipped"]));
        assert!(!has_phrase("going  to", &["going to"]));
        assert_eq!("fixed?\u{001c}".trim_end_matches(python_space), "fixed?");
    }

    #[test]
    fn one_row_and_empty_page_normalize_to_zero() {
        assert!(features("one two", &[], &[]).is_empty());
        let rows = [Input {
            text: "one two",
            thread: 4,
            role: "assistant",
            ranks: [1, 2, 3, 4, 5],
        }];
        assert_eq!(
            features("one two", &["", "one"], &rows),
            vec![([0.0; 50], true)]
        );
    }

    #[test]
    fn page_and_group_normalization_are_independent() {
        let rows = [
            Input {
                text: "fixed alpha beta alpha",
                thread: 4,
                role: "assistant",
                ranks: [1, 0, 2, 0, 1],
            },
            Input {
                text: "alpha gamma",
                thread: 4,
                role: "tool",
                ranks: [0, 2, 1, 2, 2],
            },
            Input {
                text: "alpha beta?",
                thread: 5,
                role: "user",
                ranks: [2, 1, 0, 1, 3],
            },
        ];
        let output = features("alpha beta", &["gamma", ""], &rows);
        assert_eq!(
            output.iter().map(|row| row.1).collect::<Vec<_>>(),
            [true, false, true]
        );
        // Reference vector from role8.py page() for this three-passage fixture.
        let expected = [
            0.0,
            0.627_268_531_395_148_8,
            0.664_799_218_019_526_7,
            0.0,
            0.664_799_218_019_526_7,
            -0.664_799_218_019_526_6,
            -0.627_268_531_395_148_9,
            0.958_209_635_776_566_9,
            -1.2651981952026068,
            0.306_988_559_426_039_9,
            -1.2651981952026068,
            1.153_476_926_575_815,
            0.0,
            1.3295984360390534,
            0.0,
            -0.664_799_218_019_526_6,
            -0.664_799_218_019_526_6,
            0.2512667579736364,
            -0.664_799_218_019_526_6,
            1.3295984360390534,
            0.0,
            -0.627_268_531_395_148_8,
            0.0,
            0.5,
            0.545_454_545_454_545_4,
            0.0,
            0.545_454_545_454_545_4,
            -0.545_454_545_454_545_4,
            -0.5,
            0.545_454_545_454_545_4,
            -0.525_660_394_140_422_8,
            -0.4472867508856439,
            -0.525_660_394_140_422_8,
            0.4472867508856439,
            0.0,
            0.545_454_545_454_545_4,
            0.0,
            -0.545_454_545_454_545_4,
            0.0,
            0.07252747252747252,
            0.0,
            0.545_454_545_454_545_4,
            0.0,
            0.0,
            0.474_423_729_096_539_5,
            0.611_179_372_585_650_5,
            0.0,
            0.0,
            0.580_891_195_062_152_6,
            0.664_799_218_019_526_7,
        ];
        for (index, (actual, reference)) in output[0].0.iter().zip(expected).enumerate() {
            assert!(
                (actual - reference).abs() < 1e-12,
                "feature {index}: {actual} != {reference}"
            );
        }
        assert!((output[0].0[23] - 0.5).abs() < 1e-12);
        assert!((output[1].0[23] + 0.5).abs() < 1e-12);
        assert_eq!(output[2].0[23], 0.0);
        assert_eq!(output[0].0[44], output[1].0[44]);
        assert!(output[0].0[44] > output[2].0[44]);
        assert!(output[0].0[45] > output[2].0[45]);
        assert!(output[0].0[47].abs() < 1e-12);
    }
}
