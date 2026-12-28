//! Where the blocks of a search page stand.
//!
//! The results come first and the `<summary>` and `<meta>` notices close the
//! page, so a caller that cuts a page from the top still reads passages. A
//! passage may quote any tag of a page. Everything after the page's last
//! `</results>` line is the emitter's own or escaped text, so the locators
//! here read only there, and fall back to the top of a header-first page.

use std::ops::Range;

const ROWS_END: &str = "\n  </results>\n";
const CLOSE: &str = "</search>\n";

/// `CSR_PAGE_HEADER_FIRST=1` keeps the summary and meta above the results.
pub(super) fn header_first() -> bool {
    std::env::var("CSR_PAGE_HEADER_FIRST").is_ok_and(|value| value == "1")
}

/// Move the notices at `head` to the end of the unclosed page `out`, behind the
/// rows and notes that follow them. No block changes.
pub(super) fn notices_last(out: &mut String, head: Range<usize>) {
    let notices: String = out.drain(head).collect();
    out.push_str(&notices);
}

fn after_rows(page: &str) -> Option<usize> {
    page.rfind(ROWS_END).map(|at| at + ROWS_END.len())
}

/// Where the `<summary>` that follows the results starts; `None` on a page
/// with its header first.
pub(crate) fn closing_summary(page: &str) -> Option<usize> {
    let from = after_rows(page)?;
    let at = page[from - 1..].find("\n  <summary ")?;
    Some(from + at)
}

/// Where a block of passages is added to a closed page: under the results and
/// the blocks already there. `None` when the page is not closed.
pub(crate) fn append_offset(page: &str) -> Option<usize> {
    if !page.ends_with(CLOSE) {
        return None;
    }
    Some(closing_summary(page).unwrap_or(page.len() - CLOSE.len()))
}

/// The page's own `<meta>` block, from its opening line up to its closing one.
pub(crate) fn own_meta(page: &str) -> Option<Range<usize>> {
    const OPEN: &str = "  <meta>\n";
    let from = after_rows(page)
        .filter(|&from| page[from..].contains(OPEN))
        .unwrap_or(0);
    let open = from + page[from..].find(OPEN)?;
    let close = open + page[open..].find("  </meta>\n")?;
    Some(open..close)
}

#[cfg(test)]
#[path = "page_order_tests.rs"]
mod tests;
