//! Question echoes: result rows that only restate the question.
//!
//! A conversation in which someone asked "why did we X?" leaves several rows
//! that carry the question and nothing else: the raw chunk (the question plus
//! one line of assistant narration), the extraction (`## User Request <q>` and
//! its signature) and the session story (`<q> --- Signature: {...}`). Their
//! words match the next person's identical question better than the answer
//! does, so they outrank it, and the person is shown their own question back.
//!
//! The rule judges the whole row. A row is an echo only when every sentence in
//! it is one of a closed list: a question (it ends with `?`, or it is the
//! query itself, word for word near enough), a session status word, a bare
//! path, or a progress announcement. Nothing is cut off the row before it is
//! judged, so a statement anywhere in it, an answer, a fix, an open issue,
//! keeps it where it is. A row the list does not explain abstains. A repeated
//! question whose row also states an answer is not an echo, and a question
//! the corpus never answered is still recalled (it sinks, it is not dropped).

use std::sync::LazyLock;

use regex::Regex;

/// Longest the stripped body of an echo can be. A longer body is carrying
/// something besides a restated question.
const MAX_ECHO_CHARS: usize = 700;

/// Longest a narration sentence can be and still count as filler.
const MAX_FILLER_CHARS: usize = 160;

/// Prefixes the result renderers put in front of a row's text.
const ROW_PREFIXES: [&str; 5] = [
    "[keyword] ",
    "[story] ",
    "[reflection] ",
    "[narrative] ",
    "[episode] ",
];

/// Rendered tool markers (`[ToolSearch: ...]`, `[mcp__server__tool: ...]`,
/// `[Read: ...]`): the importer's one-line rendering of a call, which says what
/// was looked at and never what was found.
static TOOL_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\[(?:mcp__[A-Za-z0-9_\-]+|ToolSearch|Read|Bash|Grep|Glob|Task|Agent|Skill|WebSearch|WebFetch)(?::[^\]\n]*)?\]",
    )
    .expect("tool marker regex")
});

/// The only words a progress announcement is made of. Closed: a sentence with
/// a word outside it (`Searching the old index took thirty seconds.`) is a
/// statement and may hold the answer.
const FILLER_WORDS: &str = "up|into|at|through|for|in|on|past|prior|previous|earlier|the|our|that|this|it|my|memory|memories|csr|session|sessions|conversation|conversations|history|again|now|more|related|relevant|what|how|why|whether|if|actual|reasoning|answer|details|context|commit";

/// Assistant narration that announces work without reporting a result: a
/// whole line that is a progress phrase (`Checking past sessions for the actual
/// reasoning.`, `Let me look.`, `Searching past sessions...`) and nothing else.
static FILLER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^(?:(?:checking|searching|looking|digging|scanning|querying|consulting|fetching|pulling|loading|grepping)|(?:let me|let\x27s|let us|i\x27ll|i will|i\x27m going to|i am going to) (?:check|look|search|find|see|pull|dig|query|try|run|grep|open|fetch|consult|scan|read))(?: (?:{FILLER_WORDS}))*\s*(?:\x{{2026}}|\.\.\.|[.!])?$|^(?:one moment|one sec|on it|sure|okay|ok)\s*(?:\x{{2026}}|\.\.\.|[.!])?$"
    ))
    .expect("filler regex")
});

/// The outcome words a session story appends to its request. They report that
/// a session ended, not what it found.
static STATUS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:completed successfully|partially completed|completed|failed|abandoned|interrupted|in progress|resolved errors during session)\.?$",
    )
    .expect("status regex")
});

/// A line that is only file paths, optionally led by a line count: what a
/// `Read` or `ls` left behind. It names what was looked at, not what was found.
static PATH_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\d+\s+)?/\S+(?:\s+(?:\d+\s+)?/\S+)*$").expect("path-only regex")
});

/// Share of the query's distinct lowercase words a sentence without a question
/// mark must repeat to count as the query typed again. Measured on the live
/// askings of the ten known-answer questions: the earlier typings sit at 0.71 to
/// 1.00 of the query's words; the nearest different question or sentence at
/// 0.62 or below.
const NEAR_QUERY_COVERAGE: f64 = 0.7;

/// Words a restatement may add to the query. It says nothing new: one stray
/// word (a number, a quote, a name) at most.
const MAX_ADDED_WORDS: usize = 1;

/// A query shorter than this has too few words to tell a restatement from a
/// row that merely mentions them: the rule abstains.
const MIN_QUERY_WORDS: usize = 3;

/// Most words a sentence can have and still be the query restated.
const MAX_NEAR_QUERY_WORDS: usize = 30;

fn words(text: &str) -> std::collections::HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether `sentence` is the query typed again without its question mark.
fn restates_query(sentence: &str, query: &str) -> bool {
    let sentence = words(sentence);
    let query = words(query);
    if query.len() < MIN_QUERY_WORDS || sentence.is_empty() || sentence.len() > MAX_NEAR_QUERY_WORDS
    {
        return false;
    }
    let shared = sentence.intersection(&query).count();
    let added = sentence.len() - shared;
    added <= MAX_ADDED_WORDS && shared as f64 / query.len() as f64 >= NEAR_QUERY_COVERAGE
}

/// Whether `content`, after its row prefixes, labels, JSON signature and tool
/// markers are set aside, is only a restatement of the question `query` with
/// no answer in it.
pub fn is_question_echo(content: &str, query: &str) -> bool {
    let body = strip_scaffolding(content);
    if body.chars().count() > MAX_ECHO_CHARS {
        return false;
    }
    let sentences = sentences(&body);
    let mut questions = 0;
    for sentence in &sentences {
        let text = sentence.text.as_str();
        if text.trim_end_matches('.').ends_with('?') || restates_query(text, query) {
            questions += 1;
        } else if !(STATUS.is_match(text)
            || PATH_ONLY.is_match(text)
            || (sentence.whole_line && is_filler(text)))
        {
            return false;
        }
    }
    questions > 0
}

// ---------------------------------------------------------------------------
// Runtime drop: rows that are CSR's own output or a logged copy of the query
// ---------------------------------------------------------------------------
//
// A recall candidate that is CSR's own output, or the log of the very query
// being asked, is not evidence about anything: it is the search showing itself
// to itself. The cross-encoder scores such a row highly (it repeats the query's
// words) and lifts it into its pool, so these rows are left out BEFORE the pool
// is built. The rule judges what the row is, by who wrote it and how it is
// shaped, never by its similarity to the query, and it abstains when unsure.

/// Why a candidate row is left out of recall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeDrop {
    /// The row is CSR's own emission (an injected block pasted into the
    /// conversation, or a whole search-result / `csr_why` payload).
    CsrEmission,
    /// The row is a logged copy of the query being asked.
    QueryCopy,
}

/// Shortest query (folded characters) a logged copy is looked for with. A
/// shorter one is a word or two that any chunk may hold.
const MIN_COPY_QUERY_CHARS: usize = 20;

/// Fewest words a query needs for a logged copy to be looked for.
const MIN_COPY_QUERY_WORDS: usize = 3;

/// How far back (bytes) from where the query sits in a row to read for the
/// call or field it is the argument of.
const LOGGED_ARG_WINDOW: usize = 160;

/// What stands right before a query that was passed to a search: the CSR tool
/// name a call rendering opens with (`[mcp__claude-self-reflect__csr_reflect_on_past: `),
/// a `csr_*` call, a `query` key (`"query": "`, `{'query': '`, `query=`), a
/// result envelope's `<q>` or a log's `q=`.
static LOGGED_ARG_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?is)(?:mcp__claude[-_]self[-_]reflect__[a-z_]+|csr_[a-z_]+|\bquery|<q>|\bq=)["']?\s*[:=(]?\s*["'\[{(]*\s*$"#,
    )
    .expect("logged argument regex")
});

/// `text` folded for comparison: lowercase letters and digits, every other run
/// of characters one space, no edge spaces. The second value maps each folded
/// character to the byte offset in `text` it came from.
fn fold(text: &str) -> (String, Vec<usize>) {
    let mut folded = String::with_capacity(text.len());
    let mut at = Vec::with_capacity(text.len());
    let mut gap = true;
    for (offset, c) in text.char_indices() {
        if c.is_alphanumeric() {
            for lower in c.to_lowercase() {
                folded.push(lower);
                at.push(offset);
            }
            gap = false;
        } else if !gap {
            folded.push(' ');
            at.push(offset);
            gap = true;
        }
    }
    if folded.ends_with(' ') {
        folded.pop();
        at.pop();
    }
    (folded, at)
}

/// Where in `text` the folded `needle` first sits as whole words: its byte
/// offset in `text`, and whether the row is nothing before it.
fn find_folded(text: &str, needle: &str) -> Option<(usize, bool)> {
    let (folded, at) = fold(text);
    for (byte, _) in folded.match_indices(needle) {
        let before_ok = byte == 0 || folded.as_bytes()[byte - 1] == b' ';
        let end = byte + needle.len();
        let after_ok = end == folded.len() || folded.as_bytes()[end] == b' ';
        if before_ok && after_ok {
            // `at` is per folded character; the match starts on a character
            // boundary, so count characters up to it.
            let chars_before = folded[..byte].chars().count();
            return Some((at[chars_before], byte == 0));
        }
    }
    None
}

/// Whether `content`, a recall row written by `author`, is a logged copy of
/// `query`: the whole query (as words, case and punctuation aside) sits in it
/// and the row is a record of the query being run, not prose that happens to
/// repeat it.
///
/// - A tool result holding the whole query is a log, a dump or a replay of the
///   call: tool output is never the answer to a search for its own arguments.
/// - A user or assistant row holds it as a copy when the query is the argument
///   of a call (`[mcp__claude-self-reflect__csr_reflect_on_past: <query>]`,
///   `"query": "<query>"`, `<q>...</q>`, `q='...'`), or when a person's row
///   opens with it (the prompt typed as the query).
///
/// A query of fewer than [`MIN_COPY_QUERY_WORDS`] words or
/// [`MIN_COPY_QUERY_CHARS`] characters abstains; so does a plan document, which
/// holds a question and its answer on purpose.
pub fn is_logged_query_copy(
    content: &str,
    author: Option<crate::provenance::Speaker>,
    conversation_id: &str,
    query: &str,
) -> bool {
    use crate::provenance::Speaker;
    if conversation_id.starts_with("plan:") {
        return false;
    }
    let (needle, _) = fold(query);
    if needle.chars().count() < MIN_COPY_QUERY_CHARS
        || needle.split(' ').count() < MIN_COPY_QUERY_WORDS
    {
        return false;
    }
    let Some((offset, opens)) = find_folded(content, &needle) else {
        return false;
    };
    if author == Some(Speaker::ToolResult) {
        return true;
    }
    if opens && author == Some(Speaker::User) {
        return true;
    }
    let start = content.floor_char_boundary(offset.saturating_sub(LOGGED_ARG_WINDOW));
    LOGGED_ARG_TAIL.is_match(&content[start..offset])
}

/// Whether `content` holds the whole `query`, as words (case and punctuation
/// aside), whoever wrote the row. A query under [`MIN_COPY_QUERY_CHARS`]
/// characters or [`MIN_COPY_QUERY_WORDS`] words abstains. The caller decides
/// whether a copy matters: in a session that ran the eval rig, a row that
/// quotes the audit question is the rig's own copy of it.
pub fn quotes_query(content: &str, query: &str) -> bool {
    let (needle, _) = fold(query);
    needle.chars().count() >= MIN_COPY_QUERY_CHARS
        && needle.split(' ').count() >= MIN_COPY_QUERY_WORDS
        && find_folded(content, &needle).is_some()
}

/// The reason a transcript row is left out of recall, or `None` to keep it.
/// `author` is the row's provenance author (`None`: no provenance row, a legacy
/// chunk). A CSR emission is looked for only in what a person or Claude wrote:
/// a tool result that quotes CSR's text is a mention (a code read of this
/// repository is the answer to a question about it), and only a whole payload
/// is CSR's own.
pub fn runtime_drop(
    content: &str,
    author: Option<crate::provenance::Speaker>,
    conversation_id: &str,
    query: &str,
) -> Option<RuntimeDrop> {
    use crate::provenance::Speaker;
    let body = content.strip_prefix("[keyword] ").unwrap_or(content);
    let prose = author != Some(Speaker::ToolResult)
        && !conversation_id.starts_with("plan:")
        && !conversation_id.starts_with("codex:");
    if (prose && crate::extraction::provenance::is_csr_emission(body))
        || crate::import::contamination::is_csr_tool_payload(body)
    {
        return Some(RuntimeDrop::CsrEmission);
    }
    is_logged_query_copy(body, author, conversation_id, query).then_some(RuntimeDrop::QueryCopy)
}

/// A progress announcement short enough to carry no finding.
fn is_filler(sentence: &str) -> bool {
    sentence.chars().count() <= MAX_FILLER_CHARS && FILLER.is_match(sentence)
}

/// `content` without its row prefixes, the labels a derivation writes, its JSON
/// signature and rendered tool markers. Nothing else is removed: every
/// sentence that remains is judged. A session episode, stored as a JSON
/// object, is reduced to the text of its slots.
fn strip_scaffolding(content: &str) -> String {
    let mut text = content.trim_start();
    while let Some(rest) = ROW_PREFIXES
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
    {
        text = rest.trim_start();
    }
    if let Some(episode) = episode_text(text) {
        return TOOL_MARKER.replace_all(&episode, " ").into_owned();
    }
    let mut kept = String::new();
    for line in text.lines() {
        let line = without_signature(line);
        let line = without_label(&line);
        if line.chars().all(|c| matches!(c, '-' | '=' | ' ')) {
            continue;
        }
        kept.push_str(line);
        kept.push('\n');
    }
    let text = kept.trim_end().trim_end_matches('-');
    TOOL_MARKER.replace_all(text, " ").into_owned()
}

/// The labels a derivation puts in front of its content. The label is
/// scaffolding; what follows it on the line and below it is content.
const SCAFFOLD_LABELS: [&str; 6] = [
    "## User Request",
    "## Validation",
    "## Error Recovery",
    "## Solution Pattern",
    "## Code Context",
    "Context:",
];

fn without_label(line: &str) -> &str {
    let mut line = line.trim();
    while let Some(rest) = SCAFFOLD_LABELS
        .iter()
        .find_map(|label| line.strip_prefix(label))
    {
        line = rest.trim_start();
    }
    line
}

/// The first key of the signature JSON a derivation appends, for a signature
/// the chunk boundary cut before it closed.
const SIGNATURE_OPEN: &str = "{\"completion_status\"";

/// `line` without its derivation signature (`Signature: {json}`): only a
/// signature that is JSON (or the start of the one the derivation writes) goes.
/// `Signature: Ed25519 with key id K1.` is prose and stays.
fn without_signature(line: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let Some(at) = line.find("Signature:") else {
        return Cow::Borrowed(line);
    };
    let before = &line[..at];
    let rest = line[at + "Signature:".len()..].trim_start();
    if !rest.starts_with('{') {
        return Cow::Borrowed(line);
    }
    let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<serde_json::Value>();
    match stream.next() {
        Some(Ok(value)) if value.is_object() => {
            Cow::Owned(format!("{before} {}", &rest[stream.byte_offset()..]))
        }
        _ if rest.starts_with(SIGNATURE_OPEN) => Cow::Owned(before.to_string()),
        _ => Cow::Borrowed(line),
    }
}

/// The request, findings and open items of a session episode row (its
/// `investigated` slot lists files looked at, never a finding, so it is left out)
/// (`{"schema":"v2","request":...,"completed":...}`), one per line, or `None`
/// when `text` is not an episode.
fn episode_text(text: &str) -> Option<String> {
    if !text.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    object.get("schema")?;
    let mut out = String::new();
    for slot in [
        "request",
        "investigated",
        "completed",
        "next_steps",
        "blockers",
    ] {
        match object.get(slot) {
            Some(serde_json::Value::String(line)) => {
                out.push_str(line);
                out.push('\n');
            }
            Some(serde_json::Value::Array(lines)) => {
                for line in lines.iter().filter_map(serde_json::Value::as_str) {
                    out.push_str(line);
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
    (!out.is_empty()).then_some(out)
}

/// One sentence of a body.
struct Sentence {
    text: String,
    /// The only sentence on its line.
    whole_line: bool,
}

/// The sentences of `body`: split at line breaks and at a `.`, `?` or `!`
/// followed by whitespace, each kept with its terminator.
fn sentences(body: &str) -> Vec<Sentence> {
    let mut out = Vec::new();
    for line in body.lines() {
        let first = out.len();
        let mut current = String::new();
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            current.push(c);
            let ends =
                matches!(c, '.' | '?' | '!') && chars.peek().is_none_or(|n| n.is_whitespace());
            if ends {
                push_sentence(&mut out, &mut current);
            }
        }
        push_sentence(&mut out, &mut current);
        if out.len() - first == 1 {
            out[first].whole_line = true;
        }
    }
    out
}

fn push_sentence(out: &mut Vec<Sentence>, current: &mut String) {
    let text = current
        .trim()
        .trim_matches(|c: char| matches!(c, '"' | '\u{201c}' | '\u{201d}' | '-' | '*'))
        .trim()
        .to_string();
    if text.chars().any(char::is_alphanumeric) {
        out.push(Sentence {
            text,
            whole_line: false,
        });
    }
    current.clear();
}
