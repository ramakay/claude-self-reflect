impl<'a> DeepReader<'a> {
    /// Fused first-reader menu using the original and alternate query rankings.
    /// Lexical ranks precede dense ranks in scoring and stable tie order. The
    /// caller supplies authorized best-first handles for each available rank.
    pub fn first_fused(
        &self,
        query: &str,
        page: &[Handle],
        lexical_ranks: &[Vec<Handle>],
        dense_ranks: &[Vec<Handle>],
    ) -> Result<Vec<Handle>, PlanError> {
        self.check_candidates(page)?;
        if page.len() != PAGE_SIZE {
            return Err(PlanError::InvalidCandidates);
        }
        if self.blocked(query, page) {
            return Ok(page.to_vec());
        }

        let mut scores = vec![0.0f64; self.rows.len()];
        let mut order = Vec::new();
        let ranks = lexical_ranks
            .iter()
            .map(|rank| (rank, 80))
            .chain(dense_ranks.iter().map(|rank| (rank, 200)));
        for (rank, limit) in ranks {
            for (position, &handle) in rank.iter().enumerate() {
                let row = self.row(handle)?;
                if position >= limit || !row.eligible {
                    continue;
                }
                if scores[handle] == 0.0 {
                    order.push(handle);
                }
                scores[handle] += 1.0 / (24 + position) as f64;
            }
        }
        // The stable sort retains the first mention for equal fused scores.
        order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
        Ok(self.extend(page, order))
    }
}

#[cfg(test)]
#[path = "fusion_native_tests32.rs"]
mod fusion_native_tests32;
