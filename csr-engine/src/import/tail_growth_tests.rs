use super::*;
use crate::engine::Engine;
use std::io::Write;

type Snapshot = (Vec<(String, String)>, Vec<(String, Vec<f32>)>);

fn append_turn(source: &Path, turn: u64) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(source)
        .unwrap();
    for n in turn * 2..turn * 2 + 2 {
        let text =
            format!("Message {n} marker zebra{n:03} about the import path, short words only.");
        let (role, content) = if n % 2 == 0 {
            ("user", serde_json::json!(text))
        } else {
            (
                "assistant",
                serde_json::json!([{"type": "text", "text": text}]),
            )
        };
        writeln!(
            file,
            "{}",
            serde_json::json!({
                "type": role, "uuid": format!("message-{n}"),
                "timestamp": format!("2026-12-20T10:{n:02}:00Z"),
                "message": {"role": role, "content": content}
            })
        )
        .unwrap();
    }
    // Distinct mtimes even on filesystems with coarse timestamp resolution.
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + turn))
        .unwrap();
}

async fn grow(engine_first: bool, engine_only: bool) -> Snapshot {
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    let project = projects.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let source = project.join("tail-growth.jsonl");
    let engine = Engine::from_parts_with_index_dir(
        Arc::new(Storage::open_memory().unwrap()),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        projects.clone(),
        dir.path().join("index-v3"),
    );
    for turn in 0..20 {
        append_turn(&source, turn);
        if engine_first || engine_only {
            engine.import_file(&source, "proj").await.unwrap();
        }
        if !engine_only {
            import_file_content_diff(
                engine.storage(),
                engine.embeddings(),
                engine.search(),
                &projects,
                &source,
            )
            .await
            .unwrap();
            if !engine_first {
                engine.import_file(&source, "proj").await.unwrap();
            }
        }
    }
    let parsed = import::parse_jsonl_file(&source, "proj").unwrap();
    let ids: Vec<_> = parsed.iter().map(|c| c.id.clone()).collect();
    let stored = engine.storage().get_chunks_by_ids(&ids).unwrap();
    assert_eq!(stored.len(), parsed.len());
    assert_eq!(
        engine
            .storage()
            .get_chunk_ids_for_conversation("tail-growth")
            .unwrap()
            .len(),
        parsed.len()
    );
    let result: Vec<_> = stored
        .iter()
        .map(|c| (c.id.clone(), c.content.clone()))
        .collect();
    let count = (0..40)
        .filter(|n| {
            stored
                .iter()
                .any(|c| c.content.contains(&format!("zebra{n:03}")))
        })
        .count();
    assert_eq!(count, 40, "all turns must survive incremental import");
    for (expected, actual) in parsed.iter().zip(&stored) {
        assert_eq!(actual.content, expected.content);
    }
    let latest = parsed
        .iter()
        .find(|c| c.content.contains("zebra039"))
        .unwrap();
    let word_hits = engine
        .storage()
        .fts5_search_expr("zebra039", 10, None)
        .unwrap();
    assert_eq!(word_hits.len(), 1);
    assert_eq!(word_hits[0].0.id, latest.id);
    let mut vectors = engine.storage().get_chunk_vectors_by_ids(&ids).unwrap();
    vectors.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(vectors.len(), parsed.len());
    let query = engine
        .embeddings()
        .embed(&[latest.content.as_str()])
        .unwrap()
        .remove(0);
    let hits = engine.search().read().await.search_chunks(&query, 10, 0.0);
    assert_eq!(hits[0].id, latest.id);
    assert!(hits[0].score > 0.99);
    engine
        .storage()
        .with_connection(|conn| {
            let provenance: i64 =
                conn.query_row("SELECT COUNT(*) FROM chunk_provenance", [], |row| {
                    row.get(0)
                })?;
            let covered: i64 = conn.query_row(
                "SELECT COUNT(DISTINCT event_id) FROM chunk_spans",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(provenance, parsed.len() as i64);
            assert_eq!(covered, 40);
            Ok(())
        })
        .unwrap();
    (result, vectors)
}

#[tokio::test]
async fn tail_growth_engine_keeps_forty_messages() {
    grow(true, true).await;
}

#[tokio::test]
async fn tail_growth_hook_and_watcher_in_either_order() {
    let (watcher_rows, watcher_vectors) = grow(false, false).await;
    let (engine_rows, engine_vectors) = grow(true, false).await;
    assert_eq!(watcher_rows, engine_rows);
    for ((watcher_id, watcher_vec), (engine_id, engine_vec)) in
        watcher_vectors.iter().zip(&engine_vectors)
    {
        assert_eq!(watcher_id, engine_id);
        assert_eq!(watcher_vec, engine_vec);
    }
}

/// The parts builder reads the transcript, even when the old importer has
/// stamped its mtime current with a stale chunk row.
#[tokio::test]
async fn tail_growth_parts_have_every_message_with_stale_chunks() {
    use crate::parts::{build, models, store, PartSettings};
    let dir = tempfile::tempdir().unwrap();
    let projects = dir.path().join("projects");
    let project = projects.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let source = project.join("tail-parts.jsonl");
    let storage = Arc::new(Storage::open(&dir.path().join("csr-engine.db")).unwrap());
    let engine = Engine::from_parts_with_index_dir(
        storage.clone(),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        projects,
        dir.path().join("index-v3"),
    );
    append_turn(&source, 0);
    engine.import_file(&source, "proj").await.unwrap();
    for turn in 1..20 {
        append_turn(&source, turn);
    }
    storage.mark_file_imported(&source, 1).unwrap();
    assert!(storage
        .fts5_search_expr("zebra039", 10, None)
        .unwrap()
        .is_empty());
    let stop = std::sync::atomic::AtomicBool::new(false);
    let pace = build::Pace {
        rest: 0.0,
        stop: &stop,
        say: &|_| {},
    };
    let words = |_: &PartSettings| {
        Ok(Box::new(models::stand_ins::WordVectors) as Box<dyn models::Embedder>)
    };
    let report = build::run(
        &storage,
        dir.path(),
        &PartSettings::default(),
        &words,
        &pace,
    )
    .unwrap()
    .unwrap();
    assert!(report.complete);
    let parts = store::PartStore::open_read(&store::folder(dir.path()))
        .unwrap()
        .unwrap();
    let pieces = parts.next_waiting(0, 100).unwrap();
    for n in 0..40 {
        assert!(
            pieces
                .iter()
                .any(|piece| piece.text().contains(&format!("zebra{n:03}"))),
            "missing part {n}"
        );
    }
}

/// Claude Code files a session under its folder; the hook names a project by
/// its repository. In a subfolder those differ, and the hook must not rename
/// what the watcher stored (Dec 26: 9,600 rows rewritten with every turn).
#[tokio::test]
async fn tail_growth_hook_in_a_subfolder_does_not_rename_the_session() {
    let dir = tempfile::tempdir().unwrap();
    // The hook resolves links in the path (/var on a Mac is one).
    let root = dir.path().canonicalize().unwrap();
    let projects = root.join("projects");
    let folder = projects.join("repo-engine");
    let cwd = root.join("repo");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();
    let source = folder.join("two-names.jsonl");
    let engine = Engine::from_parts_with_index_dir(
        Arc::new(Storage::open_memory().unwrap()),
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        projects.clone(),
        dir.path().join("index-v3"),
    );
    let input = crate::hooks::HookInput {
        transcript_path: Some(source.to_string_lossy().into_owned()),
        ..Default::default()
    };
    assert_ne!(crate::hooks::hook_project_name(&cwd), "repo-engine");
    let written = || {
        engine
            .storage()
            .with_connection(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*), COALESCE(MAX(seq), 0) FROM embedding_changes WHERE kind=0",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )?)
            })
            .unwrap()
    };
    for turn in 0..90 {
        append_turn(&source, turn);
    }
    import_file_content_diff(
        engine.storage(),
        engine.embeddings(),
        engine.search(),
        &projects,
        &source,
    )
    .await
    .unwrap();
    let stored = written();
    assert!(stored.0 > 2, "the premise: several pieces, got {stored:?}");
    // A newer file time and the same text, as when only a tool line was added.
    std::fs::File::options()
        .append(true)
        .open(&source)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_900_000_000))
        .unwrap();
    crate::hooks::import_current_transcript(&input, &engine, &cwd).await;
    assert!(
        engine.storage().is_file_imported(&source).unwrap(),
        "the premise: the hook did import"
    );
    assert_eq!(written(), stored, "the hook rewrote unchanged pieces");
    let names: Vec<String> = engine
        .storage()
        .with_connection(|conn| {
            let mut stmt = conn.prepare("SELECT DISTINCT project_name FROM chunks")?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap();
    assert_eq!(names, ["repo-engine"]);
}
