//! Replace the passage, retaining the winning thread and position.
//! Thread must be the concrete conversation identifier, never a shared fork key.
use super::joint_core7::Candidate;
pub fn refine(
    rows: &[Candidate<'_>],
    weights: &[f64],
    page: &mut [usize],
    protected: impl Fn(usize) -> bool,
) -> Option<()> {
    if weights.is_empty() || !weights.iter().all(|v| v.is_finite()) {
        return None;
    }
    let score = |i: usize| -> Option<f64> {
        let r = rows.get(i)?;
        if r.features.len() != weights.len() {
            return None;
        }
        let value = weights
            .iter()
            .zip(r.features)
            .map(|(a, b)| a * b)
            .sum::<f64>();
        value.is_finite().then_some(value)
    };
    let mut next = page.to_vec();
    for pos in next.iter_mut().take(2) {
        let original = *pos;
        let r = rows.get(original)?;
        if r.literal || protected(original) {
            continue;
        }
        let mut best = score(original)? + if r.may_promote { 0.5 } else { 0. };
        for (j, a) in rows.iter().enumerate() {
            if !a.may_promote || a.thread != r.thread || j == original {
                continue;
            }
            let x = score(j)?;
            if x > best {
                best = x;
                *pos = j
            }
        }
    }
    page.copy_from_slice(&next);
    Some(())
}
#[cfg(test)]
mod tests {
    use super::*;
    fn row(thread: usize, v: &[f64], may_promote: bool) -> Candidate<'_> {
        Candidate {
            thread,
            features: v,
            may_promote,
            literal: false,
        }
    }
    #[test]
    fn preserves_order_scope_and_ties() {
        let rows = [
            row(1, &[0.], false),
            row(2, &[0.], true),
            row(3, &[4.], true),
            row(1, &[2.], true),
            row(1, &[3.], false),
            row(2, &[0.5], true),
        ];
        let mut p = [0, 1, 2];
        refine(&rows, &[1.], &mut p, |_| false).unwrap();
        assert_eq!(p, [3, 1, 2]);
    }
    #[test]
    fn respects_exclusions_and_is_atomic_on_error() {
        let mut rows = [
            row(1, &[0.], false),
            row(2, &[0.], true),
            row(1, &[2.], true),
            row(2, &[f64::NAN], true),
        ];
        let mut p = [0, 1];
        assert!(refine(&rows, &[1.], &mut p, |_| false).is_none());
        assert_eq!(p, [0, 1]);
        rows[1].literal = true;
        refine(&rows, &[1.], &mut p, |j| j == 0).unwrap();
        assert_eq!(p, [0, 1]);
    }
}
