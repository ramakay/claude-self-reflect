use super::*;
use crate::mcp::multiquery::interleave;
use crate::search::SearchResult;

#[cfg(all(test, unix))]
#[path = "tools_vectors_tests.rs"]
mod tests;

pub(super) struct Candidates {
    pub variant_pages: Vec<Vec<String>>,
    pub chunks: Vec<SearchResult>,
    pub chunk_rows: Option<Vec<crate::import::ConversationChunk>>,
    pub reflections: Vec<SearchResult>,
    pub gemma_dims: Option<usize>,
    pub full: bool,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn gather(
    storage: &Arc<Storage>,
    search: &RwLock<SearchEngine>,
    scope: &SearchProjectScope,
    mode: SearchMode,
    policy: RetrievalPolicy,
    query: &str,
    vector: &[f32],
    width: usize,
    min_score: f32,
) -> Result<Candidates> {
    if mode == SearchMode::Fts {
        return Ok(Candidates {
            variant_pages: Vec::new(),
            chunks: Vec::new(),
            chunk_rows: None,
            reflections: Vec::new(),
            gemma_dims: None,
            full: width == 0,
        });
    }
    let allowed = if scope.effective_project.is_some() {
        let mut ids = HashSet::new();
        for project in &scope.family_projects {
            ids.extend(storage.get_chunk_ids_for_project(project)?);
        }
        Some(Arc::new(ids))
    } else {
        None
    };
    let minilm = |idx: &SearchEngine, vector: &[f32], k| {
        let chunks = match allowed.as_deref() {
            Some(ids) => idx.search_chunks_filtered(vector, k, min_score, ids),
            None => idx.search_chunks(vector, k, min_score),
        };
        (chunks, idx.search_reflections(vector, k, min_score))
    };
    let dims = crate::index_gen::gemma::dimensions();
    let gemma_width = if mode == SearchMode::Hybrid && policy == RetrievalPolicy::CrossEncoder {
        width.max(200)
    } else {
        width
    };
    if multiquery_recall::pooling() {
        let phrases = std::iter::once(query.to_owned())
            .chain(multiquery_recall::phrases())
            .collect();
        let extras = multiquery_recall::extra_vectors();
        let gemma = if let Some(dims) = dims {
            crate::index_gen::gemma::search_batch(
                storage,
                dims,
                phrases,
                gemma_width,
                min_score,
                allowed.clone(),
            )
            .await
        } else {
            None
        };
        let mut pages = gemma.unwrap_or_default().into_iter();
        let mut chunks = Vec::new();
        let mut rows = Vec::new();
        let mut pending = Vec::new();
        let mut reflections = Vec::new();
        let mut full = false;
        let mut gemma_dims = None;
        for vector in std::iter::once(vector).chain(extras.iter().map(Vec::as_slice)) {
            let page = pages.next().flatten();
            let k = if page.is_some() { gemma_width } else { width };
            let (mut chunk_hits, reflection_hits) = {
                let idx = search.read().await;
                minilm(&idx, vector, k)
            };
            if let Some(page) = page {
                let (hits, hydrated) = page.merge_minilm(storage, &chunk_hits, k);
                chunk_hits = hits;
                rows.push(hydrated);
                gemma_dims = dims;
            } else {
                pending.extend(chunk_hits.iter().map(|hit| hit.id.clone()));
            }
            full |= chunk_hits.len() >= k || reflection_hits.len() >= k;
            chunks.push(chunk_hits);
            reflections.push(reflection_hits);
        }
        if allowed.is_some() {
            wide_evidence::keep_scoped(&chunks);
        }
        let chunk_rows = if gemma_dims.is_some() {
            rows.push(storage.get_chunks_by_ids(&pending)?);
            Some(interleave(rows, |row| &row.id))
        } else {
            None
        };
        // Keep the independent MiniLM ranks. A second chunk in a thread
        // should not consume a second vote for the same phrasing.
        let alternates = multiquery_recall::alternate_count();
        let variant_pages = if gemma_dims.is_none() && alternates > 0 {
            chunks
                .iter()
                .take(1 + alternates)
                .map(|page| {
                    page.iter()
                        .take(VECTOR_POOL_MIN)
                        .map(|hit| hit.id.clone())
                        .collect()
                })
                .collect()
        } else {
            Vec::new()
        };
        return Ok(Candidates {
            variant_pages,
            chunks: interleave(chunks, |hit| &hit.id),
            chunk_rows,
            reflections: interleave(reflections, |hit| &hit.id),
            gemma_dims,
            full,
        });
    }
    let gemma = if let Some(dims) = dims {
        crate::index_gen::gemma::search(
            storage,
            dims,
            query,
            gemma_width,
            min_score,
            allowed.clone(),
        )
        .await
        .map(|page| (dims, page))
    } else {
        None
    };
    // A failed Gemma lookup uses the original ANN width for both MiniLM lanes.
    // Resolve that choice before making either request to the daemon.
    let k = if gemma.is_some() { gemma_width } else { width };
    let (chunks, reflections) = {
        let idx = search.read().await;
        minilm(&idx, vector, k)
    };
    if let Some((dims, page)) = gemma {
        let (chunks, chunk_rows) = page.merge_minilm(storage, &chunks, k);
        return Ok(Candidates {
            variant_pages: Vec::new(),
            full: chunks.len() >= k || reflections.len() == k,
            chunks,
            chunk_rows: Some(chunk_rows),
            reflections,
            gemma_dims: Some(dims),
        });
    }
    Ok(Candidates {
        variant_pages: Vec::new(),
        full: chunks.len() == width || reflections.len() == width,
        chunks,
        chunk_rows: None,
        reflections,
        gemma_dims: None,
    })
}
