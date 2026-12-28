use super::*;
use crate::index_gen::gemma;
use crate::search::vector_ipc::{
    test_support::{direction, seed, TestDaemon},
    VectorClient, VectorProxy,
};
use anyhow::Context;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r6_unavailable_gemma_searches_the_daemon_once_at_original_width() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (db, _) = seed(temp.path());
    let daemon = TestDaemon::start(&db).await;
    let storage = Arc::new(Storage::open(&db)?);
    let proxy = Arc::new(VectorProxy::new(
        VectorClient::for_database(&db).context("fixture database has no parent")?,
        storage.clone(),
    ));
    let search = RwLock::new(SearchEngine::proxied(proxy.clone()));
    let scope = SearchProjectScope::resolve_with(&storage, Some("all"), None, None, None)?;
    let vector = direction(0);
    let search_once = || {
        gather(
            &storage,
            &search,
            &scope,
            SearchMode::Hybrid,
            RetrievalPolicy::CrossEncoder,
            "authentication token refresh",
            &vector,
            12,
            -1.0,
        )
    };
    gemma::DEV_DIMS.set(Some(None));
    let off = search_once().await?;
    let expected: Vec<_> = off.chunks.iter().map(|hit| &hit.id).collect();
    assert_eq!(expected.len(), 12);

    gemma::DEV_DIMS.set(Some(Some(768)));
    let before = proxy.stats();
    let mut micros = Vec::new();
    for _ in 0..30 {
        let start = Instant::now();
        let fallback = search_once().await?;
        micros.push(start.elapsed().as_micros());
        assert_eq!(fallback.gemma_dims, None);
        assert_eq!(
            fallback
                .chunks
                .iter()
                .map(|hit| &hit.id)
                .collect::<Vec<_>>(),
            expected
        );
    }
    let after = proxy.stats();
    daemon.stop().await;
    micros.sort_unstable();
    println!(
        "D11 fallback gather p50={}us p95={}us, daemon replies={} failures={}",
        micros[14],
        micros[28],
        after.0 - before.0,
        after.1 - before.1
    );
    assert_eq!((after.0 - before.0, after.1 - before.1), (60, 0));
    Ok(())
}
