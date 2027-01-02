//! Golden fixture integration test (item D of the ox3 audit response).
//!
//! Loads the synthetic `acme-telemetry` corpus documented in
//! `ox3_sample_dataset.sql` (inlined below as a Rust constant — this module
//! never reads the file at test time) directly into `episode_index` /
//! `witness_ledger` / `witness_verdicts`, then runs the deterministic
//! (Stage 1, Stage 2-3) and mocked-LLM (Stage 4-5) halves of the pipeline
//! against it with an INJECTED clock (`now = 2026-08-25T00:00:00Z`, P5),
//! asserting the T5 golden-expectations table from the audit reply:
//!
//! - **STALE, corrected by A-b**: this table originally promised exactly 3
//!   `dream_relations` rows (R1 a relapse, R2/R3 ledger pairs). A-b (the
//!   backfill-robust death-time fix) made the fixture's planted relapse
//!   (R1, `ep-001` -> `ep-003`) correctly stop generating: its governing
//!   witness's `at_oid`/`receipt_oid` are synthetic hex strings that
//!   resolve against no real commit, so its only available death-time tier
//!   is `Provenance::CreatedAtFallback`, which A-b makes UNORDERABLE by
//!   construction — R1 is a valid planted relapse deliberately discarded
//!   for insufficient provenance, not a bug. The correct count from THIS
//!   fixture is now exactly 2 (R2, R3 — both ledger pairs), asserted in
//!   [`stage2_3_gate_project_matches_the_golden_relations`] /
//!   [`stage4_5_adjudication_promotes_the_surviving_golden_relations`].
//!   [`real_git_verified_relapse_recovers_end_to_end`] is a SEPARATE, new
//!   fixture (F5 fix, Codex review pass 1, finding #7) — a real tempfile
//!   git repo with RESOLVING oids — restoring the golden contract's proof
//!   that a relapse CAN be recovered end-to-end, not just correctly
//!   suppressed when its provenance is too weak.
//! - exactly 1 `backfill_unfinished_receipts` row (ep-004), with ep-006
//!   picked up by the (P1-fixed) prev-episode chain instead.
//! - the five quote/Jaccard test vectors from the fixture's own comment
//!   block, run through the P7 matcher.
//!
//! Stage 0 (`materialize_episode_index`/`fill_aliveness`) is deliberately
//! NOT run here — the fixture rows are inserted directly into
//! `episode_index` with `present_at_head`/`days_since_last_touch`
//! pre-populated (matching the audit's own T1 trace: "Stage 0 ... is out of
//! scope for the golden run").

use rusqlite::params;

use crate::narrative::ParsedNarrative;
use crate::storage::Storage;

use super::adjudicate::{run_adjudication_with, AdjudicateAttempt};
use super::rank::{gate_project, persist_relations};

// -----------------------------------------------------------------------
// Stage 4-5 (adjudicate + verify): mocked adjudicator decides the two
// surviving ledger candidates (R1's relapse plant no longer generates as
// of A-b — see the comments above), quotes verify against the real
// episode text, tier promotes to 'witnessed'.
// -----------------------------------------------------------------------

fn mock_adjudicator() -> impl Fn(Option<&str>, &str) -> AdjudicateAttempt {
    |_model, prompt: &str| {
        // Each pair's rendered "B (later)" block contains distinguishing
        // verbatim text unique to that episode -- used only to pick which
        // pre-known, verbatim-real quotes to return, never anything the
        // pipeline itself would treat as a hypothesis label.
        // (quote_a, quote_b, extended, same_approach): the relapse pair is
        // an honest judge's "B returns to A's approach" (same_approach,
        // NOT incompatible); the two ledger pairs are displacements
        // (incompatible). Mirrors what the unprimed prompt now asks.
        #[allow(clippy::type_complexity)]
        let (quote_a, quote_b, extended, same_approach): (&str, &str, bool, bool) = if prompt
            .contains("heartbeat frame")
        {
            // R1: relapse (ep-001 -> ep-003).
            (
                "Wrote parse_frame() callback parser in src/parser.rs",
                "also patched parse_frame in src/parser.rs to handle the new heartbeat frame via a callback shim",
                false,
                true,
            )
        } else if prompt.contains("FrameIter") {
            // R2: ledger (ep-001 -> ep-002).
            (
                "Wrote parse_frame() callback parser in src/parser.rs",
                "Replaced the callback parser with an iterator-based FrameIter",
                false,
                false,
            )
        } else {
            // R3: ledger (ep-000 -> ep-005).
            (
                "Wrote load_config() in src/config.rs reading config.json with serde_json",
                "Rewrote src/config.rs: load_config now parses config.toml",
                false,
                false,
            )
        };
        let body = serde_json::json!({
            "quote_a_attests_a": true,
            "quote_b_attests_b": true,
            "incompatible": !same_approach,
            "same_approach": same_approach,
            "extended": extended,
            "quote_a": quote_a,
            "quote_b": quote_b,
            "oids": [],
        })
        .to_string();
        AdjudicateAttempt::Parsed(ParsedNarrative {
            text: body,
            model: "mock".to_string(),
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
        })
    }
}

// -----------------------------------------------------------------------
// F5 fix (Codex review pass 1, finding #7): the golden fixture above (R1)
// only proves SUPPRESSION -- its synthetic, non-resolving OIDs make
// `CreatedAtFallback` (correctly) unorderable, so zero relapse candidates
// is the right answer for THAT fixture, but it means the golden contract
// no longer has a single case that proves a relapse can be RECOVERED
// end-to-end. This is a NEW, independent fixture — a real tempfile git
// repo with RESOLVING oids — that restores that teeth: a symbol whose span
// survives a line inserted ABOVE it (the exact false-death shape F1
// closes) but genuinely dies at a later, real commit, carried all the way
// through gate_project -> adjudicate -> verify to an actually-PROMOTED,
// non-empty-quoted `dream_relations` row.
// -----------------------------------------------------------------------

#[test]
fn real_git_verified_relapse_recovers_end_to_end() {
    use crate::storage::witness_ledger::{insert_witness, WitnessLedgerRow};
    use crate::storage::witness_verdicts::{
        insert_verdict_if_changed, VerdictKind, WitnessVerdictRow,
    };

    let _g = crate::daemon::dream_cadence::env_test_guard();
    let strip = |cmd: &mut std::process::Command| {
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&k);
            }
        }
    };
    let run = |repo: &std::path::Path, args: &[&str]| -> bool {
        let mut cmd = std::process::Command::new("git");
        strip(&mut cmd);
        cmd.arg("-C").arg(repo).args(args);
        cmd.status().map(|s| s.success()).unwrap_or(false)
    };
    let head_oid = |repo: &std::path::Path| -> String {
        let mut cmd = std::process::Command::new("git");
        strip(&mut cmd);
        cmd.arg("-C").arg(repo).arg("rev-parse").arg("HEAD");
        String::from_utf8(cmd.output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_string()
    };

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let mut init = std::process::Command::new("git");
    strip(&mut init);
    init.arg("init").arg("-q").arg(&repo);
    if !init.status().map(|s| s.success()).unwrap_or(false) {
        return; // git unavailable in this environment -- fail-soft skip
    }
    let commit = |repo: &std::path::Path, msg: &str| {
        assert!(run(repo, &["add", "-A"]));
        assert!(run(
            repo,
            &[
                "-c",
                "user.email=t@example.com",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                msg,
            ]
        ));
    };

    let file = repo.join("a.rs");
    // c0: foo's origin.
    std::fs::write(&file, "fn foo() {\n    1\n}\n").unwrap();
    commit(&repo, "c0");
    let c0 = head_oid(&repo);
    let stamp = codewitness::StampKind::Raw
        .compute(&std::fs::read(&file).unwrap())
        .as_str()
        .to_string();
    // c1: a line inserted ABOVE foo -- foo's own body is byte-identical.
    // Under the fixed-line-span re-hash F1 replaces, this shifts foo's
    // recorded coordinates and reads as a FALSE death here.
    std::fs::write(&file, "// unrelated\nfn bar() {}\n\nfn foo() {\n    1\n}\n").unwrap();
    commit(&repo, "c1");
    // c2: foo genuinely dies here.
    std::fs::write(&file, "// unrelated\nfn bar() {}\n\nfn foo() {\n    2\n}\n").unwrap();
    commit(&repo, "c2");
    let c2 = head_oid(&repo);
    let file_str = file.to_string_lossy().to_string();

    let storage = Storage::open_memory().unwrap();
    storage
        .with_connection(|conn| {
            // Real spans, matching foo's ORIGINAL 0-based coordinates at
            // c0 -- exactly the stale coordinates a fixed-span re-hash
            // would keep re-slicing at every later commit (Codex review
            // pass 1, finding #1's own complaint about the old test suite
            // dodging this with `span = None`).
            insert_witness(
                conn,
                &WitnessLedgerRow {
                    id: 0,
                    project: "p".to_string(),
                    file: file_str.clone(),
                    symbol: Some("foo".to_string()),
                    span_start: Some(0),
                    span_end: Some(2),
                    stamp: stamp.clone(),
                    tier: "committed".to_string(),
                    at_oid: Some(c0.clone()),
                    source_kind: "backfill".to_string(),
                    source_id: None,
                },
            )?;
            let wid: i64 = conn.query_row(
                "SELECT id FROM witness_ledger WHERE file = ?1 AND symbol = 'foo'",
                params![file_str],
                |r| r.get(0),
            )?;
            insert_verdict_if_changed(
                conn,
                &WitnessVerdictRow {
                    witness_id: wid,
                    verdict: VerdictKind::AnchorObsolete,
                    successor_witness_id: None,
                    receipt_oid: None,
                    observed_head_oid: c2.clone(),
                },
            )?;

            conn.execute(
                "INSERT INTO reflections (id, content, tags, timestamp) VALUES ('ep-before', ?1, '[]', '2020-01-01T00:00:00Z')",
                params![format!(
                    r#"{{"schema":"v2","session_id":"s1","project":"p","timestamp":"2020-01-01T00:00:00Z","request":"work on foo the old way","completed":"used foo the old way","outcome":"completed","todos":[],"files_modified":[],"anchors":[{{"file":"{file_str}","node_kind":"function","name":"foo","body_hash":"h1"}}]}}"#
                )],
            )?;
            conn.execute(
                "INSERT INTO reflections (id, content, tags, timestamp) VALUES ('ep-relapse', ?1, '[]', '2099-01-01T00:00:00Z')",
                params![format!(
                    r#"{{"schema":"v2","session_id":"s2","project":"p","timestamp":"2099-01-01T00:00:00Z","request":"touch foo again","completed":"re-touched foo, unaware it was retired","outcome":"partial","todos":[{{"content":"t","status":"pending"}}],"files_modified":[],"anchors":[{{"file":"{file_str}","node_kind":"function","name":"foo","body_hash":"h2"}}]}}"#
                )],
            )?;
            crate::storage::dream_backfill::materialize_episode_index(conn)
        })
        .unwrap();

    let now = crate::temporal::parse_timestamp("2100-01-01T00:00:00Z").unwrap();
    storage
        .with_connection(|conn| {
            let (relations, stats) = gate_project(conn, "p", now)?;
            assert_eq!(
                stats.generated_relapse, 1,
                "the line inserted above foo at c1 must not suppress the real relapse candidate"
            );
            persist_relations(conn, &relations)
        })
        .unwrap();

    let actor = mock_adjudicator();
    let stats = run_adjudication_with(&actor, &storage, 10).unwrap();
    assert_eq!(
        stats.deterministic_promoted, 1,
        "a git-verified relapse promotes deterministically, zero LLM spend"
    );
    assert_eq!(stats.deterministic_discarded, 0);

    let (tier, generator, quote_a, quote_b): (String, String, String, String) = storage
        .with_connection(|conn| {
            conn.query_row(
                "SELECT tier, generator, quote_a, quote_b FROM dream_relations WHERE project = 'p'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(Into::into)
        })
        .unwrap();
    assert_eq!(
        tier, "witnessed",
        "the golden contract proves recovery again, not just suppression"
    );
    assert_eq!(generator, "relapse");
    assert!(
        !quote_a.is_empty(),
        "F2: the promoted quote must be non-empty"
    );
    assert!(
        !quote_b.is_empty(),
        "F2: the promoted quote must be non-empty"
    );
}
