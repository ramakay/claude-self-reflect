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
