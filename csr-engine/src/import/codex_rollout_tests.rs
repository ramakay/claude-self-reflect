use super::*;
use crate::embeddings::EmbeddingEngine;
use crate::search::SearchEngine;
use crate::storage::Storage;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::RwLock;

fn test_engine(storage: Arc<Storage>, root: &Path) -> Engine {
    Engine::from_parts(
        storage,
        Arc::new(EmbeddingEngine::new().unwrap()),
        Arc::new(RwLock::new(SearchEngine::new(64))),
        root.to_path_buf(),
    )
}

/// W3-R high review finding: pollution used to be detected only from a
/// conversation's cached `summary` (the first stored chunk's content). A
/// resumed or multi-turn Codex session can have a real, non-harness
/// first user message but still carry a harness-injected block
/// (`<recommended_plugins>` / `<environment_context>` / etc.) re-injected
/// on a *later* turn — imported before the harness-stripping fix
/// existed, that block is still sitting untouched in stored content.
/// `summary`-only detection never sees it: the restamp can never reach
/// `chunks_unmatched == 0` for that row (content mismatch forever), and
/// `harness_strip_batch` never queues it for reimport (it's not in the
/// polluted set), so it shows a harness preview forever too. Content-
/// based detection (any chunk, not just the first) must catch it. Must
/// fail at HEAD (pre-fix, `polluted_codex_conversation_ids` summary-only).
#[test]
fn polluted_conversation_ids_detects_a_harness_marker_injected_after_a_real_first_message() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("rollout-resumed.jsonl");
    let lines = [
        r#"{"timestamp":"2026-07-19T09:00:00Z","type":"session_meta","payload":{"id":"resumed-fixture","timestamp":"2026-07-19T09:00:00Z","cwd":"/workspace/resumed-project","source":"synthetic"}}"#,
        r#"{"timestamp":"2026-07-19T09:00:01Z","type":"response_item","payload":{"type":"message","id":"user-1","role":"user","content":[{"type":"input_text","text":"real user request to start the session"}]}}"#,
        r#"{"timestamp":"2026-07-19T09:00:02Z","type":"response_item","payload":{"type":"message","id":"assistant-1","role":"assistant","content":[{"type":"output_text","text":"real assistant response"}]}}"#,
        r#"{"timestamp":"2026-07-19T09:05:01Z","type":"response_item","payload":{"type":"message","id":"user-2","role":"user","content":[{"type":"input_text","text":"real follow-up request after resume"}]}}"#,
    ];
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();

    let storage = Arc::new(Storage::open_memory().unwrap());
    let engine = test_engine(storage.clone(), root.path());
    let import_stats = import_changed_rollouts(&engine, root.path()).unwrap();
    assert_eq!(import_stats.files_imported, 1);

    // The now-fixed adapter would strip a genuine `<recommended_plugins>`
    // item at import time, so simulate a conversation imported *before*
    // that fix existed: restore a harness block directly onto the third
    // (resumed-turn) stored chunk, while leaving `summary` (built from
    // the first, real, chunk) untouched. This is the crux of the
    // finding: the conversation's opening turn is real prose.
    storage
        .with_connection(|conn| {
            conn.execute(
                "UPDATE chunks SET content = ?1
                     WHERE conversation_id = 'codex:resumed-fixture' AND seq = 2",
                rusqlite::params![
                    "<recommended_plugins>\nHere is a list of plugins that are available but not installed"
                ],
            )?;
            Ok(())
        })
        .unwrap();

    let (_, summary) = storage
        .codex_conversation_summaries()
        .unwrap()
        .into_iter()
        .find(|(id, _)| id == "codex:resumed-fixture")
        .expect("conversation must be present");
    assert!(
        summary
            .as_deref()
            .is_some_and(|s| !is_harness_context_item(s)),
        "setup: summary must stay real prose — this is exactly what \
             summary-only detection misses"
    );

    let polluted = polluted_codex_conversation_ids(&storage).unwrap();
    assert!(
        polluted.contains("codex:resumed-fixture"),
        "content-based detection must flag the later harness chunk even \
             though summary is real prose"
    );

    let harness_strip = harness_strip_batch(&engine, 10, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        harness_strip.reimported, 1,
        "harness_strip_batch must queue and reimport a conversation \
             flagged only by content, not summary"
    );
    assert!(harness_strip.done);

    let ids = storage
        .get_chunk_ids_for_conversation("codex:resumed-fixture")
        .unwrap();
    let repaired = storage.get_chunks_by_ids(&ids).unwrap();
    assert!(
        repaired
            .iter()
            .all(|c| !c.content.trim_start().starts_with("<recommended_plugins>")),
        "harness marker must be gone: {:?}",
        repaired.iter().map(|c| &c.content).collect::<Vec<_>>()
    );

    // The restamp must also reach done for this conversation now that
    // the harness-strip job has reimported it.
    let restamp = restamp_codex_chunk_timestamps(&storage).unwrap();
    assert_eq!(restamp.conversations_unmatched, 0);
    assert!(storage.get_meta(RESTAMP_META_KEY).unwrap().is_some());
}

#[path = "codex_rollout_delta_tests.rs"]
mod delta_tests;
