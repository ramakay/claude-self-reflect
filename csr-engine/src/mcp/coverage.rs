//! Balance a grouped five-result page with the two strongest independent
//! passages. Every replacement must already have passed the admission checks.
use std::collections::HashSet;

fn terms(s: &str) -> HashSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_lowercase)
        .filter(|w| {
            !matches!(
                w.as_str(),
                "the"
                    | "what"
                    | "which"
                    | "why"
                    | "does"
                    | "was"
                    | "with"
                    | "this"
                    | "that"
                    | "for"
                    | "from"
                    | "did"
                    | "how"
                    | "when"
            )
        })
        .collect()
}

pub(super) fn balance<'a>(
    grouped: &[usize],
    proposed: &[usize],
    queries: &[&str],
    docs: &[&str],
    eligible: &[bool],
    session: impl Fn(usize) -> &'a str,
) -> Vec<usize> {
    if grouped.len() != 5
        || proposed.len() < 5
        || grouped[..3] != proposed[..3]
        || queries.is_empty()
    {
        return grouped.to_vec();
    }
    let asks: Vec<_> = queries.iter().map(|q| terms(q)).collect();
    let support = |i: usize| {
        let tokens = terms(docs[i]);
        let primary = asks[0].intersection(&tokens).count();
        let total: usize = asks
            .iter()
            .map(|ask| ask.intersection(&tokens).count())
            .sum();
        (primary, total)
    };
    let old: Vec<_> = grouped.iter().map(|&i| support(i)).collect();
    let max_primary = old.iter().map(|v| v.0).max().unwrap_or_default();
    let max_total = old.iter().map(|v| v.1).max().unwrap_or_default();
    let mut extra = Vec::with_capacity(2);
    let pair = &proposed[3..5];
    for (rank, &i) in pair.iter().enumerate() {
        if !eligible[i] || extra.contains(&i) || grouped[..3].contains(&i) {
            continue;
        }
        let known = grouped.iter().any(|&j| session(i) == session(j));
        let corroborated = session(pair[0]) == session(pair[1]);
        let (primary, total) = support(i);
        // Avoid trading away an entire conversation for a weak, isolated
        // passage. A new conversation needs two votes or a leading match.
        if known
            || corroborated
            || (rank == 0 && ((primary > 0 && primary >= max_primary) || total > max_total))
        {
            extra.push(i);
        }
    }
    if extra.is_empty() {
        return grouped.to_vec();
    }
    let mut positions: Vec<_> = (0..5).filter(|&j| !extra.contains(&grouped[j])).collect();
    positions.sort_by_cached_key(|&j| {
        let i = grouped[j];
        let represented = extra.iter().any(|&k| session(k) == session(i));
        // Preserve strong leading answers, then favor missing conversations.
        // Use all variants to break ties between the remaining rows.
        std::cmp::Reverse((
            j < 3 && eligible[i],
            !represented,
            j < 3,
            eligible[i],
            old[j].1,
        ))
    });
    positions.truncate(5 - extra.len());
    positions.sort_unstable();
    let mut page: Vec<_> = positions
        .iter()
        .filter(|&&j| j < 3)
        .map(|&j| grouped[j])
        .collect();
    page.extend(extra);
    page.extend(positions.iter().filter(|&&j| j >= 3).map(|&j| grouped[j]));
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weak_outsiders_leave_the_grouped_page_intact() {
        let d = [
            "driver timeout",
            "query",
            "one",
            "two",
            "three",
            "wrong",
            "unrelated",
        ];
        let s = ["a", "b", "c", "d", "e", "f", "g"];
        let ids = [0, 1, 2, 3, 4];
        assert_eq!(
            balance(
                &ids,
                &[0, 1, 2, 5, 6],
                &["driver timeout"],
                &d,
                &[true; 7],
                |i| s[i]
            ),
            ids
        );
    }

    #[test]
    fn replace_weak_duplicate_before_dropping_a_conversation() {
        let d = [
            "answer",
            "tool",
            "tool",
            "answer",
            "answer",
            "driver timeout",
            "unrelated",
        ];
        let s = ["a", "b", "c", "d", "e", "b", "f"];
        let e = [true, false, false, true, true, true, true];
        let page = balance(
            &[0, 1, 2, 3, 4],
            &[0, 1, 2, 5, 6],
            &["driver timeout"],
            &d,
            &e,
            |i| s[i],
        );
        assert_eq!(page, vec![0, 2, 5, 3, 4]);
        assert_eq!(page.iter().map(|&i| s[i]).collect::<HashSet<_>>().len(), 5);
    }

    #[test]
    fn retain_distinct_answer_passages_and_prevent_duplicate_ids() {
        let d = ["answer"; 7];
        let s = ["a", "b", "c", "d", "e", "a", "a"];
        for pair in [[5, 6], [5, 4], [3, 4]] {
            let p = balance(
                &[0, 1, 2, 3, 4],
                &[0, 1, 2, pair[0], pair[1]],
                &["answer"],
                &d,
                &[true; 7],
                |i| s[i],
            );
            assert_eq!(p[..3], [0, 1, 2]);
            assert_eq!(p.iter().collect::<HashSet<_>>().len(), 5);
            assert!(pair.iter().all(|i| p.contains(i)));
        }
    }
}
