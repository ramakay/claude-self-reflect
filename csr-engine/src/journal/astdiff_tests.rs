use super::*;
use std::process::Command;

// --- fixture repositories -------------------------------------------
//
// Real `git init` + real commits + the real OIDs they produce, per the
// `tests/dream_integration.rs` precedent. Nothing here fakes an OID.

/// `git -C <repo>` with the caller's own `GIT_*` environment stripped —
/// this suite may run under a git hook that exports `GIT_DIR`, which
/// would redirect these commands at the real repository.
fn git_in(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(&key);
        }
    }
    cmd.arg("-C").arg(repo);
    cmd
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path();
        assert!(
            git_in(repo)
                .args(["init", "-q", "-b", "main"])
                .status()
                .expect("git must be available to run the astdiff fixtures")
                .success(),
            "git init failed"
        );
        for args in [
            ["config", "user.email", "astdiff@csr.invalid"],
            ["config", "user.name", "CSR AstDiff Fixture"],
            ["config", "commit.gpgsign", "false"],
        ] {
            assert!(git_in(repo).args(args).status().unwrap().success());
        }
        Self { dir }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn write(&self, name: &str, contents: impl AsRef<[u8]>) {
        let path = self.root().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }

    /// Stage everything and commit; returns the real commit OID.
    fn commit(&self, message: &str) -> String {
        let repo = self.root();
        assert!(git_in(repo).args(["add", "-A"]).status().unwrap().success());
        assert!(git_in(repo)
            .args(["commit", "-q", "--allow-empty", "-m", message])
            .status()
            .unwrap()
            .success());
        let out = git_in(repo).args(["rev-parse", "HEAD"]).output().unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn request(&self, path: &str, before: &str, after: &str) -> AstDiffRequest {
        AstDiffRequest {
            repo_root: self.root().to_path_buf(),
            path: path.to_string(),
            before_oid: before.to_string(),
            after_oid: after.to_string(),
        }
    }
}

fn abstained(outcome: &AstDiffOutcome) -> &Abstention {
    match outcome {
        AstDiffOutcome::Abstained(reason) => reason,
        AstDiffOutcome::Diffed(diff) => panic!(
            "expected an abstention, got a diff with {:?} and {} before / {} after nodes",
            diff.counts,
            diff.before.len(),
            diff.after.len()
        ),
    }
}

/// Total bytes of everything under `.git/objects`, i.e. the *stored*
/// (zlib-compressed) size of the repository's object database.
fn odb_bytes(repo: &Path) -> u64 {
    fn walk(dir: &Path, total: &mut u64) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                walk(&entry.path(), total);
            } else {
                *total += meta.len();
            }
        }
    }
    let mut total = 0;
    walk(&repo.join(".git").join("objects"), &mut total);
    total
}

/// Finding 7. The guard has to decide from the blob's declared size,
/// not from the length of a `Vec<u8>` that has already been allocated.
#[test]
fn an_oversized_blob_is_refused_from_its_header_before_it_is_materialised() {
    let fx = Fixture::new();
    fx.write("src/bomb.rs", "fn small() {}\n");
    let before = fx.commit("one");

    // 8 MiB — sixteen times the guard — and pathologically
    // compressible, so git stores it in a few kilobytes. This is the
    // review's "very large compressed git blob": a post-allocation
    // check would have had to inflate all 8 MiB on every request just
    // to discover the file was too big to parse.
    const DECLARED: usize = 8 * 1024 * 1024;
    let mut bomb = String::with_capacity(DECLARED + 32);
    bomb.push_str("fn small() {}\n");
    while bomb.len() < DECLARED {
        bomb.push('A');
    }
    fx.write("src/bomb.rs", &bomb);
    let after = fx.commit("bomb");

    let auditor = codewitness::Auditor::open(fx.root().to_path_buf()).unwrap();
    let after_commit = auditor.resolve_commit(&after).unwrap();

    // Metadata alone knows the size, and knows it is over the cap.
    let plan = inspect_blob(
        &auditor,
        Path::new("src/bomb.rs"),
        "src/bomb.rs",
        after_commit,
        Side::After,
    )
    .expect("the header must be readable");
    assert_eq!(
        plan,
        BlobPlan::Blob {
            bytes: bomb.len() as u64
        }
    );
    assert!(bomb.len() > MAX_BLOB_BYTES);

    // ...and the entire object database is smaller than the cap, so the
    // declared size provably did not come from measuring what was read:
    // there are not 8 MiB anywhere on disk to have read.
    let stored = odb_bytes(fx.root());
    assert!(
        stored < MAX_BLOB_BYTES as u64,
        "the whole odb is {stored} bytes while the blob declares {} — \
             the size must have come from the header, not from content",
        bomb.len()
    );

    // The guard path refuses it, with the declared size and the limit.
    let refused = read_side(
        &auditor,
        Path::new("src/bomb.rs"),
        "src/bomb.rs",
        after_commit,
        Side::After,
    )
    .expect_err("an oversized blob must not be read");
    match &refused {
        Abstention::FileTooLarge {
            side, bytes, limit, ..
        } => {
            assert_eq!(*side, Side::After);
            assert_eq!(*bytes, bomb.len());
            assert_eq!(*limit, MAX_BLOB_BYTES);
        }
        other => panic!("expected FileTooLarge, got {other:?}"),
    }

    // End to end: an explicit abstention, never an empty tree.
    let outcome = compute(&fx.request("src/bomb.rs", &before, &after));
    assert!(outcome.diff().is_none());
    assert!(abstained(&outcome)
        .sentence()
        .contains("over the 524288-byte parse limit"));
}

/// The abstention contract swept end to end over **real** fixture
/// repositories: every failure mode the engine can actually reach must
/// come back `Abstained`, with a reason, and with no diff attached —
/// so nothing downstream can render it as "nothing changed".
///
/// Ten of the eleven variants are produced here from live inputs.
/// [`Abstention::ParsePanicked`] is the exception and is stated rather
/// than claimed: it exists only for a tree-sitter panic, which cannot
/// be provoked from source text, so it is covered by
/// `every_abstention_variant_carries_a_reason_sentence` (its sentence)
/// and by construction (`extract_symbols` returns `None` only from
/// `catch_unwind`) — not by an executed panic.
#[test]
fn every_reachable_failure_mode_abstains_with_a_reason_and_no_diff() {
    let fx = Fixture::new();
    fx.write("src/a.rs", "fn a() {}\n");
    fx.write("src/only_comments.rs", "// nothing but a comment\n");
    fx.write("ios/P.swift", "class P {}\n");
    fx.write("src/dir.rs/inner.rs", "fn inner() {}\n");
    let one = fx.commit("one");
    fx.write("src/a.rs", "fn a() { let x = 1; }\n");
    fx.write("src/binary.rs", [0x00u8, 0xff, 0xfe, 0x80]);
    let mut huge = String::from("fn big() {}\n");
    while huge.len() <= MAX_BLOB_BYTES {
        huge.push_str("// padding padding padding padding padding\n");
    }
    fx.write("src/huge.rs", &huge);
    let two = fx.commit("two");

    /// One case: a label, the request that provokes it, and the
    /// predicate naming the exact variant it must produce.
    type Case = (&'static str, AstDiffRequest, fn(&Abstention) -> bool);

    let elsewhere = tempfile::tempdir().unwrap();
    let cases: Vec<Case> = vec![
        (
            "repository unavailable",
            AstDiffRequest {
                repo_root: elsewhere.path().to_path_buf(),
                path: "src/a.rs".into(),
                before_oid: one.clone(),
                after_oid: two.clone(),
            },
            |r| matches!(r, Abstention::RepositoryUnavailable { .. }),
        ),
        (
            "path rejected",
            fx.request("../escape.rs", &one, &two),
            |r| matches!(r, Abstention::PathRejected { .. }),
        ),
        ("malformed oid", fx.request("src/a.rs", "HEAD", &two), |r| {
            matches!(r, Abstention::MalformedOid { .. })
        }),
        (
            "unknown oid",
            fx.request("src/a.rs", &one, "0123456789abcdef0123456789abcdef01234567"),
            |r| matches!(r, Abstention::UnknownOid { .. }),
        ),
        (
            "unsupported language",
            fx.request("ios/P.swift", &one, &two),
            |r| matches!(r, Abstention::UnsupportedLanguage { .. }),
        ),
        (
            "file too large",
            fx.request("src/huge.rs", &one, &two),
            |r| matches!(r, Abstention::FileTooLarge { .. }),
        ),
        (
            "unreadable blob",
            fx.request("src/dir.rs", &one, &two),
            |r| matches!(r, Abstention::UnreadableBlob { .. }),
        ),
        ("not utf-8", fx.request("src/binary.rs", &one, &two), |r| {
            matches!(r, Abstention::NotUtf8 { .. })
        }),
        (
            "absent from both sides",
            fx.request("src/never.rs", &one, &two),
            |r| matches!(r, Abstention::AbsentFromBothSides { .. }),
        ),
        (
            "no symbols extracted",
            fx.request("src/only_comments.rs", &one, &two),
            |r| matches!(r, Abstention::NoSymbolsExtracted { .. }),
        ),
    ];

    for (label, request, expected) in cases {
        let outcome = compute(&request);
        assert!(
            outcome.diff().is_none(),
            "{label}: an abstention must carry no diff"
        );
        let reason = outcome
            .abstention()
            .unwrap_or_else(|| panic!("{label}: expected an abstention"));
        assert!(expected(reason), "{label}: got {reason:?}");
        let sentence = reason.sentence();
        assert!(
            sentence.starts_with("AST comparison abstained:"),
            "{label}: {sentence:?}"
        );
        assert!(sentence.len() > 40, "{label}: stub sentence {sentence:?}");
        // The cached form must round-trip to the same explicit reason.
        let cache = AstDiffCache::new();
        assert!(
            cache.get_or_compute(&request).diff().is_none(),
            "{label}: the cache must not turn an abstention into a diff"
        );
    }
}
