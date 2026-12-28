use super::snapshot::AFTER_VALIDATION;
use super::*;

#[test]
#[ignore = "requires the staged Gemma query model"]
fn r6_edit_after_score_validation_keeps_snapshot_text() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("review.db");
    let storage = Storage::open(&db)?;
    let old = "Restore the catalog from the nightly snapshot.";
    let new = "The catalog is empty and there is no snapshot.";
    storage.with_connection(|conn| {
        conn.execute(
            "INSERT INTO chunks(id,conversation_id,project_name,timestamp,content,message_count)
             VALUES('candidate','session','review','2026-12-01',?1,1)",
            [old],
        )?;
        conn.execute(
            "INSERT INTO chunk_embeddings(chunk_id,embedding) VALUES('candidate',?1)",
            [[1.0_f32, 0.0, 0.0, 0.0]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()],
        )?;
        Ok(())
    })?;
    let query = "rebuild the damaged catalog";
    stage_review_vectors(&storage, query)?;

    let writer = rusqlite::Connection::open(&db)?;
    AFTER_VALIDATION.with_borrow_mut(|hook| {
        *hook = Some(Box::new(move || {
            writer
                .execute("UPDATE chunks SET content=?1 WHERE id='candidate'", [new])
                .unwrap();
        }));
    });
    let mut pages = lookup(&storage, 768, &[query], 1, 0.5, None)?.context("Gemma fell back")?;
    assert_eq!(pages.len(), 1);
    let result = pages
        .pop()
        .flatten()
        .context("Gemma query had no matching page")?;
    assert_eq!(result.hits[0].id, "candidate");
    assert!(result.hits[0].score > 0.99);
    assert_eq!(result.rows[0].content, old);
    assert_eq!(
        storage.get_chunks_by_ids(&["candidate".into()])?[0].content,
        new
    );
    Ok(())
}
