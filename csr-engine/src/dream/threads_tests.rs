use super::*;

/// Serializes tests that touch process-global env vars this module
/// reads (`CSR_DREAM_THREADS`, `CSR_DREAM_THREAD_MODEL`,
/// `CSR_NIGHT_ACTOR_CMD`, `CSR_NO_AI_NARRATIVES`, `CSR_NO_DREAMING`,
/// `CSR_DREAM_THREADS_CAP`). It must be the crate-wide guard: `clear_env`
/// removes `CSR_NO_DREAMING`, which the backfill `disabled_*` tests set and
/// read under `dream_cadence::env_test_guard`, and a module-local lock does
/// not exclude them.
use crate::daemon::dream_cadence::env_test_guard as env_guard;

fn clear_env() {
    std::env::remove_var("CSR_DREAM_THREADS");
    std::env::remove_var("CSR_DREAM_THREAD_MODEL");
    std::env::remove_var("CSR_NIGHT_ACTOR_CMD");
    std::env::remove_var("CSR_NO_AI_NARRATIVES");
    std::env::remove_var("CSR_NO_DREAMING");
    std::env::remove_var("CSR_DREAM_THREADS_CAP");
}

fn open() -> Storage {
    Storage::open_memory().unwrap()
}

fn insert_episode(storage: &Storage, json: &str, timestamp: &str) {
    storage
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO reflections (id, content, tags, timestamp) VALUES (?1, ?2, '[]', ?3)",
                params![uuid::Uuid::new_v4().to_string(), json, timestamp],
            )?;
            Ok(())
        })
        .unwrap();
}

fn insert_chunk(storage: &Storage, id: &str, conversation_id: &str, content: &str) {
    storage
        .with_connection(|conn| {
            conn.execute(
                "INSERT INTO chunks (id, conversation_id, project_name, timestamp, content, message_count)
                     VALUES (?1, ?2, 'proj', '2026-01-01T00:00:00Z', ?3, 1)",
                params![id, conversation_id, content],
            )?;
            Ok(())
        })
        .unwrap();
}

fn episode_json(session_id: &str, outcome: &str, files: &[&str]) -> String {
    serde_json::json!({
        "schema": "v2",
        "session_id": session_id,
        "project": "proj",
        "timestamp": "2026-01-01T00:00:00Z",
        "request": "fix the thing",
        "outcome": outcome,
        "completed": "partly fixed the thing",
        "files_modified": files,
        "investigated": [],
    })
    .to_string()
}

// ---- convergence --------------------------------------------------------

#[test]
fn convergence_second_run_zero_invocations_zero_usage_rows() {
    let _g = env_guard();
    clear_env();
    std::env::set_var("CSR_DREAM_THREADS", "1");

    let storage = open();
    insert_episode(
        &storage,
        &episode_json("sess-conv", "failed", &["/repo/src/a.rs"]),
        "2026-01-01T00:00:00Z",
    );
    insert_chunk(
        &storage,
        "chunk-1",
        "sess-conv",
        "some transcript content here",
    );

    let invocations = std::cell::Cell::new(0u32);
    let actor = |_model: Option<&str>, _p: &str| {
        invocations.set(invocations.get() + 1);
        ActorAttempt::Parsed(ParsedNarrative {
            text: "[]".to_string(),
            model: "sonnet-5".into(),
            input_tokens: 3,
            output_tokens: 2,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
        })
    };

    let episodes = storage
        .with_connection(|conn| load_candidate_episodes(conn, 40))
        .unwrap();
    assert_eq!(episodes.len(), 1);
    let mut stats = ThreadExtractionStats::default();
    extract_for_episode(&storage, &actor, &episodes[0], &mut stats).unwrap();
    assert_eq!(
        invocations.get(),
        1,
        "first run must invoke the actor exactly once"
    );
    assert_eq!(
        stats.sentinels_stored, 1,
        "an empty reply converges via a sentinel row"
    );

    let usage_count_1: i64 = storage
        .with_connection(|conn| {
            conn.query_row("SELECT COUNT(*) FROM narrative_usage", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(usage_count_1, 1);

    // Second run over the SAME corpus: already converged, zero invocations.
    let mut stats2 = ThreadExtractionStats::default();
    extract_for_episode(&storage, &actor, &episodes[0], &mut stats2).unwrap();
    assert_eq!(
        invocations.get(),
        1,
        "convergence: second run must add zero invocations"
    );
    assert_eq!(stats2.sentinels_stored, 0);
    assert_eq!(stats2.threads_stored, 0);

    let usage_count_2: i64 = storage
        .with_connection(|conn| {
            conn.query_row("SELECT COUNT(*) FROM narrative_usage", [], |r| r.get(0))
                .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(
        usage_count_2, usage_count_1,
        "convergence: second run must add zero usage rows"
    );
    clear_env();
}
