use std::fs;
use std::path::Path;
use std::process::Command;

use chrono::Utc;
use csr_engine::storage::ancestry::{refresh_ancestry_cache_at, AncestryState};
use csr_engine::storage::codegraph::{AttributionRow, NodeRow};
use csr_engine::storage::Storage;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("utf8 git output")
        .trim()
        .to_string()
}

fn commit(repo: &Path, serial: usize) -> String {
    fs::write(repo.join("history.txt"), format!("release {serial}\n")).unwrap();
    git(repo, &["add", "history.txt"]);
    git(repo, &["commit", "-m", &format!("release {serial}")]);
    git(repo, &["rev-parse", "HEAD"])
}

fn release_repo() -> (tempfile::TempDir, Vec<String>, String) {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-b", "main"]);
    git(dir.path(), &["config", "user.email", "test@example.com"]);
    git(dir.path(), &["config", "user.name", "CSR test"]);

    let mut released = Vec::new();
    for serial in 1..=6 {
        released.push(commit(dir.path(), serial));
        git(dir.path(), &["tag", &format!("v{serial}.0.0")]);
    }
    let unreleased = commit(dir.path(), 7);
    (dir, released, unreleased)
}

fn link(storage: &Storage, repo: &Path, node_id: &str, session: &str, sha: &str) {
    storage
        .upsert_code_node(&NodeRow {
            id: node_id.into(),
            repo: "fixture".into(),
            project: "fixture".into(),
            file: repo.join(format!("{node_id}.rs")).display().to_string(),
            kind: "function".into(),
            name: node_id.into(),
            fqname: node_id.into(),
            repo_root: Some(repo.display().to_string()),
            ..NodeRow::default()
        })
        .unwrap();
    for (channel, source_id) in [("transcript", session), ("git", sha)] {
        storage
            .upsert_code_attribution(&AttributionRow {
                node_id: node_id.into(),
                channel: channel.into(),
                source_id: source_id.into(),
                observed_ts: None,
                evidence: "test".into(),
            })
            .unwrap();
    }
}

fn transcript_only(storage: &Storage, repo: &Path, node_id: &str, session: &str) {
    storage
        .upsert_code_node(&NodeRow {
            id: node_id.into(),
            repo: "fixture".into(),
            project: "fixture".into(),
            file: repo.join(format!("{node_id}.rs")).display().to_string(),
            kind: "function".into(),
            name: node_id.into(),
            fqname: node_id.into(),
            repo_root: Some(repo.display().to_string()),
            ..NodeRow::default()
        })
        .unwrap();
    storage
        .upsert_code_attribution(&AttributionRow {
            node_id: node_id.into(),
            channel: "transcript".into(),
            source_id: session.into(),
            observed_ts: None,
            evidence: "test".into(),
        })
        .unwrap();
}

fn orphan_link(storage: &Storage, node_id: &str, session: &str, sha: &str) {
    for (channel, source_id) in [("transcript", session), ("git", sha)] {
        storage
            .upsert_code_attribution(&AttributionRow {
                node_id: node_id.into(),
                channel: channel.into(),
                source_id: source_id.into(),
                observed_ts: None,
                evidence: "test".into(),
            })
            .unwrap();
    }
}

#[test]
fn release_ancestry_cache_is_evidence_only_fail_open_and_deterministic() {
    let (repo, released, unreleased) = release_repo();
    let mixed_unreleased = commit(repo.path(), 8);
    let storage = Storage::open_memory().unwrap();
    link(
        &storage,
        repo.path(),
        "released",
        "session-released",
        &released[0],
    );
    link(
        &storage,
        repo.path(),
        "unreleased",
        "session-unreleased",
        &unreleased,
    );
    link(
        &storage,
        repo.path(),
        "mixed-released",
        "session-mixed",
        &released[1],
    );
    link(
        &storage,
        repo.path(),
        "mixed-unreleased",
        "session-mixed",
        &mixed_unreleased,
    );
    // One commit fanning out to two transcript sessions is ambiguous and
    // contributes to neither session.
    link(
        &storage,
        repo.path(),
        "fan-a",
        "session-fan-a",
        &released[2],
    );
    link(
        &storage,
        repo.path(),
        "fan-a-unique-old",
        "session-fan-a",
        &released[4],
    );
    link(
        &storage,
        repo.path(),
        "orphan-valid",
        "session-orphan",
        &released[3],
    );
    orphan_link(
        &storage,
        "orphan-missing-node",
        "session-orphan",
        &released[4],
    );
    transcript_only(&storage, repo.path(), "no-git-link", "session-no-link");
    link(
        &storage,
        repo.path(),
        "fan-b",
        "session-fan-b",
        &released[2],
    );

    let refreshed_at = Utc::now().to_rfc3339();
    refresh_ancestry_cache_at(&storage, &refreshed_at).unwrap();
    let ids = vec![
        "session-released".to_string(),
        "session-unreleased".to_string(),
        "session-mixed".to_string(),
        "session-fan-a".to_string(),
        "session-fan-b".to_string(),
        "session-no-link".to_string(),
        "session-orphan".to_string(),
    ];
    let first = storage.ancestry_labels_for_conversations(&ids).unwrap();

    let shipped = &first["session-released"];
    assert_eq!(shipped.state, AncestryState::Shipped);
    assert_eq!(shipped.release_tag.as_deref(), Some("v1.0.0"));
    assert_eq!(shipped.releases_behind, 5);

    let fresh = &first["session-unreleased"];
    assert_eq!(fresh.state, AncestryState::Unreleased);
    assert_eq!(fresh.releases_behind_for_decay(), None);
    let mixed = &first["session-mixed"];
    assert_eq!(mixed.state, AncestryState::Shipped);
    assert_eq!(mixed.release_tag.as_deref(), Some("v2.0.0"));
    assert_eq!(mixed.releases_behind, 4);

    assert!(!first.contains_key("session-fan-a"));
    assert!(!first.contains_key("session-fan-b"));
    assert!(!first.contains_key("session-no-link"));
    assert!(!first.contains_key("session-orphan"));

    refresh_ancestry_cache_at(&storage, &refreshed_at).unwrap();
    let second = storage.ancestry_labels_for_conversations(&ids).unwrap();
    assert_eq!(
        second, first,
        "fixed inputs must produce identical cache rows"
    );

    assert!(refresh_ancestry_cache_at(&storage, "not-a-timestamp").is_err());
    assert!(
        storage
            .ancestry_labels_for_conversations(&ids)
            .unwrap()
            .is_empty(),
        "failed refresh must invalidate stale demoting rows"
    );
}
