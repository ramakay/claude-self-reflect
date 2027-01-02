use super::*;
use crate::storage::Storage;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

/// Minimal temp-git-repo helper, self-contained (no dependency on
/// `codewitness`'s own test-only `TempRepo`, which lives in a different
/// crate and isn't exported) — same spirit as
/// `import::backfill`'s existing `init_git_repo`/`git_in` test helpers.
struct TestRepo {
    path: PathBuf,
}

impl TestRepo {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "csr-dream-test-{}-{n}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&path).expect("create temp repo dir");
        let repo = Self { path };
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.email", "dream-test@csr.invalid"]);
        repo.git(&["config", "user.name", "CSR Dream Test"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn git(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = Command::new("git");
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(&k);
            }
        }
        let out = cmd
            .current_dir(&self.path)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {args:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn write(&self, rel: &str, content: &str) {
        std::fs::write(self.path.join(rel), content).expect("write fixture file");
    }

    fn commit(&self, msg: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", msg]);
        self.head()
    }

    fn checkout_new(&self, name: &str) {
        self.git(&["checkout", "-q", "-b", name]);
    }

    fn checkout(&self, name: &str) {
        self.git(&["checkout", "-q", name]);
    }

    fn head(&self) -> String {
        String::from_utf8(self.git(&["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_string()
    }

    /// Absolute path to the fixture file every test in this module
    /// writes to (`lib.rs`) — the correct `WitnessLedgerRow.file` value.
    /// The repo ROOT itself is deliberately never used there:
    /// `repo_root_for_file`'s fallback resolution takes the FILE's
    /// containing directory, so passing the repo root itself would
    /// resolve one directory too high and never find the repo.
    fn file_path(&self) -> String {
        self.path.join("lib.rs").to_string_lossy().to_string()
    }
}

impl Drop for TestRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn open_storage() -> Storage {
    Storage::open_memory().unwrap()
}

fn ledger_row(project: &str, file: &str, at_oid: &str, stamp: &str) -> WitnessLedgerRow {
    WitnessLedgerRow {
        id: 0,
        project: project.into(),
        file: file.into(),
        symbol: Some("foo".into()),
        span_start: Some(1),
        span_end: Some(3),
        stamp: stamp.into(),
        tier: "committed".into(),
        at_oid: Some(at_oid.into()),
        source_kind: "backfill".into(),
        source_id: Some(at_oid.into()),
    }
}

/// Parseable Rust source defining `foo` whose body is `body`.
fn foo_src(body: &str) -> String {
    format!("fn foo() {{\n    {body}\n}}\n")
}

fn run_join(storage: &Storage, dry_run: bool) -> DreamStats {
    let mut stats = DreamStats::default();
    storage
        .with_connection(|conn| dream_join(conn, None, dry_run, &mut stats))
        .unwrap();
    stats
}

#[test]
fn diverged_branches_supersede_the_ancestor_and_abstain_the_sibling() {
    // Two branches off a common ancestor c1, no merge: c1 -> c_main
    // (live HEAD, on `main`) and c1 -> c_feature (a sibling branch,
    // never merged). The join must supersede the c1 witness (real
    // ancestor of HEAD) and ABSTAIN on the c_feature witness
    // (Incomparable ancestry against HEAD) — never guess either way.
    let repo = TestRepo::new();
    repo.write("lib.rs", &foo_src("1"));
    let c1 = repo.commit("c1");

    repo.checkout_new("feature");
    repo.write("lib.rs", &foo_src("feature-branch"));
    let c_feature = repo.commit("c_feature");

    repo.checkout("main");
    repo.write("lib.rs", &foo_src("main-branch"));
    let c_main = repo.commit("c_main"); // live HEAD stays on main.

    let storage = open_storage();
    let file = repo.file_path();
    storage
        .with_connection(|conn| {
            witness_ledger::insert_witness(conn, &ledger_row("proj", &file, &c1, "b3:1"))?;
            witness_ledger::insert_witness(
                conn,
                &ledger_row("proj", &file, &c_feature, "b3:feature"),
            )?;
            witness_ledger::insert_witness(conn, &ledger_row("proj", &file, &c_main, "b3:main"))
        })
        .unwrap();

    let stats = run_join(&storage, false);
    assert_eq!(stats.anchors_considered, 1);
    assert_eq!(
        stats.witnesses_considered, 2,
        "c1 and c_feature, excluding HEAD (c_main)"
    );
    assert_eq!(stats.superseded, 1, "c1 is a real ancestor of HEAD");
    assert_eq!(
        stats.abstained_incomparable_ancestry, 1,
        "c_feature has no ancestry relationship with HEAD"
    );
    assert_eq!(stats.obsolete, 0);

    let rows = storage.witnesses_for_file("proj", &file).unwrap();
    let c1_id = rows
        .iter()
        .find(|r| r.at_oid.as_deref() == Some(c1.as_str()))
        .unwrap()
        .id;
    let feature_id = rows
        .iter()
        .find(|r| r.at_oid.as_deref() == Some(c_feature.as_str()))
        .unwrap()
        .id;

    let c1_verdict = storage.latest_witness_verdict(c1_id).unwrap().unwrap();
    assert_eq!(c1_verdict.verdict, VerdictKind::SupersededBy);
    assert_eq!(c1_verdict.receipt_oid, Some(c_main));

    assert!(
        storage
            .latest_witness_verdict(feature_id)
            .unwrap()
            .is_none(),
        "incomparable ancestry must abstain — no event, never a guess"
    );
}
