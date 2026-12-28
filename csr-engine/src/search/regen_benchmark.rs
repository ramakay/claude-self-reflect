//! Opt-in, invented-vector measurement of the production generation/delta merge.
use super::*;
use crate::index_gen::{self, DIMS};
use std::time::Instant;

const ROWS: usize = 2_097_440;
const QUERIES: usize = 32;

fn random_vector(i: usize) -> Vec<f32> {
    let mut state = (i as u64).wrapping_add(1).wrapping_mul(0x9e3779b97f4a7c15);
    (0..DIMS)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        })
        .collect()
}

fn query(i: usize) -> Vec<f32> {
    let mut vector = vec![0.0; DIMS];
    vector[i] = 1.0;
    vector
}

fn waiting_vector(i: usize) -> Vec<f32> {
    let mut v = random_vector(ROWS + i);
    if i < QUERIES * 32 {
        // A distinct, query-relevant top twenty among the first waiting rows.
        v.iter_mut()
            .for_each(|x| *x *= 0.002 * (i / QUERIES + 1) as f32);
        v[i % QUERIES] = 1.0;
    } else {
        v[..QUERIES].fill(0.0);
    }
    v
}

fn waiting_id(i: usize) -> String {
    format!("waiting-{i:028}")
}

fn reference_search(serve: &GenServe, q: &[f32]) -> Vec<SearchResult> {
    let mut results: Vec<_> = serve
        .gen
        .search(q, 20)
        .into_iter()
        .filter(|(_, score)| *score >= 0.0)
        .map(|(id, score)| SearchResult { id, score })
        .collect();
    for (row, id) in serve.delta_ids.iter().enumerate() {
        let v = &serve.delta_vecs[row * DIMS..(row + 1) * DIMS];
        let score = 1.0 - DistCosine {}.eval(v, q);
        if score >= 0.0 {
            results.push(SearchResult {
                id: id.clone(),
                score,
            });
        }
    }
    results.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap());
    results.truncate(20);
    results
}

fn timed(
    queries: &[Vec<f32>],
    mut search: impl FnMut(&[f32]) -> Vec<SearchResult>,
) -> (f64, f64, usize) {
    let mut samples = Vec::new();
    for _ in 0..8 {
        for q in queries {
            let start = Instant::now();
            let results = search(q);
            samples.push(start.elapsed().as_secs_f64() * 1_000.0);
            std::hint::black_box(results);
        }
    }
    samples.sort_by(f64::total_cmp);
    (
        samples[samples.len() / 2],
        samples[(samples.len() * 95).div_ceil(100) - 1],
        samples.len(),
    )
}

#[test]
#[ignore = "requires a dedicated Studio scratch volume and a 2.1M vector build"]
fn regen_waiting_rows_studio() {
    let dir = std::path::PathBuf::from(std::env::var_os("CSR_REGEN_BENCH_DIR").unwrap());
    let manifest_path = index_gen::manifest_path(&dir, &index_gen::basename(1));
    if !manifest_path.exists() {
        let started = Instant::now();
        let ids: Vec<_> = (0..ROWS).map(|i| format!("chunk-{i:030}")).collect();
        let mut vectors = Vec::with_capacity(ROWS * DIMS);
        for i in 0..ROWS {
            let mut v = random_vector(i);
            v[QUERIES + i % 256] += 3.0;
            vectors.extend(v);
        }
        index_gen::build(&vectors, DIMS, &ids, &dir, 1, 0, 8).unwrap();
        eprintln!(
            "invented base: {ROWS} rows x {DIMS}, built in {:?}",
            started.elapsed()
        );
        return;
    }
    let manifest = serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    let gen = index_gen::Generation::open(&dir, &manifest).unwrap();
    let mut serve = GenServe::new(gen, Vec::new(), HashSet::new());
    let queries: Vec<_> = (0..QUERIES).map(query).collect();
    let dense_queries: Vec<_> = (0..16).map(|i| random_vector(ROWS + 200_000 + i)).collect();
    let mut expected = Vec::<Vec<String>>::new();
    let mut current = 0;
    for pending in [10_000, 38_136, 50_000, 100_000, 50_000, 38_136, 10_000] {
        for i in current..pending {
            serve.insert(waiting_id(i), &waiting_vector(i));
        }
        for i in pending..current {
            serve.take(&waiting_id(i));
        }
        current = pending;
        let tail = pending - 1;
        let tail_hits = serve.search(&waiting_vector(tail), 1, 0.0, None);
        assert_eq!(tail_hits[0].id, waiting_id(tail));
        for (i, q) in queries.iter().enumerate() {
            let ids: Vec<_> = serve
                .search(q, 20, 0.0, None)
                .into_iter()
                .map(|h| h.id)
                .collect();
            assert_eq!(ids.len(), 20);
            // Compare the optimized merge with the original exhaustive scoring
            // and stable sort, outside the timed interval.
            assert_eq!(
                ids,
                reference_search(&serve, q)
                    .into_iter()
                    .map(|hit| hit.id)
                    .collect::<Vec<_>>()
            );
            if expected.len() == i {
                expected.push(ids);
            } else {
                assert_eq!(ids, expected[i]);
            }
        }
        let (p50, p95, n) = timed(&queries, |q| serve.search(q, 20, 0.0, None));
        eprintln!(
            "rows={pending} queries={n} p50_ms={p50:.3} p95_ms={p95:.3} top20=identical tail=found",
        );
        for q in &dense_queries {
            let original = reference_search(&serve, q);
            let optimized = serve.search(q, 20, 0.0, None);
            assert_eq!(
                original
                    .iter()
                    .map(|hit| (&hit.id, hit.score))
                    .collect::<Vec<_>>(),
                optimized
                    .iter()
                    .map(|hit| (&hit.id, hit.score))
                    .collect::<Vec<_>>()
            );
        }
        if pending == 10_000 {
            let (p50, p95, n) = timed(&dense_queries, |q| reference_search(&serve, q));
            eprintln!("dense-reference rows={pending} queries={n} p50_ms={p50:.3} p95_ms={p95:.3}");
        }
        let (p50, p95, n) = timed(&dense_queries, |q| serve.search(q, 20, 0.0, None));
        eprintln!("dense rows={pending} queries={n} p50_ms={p50:.3} p95_ms={p95:.3} top20=reference-equal");
    }
}
