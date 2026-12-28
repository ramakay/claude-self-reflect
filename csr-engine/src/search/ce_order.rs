// Estimate padding cost for the opt-in latency comparison. Keep the original
// ordered batch cache keys, since INT8 scores may vary with batch composition.
fn estimate_tokens(text: &str) -> u16 {
    const MAX_TOKENS: usize = 512;
    const SPECIAL_TOKENS: usize = 3; // [CLS] query [SEP] doc [SEP]

    let mut tokens = SPECIAL_TOKENS;
    let mut word_bytes = 0usize;

    for &b in text.as_bytes() {
        if b.is_ascii_alphanumeric() {
            if word_bytes == 0 || word_bytes.is_multiple_of(5) {
                tokens += 1;
            }
            word_bytes += 1;
        } else {
            word_bytes = 0;
            if b.is_ascii_whitespace() {
                continue;
            }
            if b < 0x80 || (b & 0xC0) != 0x80 {
                tokens += 1;
            }
        }
        if tokens >= MAX_TOKENS {
            return MAX_TOKENS as u16;
        }
    }

    tokens as u16
}

fn batch_cost(max_tokens: u16) -> u64 {
    let l = max_tokens as u64;
    // Proxy for cross-encoder per-item cost: quadratic attention + linear FFN.
    l * l + 64 * l
}

/// Returns a deterministic permutation of `0..texts.len()` minimizing padded
/// cross-encoder batch cost when callers iterate `order.chunks(batch)`.
///
/// Sorts by `(estimated_tokens_capped_512, original_index)` and selects the
/// globally optimal contiguous slice of length `n % batch` to place as the
/// trailing remainder batch, with no dropped items.
pub fn batch_order(texts: &[&str], batch: usize) -> Vec<usize> {
    let n = texts.len();
    if n <= 1 || batch <= 1 || n <= batch {
        return (0..n).collect();
    }

    let mut pairs: Vec<(u16, usize)> = texts
        .iter()
        .enumerate()
        .map(|(idx, text)| (estimate_tokens(text), idx))
        .collect();
    pairs.sort_unstable();

    let q = n / batch;
    let r = n % batch;

    let mut best_m = q;
    if r > 0 {
        let mut suffix_cost: u64 = 0;
        let mut j = 0;
        while j < q {
            suffix_cost += (batch as u64) * batch_cost(pairs[(j + 1) * batch + r - 1].0);
            j += 1;
        }

        let mut prefix_cost: u64 = 0;
        best_m = 0;
        let mut best_cost = (r as u64) * batch_cost(pairs[r - 1].0) + suffix_cost;

        let mut m = 0;
        while m < q {
            prefix_cost += (batch as u64) * batch_cost(pairs[(m + 1) * batch - 1].0);
            suffix_cost -= (batch as u64) * batch_cost(pairs[(m + 1) * batch + r - 1].0);
            let cand_cost = prefix_cost
                + (r as u64) * batch_cost(pairs[(m + 1) * batch + r - 1].0)
                + suffix_cost;
            // Use <= so ties prefer keeping the remainder at the tail (no rotation).
            if cand_cost <= best_cost {
                best_cost = cand_cost;
                best_m = m + 1;
            }
            m += 1;
        }
    }

    let mut order: Vec<usize> = pairs.into_iter().map(|(_, idx)| idx).collect();
    if r > 0 && best_m < q {
        order[best_m * batch..].rotate_left(r);
    }
    order
}

/// Restores scores produced in `batch_order` sequence back to original input order.
pub fn restore_order(order: &[usize], sorted: &[f32]) -> Vec<f32> {
    assert_eq!(
        order.len(),
        sorted.len(),
        "restore_order: order and sorted lengths must match"
    );
    let mut out = vec![0.0f32; order.len()];
    for (&orig_idx, &score) in order.iter().zip(sorted.iter()) {
        out[orig_idx] = score;
    }
    out
}

#[cfg(test)]
mod tests {
    fn total_padded_cost(texts: &[&str], order: &[usize], batch: usize) -> u64 {
        let mut total = 0u64;
        for chunk in order.chunks(batch) {
            let mut max_tok = 0u16;
            for &idx in chunk {
                let tok = super::estimate_tokens(texts[idx]);
                if tok > max_tok {
                    max_tok = tok;
                }
            }
            total += (chunk.len() as u64) * super::batch_cost(max_tok);
        }
        total
    }

    fn assert_is_permutation(order: &[usize], expected_len: usize) {
        assert_eq!(order.len(), expected_len);
        let mut seen = vec![false; expected_len];
        for &idx in order {
            assert!(idx < expected_len, "index out of bounds");
            assert!(!seen[idx], "duplicate index in permutation");
            seen[idx] = true;
        }
    }

    #[test]
    fn test_empty_and_small_inputs() {
        assert_eq!(super::batch_order(&[], 4), Vec::<usize>::new());
        assert_eq!(super::batch_order(&["only one"], 4), vec![0]);
        assert_eq!(super::batch_order(&["a", "bb", "ccc"], 0), vec![0, 1, 2]);
        assert_eq!(super::batch_order(&["a", "bb", "ccc"], 1), vec![0, 1, 2]);
        assert_eq!(super::batch_order(&["long text here", "a"], 4), vec![0, 1]);
        assert_eq!(super::restore_order(&[], &[]), Vec::<f32>::new());
    }

    #[test]
    fn test_permutation_no_drops_and_restore_roundtrip() {
        let long = "token ".repeat(200);
        let med = "word ".repeat(40);
        let texts = [
            long.as_str(),
            "short",
            med.as_str(),
            "tiny",
            long.as_str(),
            "a b c",
            med.as_str(),
            "z",
            "medium length query doc pair",
        ];

        for batch in [2usize, 3, 4, 5] {
            let order = super::batch_order(&texts, batch);
            assert_is_permutation(&order, texts.len());

            // Simulate scoring each reordered item with a distinct deterministic score.
            let sorted_scores: Vec<f32> = order
                .iter()
                .map(|&orig| (orig as f32) * 1.25 - 3.0)
                .collect();
            let restored = super::restore_order(&order, &sorted_scores);
            for (orig, &score) in restored.iter().enumerate() {
                assert_eq!(score, (orig as f32) * 1.25 - 3.0);
            }
        }
    }

    #[test]
    fn test_deterministic_with_ties() {
        let texts = ["aa", "bb", "cc", "dd", "ee", "ff", "gg", "hh", "ii"];
        let first = super::batch_order(&texts, 4);
        let second = super::batch_order(&texts, 4);
        assert_eq!(first, second);
        assert_eq!(first, vec![0, 1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn test_remainder_isolates_single_long_outlier() {
        let huge = "longword ".repeat(300);
        let texts = [huge.as_str(), "a", "b", "c", "d"];
        let order = super::batch_order(&texts, 4);
        assert_is_permutation(&order, texts.len());
        // The single long outlier (index 0) must be in the trailing remainder batch.
        assert_eq!(order[4], 0);

        let naive: Vec<usize> = (0..texts.len()).collect();
        assert!(total_padded_cost(&texts, &order, 4) < total_padded_cost(&texts, &naive, 4));
    }

    #[test]
    fn test_remainder_isolates_single_short_outlier() {
        let huge = "longword ".repeat(300);
        let texts = [
            huge.as_str(),
            huge.as_str(),
            "a",
            huge.as_str(),
            huge.as_str(),
        ];
        let order = super::batch_order(&texts, 4);
        assert_is_permutation(&order, texts.len());
        // Putting the single short item (index 2) into the trailing remainder batch
        // avoids padding it to 512 inside a full batch.
        assert_eq!(order[4], 2);

        let ascending = vec![2, 0, 1, 3, 4];
        assert!(total_padded_cost(&texts, &order, 4) < total_padded_cost(&texts, &ascending, 4));
    }

    #[test]
    fn test_max512_cap_and_cost_reduction() {
        let over_512 = "word ".repeat(2000);
        assert_eq!(super::estimate_tokens(&over_512), 512);

        let s10 = "word ".repeat(10);
        let s100 = "word ".repeat(100);
        let texts = [
            over_512.as_str(),
            s10.as_str(),
            s100.as_str(),
            s10.as_str(),
            over_512.as_str(),
            s10.as_str(),
            s100.as_str(),
            s10.as_str(),
            over_512.as_str(),
            s100.as_str(),
        ];
        let order = super::batch_order(&texts, 4);
        assert_is_permutation(&order, texts.len());
        let unsorted: Vec<usize> = (0..texts.len()).collect();
        assert!(total_padded_cost(&texts, &order, 4) < total_padded_cost(&texts, &unsorted, 4));
    }

    #[test]
    #[should_panic]
    fn test_restore_order_panics_on_length_mismatch() {
        let _ = super::restore_order(&[0, 1], &[0.5]);
    }
}
