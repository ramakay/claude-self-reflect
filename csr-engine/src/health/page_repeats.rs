//! Repeated text on the probe's result pages: of the rows the known-item
//! probe's queries got back, how many hold the same normalized text as an
//! earlier row of the same page. This is the figure a reader of one page sees;
//! the storage figure (`duplicate_report`) counts identical chunk rows in the
//! whole table, most of which never meet on one page.

use std::collections::HashSet;

/// One row of a probe page: its conversation, and the key the same-text
/// collapse groups its text by (whitespace and case folded). `None` for a row
/// too short to collapse, which never counts as a repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeRow {
    pub conversation_id: String,
    pub same_text: Option<[u8; 32]>,
}

/// One probe page: its rows in order, and how many copies the same-text
/// collapse left out of the candidate pool the page was cut from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProbePage {
    pub rows: Vec<ProbeRow>,
    pub same_text_collapsed: usize,
}

/// Rows over every probe page, and the rows whose text an earlier row of the
/// same page already holds. A text met again on another page is not a repeat.
/// The pages are read after the same-text collapse, which removes such rows,
/// so `repeats` stays near zero unless `CSR_NO_SAME_TEXT_COLLAPSE=1`;
/// `collapsed` counts the copies the collapse took out of the pools.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PageRepeats {
    pub pages: usize,
    pub rows: usize,
    pub repeats: usize,
    pub collapsed: usize,
}

impl PageRepeats {
    pub fn add_page(&mut self, page: &ProbePage) {
        let mut seen = HashSet::new();
        self.pages += 1;
        self.rows += page.rows.len();
        self.collapsed += page.same_text_collapsed;
        self.repeats += page
            .rows
            .iter()
            .filter_map(|row| row.same_text)
            .filter(|key| !seen.insert(*key))
            .count();
    }

    /// `repeats / rows`; `None` before any row was seen.
    pub fn rate(&self) -> Option<f64> {
        (self.rows > 0).then_some(self.repeats as f64 / self.rows as f64)
    }
}
