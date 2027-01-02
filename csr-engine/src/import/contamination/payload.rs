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

    /// The notes the page assembly adds to `<meta>` (collapsed copies, weak
    /// rows, the order basis) are lines the emitter writes, so a page that
    /// carries them is still one whole envelope; a line it does not write is
    /// still refused.
    #[test]
    fn a_page_with_the_weak_order_and_collapse_notes_is_still_one_envelope() {
        let page = |meta: &str| {
            format!("\u{1F3AF} RESULTS: 2 matches (good relevance, top score: 0.665)\n\u{26A1} PERFORMANCE: 12ms (1 collection searched)\n\n<search>\n  <meta>\n    <q>q</q>\n{meta}  </meta>\n  <results>\n    <r rank=\"1\"><excerpt><![CDATA[x]]></excerpt></r>\n  </results>\n</search>\n")
        };
        let notes = "    <weak-matches>1 of 2 rows are weak matches, marked tier weak: a keyword-only hit.</weak-matches>\n    <order>Rows are in ranked order, not score order.</order>\n    <same-text-collapsed>2</same-text-collapsed>\n    <short-page>1 of 5 rows: copies of one text filled the candidate window</short-page>\n";
        assert!(is_whole_search_envelope(&page(notes)));
        assert!(!is_whole_search_envelope(&page(
            "    <worktree>BUILD FAILED</worktree>\n"
        )));
    }

    /// A later page of the message-part search says how many entries came
    /// before it, and its first row is the next one.
    #[test]
    fn a_later_page_is_an_envelope_when_its_first_row_follows_its_offset() {
        let page = |rank: &str, offset: &str| {
            format!("\u{1F3AF} RESULTS: 1 matches (good relevance, top score: 0.665)\n\n<search>\n  <results>\n    <r rank=\"{rank}\" score=\"0.665\"><cid>c1</cid>\n<![CDATA[x]]>\n    </r>\n  </results>\n  <meta>\n    <scope>all</scope>\n{offset}    <count>1</count>\n    <index>message-parts</index>\n  </meta>\n</search>\n")
        };
        assert!(is_whole_search_envelope(&page("1", "")));
        assert!(is_whole_search_envelope(&page(
            "9",
            "    <offset>8</offset>\n"
        )));
        for (rank, offset) in [
            ("9", ""),
            ("8", "    <offset>8</offset>\n"),
            ("1", "    <offset>8</offset>\n"),
            ("9", "    <offset>eight</offset>\n"),
        ] {
            assert!(!is_whole_search_envelope(&page(rank, offset)), "{rank}");
        }
    }

    /// Import's envelope check takes only what the search emitter writes,
    /// whole: its two notes after the results, nothing else after them.
    #[test]
    fn a_whole_search_envelope_is_only_what_the_emitter_writes() {
        let head = "\u{1F3AF} RESULTS: 2 matches (good relevance, top score: 0.497)\n\u{26A1} PERFORMANCE: 12ms (1 collection searched)\n\n<search>\n  <meta>\n    <q>q</q>\n  </meta>\n  <results>\n    <r rank=\"1\"><excerpt><![CDATA[anything </search> at all]]></excerpt></r>\n  </results>\n";
        let resolved = "  <note>1 resolved item(s) demoted within page \u{2014} matched but verified addressed</note>\n";
        let demoted = "  <note>2 item(s) demoted within page \u{2014} bound code anchor no longer current (dream verdict)</note>\n";
        for whole in [
            format!("{head}</search>\n"),
            format!("{head}</search>"),
            format!("{head}{resolved}</search>\n"),
            format!("{head}{resolved}{demoted}</search>\n"),
            head.replace(
                "  </meta>\n",
                "    <cross-source-collapsed>1</cross-source-collapsed>\n  </meta>\n",
            ) + "</search>\n",
        ] {
            assert!(is_whole_search_envelope(&whole), "{whole}");
        }
        for not_whole in [
            format!("{head}</search>\nBUILD FAILED"),
            format!("{head}  <note>BUILD FAILED</note>\n</search>\n"),
            format!("note: {head}</search>\n"),
            head.to_string(),
            head.replace("  <meta>\n    <q>q</q>\n  </meta>\n", "") + "</search>\n",
            "WHY: storage\n\nNo evidence chain found.\nreceipt: BUILD FAILED".to_string(),
            "[mcp__claude_self_reflect__csr_why]".to_string(),
            format!("{head}</search>\nBUILD FAILED\n{head}</search>\n"),
            head.replace(
                "  <results>\n",
                "  <worktree> M src/x.rs\n</worktree>\n  <results>\n",
            ) + "</search>\n",
            head.replace("anything", &format!("quoted {head}</search>\n")) + "</search>\n",
        ] {
            assert!(!is_whole_search_envelope(&not_whole), "{not_whole}");
        }
    }

    /// A page written in today's order, and the old-order page it came from:
    /// both are recognised, and neither takes a line the emitter does not write.
    #[test]
    fn both_block_orders_are_recognised_and_both_abstain_alike() {
        const HEADER: &str = "\u{1F3AF} RESULTS: 2 matches (good relevance, top score: 0.497)\n\u{26A1} PERFORMANCE: 12ms (1 collection searched)\n\n<search>\n";
        const NOTICES: &str = "  <summary count=\"2\" relevance=\"good\">\n    <preview>two\nlines</preview>\n  </summary>\n  <meta>\n    <q>q</q>\n  </meta>\n";
        const ROWS: &str = "  <results>\n    <r rank=\"1\"><excerpt><![CDATA[anything </search> </meta> at all]]></excerpt></r>\n  </results>\n";
        const NOTE: &str = "  <note>1 resolved item(s) demoted within page \u{2014} matched but verified addressed</note>\n";
        let old = |notices: &str, rows: &str, note: &str| {
            format!("{HEADER}{notices}{rows}{note}</search>\n")
        };
        let new = |notices: &str, rows: &str, note: &str| {
            format!("{HEADER}{rows}{note}{notices}</search>\n")
        };
        type Order<'a> = &'a dyn Fn(&str, &str, &str) -> String;
        let orders: [Order; 2] = [&old, &new];
        for page in orders {
            for note in ["", NOTE] {
                let whole = page(NOTICES, ROWS, note);
                assert!(is_whole_search_envelope(&whole), "{whole}");
                assert!(is_whole_search_envelope(whole.trim_end()), "{whole}");
                assert!(is_csr_tool_payload(&whole), "{whole}");
            }
            let whole = page(NOTICES, ROWS, "");
            let not_whole = [
                format!("{whole}BUILD FAILED"),
                format!("note: {whole}"),
                whole.replace("</search>\n", ""),
                whole.replace("</search>\n", "BUILD FAILED\n</search>\n"),
                page(NOTICES, ROWS, "  <note>BUILD FAILED</note>\n"),
                page("", ROWS, ""),
                page(
                    &format!("{NOTICES}  <worktree> M src/x.rs\n</worktree>\n"),
                    ROWS,
                    "",
                ),
                page(
                    NOTICES,
                    &ROWS.replace("anything", &format!("quoted {whole}")),
                    "",
                ),
                format!("{whole}BUILD FAILED\n{whole}"),
            ];
            for text in not_whole {
                assert!(!is_whole_search_envelope(&text), "{text}");
            }
            for text in [
                format!("{whole}\nRoot cause: the install burden."),
                format!("Here is what I saw:\n{whole}"),
                format!("Exit code 0\n{whole}"),
                whole[..whole.len() - 40].to_string(),
            ] {
                assert!(!is_csr_tool_payload(&text), "{text}");
            }
        }
        // Notices on both sides of the list are neither order.
        let (summary, meta) = NOTICES.split_at(NOTICES.find("  <meta>").unwrap());
        assert!(!is_whole_search_envelope(&format!(
            "{HEADER}{summary}{ROWS}{meta}</search>\n"
        )));
        assert!(!is_whole_search_envelope(&format!(
            "{HEADER}{ROWS}{meta}{NOTE}</search>\n"
        )));
    }

    const ID: &str = "3ebfc6f9-d73f-49b3-b29b-202ed5f35255";
    const SEARCH_HEAD: &str = "🎯 RESULTS: 5 matches (partial relevance, top score: 0.450)\n⚡ PERFORMANCE: 6ms (1 collection searched)\n\n<search>\n  <summary count=\"5\" relevance=\"partial\" top-score=\"0.450\">\n    <preview>[keyword] Memory has answer.</preview>\n  </summary>";

    fn envelope(excerpt: &str) -> String {
        format!(
            "\u{1F3AF} RESULTS: 1 matches (high relevance, top score: 0.900)\n\u{26A1} PERFORMANCE: 6ms (1 collection searched)\n\n<search>\n  <summary count=\"1\" relevance=\"high\" top-score=\"0.900\" rank1-score=\"0.900\" margin=\"n/a\">\n    <preview>Decision detail.</preview>\n  </summary>\n  <meta>\n    <q>why</q>\n  </meta>\n  <results>\n    <r rank=\"1\">\n      <s>0.900</s>\n      <excerpt><![CDATA[{excerpt}]]></excerpt>\n      <cid>c1</cid>\n      <id>i1</id>\n      <trust>unknown</trust>\n    </r>\n  </results>\n</search>\n"
        )
    }

    fn why_result(query: &str) -> String {
        format!(
            "WHY: {query}\n\nconv_{ID}:\n  best_via=blend reached_by=seed+blend route_scores=seed:0.900 score=0.832 [recent\u{2191}] trust=unknown [3mo ago] conv_{ID}: ## User Request {query}\n  via=reflection score=0.794 [2026-07-15T19:39:01Z] conv_{ID}: Qdrant was dropped.\n    [CSR text] this chunk quotes CSR output\n\nreceipt: scope=claude-self-reflect | seeds selected=3 conversations=2 surfaced=3 | probes excluded=0\n"
        )
    }

    #[test]
    fn a_whole_search_result_envelope_is_a_payload() {
        assert!(is_csr_tool_payload(&envelope("why did we drop it")));
        assert!(is_csr_tool_payload(&format!(
            "\n  {}  \n",
            envelope("why did we drop it")
        )));
        // Whatever the excerpt length.
        assert!(is_csr_tool_payload(&envelope(
            &"Decision detail. ".repeat(250)
        )));
        // The same envelope serialised with escaped line breaks and quotes.
        let escaped = envelope("x").replace('\n', "\\n").replace('"', "\\\"");
        assert!(is_csr_tool_payload(&escaped));
    }

    /// Codex finding 5: a payload is the whole row. A result with a line of
    /// analysis after it, a wrapper label before it, or a cut end is not one.
    #[test]
    fn text_around_an_envelope_keeps_it_from_being_a_payload() {
        let e = envelope("why did we drop it");
        assert!(!is_csr_tool_payload(&format!(
            "{e}\nRoot cause: the install burden."
        )));
        assert!(!is_csr_tool_payload(&format!("Here is what I saw:\n{e}")));
        assert!(!is_csr_tool_payload(&format!("Exit code 0\n{e}")));
        assert!(!is_csr_tool_payload(&format!(
            "===== csr_reflect_on_past {SEARCH_HEAD}"
        )));
        let wrapped = format!(
            "{}\n{e}\n{}",
            "Here is what I saw. ".repeat(40),
            "And so on. ".repeat(40)
        );
        assert!(!is_csr_tool_payload(&wrapped));
        assert!(!is_csr_tool_payload(&e[..e.len() - 300]));
    }

    #[test]
    fn a_fragment_of_an_emission_abstains() {
        assert!(!is_csr_tool_payload(SEARCH_HEAD));
        assert!(!is_csr_tool_payload(
            "=\"5\" relevance=\"partial\" top-score=\"0.450\">     <preview>[keyword] Memor"
        ));
        assert!(!is_csr_tool_payload("</meta>   <results>     <r rank=\"1\">       <s>0.683</s>       <excerpt><![CDATA[why did we drop it]]></excerpt>       <cid>story_c95f</cid>"));
        assert!(!is_csr_tool_payload(&format!(
            "ia=reflection score=0.794 [2026-07-15T19:39:01Z] conv_{ID}: ## User Request"
        )));
    }

    #[test]
    fn a_whole_csr_why_result_is_a_payload() {
        assert!(is_csr_tool_payload(&why_result("why did we drop Qdrant")));
        assert!(is_csr_tool_payload(
            "WHY: needle\n\nNo evidence chain found.\n"
        ));
        assert!(is_csr_tool_payload(&format!(
            "WHY: q\n\nconv_{ID}:\n  via=reflection score=0.794 [2026-07-15T19:39:01Z] conv_{ID}: ## User Request why"
        )));
        // A chunk boundary cut the last line short.
        let cut = why_result("why did we drop Qdrant");
        let cut = &cut[..cut.find("  via=reflection").unwrap() + 12];
        assert!(is_csr_tool_payload(cut), "{cut}");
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

    /// Codex finding 5, the two inputs: real analysis after the result.
    #[test]
    fn analysis_after_a_csr_why_result_or_a_call_marker_is_not_a_payload() {
        assert!(!is_csr_tool_payload(
            "WHY: storage\n\nNo evidence chain found.\n\nRoot cause: migration 42 wrote the lock."
        ));
        assert!(!is_csr_tool_payload(
            "[mcp__claude_self_reflect__csr_why]\nFix: use SQLite."
        ));
        assert!(!is_csr_tool_payload(&format!(
            "{}\nRoot cause: the install burden.",
            why_result("why did we drop Qdrant")
        )));
        assert!(!is_csr_tool_payload(&format!(
            "I ran it and got:\n{}",
            why_result("why did we drop Qdrant")
        )));
        assert!(!is_csr_tool_payload(
            "[mcp__claude-self-reflect__csr_why: why did we drop Qdrant] Fix: use SQLite."
        ));
        assert!(!is_csr_tool_payload("WHY: only a header\n\n"));
    }

    #[test]
    fn a_bare_csr_tool_call_rendering_is_a_payload() {
        assert!(is_csr_tool_payload(
            "[mcp__claude-self-reflect__csr_why: why did we drop Qdrant]"
        ));
        assert!(is_csr_tool_payload("[ToolSearch: select:mcp__claude-self-reflect__csr_reflect_on_past]\n\n[mcp__claude-self-reflect__csr_reflect_on_past: why drop Qdrant]"));
        // A call to another tool is not CSR's.
        assert!(!is_csr_tool_payload("[ToolSearch: select:Read]"));
    }

    /// A `Read` of the emitter's source, and prose that quotes the format, must
    /// survive.
    #[test]
    fn source_and_prose_that_quote_the_format_are_not_payloads() {
        let source = r##"   520	        out.push_str(&format!(
   521	            "  <summary count=\"{}\" relevance=\"{}\" top-score=\"{:.3}\" rank1-score=\"{:.3}\" margin=\"{}\">\n",
   522	            results.len(),
   523	            relevance,
   524	        ));
   528	        out.push_str(&format!("    <preview>{}</preview>\n", preview));
"##;
        assert!(!is_csr_tool_payload(source));
        assert!(!is_csr_tool_payload(
            "The parser fails on <summary count=\"5\" relevance=\"partial\">.\nFix: escape attributes before decoding."
        ));
        assert!(!is_csr_tool_payload(
            "Fix: escape relevance=\"keyword\" before decoding."
        ));
    }

    #[test]
    fn prose_about_the_format_is_not_a_payload() {
        assert!(!is_csr_tool_payload("flagship query (\"why did we drop Docker and Qdrant\") returned 5/5 echoes of the question (story, reflection, terminal capture), zero decision content, top score 0.936."));
        assert!(!is_csr_tool_payload(
            "The result header reads 🎯 RESULTS: N matches and the footer ⚡ PERFORMANCE: Nms."
        ));
        assert!(!is_csr_tool_payload("Qdrant died with the whole v7 Python/Docker stack. Install friction was the reason; see [mcp__claude-self-reflect__csr_why: x] for the trail, which I read and then rewrote in full below with the actual decision text and receipts."));
        assert!(!is_csr_tool_payload("grep -rn \"via=\" src | head"));
        assert!(!is_csr_tool_payload(""));
    }
}
