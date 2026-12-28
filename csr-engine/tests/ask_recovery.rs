use csr_engine::companion::{
    dreams,
    paths::Paths,
    send::ask::recovery::{review, Decision, Status},
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    sync::{Arc, Barrier},
    thread,
};
#[test]
fn recovery_is_explicit_serialized_and_exact() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().canonicalize().unwrap());
    let session = uuid::Uuid::new_v4().to_string();
    let sid = format!("codex:{session}");
    let draft = "  Exact text\nactual draft 🌊";
    let id = "demo";
    let log = paths.keep.join("dreams.jsonl");
    dreams::keep(&paths, &json!({"kind":"dream","session":sid,"id":id})).unwrap();
    let prior = fs::read_to_string(&log).unwrap();
    let root = paths.keep.join("ask-intents");
    fs::create_dir(&root).unwrap();
    let mode =
        |p: &std::path::Path, n| fs::set_permissions(p, fs::Permissions::from_mode(n)).unwrap();
    mode(&root, 0o700);
    let key = blake3::hash(format!("{sid}\0{id}").as_bytes())
        .to_hex()
        .to_string();
    let claim = root.join(&key);
    let token = uuid::Uuid::new_v4();
    let meta = fs::metadata(&log).unwrap();
    let good = format!(
        "pending {} {key}:{session}:{token} {}:{}\nverified\n",
        Sha256::digest(draft.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>(),
        meta.dev(),
        meta.ino()
    );
    let save = || review(&paths, &sid, id, draft, 1., Decision::ConfirmSave);
    let reject = || {
        assert_eq!(save(), Status::NeedsReview);
        assert_eq!(fs::read_to_string(&log).unwrap(), prior)
    };
    reject();
    for body in [
        String::new(),
        good.replace("verified\n", ""),
        good.trim_end().to_string(),
        good.clone() + "extra\n",
        good.replace("verified", "verified\nverified"),
        good.replace(&key, "different"),
        good.replace(&session, "other"),
        good.replace(&token.to_string(), "broken"),
        "z".repeat(513),
    ] {
        fs::write(&claim, &body).unwrap();
        mode(&claim, 0o600);
        reject();
        assert_eq!(fs::read_to_string(&claim).unwrap(), body);
    }
    fs::write(&claim, &good).unwrap();
    mode(&claim, 0o644);
    reject();
    mode(&claim, 0o600);
    mode(&root, 0o755);
    reject();
    mode(&root, 0o700);
    let other = root.join("other");
    fs::rename(&claim, &other).unwrap();
    symlink(&other, &claim).unwrap();
    reject();
    fs::remove_file(&claim).unwrap();
    fs::hard_link(&other, &claim).unwrap();
    reject();
    fs::remove_file(&other).unwrap();
    assert_eq!(
        review(&paths, &sid, id, draft, 1., Decision::Inspect),
        Status::NeedsReview
    );
    assert_eq!(
        review(&paths, &sid, id, "wrong text", 1., Decision::ConfirmSave),
        Status::NeedsReview
    );
    let lock = fs::File::open(&log).unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    reject();
    drop(lock);
    for bad in [
        prior.replace(&sid, "elsewhere"),
        prior.clone() + "{",
        prior.clone() + "{\"kind\":\"answer\",\"id\":\"demo\",\"answer\":\"ignored\"}\n",
        prior.repeat(2),
    ] {
        fs::write(&log, &bad).unwrap();
        assert_eq!(save(), Status::NeedsReview);
        assert_eq!(fs::read_to_string(&log).unwrap(), bad);
    }
    fs::write(&log, &prior).unwrap();
    // A copied history is not the history that authorized this receipt.
    let archived = paths.keep.join("archived.jsonl");
    fs::rename(&log, &archived).unwrap();
    fs::write(&log, &prior).unwrap();
    fs::set_permissions(&log, fs::Permissions::from_mode(0o600)).unwrap();
    reject();
    fs::remove_file(&log).unwrap();
    fs::rename(&archived, &log).unwrap();
    // Simulate the two possible states after a crash before sync.
    let answer = r#"{"kind":"answer","id":"demo","answer":"ask_claude","at":1}"#;
    fs::write(&log, format!("{prior}{{")).unwrap();
    assert_eq!(save(), Status::NeedsReview);
    assert_eq!(fs::read_to_string(&log).unwrap(), format!("{prior}{{"));
    fs::write(&log, format!("{prior}{answer}\n")).unwrap();
    assert_eq!(save(), Status::AlreadySaved);
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        format!("{prior}{answer}\n")
    );
    fs::write(&log, &prior).unwrap();
    let gate = Arc::new(Barrier::new(8));
    let outcomes = thread::scope(|scope| {
        (0..8)
            .map(|_| {
                let gate = gate.clone();
                scope.spawn(move || {
                    gate.wait();
                    save()
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        outcomes.iter().filter(|&&s| s == Status::Recorded).count(),
        1
    );
    assert_eq!(save(), Status::AlreadySaved);
    assert_eq!(
        fs::read_to_string(&log)
            .unwrap()
            .strip_prefix(&prior)
            .unwrap()
            .lines()
            .count(),
        1
    );
    assert_eq!(fs::read_to_string(&claim).unwrap(), good);
}

#[test]
fn ordinary_answer_and_recovery_share_the_same_lock() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().canonicalize().unwrap());
    let session = uuid::Uuid::new_v4().to_string();
    let sid = format!("codex:{session}");
    let id = "race";
    let draft = "same draft";
    dreams::keep(&paths, &json!({"kind":"dream","session":sid,"id":id})).unwrap();
    let root = paths.keep.join("ask-intents");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let key = blake3::hash(format!("{sid}\0{id}").as_bytes())
        .to_hex()
        .to_string();
    let claim = root.join(&key);
    let token = uuid::Uuid::new_v4();
    let digest = Sha256::digest(draft.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let meta = fs::metadata(paths.keep.join("dreams.jsonl")).unwrap();
    fs::write(
        &claim,
        format!(
            "pending {digest} {key}:{session}:{token} {}:{}\nverified\n",
            meta.dev(),
            meta.ino()
        ),
    )
    .unwrap();
    fs::set_permissions(&claim, fs::Permissions::from_mode(0o600)).unwrap();
    let gate = Arc::new(Barrier::new(8));
    thread::scope(|scope| {
        let jobs = (0..8)
            .map(|i| {
                let gate = gate.clone();
                let paths = &paths;
                let sid = &sid;
                scope.spawn(move || {
                    gate.wait();
                    if i % 2 == 0 {
                        let _ = review(paths, sid, id, draft, 1., Decision::ConfirmSave);
                    } else {
                        let _ = dreams::keep(
                            paths,
                            &json!({"kind":"answer","id":id,"answer":"ask_claude","at":1.}),
                        );
                    }
                })
            })
            .collect::<Vec<_>>();
        for job in jobs {
            job.join().unwrap();
        }
    });
    let log = fs::read_to_string(paths.keep.join("dreams.jsonl")).unwrap();
    let answers = log
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|r| r["kind"] == "answer" && r["id"] == id)
        .count();
    assert_eq!(answers, 1);
}

#[test]
fn held_history_lock_refuses_with_a_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::new(dir.path().canonicalize().unwrap());
    let record = json!({"kind":"dream","session":"test","id":"test"});
    dreams::keep(&paths, &record).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(paths.keep.join(".dreams.lock"))
        .unwrap();
    fs2::FileExt::lock_exclusive(&lock).unwrap();
    let start = std::time::Instant::now();
    assert!(dreams::keep(&paths, &record).is_err());
    assert!(start.elapsed() < std::time::Duration::from_secs(2));
}
