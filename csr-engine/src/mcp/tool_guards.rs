//! Boundary checks shared by the MCP tool handlers: ids that cannot name a
//! session, chunk ids nothing stores, error envelopes that must travel as
//! errors, the 20 KB output cap, and the scratch-checkout filter of the code
//! graph.

use crate::storage::codegraph::{NeighborEdge, NodeRow};
use crate::storage::Storage;

/// Largest tool reply, in bytes, including the notice a call appends to it.
pub(super) const OUTPUT_CAP_BYTES: usize = 20 * 1024;

/// Room kept below the cap for the truncation notice.
const NOTICE_ROOM: usize = 160;

/// Room kept below the cap for the extra block `call_tool` appends when the
/// binary was replaced on disk (about 200 bytes).
const APPENDED_NOTICE_ROOM: usize = 512;

/// Most bytes of text a handler's reply carries before the notices are added.
pub(super) const TEXT_CAP_BYTES: usize = OUTPUT_CAP_BYTES - APPENDED_NOTICE_ROOM;

/// Most bytes of an error message a tool returns.
const ERROR_CAP_BYTES: usize = 2 * 1024;

/// Longest id any tool accepts.
const MAX_ID_BYTES: usize = 256;

/// Longest transcript file path `csr_transcript` accepts.
const MAX_PATH_BYTES: usize = 4096;

/// Reject a blank id, or one that is a path rather than an id.
pub(super) fn check_id(value: &str, field: &str) -> Result<(), rmcp::ErrorData> {
    super::query_validation::validate(value, field)?;
    let bad = value.len() > MAX_ID_BYTES
        || value.contains("..")
        || value.contains(['/', '\\'])
        || value.chars().any(char::is_control);
    if bad {
        return Err(not_an_id(field));
    }
    Ok(())
}

/// Like [`check_id`], for a field that may also hold the path of a transcript
/// file: a path may be long and hold slashes, but never a `..` component. A
/// value with no separator is judged as an id.
pub(super) fn check_session_ref(value: &str, field: &str) -> Result<(), rmcp::ErrorData> {
    if !value.contains(['/', '\\']) {
        return check_id(value, field);
    }
    let climbs = value.split(['/', '\\']).any(|part| part == "..");
    if value.len() > MAX_PATH_BYTES || climbs || value.chars().any(char::is_control) {
        return Err(not_an_id(field));
    }
    Ok(())
}

fn not_an_id(field: &str) -> rmcp::ErrorData {
    rmcp::ErrorData::invalid_params(format!("{field} is not a session or conversation id"), None)
}

/// The error a lookup envelope carries, when `text` is one: the not-found,
/// known-but-unreadable and ambiguous replies of the conversation tools. The
/// message is scrubbed of provider keys before it is cut, so a key cannot
/// survive by straddling the cut.
pub(super) fn envelope_error(text: &str) -> Option<rmcp::ErrorData> {
    let head = text.trim_start();
    let is_error = head.starts_with("<conversation_file>\n<error>")
        || head.starts_with("<transcript_error>")
        || head.starts_with("{\"error\"");
    is_error.then(|| {
        let scrubbed = super::redact_out(head.to_string());
        let message: String = scrubbed.chars().take(600).collect();
        rmcp::ErrorData::invalid_params(message, None)
    })
}

/// An error message scrubbed of provider keys, then cut to [`ERROR_CAP_BYTES`]
/// at a char boundary: a long argument echoed in an error stays bounded.
pub(super) fn cap_error(message: String) -> String {
    let scrubbed = super::redact_out(message);
    if scrubbed.len() <= ERROR_CAP_BYTES {
        return scrubbed;
    }
    let cut = scrubbed.floor_char_boundary(ERROR_CAP_BYTES);
    format!(
        "{} [error cut at {ERROR_CAP_BYTES} bytes]",
        &scrubbed[..cut]
    )
}

/// Fail when any of `ids` is not a stored chunk or reflection.
pub(super) fn require_known_chunks(
    storage: &Storage,
    ids: &[String],
) -> Result<(), rmcp::ErrorData> {
    for id in ids {
        check_id(id, "chunk_ids")?;
        let known = storage
            .with_connection(|conn| {
                Ok(conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM chunks WHERE id = ?1) \
                     OR EXISTS(SELECT 1 FROM reflections WHERE id = ?1)",
                    [id],
                    |row| row.get::<_, bool>(0),
                )?)
            })
            .map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        if !known {
            let shown: String = id.chars().take(80).collect();
            return Err(rmcp::ErrorData::invalid_params(
                format!("unknown chunk id '{shown}'"),
                None,
            ));
        }
    }
    Ok(())
}

/// Largest page of the message-part search, in bytes. That page has its own
/// limit in characters (`parts::MOST_PAGE_CHARS` at most), a character takes up
/// to four bytes, and a cut here would take the end of a page that limit
/// accepted, with its count and its last row.
const PARTS_PAGE_CAP_BYTES: usize = 4 * crate::parts::MOST_PAGE_CHARS;

/// Whether `text` is a page of the message-part search: its own notices, after
/// the list of results, say so. A row that only quotes such a page stands
/// inside the list.
fn is_parts_page(text: &str) -> bool {
    text.starts_with("\u{1F3AF} RESULTS: ")
        && text
            .rsplit_once("\n  </results>\n")
            .is_some_and(|(_, notices)| notices.contains("\n    <index>message-parts</index>\n"))
}

/// `text` cut to [`TEXT_CAP_BYTES`] at a line (or char) boundary, with a
/// notice that says how much was left out. Text within the cap is unchanged.
/// A page of the message-part search has the cap of its own limit.
pub(super) fn cap_output(text: String) -> String {
    let cap = if is_parts_page(&text) {
        PARTS_PAGE_CAP_BYTES
    } else {
        TEXT_CAP_BYTES
    };
    if text.len() <= cap {
        return text;
    }
    let room = cap - NOTICE_ROOM;
    let mut cut = text.floor_char_boundary(room);
    if let Some(newline) = text[..cut].rfind('\n') {
        if newline > room / 2 {
            cut = newline;
        }
    }
    let mut out = text[..cut].to_string();
    out.push_str(&format!(
        "\n<truncated omitted_bytes=\"{}\">Output capped at 20 KB; lower the limit, narrow the request, or page with offset.</truncated>\n",
        text.len() - cut
    ));
    out
}

/// Whether `path` lies under `/tmp` or `/private/tmp`: a scratch checkout, not
/// a source anyone works in.
pub(super) fn is_scratch_path(path: &str) -> bool {
    ["/tmp", "/private/tmp"].into_iter().any(|root| {
        path == root
            || path
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Most rows asked of the code graph before the scratch sources are dropped.
/// A multiple of `limit` is not enough: scratch checkouts can hold more rows
/// than that and rank ahead of every real one, so the fetch is wide and the
/// cut to `limit` comes after the filter.
const FETCH_CEILING: usize = 100_000;

/// Rows to ask the code graph for so that `limit` remain after the scratch
/// sources are dropped.
pub(super) fn fetch_limit(limit: usize) -> usize {
    FETCH_CEILING.max(limit)
}

/// Drop the nodes under a scratch path, then keep `limit`.
pub(super) fn keep_real_nodes(nodes: &mut Vec<NodeRow>, limit: usize) {
    nodes.retain(|node| !is_scratch_path(&node.file));
    nodes.truncate(limit);
}

/// Drop the edges whose far end is under a scratch path, then keep `limit` in
/// each direction, as the storage query does: outbound edges must not use up
/// the room of the inbound ones.
pub(super) fn keep_real_edges(edges: &mut Vec<NeighborEdge>, limit: usize) {
    edges.retain(|edge| !is_scratch_path(&edge.node.file));
    let (mut outbound, mut inbound) = (0usize, 0usize);
    edges.retain(|edge| {
        let seen = if edge.direction == "out" {
            &mut outbound
        } else {
            &mut inbound
        };
        *seen += 1;
        *seen <= limit
    });
}

#[cfg(all(test, feature = "extended-regression"))]
mod tests {
    use super::*;

    #[test]
    fn an_error_envelope_is_scrubbed_before_the_cut() {
        let key = format!("ghp_{}", "A".repeat(36));
        let padding = "x".repeat(564);
        // 26 chars of envelope plus the padding: the 600-char cut of the
        // unscrubbed text lands ten chars into the key.
        let text = format!("<transcript_error>\n<error>{padding}{key} tail</error>");
        let error = envelope_error(&text).unwrap();
        assert!(!error.message.contains(&key[..8]), "{}", error.message);
        assert!(error.message.len() <= 600 + 64);
    }

    #[test]
    fn a_long_error_message_is_scrubbed_and_bounded() {
        let key = format!("ghp_{}", "B".repeat(36));
        let capped = cap_error(format!("bad argument {key} {}", "é".repeat(10_000)));
        assert!(!capped.contains(&key[..8]), "{capped}");
        assert!(
            capped.len() <= ERROR_CAP_BYTES + 64,
            "{} bytes",
            capped.len()
        );
        assert_eq!(cap_error("short".to_string()), "short");
    }

    #[test]
    fn cap_keeps_small_text_and_bounds_large_text_with_a_notice() {
        assert_eq!(cap_output("short".to_string()), "short");
        let big = "ü line of text\n".repeat(5_000);
        let capped = cap_output(big.clone());
        assert!(capped.len() <= OUTPUT_CAP_BYTES, "{} bytes", capped.len());
        // Room is left for the block the binary-replaced notice adds.
        let notice = crate::binary_identity::replacement_notice("2026-11-10T00:00:00+00:00");
        assert!(capped.len() + notice.len() <= OUTPUT_CAP_BYTES);
        assert!(capped.contains("<truncated omitted_bytes="));
        let one_line = "é".repeat(30_000);
        assert!(cap_output(one_line).len() <= OUTPUT_CAP_BYTES);
    }
}
