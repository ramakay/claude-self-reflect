//! CSR tool payloads that reached the corpus outside a CSR tool block.
//!
//! The importer drops CSR's own MCP tool calls and their bound results by tool
//! name. That structure is missing wherever CSR's output travels as plain
//! text: a Bash or script run that calls the binary, a Codex `exec` that calls
//! the tool from JavaScript, a persisted tool-result file, a paste, and every
//! row imported before the structural rule existed.
//!
//! Mostly search-side. Import drops a tool result by the tool's name, because
//! a grammar match that is wrong there costs data; search uses this module to
//! re-order, where a wrong verdict costs a rank. Import calls it in one place,
//! as the last of several keys: a line a Codex script printed, in the output
//! of a script that calls CSR, that is whole the JSON of one MCP result whose
//! text passes the strict [`is_whole_search_envelope`]
//! (`crate::import::is_printed_csr_result_line`).
//!
//! A whitelist, and it abstains. A row is a payload only when the WHOLE row is
//! what an emitter writes (`format::format_search_results`,
//! `format_why_labeled`, or the importer's one-line rendering of a CSR tool
//! call), with nothing but whitespace around it. Text that holds a payload and
//! says more (a result followed by the analysis of it, a call marker with a
//! fix after it), a chunk cut out of the middle of an emission and prose that
//! quotes the format are not payloads: they keep the rank their text earns.

use std::sync::LazyLock;

use regex::Regex;

// A complete search-result envelope, header to closing tag. The excerpts in
// between can be any length and hold anything, quoted CSR output included.
static ENVELOPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?s)\A\x{1F3AF} RESULTS: \d+ match[^\n]*\n(?:\x{26A1} PERFORMANCE: \d+ms[^\n]*\n)?\n<search>\n.*</search>\z",
    )
    .expect("envelope regex")
});

// The importer's one-line rendering of a CSR tool call, and of any tool call.
static CSR_CALL_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[mcp__claude[-_]self[-_]reflect__[A-Za-z_]+(?::[^\]\n]*)?\]")
        .expect("csr call marker regex")
});
static ANY_TOOL_MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\[(?:mcp__[A-Za-z0-9_\-]+|ToolSearch)(?::[^\]\n]*)?\]").expect("tool marker regex")
});

// The lines of a `csr_why` result, one regex per shape the emitter writes.
const CONV: &str = r"conv_[A-Za-z0-9_\-]+";
static WHY_HEADER_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^WHY: [^\n]*$").expect("why header regex"));
static WHY_GROUP_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^{CONV}:$")).expect("why group regex"));
static WHY_ITEM_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"^\s+(?:best_via=[a-z_]+ reached_by=\S+ route_scores=\S* score=\d\.\d+(?: \[recent\x{{2191}}\])?(?: trust=\S+)?|via=\S+ score=\d\.\d+) \[[^\]\n]*\] {CONV}:(?: .*)?$"
    ))
    .expect("why item regex")
});
static WHY_NOTE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s+\[(?:CSR text|evolved\] |stale anchor\] )[^\n]*$").expect("why note regex")
});
static WHY_RECEIPT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^receipt: scope=.*$").expect("why receipt regex"));
/// What a `csr_why` line a chunk boundary cut short can still be recognised by.
static WHY_CUT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:best_via=|via=|receipt:|conv_)").expect("why cut regex"));

const WHY_EMPTY: &str = "No evidence chain found.";

/// Whether `text` is, whole, a `csr_why` result: its `WHY:` header, a blank
/// line, then only the lines the emitter writes (`conv_` group headers,
/// evidence items, `[CSR text]` notes and code marks, blank lines, the receipt)
/// or the empty answer. A chunk boundary may have cut the last line short; a last line that
/// still opens like an emitter line is accepted.
fn is_why_result(text: &str) -> bool {
    let mut lines = text.lines();
    let (Some(header), Some(blank)) = (lines.next(), lines.next()) else {
        return false;
    };
    if !WHY_HEADER_LINE.is_match(header) || !blank.trim().is_empty() {
        return false;
    }
    let rest: Vec<&str> = lines.collect();
    let mut content = 0usize;
    for (at, line) in rest.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let whole = line.trim_end() == WHY_EMPTY
            || WHY_GROUP_LINE.is_match(line)
            || WHY_ITEM_LINE.is_match(line)
            || WHY_NOTE_LINE.is_match(line)
            || WHY_RECEIPT_LINE.is_match(line);
        let cut = at + 1 == rest.len() && WHY_CUT_LINE.is_match(line);
        if !(whole || cut) {
            return false;
        }
        content += 1;
    }
    content > 0
}

/// Whether `text` is nothing but rendered tool-call markers, at least one of
/// them a CSR tool.
fn is_bare_csr_call(text: &str) -> bool {
    CSR_CALL_MARKER.is_match(text) && ANY_TOOL_MARKER.replace_all(text, "").trim().is_empty()
}

/// Whether `text` is, whole, something CSR emitted: a complete search-result
/// envelope, a complete `csr_why` result, or the bare rendering of a CSR tool
/// call. Whitespace around it is ignored; any other text makes it not one.
pub fn is_csr_tool_payload(text: &str) -> bool {
    let text = text.trim();
    if text.len() < 12 {
        return false;
    }
    // A wrapper that serialises the result leaves its line breaks as `\n`.
    let unescaped;
    let text = if !text.contains('\n') && text.contains("\\n") {
        unescaped = text.replace("\\n", "\n").replace("\\\"", "\"");
        unescaped.trim()
    } else {
        text
    };
    if let Some(found) = ENVELOPE.find(text) {
        let body = found.as_str();
        if body.contains("<meta>") && body.contains("<results>") && body.contains("</results>") {
            return true;
        }
    }
    is_why_result(text)
        || is_bare_csr_call(text)
        || (text.starts_with(crate::extraction::provenance::HOST_MEMORY_SENTINEL)
            && crate::extraction::provenance::strip_host_memory(text)
                .trim()
                .is_empty())
}

// The only two notes the emitter may add under the results list.
const NOTES: &str = concat!(
    r"(?:  <note>\d+ resolved item\(s\) demoted within page \x{2014} matched but verified addressed</note>\n)?",
    r"(?:  <note>\d+ item\(s\) demoted within page \x{2014} bound code anchor no longer current \(dream verdict\)</note>\n)?",
);

// The blocks of passages a page may carry under the notes, in this order: the
// one of `mcp::tools_inline_evidence`, then the one of
// `mcp::tools_wide_evidence`. Their text is escaped, so it holds no `<` or `>`.
const BLOCKS: &str = concat!(
    r#"(?:  <secondary-evidence shown="\d+" omitted_by_budget="\d+">\n    <notice>[^<>\n]*</notice>\n"#,
    r#"(?:    <evidence primary_id="[^"<>]*" chunk_id="[^"<>]*" role="[a-z]+" trust="[^"<>]*" truncated="(?:true|false)">[^<>]*</evidence>\n)+"#,
    r#"  </secondary-evidence>\n)?"#,
    r#"(?:  <more-passages shown="\d+">\n    <notice>[^<>\n]*</notice>\n"#,
    r#"(?:    <passage cid="[^"<>]*" id="[^"<>]*" p="[^"<>]*" t="[^"<>]*" role="[a-z]+" trust="[^"<>]*" cut="(?:true|false)">[^<>]*</passage>\n)+"#,
    r#"  </more-passages>\n)?"#,
);

// The hint `mcp::multiquery::Hints::advise` puts above the close of a weak page.
// Before it, the one line a search behind a daemon may owe (`parts::serve`).
const HINT: &str = r"(?:  <search_note>[^<>\n]*</search_note>\n)?(?:  <recall_hint>Supply [^<>\n]*</recall_hint>\n)?";

// Every line the emitter writes in the page's notices: the summary
// (`format::format_search_results*`), the meta block (with the `weak-matches`
// and `order` notes of `format::page_labels`), the collapse counters
// `mcp::tools_page::annotate_collapsed` adds to it and the `<pagination>` line
// of `mcp::multiquery`. Escaped values hold no `<`; a preview may run over
// several lines.
const NOTICE_LINES: &str = concat!(
    r"(?:(?:",
    r"  <summary [^<>\n]*>|  </summary>|    <preview>[^<]*</preview>|    <caveat>[^<]*</caveat>",
    r"|    <confidence>semantic confidence unavailable</confidence>",
    r"|  <meta>|  </meta>|    <q>[^<]*</q>|    <scope>[^<]*</scope>|    <count>\d+</count>",
    r"|    <range>[^<\n]*</range>|    <cross-source-collapsed>\d+</cross-source-collapsed>",
    r"|    <same-text-collapsed>\d+</same-text-collapsed>|    <weak-matches>[^<\n]*</weak-matches>",
    r"|    <order>[^<\n]*</order>|    <short-page>[^<\n]*</short-page>",
    r"|    <pagination>Repeat this call with the same hints and a larger limit for more results\.</pagination>",
    r"|    <perf>|    </perf>|      <ttl>\d+</ttl>|      <emb>\d+</emb>|      <srch>\d+</srch>|      <cols>\d+</cols>",
    // The page of the message-part search (`parts::page`).
    r"|    <index>message-parts</index>|      <ranker>[^<\n]*</ranker>|    <project>[^<\n]*</project>|    <vectors>[^<\n]*</vectors>",
    r"|    <offset>\d+</offset>",
    r")\n)*",
);

// The two orders a page was emitted in. Old transcripts hold the first: the
// notices, the results list, the notes, the blocks. The current one is the
// results list, the notes, the blocks, the notices. A hint may close either.
// The excerpts are inside the results list and can hold anything; nothing
// outside it but the emitter's own lines.
static EMITTED_ENVELOPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        &[
            r"(?s)\A\x{1F3AF} RESULTS: \d+ match[^\n]*\n(?:\x{26A1} PERFORMANCE: \d+ms[^\n]*\n)?\n<search>\n",
            r".*\n  <results>\n.*\n  </results>\n",
            NOTES,
            BLOCKS,
            HINT,
            r"</search>\n?\z",
        ]
        .concat(),
    )
    .expect("emitted envelope regex")
});

static EMITTED_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&[r"\A", NOTICE_LINES, r"\z"].concat()).expect("emitted head regex")
});

static ROWS_FIRST_ENVELOPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)\A\x{1F3AF} RESULTS: \d+ match[^\n]*\n(?:\x{26A1} PERFORMANCE: \d+ms[^\n]*\n)?\n<search>\n  <results>\n    <r rank="(\d+)"[ >].*</r>\n  </results>\n"#,
    )
    .expect("rows-first envelope regex")
});

static ROWS_FIRST_CLOSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&[r"\A", NOTES, BLOCKS, NOTICE_LINES, HINT, r"</search>\n?\z"].concat())
        .expect("rows-first close regex")
});

/// Whether `text` is, whole, a page with its results first: rows from an open
/// first one to a closed last one, and after the list only the notes, the
/// blocks of passages, then the notices with a whole `<meta>` that names its
/// question, or its index for the message-part search, whose page does not
/// repeat the question. The first row is number one, or on a later page the
/// one behind the entries its offset counts.
fn is_rows_first_envelope(text: &str) -> bool {
    ROWS_FIRST_ENVELOPE.captures(text).is_some_and(|rows| {
        let close = &text[rows[0].len()..];
        let skipped = close
            .split_once("\n    <offset>")
            .and_then(|(_, rest)| rest.split_once("</offset>\n"))
            .map_or(Ok(0), |(skipped, _)| skipped.parse::<usize>());
        if !skipped.is_ok_and(|skipped| rows[1] == skipped.saturating_add(1).to_string()) {
            return false;
        }
        let named = close.split_once("  <meta>\n    <q>").or_else(|| {
            close
                .split_once("  <meta>\n    <scope>")
                .filter(|(_, meta)| meta.contains("\n    <index>message-parts</index>\n"))
        });
        named.is_some_and(|(_, meta)| meta.contains("  </meta>\n"))
            && ROWS_FIRST_CLOSE.is_match(close)
    })
}

/// Whether `text` is, whole, one search result as CSR's search emitter writes
/// it, from the header to `</search>`, in either order of its blocks. Stricter
/// than [`is_csr_tool_payload`] and the one import may use: no `csr_why` form
/// (its last line takes any text), no call marker, no escaped form, no text cut
/// short, and nothing before the header or after the close but one line break,
/// and outside the results list only the lines the emitter writes there. Each
/// structural line appears exactly once, so two envelopes with text between
/// them, or an excerpt that quotes a whole envelope, are not one: it abstains.
pub fn is_whole_search_envelope(text: &str) -> bool {
    const ONCE: &[&str] = &[
        "\u{1F3AF} RESULTS: ",
        "\n<search>\n",
        "\n  <meta>\n",
        "\n  <results>\n",
        "\n  </results>\n",
        "\n</search>",
    ];
    if !ONCE.iter().all(|line| text.matches(line).count() == 1) {
        return false;
    }
    if is_rows_first_envelope(text) {
        return true;
    }
    if !EMITTED_ENVELOPE.is_match(text) {
        return false;
    }
    // Before the results list only the emitter's own lines, so nothing a
    // script adds there (outside CSR's results) can go with the result.
    let (Some(open), Some(list)) = (text.find("\n<search>\n"), text.find("\n  <results>\n")) else {
        return false;
    };
    let head_start = open + "\n<search>\n".len();
    head_start <= list + 1 && EMITTED_HEAD.is_match(&text[head_start..=list])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "3ebfc6f9-d73f-49b3-b29b-202ed5f35255";

    fn why_result(query: &str) -> String {
        format!(
            "WHY: {query}\n\nconv_{ID}:\n  best_via=blend reached_by=seed+blend route_scores=seed:0.900 score=0.832 [recent\u{2191}] trust=unknown [3mo ago] conv_{ID}: ## User Request {query}\n  via=reflection score=0.794 [2026-07-15T19:39:01Z] conv_{ID}: Qdrant was dropped.\n    [CSR text] this chunk quotes CSR output\n\nreceipt: scope=claude-self-reflect | seeds selected=3 conversations=2 surfaced=3 | probes excluded=0\n"
        )
    }

    #[test]
    fn a_csr_why_result_with_code_marks_is_still_a_payload() {
        for mark in [
            "[evolved] retry_call changed since this conversation (as of abc1234)",
            "[stale anchor] old_fn no longer in current code (receipt deadbee)",
        ] {
            let result = why_result("why did we drop Qdrant").replace(
                "Qdrant was dropped.\n",
                &format!("Qdrant was dropped.\n    {mark}\n"),
            );
            assert!(result.contains(mark));
            assert!(is_csr_tool_payload(&result), "{result}");
        }
    }
}
