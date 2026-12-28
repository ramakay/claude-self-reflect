use std::collections::HashSet;

const PRIMARY_LEN: usize = 5;
const MAX_MENU_LEN: usize = 30;

fn build_menu(primary: &[usize], ranked: &[usize]) -> Option<Vec<usize>> {
    if primary.len() != PRIMARY_LEN {
        return None;
    }

    let mut menu = Vec::with_capacity(MAX_MENU_LEN);
    let mut seen = HashSet::with_capacity(MAX_MENU_LEN);

    for &offset in primary {
        if !seen.insert(offset) {
            return None;
        }
        menu.push(offset);
    }

    for &offset in ranked {
        if menu.len() == MAX_MENU_LEN {
            break;
        }
        if seen.insert(offset) {
            menu.push(offset);
        }
    }

    Some(menu)
}

pub fn escalate<F: FnOnce(&[usize]) -> Option<Vec<usize>>>(
    enabled: bool,
    protected: bool,
    primary: &[usize],
    ranked: &[usize],
    ask: F,
) -> Vec<usize> {
    if !enabled || protected {
        return primary.to_vec();
    }

    let menu = match build_menu(primary, ranked) {
        Some(menu) => menu,
        None => return primary.to_vec(),
    };

    if menu.len() <= PRIMARY_LEN {
        return primary.to_vec();
    }

    let positions = match ask(&menu) {
        Some(positions) => positions,
        None => return primary.to_vec(),
    };

    if positions.len() != PRIMARY_LEN {
        return primary.to_vec();
    }

    let mut used = [false; MAX_MENU_LEN];
    let mut selected = Vec::with_capacity(PRIMARY_LEN);

    for pos in positions {
        if pos >= menu.len() || used[pos] {
            return primary.to_vec();
        }
        used[pos] = true;
        selected.push(menu[pos]);
    }

    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_never_calls_reader_and_keeps_primary() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60, 70, 80];
        let mut calls = 0;

        let out = escalate(false, false, primary, ranked, |_| {
            calls += 1;
            Some(vec![0, 1, 2, 3, 5])
        });

        assert_eq!(calls, 0);
        assert_eq!(out, primary);
    }

    #[test]
    fn protected_never_calls_reader_and_keeps_primary() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60, 70, 80];
        let mut calls = 0;

        let out = escalate(true, true, primary, ranked, |_| {
            calls += 1;
            Some(vec![0, 1, 2, 3, 5])
        });

        assert_eq!(calls, 0);
        assert_eq!(out, primary);
    }

    #[test]
    fn disabled_and_protected_never_calls_reader() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60, 70, 80];
        let mut calls = 0;

        let out = escalate(false, true, primary, ranked, |_| {
            calls += 1;
            Some(vec![5, 6, 7, 0, 1])
        });

        assert_eq!(calls, 0);
        assert_eq!(out, primary);
    }

    #[test]
    fn empty_ranked_has_no_new_evidence_and_skips_reader() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let mut calls = 0;

        let out = escalate(true, false, primary, &[], |_| {
            calls += 1;
            Some(vec![0, 1, 2, 3, 4])
        });

        assert_eq!(calls, 0);
        assert_eq!(out, primary);
    }

    #[test]
    fn ranked_with_only_primary_offsets_has_no_new_evidence() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[50, 30, 10, 50, 40, 20, 10];
        let mut calls = 0;

        let out = escalate(true, false, primary, ranked, |_| {
            calls += 1;
            Some(vec![4, 3, 2, 1, 0])
        });

        assert_eq!(calls, 0);
        assert_eq!(out, primary);
    }

    #[test]
    fn merge_order_deduplicates_and_caps_at_thirty() {
        let primary: &[usize] = &[100, 200, 300, 400, 500];
        let mut ranked = vec![300, 10, 10, 100, 11];
        ranked.extend(12..45);

        let mut calls = 0;
        let mut captured_menu = Vec::new();

        let out = escalate(true, false, primary, &ranked, |menu| {
            calls += 1;
            captured_menu = menu.to_vec();
            Some(vec![29, 0, 5, 15, 4])
        });

        let mut expected_menu = primary.to_vec();
        expected_menu.extend(10..35);

        assert_eq!(calls, 1);
        assert_eq!(captured_menu.len(), 30);
        assert_eq!(captured_menu, expected_menu);
        assert_eq!(out, vec![34, 100, 10, 20, 500]);
    }

    #[test]
    fn single_unseen_ranked_triggers_reader_once_and_maps_positions() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[20, 99, 40];
        let mut calls = 0;
        let mut captured_menu = Vec::new();

        let out = escalate(true, false, primary, ranked, |menu| {
            calls += 1;
            captured_menu = menu.to_vec();
            Some(vec![5, 0, 1, 2, 3])
        });

        assert_eq!(calls, 1);
        assert_eq!(captured_menu, vec![10, 20, 30, 40, 50, 99]);
        assert_eq!(out, vec![99, 10, 20, 30, 40]);
    }

    #[test]
    fn reordering_primary_when_new_evidence_exists_is_accepted() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60];

        let out = escalate(true, false, primary, ranked, |_| Some(vec![4, 3, 2, 1, 0]));

        assert_eq!(out, vec![50, 40, 30, 20, 10]);
    }

    #[test]
    fn all_unseen_selection_preserves_order_and_caller_authorized_offsets() {
        let primary: &[usize] = &[0, usize::MAX, 42, 7, 99];
        let ranked: &[usize] = &[1000, 2000, 3000, 4000, 5000, 6000];

        let out = escalate(true, false, primary, ranked, |_| Some(vec![10, 8, 6, 5, 7]));

        assert_eq!(out, vec![6000, 4000, 2000, 1000, 3000]);

        let authorized: HashSet<usize> = primary.iter().chain(ranked.iter()).copied().collect();
        let unique_out: HashSet<usize> = out.iter().copied().collect();
        assert_eq!(unique_out.len(), 5);
        assert!(out.iter().all(|offset| authorized.contains(offset)));
    }

    #[test]
    fn null_response_keeps_primary() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60, 70];
        let mut calls = 0;

        let out = escalate(true, false, primary, ranked, |_| {
            calls += 1;
            None
        });

        assert_eq!(calls, 1);
        assert_eq!(out, primary);
    }

    #[test]
    fn wrong_length_responses_keep_primary() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60, 70];

        for invalid in [vec![], vec![0, 1, 2, 3], vec![0, 1, 2, 3, 4, 5]] {
            let out = escalate(true, false, primary, ranked, |_| Some(invalid));
            assert_eq!(out, primary);
        }
    }

    #[test]
    fn duplicate_positions_keep_primary() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60, 70];

        for invalid in [
            vec![0, 1, 2, 3, 3],
            vec![5, 5, 5, 5, 5],
            vec![0, 5, 2, 0, 6],
        ] {
            let out = escalate(true, false, primary, ranked, |_| Some(invalid));
            assert_eq!(out, primary);
        }
    }

    #[test]
    fn out_of_bounds_positions_keep_primary() {
        let primary: &[usize] = &[10, 20, 30, 40, 50];
        let ranked: &[usize] = &[60];

        for invalid in [
            vec![0, 1, 2, 3, 6],
            vec![0, 1, 2, 3, 30],
            vec![0, 1, 2, 3, usize::MAX],
        ] {
            let out = escalate(true, false, primary, ranked, |_| Some(invalid));
            assert_eq!(out, primary);
        }
    }

    #[test]
    fn malformed_primary_fails_closed_without_calling_reader() {
        let ranked: &[usize] = &[60, 70, 80];

        for bad_primary in [
            &[10, 20, 30, 40][..],
            &[10, 20, 30, 40, 50, 60][..],
            &[10, 20, 30, 40, 10][..],
        ] {
            let mut calls = 0;
            let out = escalate(true, false, bad_primary, ranked, |_| {
                calls += 1;
                Some(vec![0, 1, 2, 3, 4])
            });
            assert_eq!(calls, 0);
            assert_eq!(out, bad_primary);
        }
    }
}
