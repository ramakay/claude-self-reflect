use super::*;
#[derive(Default)]
struct Mock {
    calls: usize,
    fail: usize,
}
impl Readers for Mock {
    fn ask(&mut self, s: usize, _: &str, menu: &[usize]) -> Option<String> {
        self.calls += 1;
        assert!(!menu.contains(&9));
        if self.fail == s {
            return Some("[9999]".into());
        }
        Some(if s == 1 { "[5]" } else { "[0]" }.into())
    }
    fn permutation(&mut self, n: usize) -> Option<Vec<usize>> {
        if self.fail == 3 {
            return Some(vec![0; n]);
        }
        Some((0..n).rev().collect())
    }
}
#[test]
fn scoped_and_guarded() {
    let names: Vec<_> = (0..160)
        .map(|i| format!("sample primary phrase here {i}"))
        .collect();
    let ids: Vec<_> = names.iter().map(String::as_str).collect();
    let rows: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(i, &id)| Passage {
            id,
            text: id,
            session: i,
            positions: &[],
            eligible: i != 9,
        })
        .collect();
    let mut vectors = vec![0.; 384 * ids.len()];
    for v in vectors.chunks_mut(384) {
        v[0] = 1.
    }
    let v = &vectors[..384];
    let mut bad = ids.clone();
    bad.swap(3, 4);
    assert!(ScopedSearch::new(&rows, &vectors, &bad).is_err());
    let engine = ScopedSearch::new(&rows, &vectors, &ids).unwrap();
    let page = [
        (ids[0], 0),
        (ids[1], 1),
        (ids[2], 2),
        (ids[3], 3),
        (ids[4], 4),
    ];

    let mut no_remote = Mock::default();
    let query = &["where is that fix"];
    let restricted = engine
        .local_or_bounded(
            true,
            false,
            Some(&[ids[8], ids[9]]),
            &page,
            query,
            v,
            &mut no_remote,
        )
        .unwrap();
    assert!(restricted.deep.contains(&ids[8]));
    assert!(!restricted.deep.contains(&ids[9]));
    assert_eq!(restricted.original, ids[..5]);
    let empty = engine
        .local_or_bounded(true, false, Some(&[]), &page, query, v, &mut no_remote)
        .unwrap();
    assert_eq!(empty.deep, empty.original);
    assert!(engine
        .local_or_bounded(
            true,
            false,
            Some(&["foreign"]),
            &page,
            query,
            v,
            &mut no_remote
        )
        .is_err());
    assert_eq!(no_remote.calls, 0);
    let q = &["search alternate wording now"];
    let mut m = Mock::default();
    let mut wrong = page;
    wrong[0].1 = 30;
    assert!(engine.search(true, &wrong, q, v, &mut m).is_err());
    wrong[0] = ("foreign", 0);
    assert!(engine.search(true, &wrong, q, v, &mut m).is_err());
    wrong[0] = page[1];
    assert!(engine.search(true, &wrong, q, v, &mut m).is_err());
    for (enabled, query, vecs, state) in [
        (false, q, v, Outcome::Disabled),
        (true, &["sample primary phrase here"], v, Outcome::Guarded),
        (true, q, &v[1..], Outcome::Unavailable),
        (true, q, &[f32::NAN; 384], Outcome::Unavailable),
    ] {
        let p = engine.search(enabled, &page, query, vecs, &mut m).unwrap();
        assert_eq!(p.outcome, state);
        assert_eq!(p.original, p.deep);
    }
    assert_eq!(m.calls, 0);
    for (fail, state, n) in [
        (1, Outcome::InvalidFirst, 1),
        (2, Outcome::FirstOnly, 2),
        (3, Outcome::FirstOnly, 1),
        (0, Outcome::Both, 2),
    ] {
        let mut m = Mock { calls: 0, fail };
        let p = engine.search(true, &page, q, v, &mut m).unwrap();
        assert_eq!(p.outcome, state);
        assert_eq!(m.calls, n);
        assert_eq!(p.original, ids[..5]);
        assert_eq!(p.deep.len(), 5);
        if fail == 1 {
            assert_eq!(p.original, p.deep)
        } else if fail != 0 {
            assert_eq!(p.deep[0], ids[5])
        }
    }
}
