//! The `codemap` block of `csr-engine status`.

use super::*;
use crate::codemap::testutil::{map_fixture, scan_repo_into};

/// Shadows the production `gather_status`: the same gather over the test's own
/// run directory, never the installation's.
fn gather_status(db_path: &Path, projects_dir: &Path, deep: bool) -> Result<StatusReport> {
    gather_status_with(
        db_path,
        projects_dir,
        deep,
        Scope::Full,
        Some(&test_run_dir(db_path)),
        Some(&test_settings(db_path)),
        db_path.parent(),
    )
}

fn temp_db() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("test.db");
    let projects_dir = dir.path().join("projects");
    std::fs::create_dir_all(&projects_dir).unwrap();
    (dir, db_path, projects_dir)
}

#[test]
fn status_json_has_the_codemap_block_for_an_empty_and_a_filled_map() {
    let _switch = crate::codemap::test_switch::force(false);
    let (_dir, db_path, projects_dir) = temp_db();
    let storage = Storage::open(&db_path).unwrap();

    // Tables exist, nothing mapped yet.
    let value =
        serde_json::to_value(gather_status(&db_path, &projects_dir, false).unwrap()).unwrap();
    let empty = &value["codemap"];
    assert_eq!(empty["initialised"], true);
    assert_eq!(empty["disabled"], false);
    assert_eq!(empty["views"], 0);
    assert_eq!(empty["poll_lag_secs"], serde_json::Value::Null);
    assert_eq!(empty["scan_lag_secs"], serde_json::Value::Null);

    // Fill it from a real repo with two linked worktrees.
    let m = map_fixture();
    storage
        .with_connection(|conn| {
            crate::codemap::store::upsert_repo(
                conn,
                &m.main.join(".git").to_string_lossy(),
                Some(&m.main.to_string_lossy()),
                "cli",
                true,
            )?;
            scan_repo_into(conn, &m.fx, &m.main);
            crate::codemap::enqueue(conn, &m.main.join("src/radio.py"))?;
            Ok(())
        })
        .unwrap();
    let value =
        serde_json::to_value(gather_status(&db_path, &projects_dir, false).unwrap()).unwrap();
    let block = &value["codemap"];
    assert_eq!(block["repos"], 1);
    assert_eq!(block["views"], 3);
    // 17 code files in each of 3 views.
    assert_eq!(block["view_file_pairs"], 51);
    assert!(block["unique_blobs"].as_i64().unwrap() > 0);
    assert!(block["defs"].as_i64().unwrap() > 0);
    assert_eq!(block["queue_depth"], 1);
    assert_eq!(block["views_truncated"], 0);
    assert_eq!(block["views_in_error"], 0);
    assert_eq!(block["repos_never_polled"], 0);
    assert!(block["poll_lag_secs"].as_i64().unwrap() >= 0);
    assert!(block["scan_lag_secs"].as_i64().unwrap() >= 0);
    // A repo named by `codemap add` is never skipped.
    assert_eq!(block["skipped"], serde_json::json!([]));
    let mut keys: Vec<&str> = block
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "defs",
            "disabled",
            "initialised",
            "poll_lag_secs",
            "queue_depth",
            "repos",
            "repos_never_polled",
            "scan_lag_secs",
            "skipped",
            "unique_blobs",
            "view_file_pairs",
            "views",
            "views_in_error",
            "views_truncated",
        ]
    );

    // The statusline path never reads the map.
    let compact = gather_status_with(
        &db_path,
        &projects_dir,
        false,
        Scope::Compact,
        Some(&test_run_dir(&db_path)),
        Some(&test_settings(&db_path)),
        db_path.parent(),
    )
    .unwrap();
    assert_eq!(compact.codemap, CodemapStatusBlock::default());
}
