//! Is a prompt something the person asked, or something they pasted? The pane quotes a person's
//! last prompt back to them ("Last asked before it ended: …"). A pasted router status page
//! (`Firmware=V7.2.8.8_5.1.24 RegionTag=RBRE960_NA …`, seen on a clean install), a JSON body, a
//! log or a hash is not a question anyone wants read back: the picker skips it and takes the last
//! real one, or shows nothing.
use std::sync::LazyLock;

static KEY_VALUE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"^[A-Za-z_][\w.\-]*[=:][^\s=]*$"#).unwrap());
static LOG_LINE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(concat!(
        r#"^\s*(?:\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}|\d{2}:\d{2}:\d{2}|\[?(?:TRACE|DEBUG|INFO|WARN"#,
        r#"|WARNING|ERROR|FATAL)\]?[\s:]|at\s+\S+\s*\(|\s*File ".*", line \d+)"#,
    ))
    .unwrap()
});
/// A word as people write one, in any script: letters and the marks that join them (Devanagari
/// vowel signs, Vietnamese tones), maybe an apostrophe or a hyphen, maybe closing punctuation
/// (Latin, the Devanagari danda, CJK full stops and commas).
static WORD: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"^[("“'«]?\p{L}[\p{L}\p{M}'’\-]*[)"”'»]?[.,;:!?।॥。、，？！]*$"#).unwrap()
});
/// A character of a script written without spaces between words: a sentence in it is one long
/// token, not a blob.
static UNSPACED: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[\p{Han}\p{Hiragana}\p{Katakana}\p{Thai}\p{Lao}\p{Khmer}\p{Myanmar}]")
        .unwrap()
});

/// True when most of `token`'s characters come from a script written without spaces.
fn unspaced_run(token: &str) -> bool {
    UNSPACED.find_iter(token).count() * 2 > token.chars().count()
}

/// True when `token` reads as a file path: two or more `/`, every part between them short. A
/// base64 blob holds a `/` now and then, but with long runs between.
fn file_path(token: &str) -> bool {
    token.matches('/').count() >= 2 && token.split('/').all(|part| part.chars().count() <= 30)
}

/// True when `text` reads as pasted data, not as something a person asked.
pub fn is_paste(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    // JSON (or the start of it): an object or array, or `"key":` pairs throughout.
    if (text.starts_with('{') || text.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(text).is_ok()
    {
        return true;
    }
    if text.matches("\":").count() >= 3 {
        return true;
    }
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.len() >= 2 && lines.iter().filter(|l| LOG_LINE.is_match(l)).count() * 2 >= lines.len()
    {
        return true;
    }
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let count = tokens.len();
    // key=value runs: three or more, and most of what was typed.
    let pairs = tokens
        .iter()
        .filter(|t| KEY_VALUE.is_match(t) && t.contains('='))
        .count();
    if pairs >= 3 && pairs * 2 >= count {
        return true;
    }
    // Long tokens without spaces (hashes, base64, minified code) make up most of it. A link or a
    // file path is something people type around their question, and a Japanese, Chinese or Thai
    // sentence is one token because those scripts put no spaces between words.
    let long: usize = tokens
        .iter()
        .filter(|t| {
            t.chars().count() > 40 && !t.contains("://") && !file_path(t) && !unspaced_run(t)
        })
        .map(|t| t.len())
        .sum();
    if long * 2 > text.len() {
        return true;
    }
    // Mostly not words.
    let words = tokens.iter().filter(|t| WORD.is_match(t)).count();
    count >= 6 && words * 5 < count * 2
}
