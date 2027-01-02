//! `status --compact` is the statusline's refresh: cheap state only.

use super::*;

pub(super) fn seeded_db() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("csr-engine.db");
    let projects_dir = dir.path().join("projects");
    std::fs::create_dir_all(&projects_dir).unwrap();
    let storage = Storage::open(&db_path).unwrap();
    for i in 0..12 {
        let chunk = crate::import::ConversationChunk {
            id: format!("c{i}"),
            conversation_id: format!("conv-{}", i % 4),
            project_name: format!("p{}", i % 2),
            timestamp: "2026-10-12T00:00:00Z".into(),
            content: "x".repeat(300),
            message_count: 1,
            summary: None,
            author: crate::provenance::Speaker::User,
            seq: 0,
            is_sidechain: false,
        };
        storage.insert_chunk(&chunk, &[0.0; 4]).unwrap();
    }
    (dir, db_path, projects_dir)
}

pub(super) fn test_run_dir(db_path: &Path) -> std::path::PathBuf {
    db_path.with_file_name("status-test-run")
}

/// The Claude Code settings file a status test reads: beside its database,
/// never the installation's `~/.claude/settings.json`.
pub(super) fn test_settings(db_path: &Path) -> std::path::PathBuf {
    db_path.with_file_name("status-test-settings.json")
}

pub(super) fn gather(
    db_path: &Path,
    projects_dir: &Path,
    deep: bool,
    scope: Scope,
) -> StatusReport {
    gather_status_with(
        db_path,
        projects_dir,
        deep,
        scope,
        Some(&test_run_dir(db_path)),
        Some(&test_settings(db_path)),
        db_path.parent(),
    )
    .unwrap()
}

pub(super) fn store_cache_measured_at(db_path: &Path, measured_at: &str) {
    let storage = Storage::open(db_path).unwrap();
    let cache = serde_json::json!({
        "chunks_with_spans": 12, "chunks_unknown": 0, "chunks_total": 12,
        "tool_result_share_mean": null, "source_missing": 0,
        "source_unparsed": 0, "source_unmatched": 0, "measured_at": measured_at,
    });
    storage
        .set_meta(PROVENANCE_CACHE_META_KEY, &cache.to_string())
        .unwrap();
}

fn prov_total_at(db_path: &Path, age: chrono::Duration) -> i64 {
    store_cache_measured_at(db_path, &(chrono::Utc::now() - age).to_rfc3339());
    let storage = Storage::open_read_only(db_path).unwrap();
    cached_provenance_coverage(&storage).chunks_total
}

/// A fresh row shows; one past the 24 h limit, one dated in the future and one
/// that does not parse are dropped, so old counts never read as current.
#[test]
fn compact_status_drops_a_stale_future_or_unparsable_provenance_row() {
    let _guard = crate::daemon::dream_cadence::env_test_guard();
    let (_dir, db_path, _projects_dir) = seeded_db();
    assert_eq!(prov_total_at(&db_path, chrono::Duration::minutes(5)), 12);
    assert_eq!(prov_total_at(&db_path, chrono::Duration::hours(23)), 12);
    assert_eq!(
        prov_total_at(&db_path, chrono::Duration::hours(25)),
        0,
        "stale"
    );
    assert_eq!(
        prov_total_at(&db_path, chrono::Duration::days(30)),
        0,
        "stale"
    );
    assert_eq!(
        prov_total_at(&db_path, -chrono::Duration::hours(1)),
        0,
        "future"
    );
    store_cache_measured_at(&db_path, "yesterday-ish");
    let storage = Storage::open_read_only(&db_path).unwrap();
    assert_eq!(cached_provenance_coverage(&storage).chunks_total, 0);
}
