//! Rank only already-admitted, receipt-backed MiniLM answers. Keep one per session.
use super::*;
pub(super) fn enabled() -> bool {
    std::env::var("CSR_WEIGHTED_PASSAGES").as_deref() == Ok("1")
}
#[allow(clippy::too_many_arguments)]
pub(super) fn apply(
    storage: &Storage,
    query: &str,
    picked: &mut [String],
    rows: &[EnrichedResult],
    keys: &HashMap<String, String>,
    allowed: &HashSet<&str>,
    lex: &[Vec<String>],
    dense: &[Vec<String>],
) {
    if picked.len() < 5 || dense.len() < 2 || allowed.is_empty() {
        return;
    }
    let idx: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.chunk.id.as_str(), i))
        .collect();
    let Some(primary) = picked[..5]
        .iter()
        .map(|id| idx.get(id.as_str()).copied())
        .collect::<Option<Vec<_>>>()
    else {
        return;
    };
    let Ok(roles) = crate::storage::role_lookup8::read_roles(storage, allowed) else {
        return;
    };
    let eligible: Vec<_> = rows
        .iter()
        .map(|r| {
            let id = r.chunk.id.as_str();
            allowed.contains(id) && roles.get(id).is_some_and(|x| x.has_assistant())
        })
        .collect();
    let docs: Vec<_> = rows.iter().map(|r| r.chunk.content.as_str()).collect();
    let ranks = |pages: &[Vec<String>]| {
        pages
            .iter()
            .take(4)
            .map(|p| {
                p.iter()
                    .map(|id| idx.get(id.as_str()).copied().unwrap_or(usize::MAX))
                    .collect()
            })
            .collect::<Vec<Vec<_>>>()
    };
    let Some(order) = weighted::select(
        query,
        &primary,
        &docs,
        &eligible,
        &ranks(lex),
        &ranks(dense),
    ) else {
        return;
    };
    let mut next = picked.to_owned();
    let mut kept = HashSet::new();
    for (at, i) in order.into_iter().take(5).enumerate() {
        let id = &rows[i].chunk.id;
        let Some(key) = keys.get(id) else { return };
        if !kept.insert(key) {
            return;
        }
        // Never displace a group with a duplicate. New sessions can enter the page
        // only if the wider grouped pool already admitted them.
        let Some(pos) = next.iter().position(|old| keys.get(old) == Some(key)) else {
            return;
        };
        next.swap(at, pos);
        next[at].clone_from(id);
    }
    if next != picked {
        crate::mcp::stage_timing::count("weighted_moves", 1);
        picked.clone_from_slice(&next);
    }
}
