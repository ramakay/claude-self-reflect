use super::*;
use crate::index_gen::gemma;
use crate::storage::Storage;
use std::sync::Arc;

#[tokio::test]
#[ignore = "requires the staged Gemma query model"]
async fn r6_truncated_and_corrupt_shards_rebuild_and_serve() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("review.db");
    let storage = Arc::new(Storage::open(&db)?);
    let mut conn = Connection::open(&db)?;
    init(&conn)?;
    for i in 0..128 {
        conn.execute(
            "INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count)
             VALUES(?1,'session','review','2026-12-01','Restore the catalog.',1)",
            [format!("catalog-{i:03}")],
        )?;
    }
    let query = "rebuild the damaged catalog";
    let model = OnnxEmbedder::load(&super::super::gemma_model::dir(), GRAPH, 2)?;
    let vector = truncate_mrl(&model.embed(&[query], Kind::Query)?[0], 768);
    let (rows, advance) = pending(&conn)?;
    let vectors = || vec![vector.clone(); rows.len()];
    store(&mut conn, &rows, vectors(), advance)?;
    publish(&mut conn, &db, true)?;
    assert!(gemma::search(&storage, 768, query, 5, 0.8, None)
        .await
        .is_some());

    for shard in 1..=2 {
        let name = super::super::basename(shard);
        let dir = index_dir(&db, 768);
        if shard == 1 {
            let path = super::super::usearch_path(&dir, &name);
            std::fs::OpenOptions::new()
                .write(true)
                .open(path)?
                .set_len(32)?;
        } else {
            super::super::damage_in_place(&super::super::ids_path(&dir, &name));
        }
        let window = super::super::gemma_manifests::query(&conn, 768)?.unwrap();
        let replica = super::super::gemma_window::dir(&db, 768);
        std::fs::remove_file(super::super::usearch_path(
            &replica,
            &window.manifests[0].basename,
        ))?;
        assert!(gemma::search(&storage, 768, query, 5, 0.8, None)
            .await
            .is_none());
        recover_missing(&mut conn, &db)?;
        let (retry, advance) = pending(&conn)?;
        assert_eq!(retry.len(), 128);
        store(&mut conn, &retry, vectors(), advance)?;
        publish(&mut conn, &db, true)?;
        let manifests = super::super::gemma_manifests::canonical(&conn, 768)?;
        assert_eq!(manifests.len(), 1);
        assert_eq!(manifests[0].generation, shard + 1);
        let page = gemma::search(&storage, 768, query, 5, 0.8, None)
            .await
            .context("repaired Gemma shard did not serve")?;
        let (hits, _) = page.merge_minilm(&storage, &[], 5);
        assert_eq!(hits.len(), 5);
    }
    Ok(())
}
