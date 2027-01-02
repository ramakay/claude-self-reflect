//! Scanner, store and query tests against real git repos in a temp dir.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use super::identity::git_blob_oid;
use super::scan::{scan_repo, RepoScanReport, ScanOpts};
use super::store;
use super::testutil::{count, db, write, Fx};
use super::{extractor_version, query};

fn opts(fx: &Fx) -> ScanOpts {
    ScanOpts {
        home: Some(fx.home.clone()),
        ..Default::default()
    }
}

fn common_of(repo: &Path) -> PathBuf {
    repo.join(".git")
}

fn scan(conn: &Connection, fx: &Fx, repo: &Path) -> RepoScanReport {
    scan_repo(conn, &common_of(repo), &opts(fx)).unwrap()
}

/// FTS rows == distinct (path, blob, def) over held pairs, and no orphan blobs.
fn assert_invariants(conn: &Connection) {
    let expected: i64 = count(
        conn,
        &format!(
            "SELECT COUNT(*) FROM (
                SELECT DISTINCT f.path, d.blob_oid, d.kind, d.name, d.span_start, d.span_end
                FROM codemap_view_files f JOIN codemap_defs d ON d.blob_oid = f.blob_oid
                WHERE d.extractor_version = '{}'
            )",
            extractor_version()
        ),
    );
    assert_eq!(count(conn, "SELECT COUNT(*) FROM codemap_fts"), expected);
    assert_eq!(
        count(
            conn,
            "SELECT COUNT(*) FROM codemap_blobs
             WHERE blob_oid NOT IN (SELECT blob_oid FROM codemap_view_files)"
        ),
        0,
        "unreferenced blobs must be collected"
    );
    assert_eq!(
        count(
            conn,
            "SELECT COUNT(*) FROM codemap_defs
             WHERE blob_oid NOT IN (SELECT blob_oid FROM codemap_blobs)"
        ),
        0,
        "defs of collected blobs must be gone"
    );
}

// ---- blob statuses that depend on the path ---------------------------------------

const TS_SRC: &str = "export function swiftie(x: number) { return x; }\n";

fn hit_paths(conn: &Connection, name: &str) -> Vec<String> {
    query(conn, name, 20)
        .unwrap()
        .into_iter()
        .map(|h| h.path)
        .collect()
}

fn blob_status_of(conn: &Connection, bytes: &str) -> Option<String> {
    store::blob_status(conn, &git_blob_oid(bytes.as_bytes())).unwrap()
}

fn fts_rows_for_path(conn: &Connection, path: &str) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM codemap_fts WHERE path = ?1",
        params![path],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn identical_bytes_first_seen_under_a_path_with_no_parser_still_give_the_ts_file_its_defs() {
    // Both scan orders: the blob is first seen under a.swift (no parser), or
    // under the .ts file.
    for (first, second, ts_path) in [("a.swift", "b.ts", "b.ts"), ("x.ts", "y.swift", "x.ts")] {
        let fx = Fx::new();
        let main = fx.init_repo("sw");
        write(&main, first, TS_SRC);
        write(&main, second, TS_SRC);
        fx.commit_all(&main, "init");
        let conn = db();
        let r = scan(&conn, &fx, &main);
        assert_eq!(r.views[0].files, 2, "{first} {second}");
        assert!(
            hit_paths(&conn, "swiftie").contains(&ts_path.to_string()),
            "{first}/{second}: {:?}",
            hit_paths(&conn, "swiftie")
        );
        assert!(fts_rows_for_path(&conn, ts_path) > 0, "{first}/{second}");
        assert_eq!(blob_status_of(&conn, TS_SRC).as_deref(), Some("ok"));
        assert_invariants(&conn);
        // Nothing is reparsed on the next scan.
        let again = scan(&conn, &fx, &main);
        assert_eq!(again.totals.blobs_parsed, 0, "{first}/{second}");
    }
}
