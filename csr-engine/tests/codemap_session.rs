//! The code map for a session inside a macOS-protected folder, end to end: the real
//! binary against a FAKE home whose Desktop/Documents/Downloads are plain temp
//! directories. Nothing here touches the real protected folders or the real
//! database, and every child process gets the fake HOME.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

struct Fake {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    db: PathBuf,
    probe: PathBuf,
}

fn git(dir: &Path, home: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin")
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn fake() -> Fake {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let home = base.join("home");
    for d in ["Desktop", "Documents", "Downloads"] {
        std::fs::create_dir_all(home.join(d)).unwrap();
    }
    let probe = home.join("Documents/probe");
    std::fs::create_dir_all(&probe).unwrap();
    git(&probe, &home, &["init", "-q", "-b", "main"]);
    std::fs::write(probe.join("app.py"), "def alpha_marker():\n    return 1\n").unwrap();
    git(&probe, &home, &["add", "-A"]);
    git(&probe, &home, &["commit", "-q", "-m", "one"]);
    let data = base.join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(base.join("projects")).unwrap();
    Fake {
        db: data.join("csr-engine.db"),
        home,
        probe,
        _tmp: tmp,
    }
}

impl Fake {
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        c.arg("--db-path")
            .arg(&self.db)
            .env("HOME", &self.home)
            .env_remove("CSR_NO_CODEMAP")
            .env_remove("CSR_DISABLE_RECURSIVE_HOOKS")
            .env_remove("CSR_CODEMAP_REPOS")
            .stdin(Stdio::null());
        c
    }

    fn run(&self, args: &[&str]) -> Output {
        self.cmd().args(args).output().unwrap()
    }

    fn query(&self, name: &str) -> Vec<serde_json::Value> {
        let out = self.run(&["codemap", "query", name, "--json"]);
        serde_json::from_slice(&out.stdout).unwrap_or_default()
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn a_plain_scan_refuses_a_protected_repo_and_a_session_scan_maps_it() {
    let f = fake();
    let refused = f.run(&["codemap", "scan", "--repo", f.probe.to_str().unwrap()]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("macOS-protected"),
        "{}",
        text(&refused)
    );
    assert!(f.query("alpha_marker").is_empty());

    let scanned = f.run(&[
        "codemap",
        "scan",
        "--repo",
        f.probe.to_str().unwrap(),
        "--session",
    ]);
    assert!(scanned.status.success(), "{}", text(&scanned));
    assert_eq!(f.query("alpha_marker").len(), 1);
    let status = f.run(&["codemap", "status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(status["repos"][0]["source"], "session", "{status}");
    // The report lists the repo's views and, next to them, why the daemon skips it.
    assert!(
        !status["repos"][0]["views"].as_array().unwrap().is_empty(),
        "{status}"
    );
    assert_eq!(
        status["skipped"],
        serde_json::json!([{
            "path": f.probe.to_str().unwrap(),
            "reason": "protected-folder: mapped by session only",
        }]),
        "{status}"
    );
    let text = f.run(&["codemap", "status"]);
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(
        text.lines()
            .any(|l| l.starts_with("repo ")
                && l.ends_with("[protected-folder: mapped by session only]")),
        "{text}"
    );
}
