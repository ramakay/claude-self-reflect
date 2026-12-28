use serde_json::Value;
use std::{path::Path, process::Command};

fn cli(home: &Path, repo: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_csr-engine"))
        .current_dir(repo)
        .env("HOME", home)
        .env_remove("CSR_NO_BRIDGE")
        .args(["companion", "goals"])
        .args(args)
        .output()
        .unwrap()
}

fn git(repo: &Path, args: &[&str]) {
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    assert!(git.current_dir(repo).args(args).status().unwrap().success());
}

#[test]
fn selected_charter_is_shared_by_linked_worktrees_and_rejection_survives_refresh() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    let keep = home.join(".claude-self-reflect/csr-companion");
    let repo = temp.path().join("repo");
    let linked = temp.path().join("linked");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    // A linked worktree needs an existing commit.
    git(
        &repo,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "fixture",
        ],
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let charter = repo.join(".plans/release-10.1.6");
    std::fs::create_dir_all(&charter).unwrap();
    std::fs::write(charter.join("CHARTER.md"),"## Gate-Blocking Pillars\n1. **Pillar 1 — Retrieval**\n   - **Binary size cap:** <= 150 MB\n2. **Pillar 2 — Docs**\n").unwrap();
    let other = linked.join(".plans/release-10.2.0");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("CHARTER.md"), "## Pillars\n1. **Wrong release**").unwrap();
    let run = |repo: &Path, args: &[&str]| {
        let output = cli(&home, repo, args);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let goals = run(&linked, &["select-release", "10.1.6"]);
    assert_eq!(goals.as_array().unwrap().len(), 3);
    assert!(goals
        .as_array()
        .unwrap()
        .iter()
        .all(|g| g["feedback"] == "candidate" && g["shared"] == false));
    assert_eq!(run(&repo, &["list"]), goals);
    let id = goals[0]["id"].to_string();
    run(&repo, &["reject", &id, "--revision", "1"]);
    assert_eq!(
        run(&linked, &["select-release", "10.1.6"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(run(&linked, &["show", &id])["feedback"], "rejected");
    let docs = &goals[2];
    assert_eq!(docs["title"], "Pillar 2 — Docs");
    let charter_file = charter.join("CHARTER.md");
    let original = std::fs::read_to_string(&charter_file).unwrap();
    std::fs::write(&charter_file, original.replace("Docs", "Guides")).unwrap();
    let refresh = || run(&linked, &["select-release", "10.1.6"]);
    let renamed = &refresh()[1];
    assert_eq!(renamed["id"], docs["id"]);
    assert_eq!(renamed["title"], "Pillar 2 — Guides");
    assert_eq!(renamed["revision"], 2);
    assert_eq!(renamed["feedback"], "candidate");
    assert_eq!(&refresh()[1], renamed);
    let pillar = docs["id"].to_string();
    let confirmed = run(&repo, &["confirm", &pillar, "--revision", "2"]);
    std::fs::write(&charter_file, original).unwrap();
    assert_eq!(refresh()[1], confirmed);
    let edited = run(
        &repo,
        &[
            "correct",
            &pillar,
            "--revision",
            "3",
            "--title",
            "Owner wording",
        ],
    );
    assert_eq!(refresh()[1], edited);
}

#[test]
fn owner_feedback_is_scoped_revision_checked_and_persistent() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    for path in [repo.path(), second.path()] {
        assert!(Command::new("git")
            .args(["init", "-q"])
            .arg(path)
            .status()
            .unwrap()
            .success());
    }
    let keep = home.path().join(".claude-self-reflect/csr-companion");
    std::fs::create_dir_all(&keep).unwrap();
    std::fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
    let run = |repo: &Path, args: &[&str]| {
        let out = cli(home.path(), repo, args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let g = run(repo.path(), &["declare", "Measure Recall"]);
    let id = g["id"].to_string();
    assert_eq!(g["status"], "Unknown");
    assert_eq!(g["shared"], true);
    assert_eq!(run(second.path(), &["list"]), serde_json::json!([]));
    assert!(!cli(home.path(), second.path(), &["show", &id])
        .status
        .success());
    let corrected = run(
        repo.path(),
        &[
            "correct",
            &id,
            "--revision",
            "1",
            "--criterion",
            "Measure all cases",
        ],
    );
    assert_eq!(corrected["check_rev"], 2);
    assert!(!cli(
        home.path(),
        repo.path(),
        &["reject", &id, "--revision", "1"]
    )
    .status
    .success());
    assert_eq!(
        run(repo.path(), &["reject", &id, "--revision", "2"])["feedback"],
        "rejected"
    );
    assert_eq!(run(repo.path(), &["list"]), serde_json::json!([]));
    assert_eq!(run(repo.path(), &["show", &id])["feedback"], "rejected");
}
