//! Re-rank only the already admitted passage pool. No corpus scan, new
//! embeddings or cross-encoder calls. A miss in storage keeps the grouped page.
use super::*;
#[path = "coverage.rs"]
mod coverage;

pub(super) fn enabled() -> bool {
    std::env::var("CSR_INDEPENDENT_PASSAGES").as_deref() != Ok("0")
        && !weighted_page::enabled()
        && multiquery_recall::plain_alternates()
}

fn lexical(docs: &[&str], candidates: &[usize], queries: &[&str]) -> Result<Vec<Vec<usize>>> {
    let mut db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch("PRAGMA temp_store=MEMORY; CREATE VIRTUAL TABLE pool USING fts5(text)")?;
    let tx = db.transaction()?;
    {
        let mut put = tx.prepare("INSERT INTO pool(rowid,text) VALUES (?1,?2)")?;
        for &i in candidates {
            put.execute(rusqlite::params![i as i64, docs[i]])?;
        }
    }
    tx.commit()?;
    let mut rank =
        db.prepare("SELECT rowid FROM pool WHERE pool MATCH ?1 ORDER BY rank, rowid LIMIT 80")?;
    let mut pages = Vec::new();
    for query in queries {
        // Only quote alphanumeric words. Never accept an FTS expression.
        let terms: std::collections::BTreeSet<_> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|s| !s.is_empty())
            .take(64)
            .map(|s| format!("\"{}\"", s.to_lowercase()))
            .collect();
        if terms.is_empty() {
            pages.push(Vec::new());
        } else {
            let expr = terms.into_iter().collect::<Vec<_>>().join(" OR ");
            pages.push(
                rank.query_map([expr], |r| r.get::<_, i64>(0).map(|i| i as usize))?
                    .collect::<rusqlite::Result<_>>()?,
            );
        }
    }
    Ok(pages)
}

// Keep all remaining
// grouped IDs. Follow-up passage requests run this same step before exclusion.
fn merge(picked: &mut Vec<String>, page: Vec<String>) -> bool {
    if page.len() != 5
        || picked.len() < 5
        || page == picked[..5]
        || page.iter().collect::<HashSet<_>>().len() != 5
    {
        return false;
    }
    picked.retain(|id| !page.contains(id));
    picked.splice(..0, page);
    true
}

// A query variant can nominate a row. It cannot expand the caller's
// project scope or restore a row removed by a later policy decision.
fn admitted<'a>(
    alternatives: &'a [String],
    allowed: &HashSet<&str>,
    index: &HashMap<&str, usize>,
) -> HashSet<&'a str> {
    alternatives
        .iter()
        .map(String::as_str)
        .filter(|id| allowed.contains(id) && index.contains_key(id))
        .collect()
}

pub(super) fn promote(
    storage: &Storage,
    query: &str,
    primary_vector: &[f32],
    picked: &mut Vec<String>,
    rows: &[EnrichedResult],
    allowed: &HashSet<&str>,
    alternatives: &[String],
) -> Result<bool> {
    if picked.len() < 5
        || primary_vector.len() != 384
        || alternatives.is_empty()
        || alternatives.len() > 1024
        || query.contains('"')
        || query.contains('`')
    {
        return Ok(false);
    }
    let idx: HashMap<_, _> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.chunk.id.as_str(), i))
        .collect();
    let Some(page) = picked[..5]
        .iter()
        .map(|id| idx.get(id.as_str()).copied())
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    // Skip storage and scratch BM25 entirely if the page is protected.
    let primary_docs: Vec<_> = page
        .iter()
        .map(|&i| rows[i].chunk.content.as_str())
        .collect();
    if weighted::protected(query, &primary_docs) {
        return Ok(false);
    }
    let candidates = admitted(alternatives, allowed, &idx);
    let roles = crate::storage::role_lookup8::read_roles(storage, &candidates)?;
    let docs: Vec<_> = rows.iter().map(|r| r.chunk.content.as_str()).collect();
    let mut valid = vec![false; rows.len()];
    let mut selected = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let id = row.chunk.id.as_str();
        if roles.get(id).is_some_and(|e| e.has_assistant()) {
            valid[i] = true;
            selected.push(i);
        }
    }
    if selected.is_empty() || selected.iter().map(|&i| docs[i].len()).sum::<usize>() > 2_097_152 {
        return Ok(false);
    }
    let phrases = multiquery_recall::phrases();
    let extras = multiquery_recall::extra_vectors();
    if phrases.is_empty() || phrases.len() > 3 || extras.len() != phrases.len() {
        return Ok(false);
    }
    let ids: Vec<_> = selected.iter().map(|&i| rows[i].chunk.id.clone()).collect();
    let vectors = storage.get_chunk_vectors_by_ids(&ids)?;
    if vectors.len() != ids.len() || vectors.iter().any(|(_, v)| v.len() != 384) {
        return Ok(false);
    }
    let mut dense = Vec::new();
    for v in std::iter::once(primary_vector).chain(extras.iter().map(Vec::as_slice)) {
        if v.len() != 384 {
            return Ok(false);
        }
        let mut scores: Vec<(usize, f32)> = vectors
            .iter()
            .map(|(id, d)| {
                let dot = v.iter().zip(d).map(|(a, b)| a * b).sum::<f32>();
                (idx[id.as_str()], dot)
            })
            .collect();
        if scores.iter().any(|(_, s)| !s.is_finite()) {
            return Ok(false);
        }
        scores.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        dense.push(scores.into_iter().take(200).map(|(i, _)| i).collect());
    }
    let queries: Vec<_> = std::iter::once(query)
        .chain(phrases.iter().map(String::as_str))
        .collect();
    let lex = lexical(&docs, &selected, &queries)?;
    let Some(order) = weighted::select(query, &page, &docs, &valid, &lex, &dense) else {
        return Ok(false);
    };
    if order.len() < 5 || order[..3] != page[..3] {
        return Ok(false);
    }
    let order = if std::env::var("CSR_PASSAGE_COVERAGE").as_deref() == Ok("0") {
        order
    } else {
        coverage::balance(&page, &order, &queries, &docs, &valid, |i| {
            rows[i].chunk.conversation_id.as_str()
        })
    };
    let next = order
        .into_iter()
        .take(5)
        .map(|i| rows[i].chunk.id.clone())
        .collect();
    Ok(merge(picked, next))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ids(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }
    #[test]
    fn recheck_scope_policy_and_membership() {
        let pool = ids("eligible other_project demoted eligible stale");
        let index = HashMap::from([
            ("eligible", 0),
            ("other_project", 1),
            ("demoted", 2),
            ("outside_pool", 3),
        ]);
        let allowed = HashSet::from(["eligible", "stale", "outside_pool"]);
        assert_eq!(
            admitted(&pool, &allowed, &index),
            HashSet::from(["eligible"])
        );
        assert!(admitted(&pool, &HashSet::new(), &index).is_empty());
    }
    #[test]
    fn preserve_tail_and_unique_ids() {
        let mut p = ids("a b c d e f");
        for wrong in ["a b c x x", "a b c x", "a b c d e"] {
            assert!(!merge(&mut p, ids(wrong)));
            assert_eq!(p, ids("a b c d e f"));
        }
        assert!(merge(&mut p, ids("a b c f x")));
        assert_eq!(p, ids("a b c f x d e"));
    }
    #[test]
    fn lexical_excludes_unadmitted_ids_and_escapes_operators() {
        let docs = ["one compiler", "compiler compiler", "two"];
        let pages = lexical(&docs, &[0, 2], &["compiler", "\"compiler\" OR (", "***"]).unwrap();
        assert_eq!(pages, vec![vec![0], vec![0], vec![]]);
    }
}
