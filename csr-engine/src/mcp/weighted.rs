use std::collections::{HashMap, HashSet};
fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}
/// A matching phrase, or a very short query, protects the whole page.
pub(super) fn protected(query: &str, docs: &[&str]) -> bool {
    let qw = words(query);
    let k = qw.len().min(4);
    qw.len() < 3
        || docs.iter().any(|d| {
            let dw = words(d);
            dw.windows(k).any(|w| qw.windows(k).any(|q| w == q))
        })
}

pub fn select(
    query: &str,
    page: &[usize],
    docs: &[&str],
    eligible: &[bool],
    lex: &[Vec<usize>],
    dense: &[Vec<usize>],
) -> Option<Vec<usize>> {
    if page.len() != 5 || docs.len() != eligible.len() {
        return None;
    }
    let mut uniq = HashSet::with_capacity(5);
    if page.iter().any(|&i| i >= docs.len() || !uniq.insert(i)) {
        return None;
    }
    let qn = norm(query);
    let mut ord = page.to_vec();
    if !qn.is_empty() {
        let hits: Vec<usize> = ord
            .iter()
            .enumerate()
            .filter(|&(_, &i)| norm(docs[i]).contains(&qn))
            .map(|(p, _)| p)
            .collect();
        if hits.len() == 1 {
            let id = ord.remove(hits[0]);
            ord.insert(0, id);
        }
    }
    let keep = if protected(query, &ord.iter().map(|&i| docs[i]).collect::<Vec<_>>()) {
        5
    } else {
        3
    };
    let keep = if keep == 3 && !page[..3].contains(&ord[0]) {
        4
    } else {
        keep
    };
    let mut scores: HashMap<usize, f64> = HashMap::new();
    for qi in 0..lex.len().max(dense.len()) {
        for list in [lex.get(qi), dense.get(qi)].into_iter().flatten() {
            let w = if qi == 0 { 1.0 } else { 1.0 / 3.0 };
            let mut ls = HashSet::new();
            for (r, &id) in list.iter().enumerate() {
                if id < docs.len() && eligible[id] && ls.insert(id) {
                    *scores.entry(id).or_insert(0.0) += w / (24.0 + r as f64);
                }
            }
        }
    }
    let mut ranked: Vec<(usize, f64)> = scores.into_iter().collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let (mut out, mut seen_id, mut seen_txt) =
        (Vec::with_capacity(30), HashSet::new(), HashSet::new());
    for &id in &ord[..keep] {
        out.push(id);
        seen_id.insert(id);
        seen_txt.insert(norm(docs[id]));
    }
    for (id, _) in ranked {
        if out.len() >= 30 {
            break;
        }
        let t = norm(docs[id]);
        if !seen_id.contains(&id) && t.chars().count() >= 12 && seen_txt.insert(t) {
            seen_id.insert(id);
            out.push(id);
        }
    }
    for &id in &ord[keep..] {
        if out.len() >= 30 {
            break;
        }
        if seen_id.insert(id) {
            out.push(id);
        }
    }
    Some(out)
}
#[cfg(test)]
mod tests {
    use super::select;
    #[test]
    fn literal_protection() {
        assert!(super::protected("short lookup", &[]));
        assert!(super::protected(
            "why open the metal window?",
            &["open the METAL_window."]
        ));
        assert!(!super::protected(
            "why open the metal window?",
            &["unrelated answer"]
        ));
    }
    #[test]
    fn validates_page() {
        let d = ["a"; 6];
        let e = [true; 6];
        assert_eq!(select("q", &[0, 1, 2, 3], &d, &e, &[], &[]), None);
        assert_eq!(select("q", &[0, 1, 2, 3, 3], &d, &e, &[], &[]), None);
        assert_eq!(select("q", &[0, 1, 2, 3, 6], &d, &e, &[], &[]), None);
    }
    #[test]
    fn pin_rank_filter_and_append() {
        let docs = [
            "alpha primary doc zero",
            "beta primary doc one",
            "gamma primary doc two",
            "delta primary doc three",
            "epsilon primary doc four",
            "short text",
            "beta primary doc one",
            "ineligible supplement doc",
            "rank winner supplement doc",
            "tie supplement doc nine",
            "tie supplement doc ten",
        ];
        let elig = [
            true, true, true, true, true, true, true, false, true, true, true,
        ];
        let lex = vec![vec![5, 6, 7, 8], vec![10]];
        let dense = vec![vec![8], vec![9]];
        let out = select(
            "omega zeta theta iota",
            &[0, 1, 2, 3, 4],
            &docs,
            &elig,
            &lex,
            &dense,
        )
        .unwrap();
        assert_eq!(out, vec![0, 1, 2, 8, 9, 10, 3, 4]);
        let pinned = select(
            "  DELTA   primary doc three ",
            &[0, 1, 2, 3, 4],
            &docs,
            &elig,
            &lex,
            &dense,
        )
        .unwrap();
        assert_eq!(pinned[..5], [3, 0, 1, 2, 4]);
    }
    #[test]
    fn caps_at_30_and_keeps_short_query() {
        let owned: Vec<String> = (0..40)
            .map(|i| format!("unique document number {i:02}"))
            .collect();
        let docs: Vec<&str> = owned.iter().map(String::as_str).collect();
        let elig = vec![true; 40];
        let lex = vec![(0..40).collect()];
        let out = select("hi", &[0, 1, 2, 3, 4], &docs, &elig, &lex, &[]).unwrap();
        assert_eq!(out.len(), 30);
        assert_eq!(out[..5], [0, 1, 2, 3, 4]);
    }
}
