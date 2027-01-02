//! Source tag for the Lost and found handoff draft.
//!
//! The companion pane writes a draft (`companion::handoff::draft`) that the person copies or
//! enters into a fresh Claude Code session. It is a prompt the person sends, so it imports like
//! any other prompt and their real ask is kept. But most of its words are CSR's: the title and
//! lead, CSR's stored summary, the numbers, the paths, the reading rules. Without a tag, later
//! search, recaps and episodes would read those words as the person's own.
//!
//! The tag is one closing line, `↳ csr-handoff <conversation id>`, the same shape as the dream
//! card's `↳ csr-dream <id>` ([`super::dream_attribution::MARKER_PREFIX`]). The stored chunk
//! keeps the whole paste and the marker (search labels it); a derived artifact drops the
//! CSR-authored span with [`strip_handoff`]. A draft is recognised only when the marker closes
//! it, so ordinary prose that happens to use one of these headings is never touched.
//!
//! Recognition is a whitelist, not a parser. A draft is the opening line, then every line
//! `companion::handoff::draft` always writes ([`REQUIRED`]) in that order, then the last ask
//! heading, then the marker. Anything else abstains: a hand-edited draft that lost one of those
//! lines, a quoted example, a forged marker over ordinary writing, a draft inside a code fence
//! (search and derived text share one scan, `import::contamination::detect`). A draft longer than
//! [`MAX_WHOLE_DRAFT_BYTES`] is not one chunk and stays unlabelled by design; `draft()` trims its
//! own fields to fit, so only a hand-edited paste can be that long.
//!
//! What the draft is, top to bottom, and what each part is for here:
//!
//! - [`HANDOFF_OPENING`] line, lead, `### What the thread says`, summary, numbers, places, how
//!   to read it: CSR's words. The span a derived artifact drops and the search label covers.
//! - [`HANDOFF_ASK_HEADER`] and the ask under it: kept. It is the request. The last ask heading
//!   before the marker is the one that counts.
//! - the marker line: kept in the stored chunk, removed from derived text.
//! - anything the person typed before the opening or after the marker: kept.

/// The draft's first line, up to the thread title. Single source: `companion::handoff` formats
/// the draft with this exact string and the recognisers below look for it.
pub const HANDOFF_OPENING: &str = "## Pick up a quiet thread: ";
/// The heading of the ask, the one section of the draft a derived artifact keeps.
pub const HANDOFF_ASK_HEADER: &str = "### The ask";
/// The lead line's opening, the first line after the title.
pub const HANDOFF_LEAD: &str = "This thread went quiet after ";
/// Section titles (each written as `### <title>`), in the order the draft writes them.
pub const HANDOFF_THREAD_TITLE: &str = "What the thread says";
pub const HANDOFF_SUMMARY_TITLE: &str = "CSR's summary of that conversation";
pub const HANDOFF_NUMBERS_TITLE: &str = "The session in numbers";
pub const HANDOFF_PLACES_TITLE: &str = "Where CSR keeps it";
pub const HANDOFF_READ_TITLE: &str = "How to read it";

/// The lines every draft carries between its opening and its ask, in order: the lead (by its
/// opening words) and the five section headings (whole lines).
const REQUIRED: usize = 6;
fn required_matches(index: usize, line: &str) -> bool {
    let heading = |title: &str| {
        line.trim_end()
            .strip_prefix("### ")
            .is_some_and(|t| t == title)
    };
    match index {
        0 => line.starts_with(HANDOFF_LEAD),
        1 => heading(HANDOFF_THREAD_TITLE),
        2 => heading(HANDOFF_SUMMARY_TITLE),
        3 => heading(HANDOFF_NUMBERS_TITLE),
        4 => heading(HANDOFF_PLACES_TITLE),
        _ => heading(HANDOFF_READ_TITLE),
    }
}
/// The marker's fixed prefix. Shares no substring with the dream marker (`↳ csr-dream `), the
/// machine sentinels or any emission header.
pub const HANDOFF_MARKER_PREFIX: &str = "↳ csr-handoff ";
/// What the marker carries when no conversation id is on record.
pub const HANDOFF_NO_ID: &str = "unidentified";

/// Longest id read from a marker. Conversation ids are UUIDs; the bound keeps a pasted wall of
/// characters from reading as one.
const MAX_ID_LEN: usize = 80;

fn is_id_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

/// The single closing line of a draft: the conversation id and nothing else (no title, no
/// paths). It travels into whatever the draft is pasted into, so it must be safe to leak.
pub fn marker_line(conversation_id: Option<&str>) -> String {
    let id: String = conversation_id
        .unwrap_or("")
        .chars()
        .filter(|c| is_id_char(*c))
        .take(MAX_ID_LEN)
        .collect();
    let id = if id.is_empty() {
        HANDOFF_NO_ID.to_owned()
    } else {
        id
    };
    format!("{HANDOFF_MARKER_PREFIX}{id}")
}

/// Bytes of the marker (prefix and id) at the start of `line`, `None` when the line is not a
/// marker. An id of no characters is not a marker.
fn marker_len(line: &str) -> Option<usize> {
    let rest = line.strip_prefix(HANDOFF_MARKER_PREFIX)?;
    let id = rest
        .chars()
        .take(MAX_ID_LEN)
        .take_while(|c| is_id_char(*c))
        .map(char::len_utf8)
        .sum::<usize>();
    (id > 0).then_some(HANDOFF_MARKER_PREFIX.len() + id)
}

/// Where a draft that opens at some line ends, counted in lines after the opening one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    /// Lines from the opening line (offset 0) to the last ask heading before the marker. CSR's
    /// span is the lines `[0, span_end)`.
    pub span_end: usize,
    /// The marker line's offset from the opening line.
    pub marker: usize,
}

/// Whether `line` opens a draft (column zero, so a quoted or indented mention never does).
pub(crate) fn opens_draft(line: &str) -> bool {
    line.starts_with(HANDOFF_OPENING)
}

/// The extent of the draft whose opening line has just been seen, from the lines after it. The
/// lines `draft()` always writes must all be there in order, then an ask heading, then the
/// marker; anything else abstains. The last ask heading before the marker ends CSR's span, so a
/// quoted earlier heading cannot end it early. The caller has already ruled out an opening inside
/// a code fence.
pub(crate) fn extent<'a>(after_opening: impl Iterator<Item = &'a str>) -> Option<Extent> {
    let mut next = 0;
    let mut ask = None;
    for (i, line) in after_opening.enumerate() {
        if opens_draft(line) {
            return None;
        }
        if marker_len(line).is_some() {
            return match (next == REQUIRED, ask) {
                (true, Some(span_end)) => Some(Extent {
                    span_end,
                    marker: i + 1,
                }),
                _ => None,
            };
        }
        if next < REQUIRED {
            if required_matches(next, line) {
                next += 1;
            }
        } else if line.trim_end() == HANDOFF_ASK_HEADER {
            ask = Some(i + 1);
        }
    }
    None
}

/// Largest draft kept whole by the chunker. `companion::handoff::draft` trims its own fields to
/// fit; a bigger stretch between an opening and a marker is a hand-edited paste, chunked like
/// any other text and left unlabelled by design.
pub const MAX_WHOLE_DRAFT_BYTES: usize = 12_000;

/// Byte offsets of the marker line of the draft that opens at `start` in `text`.
struct MarkerAt {
    line_start: usize,
    token_end: usize,
    line_end: usize,
}

fn marker_at(text: &str, start: usize) -> Option<MarkerAt> {
    let mut lines = text[start..].split_inclusive('\n');
    lines.next()?;
    let e = extent(lines.clone())?;
    let mut offset = start;
    for (i, line) in text[start..].split_inclusive('\n').enumerate() {
        if i == e.marker {
            return Some(MarkerAt {
                line_start: offset,
                token_end: offset + marker_len(line)?,
                line_end: offset + line.len(),
            });
        }
        offset += line.len();
    }
    None
}

fn draft_hits(text: &str) -> Vec<crate::import::contamination::Hit> {
    crate::import::contamination::detect_within(text)
        .into_iter()
        .filter(|hit| hit.reason == crate::import::contamination::ContaminationReason::HandoffDraft)
        .collect()
}

/// The byte range of each marker-closed draft in `text`, from the start of its opening line to
/// the end of its marker (the id, not the rest of that line). The importer cuts its chunks at
/// these edges so a draft is one chunk: the search label needs the opening and the marker in the
/// same chunk to prove a draft, and a draft is longer than the chunk budget. The drafts are the
/// ones the search label finds (one scan), and none over [`MAX_WHOLE_DRAFT_BYTES`].
pub(crate) fn draft_ranges(text: &str) -> Vec<(usize, usize)> {
    if !text.contains(HANDOFF_MARKER_PREFIX) {
        return Vec::new();
    }
    draft_hits(text)
        .iter()
        .filter_map(|hit| {
            let m = marker_at(text, hit.start_byte)?;
            (m.token_end - hit.start_byte <= MAX_WHOLE_DRAFT_BYTES)
                .then_some((hit.start_byte, m.token_end))
        })
        .collect()
}

/// `text` with every marker-closed handoff draft reduced to the person's part: CSR's span (the
/// opening line through the line before the last `### The ask`) is dropped, the ask is kept, and
/// the marker is cut from its line. Whatever the person typed around the draft is untouched. A
/// cheap no-op when `text` carries no marker. The drafts are the ones search labels (one scan).
///
/// For derived artifacts only: a stored chunk keeps the draft as it was pasted (search labels
/// it), so this is never applied to conversation text.
pub fn strip_handoff(text: &str) -> String {
    if !text.contains(HANDOFF_MARKER_PREFIX) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    for hit in draft_hits(text) {
        if hit.start_byte < cursor {
            continue;
        }
        let Some(m) = marker_at(text, hit.start_byte) else {
            continue;
        };
        out.push_str(&text[cursor..hit.start_byte]);
        // the ask, up to the marker line
        out.push_str(&text[hit.end_byte..m.line_start]);
        // the marker leaves its line; anything the person typed after it stays
        let rest = &text[m.token_end..m.line_end];
        if !rest.trim().is_empty() {
            out.push_str(rest.trim_start_matches([' ', '\t']));
        }
        cursor = m.line_end;
    }
    out.push_str(&text[cursor..]);
    out
}
