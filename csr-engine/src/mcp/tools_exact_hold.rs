//! The best ordinary keyword hit may take the last slot of a hybrid page.
//! Ranks belong to chunk IDs. A discarded chunk cannot vote for its session.
use super::*;

pub(super) fn enabled(mode: SearchMode) -> bool {
    #[cfg(test)]
    if let Ok(enabled) = TEST_SWITCH.try_with(|value| *value) {
        return mode == SearchMode::Hybrid && enabled;
    }
    mode == SearchMode::Hybrid
        && std::env::var_os("CSR_NO_EXACT_HOLD").as_deref() != Some(std::ffi::OsStr::new("1"))
}

pub(super) struct KeywordWindow {
    rank: HashMap<String, usize>,
    pub(super) held: HashSet<String>,
}

impl KeywordWindow {
    pub(super) fn capture(order: &[String], held: HashSet<String>) -> Self {
        Self {
            rank: order
                .iter()
                .cloned()
                .enumerate()
                .map(|(rank, id)| (id, rank))
                .collect(),
            held,
        }
    }

    pub(super) fn from_hybrid(
        order: &[String],
        sunk: &HashSet<String>,
        prefix_ids: &[String],
        answer_class: &HashMap<String, u8>,
        rows: &[EnrichedResult],
    ) -> Self {
        let mut window = Self::capture(order, sunk.clone());
        window.held.extend(prefix_ids.iter().cloned());
        window.held.extend(
            answer_class
                .iter()
                .filter(|(_, class)| **class != 0)
                .map(|(id, _)| id.clone()),
        );
        // A later ledger entry can replace an S8 note. Keep the original mark.
        window.held.extend(
            rows.iter()
                .filter(|row| row.resolution.is_some())
                .map(|row| row.chunk.id.clone()),
        );
        window
    }

    pub(super) fn hold_tail(&mut self, rows: &[EnrichedResult], count: usize) {
        self.held.extend(
            rows.iter()
                .rev()
                .take(count)
                .map(|row| row.chunk.id.clone()),
        );
    }

    pub(super) fn apply(&self, rows: &mut [EnrichedResult], limit: usize, query: &str) -> bool {
        if limit < 2 || limit >= rows.len() || self.rank.is_empty() {
            return false;
        }
        // Resolution presence includes ledger verdicts, dream validity (including
        // CSR-only demotions) and S8 annotations. Never parse receipt text.
        let held =
            |row: &EnrichedResult| row.resolution.is_some() || self.held.contains(&row.chunk.id);
        let best = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| !held(row))
            .filter_map(|(i, row)| self.rank.get(&row.chunk.id).map(|rank| (rank, i)))
            .min();
        let Some((_, from)) = best else { return false };
        let slot = limit - 1;
        if from <= slot || rows[slot..from].iter().any(held) {
            return false;
        }
        if !format::page_labels::prefix_tiers_unchanged(&rows[..limit], &rows[from], query) {
            return false;
        }
        rows[slot..=from].rotate_right(1);
        true
    }
}

#[cfg(test)]
tokio::task_local! { pub(super) static TEST_SWITCH: bool; }

#[cfg(test)]
#[path = "tools_exact_hold_tests.rs"]
mod tests;
