//! The one place that decides what a keyword is.
//!
//! The index and the question go through the same function, so they cannot
//! disagree. A word is a run of letters and digits. A run of Chinese, Japanese
//! or Korean characters has no spaces to cut at, so it becomes its overlapping
//! pairs: a question then matches a clause that shares any two characters with
//! it. FTS5 folds accents and takes English endings off afterwards.

use std::collections::HashSet;
use std::sync::LazyLock;

use rust_stemmers::{Algorithm, Stemmer};

/// Stems a question does not look for when the store's model reads English:
/// the English list of the method the search follows (see NOTICE).
static ENGLISH_STOPS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("../../assets/stopwords/english.txt")
        .lines()
        .collect()
});

/// The same for a store of many languages: the English list and those of the
/// other languages, without Chinese, Japanese and Korean, which are cut into
/// pairs of characters.
static MANY_STOPS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("../../assets/stopwords/all-but-cjk.txt")
        .lines()
        .collect()
});

/// Words so common in English that they only add noise to a ranking.
const STOP_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it",
    "no", "not", "of", "on", "or", "such", "that", "the", "their", "then", "there", "these",
    "they", "this", "to", "was", "will", "with",
];

/// Longer runs are hashes and payloads. The head of one still finds it.
const MAX_WORD_CHARS: usize = 64;

fn is_paired(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}'
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{2fa1f}')
}

/// Hand every word of `text` to `take`, in order.
fn each_word(text: &str, mut take: impl FnMut(&str)) {
    let mut word = String::new();
    let mut run: Vec<char> = Vec::new();
    let mut pair = String::new();
    let mut end_word = |word: &mut String| {
        if !word.is_empty() && !STOP_WORDS.contains(&word.as_str()) {
            take(word);
        }
        word.clear();
    };
    let mut held = 0;
    for c in text.chars() {
        if is_paired(c) {
            end_word(&mut word);
            held = 0;
            if let Some(&before) = run.last() {
                pair.push(before);
                pair.push(c);
                end_word(&mut pair);
            }
            run.push(c);
            continue;
        }
        if run.len() == 1 {
            pair.push(run[0]);
            end_word(&mut pair);
        }
        run.clear();
        if !c.is_alphanumeric() {
            end_word(&mut word);
            held = 0;
        } else if held < MAX_WORD_CHARS {
            held += 1;
            word.extend(c.to_lowercase());
        }
    }
    if run.len() == 1 {
        pair.push(run[0]);
        end_word(&mut pair);
    }
    end_word(&mut word);
}

/// The text the keyword index is given for `text`.
pub fn indexed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    each_word(text, |word| {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    });
    out
}

/// The different words of a text, in order.
pub fn different(text: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    each_word(text, |word| {
        if !words.iter().any(|known| known == word) {
            words.push(word.to_owned());
        }
    });
    words
}

/// The words a question is looked up by: its different words without those so
/// common that they steer a ranking. A word is judged after its English ending
/// is taken off, as the method the search follows does, so "does" (stem "doe")
/// still counts where "do" does not. A question of nothing but such words keeps
/// them all. Only the question is judged: the index holds every word.
/// `many_languages` says the store's model is the one for many languages.
pub fn question(text: &str, many_languages: bool) -> Vec<String> {
    let words = different(text);
    let stops: &HashSet<&str> = if many_languages {
        &MANY_STOPS
    } else {
        &ENGLISH_STOPS
    };
    let stemmer = Stemmer::create(Algorithm::English);
    let telling: Vec<String> = words
        .iter()
        .filter(|word| !stops.contains(stemmer.stem(word).as_ref()))
        .cloned()
        .collect();
    if telling.is_empty() {
        words
    } else {
        telling
    }
}

/// How long a text is to the keyword score: the words the index holds for it,
/// without those `question` takes for filler. By the English list and by that
/// of many languages, in one reading of the text.
pub fn telling_lengths(text: &str) -> [usize; 2] {
    let stemmer = Stemmer::create(Algorithm::English);
    let mut lengths = [0; 2];
    each_word(text, |word| {
        let stem = stemmer.stem(word);
        lengths[0] += usize::from(!ENGLISH_STOPS.contains(stem.as_ref()));
        lengths[1] += usize::from(!MANY_STOPS.contains(stem.as_ref()));
    });
    lengths
}

/// An FTS5 query that matches a row holding any of `words`. A single Chinese
/// character is no pair, so it stands for every pair it begins.
pub fn any_of(words: &[String]) -> Option<String> {
    let parts: Vec<String> = words
        .iter()
        .map(|word| {
            let mut chars = word.chars();
            let alone = chars.next().is_some_and(is_paired) && chars.next().is_none();
            format!("\"{word}\"{}", if alone { " *" } else { "" })
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" OR "))
}

/// An FTS5 query for the words of `text` side by side, or `None` when it holds
/// no word. The caller still compares the letters: the index drops punctuation
/// and endings.
pub fn phrase(text: &str) -> Option<String> {
    let words = indexed(text);
    (!words.is_empty()).then(|| format!("\"{words}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_names_split_where_the_index_splits_and_stop_words_go() {
        assert_eq!(
            indexed("The fts5_query_words() of v1.4.0 is in Queries.rs"),
            "fts5 query words v1 4 0 queries rs"
        );
    }

    #[test]
    fn a_chinese_clause_becomes_pairs_and_mixed_text_keeps_its_words() {
        assert_eq!(indexed("部署失败"), "部署 署失 失败");
        assert_eq!(indexed("用Rust重写，好"), "用 rust 重写 好");
        assert_eq!(indexed("カタカナ"), "カタ タカ カナ");
        assert_eq!(indexed("배포 실패"), "배포 실패");
    }

    #[test]
    fn a_question_holds_each_word_once_and_matches_any_of_them() {
        let words = question("deploy the Deploy script, deploy", false);
        assert_eq!(words, ["deploy", "script"]);
        assert_eq!(any_of(&words).unwrap(), "\"deploy\" OR \"script\"");
        assert_eq!(any_of(&question("锁", true)).unwrap(), "\"锁\" *");
        assert_eq!(any_of(&question("to be or not", false)), None);
    }

    #[test]
    fn a_question_is_looked_up_without_its_filler_words() {
        // "why", "does" and "before" stem to words the list does not hold.
        let asked = "Why does the door stick, and what did we do about it before?";
        assert_eq!(
            question(asked, false),
            ["why", "does", "door", "stick", "before"]
        );
        // Nothing but filler: all of it stays.
        assert_eq!(
            question("what did you do", false),
            ["what", "did", "you", "do"]
        );
        // Another language's filler goes where the store holds many.
        assert_eq!(
            question("por que a porta emperra", true),
            ["porta", "emperra"]
        );
        assert!(question("por que a porta emperra", false).contains(&"que".to_owned()));
        // The index still holds every word.
        assert!(indexed("what did we do").contains("what did we do"));
    }

    #[test]
    fn a_long_run_is_cut_the_same_way_on_both_sides() {
        let hash = "a1".repeat(80);
        assert_eq!(indexed(&hash).chars().count(), MAX_WORD_CHARS);
        assert_eq!(phrase(&hash).unwrap(), format!("\"{}\"", indexed(&hash)));
    }

    #[test]
    fn the_pairs_are_found_through_fts5() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(super::super::store::WORDS_TABLE).unwrap();
        let text = "我们决定先回滚到上一个版本，再排查配置问题。";
        db.execute(
            "INSERT INTO words(rowid, text) VALUES (7, ?1)",
            [indexed(text)],
        )
        .unwrap();
        for ask in ["为什么要回滚？", "滚", "上一个版本"] {
            let found: i64 = db
                .query_row(
                    "SELECT rowid FROM words WHERE words MATCH ?1",
                    [any_of(&question(ask, true)).unwrap()],
                    |row| row.get(0),
                )
                .unwrap_or_else(|e| panic!("{ask}: {e}"));
            assert_eq!(found, 7);
        }
    }
}
