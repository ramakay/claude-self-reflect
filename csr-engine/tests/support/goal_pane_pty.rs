use super::*;
use std::io::Write;

#[test]
fn goal_editor_keeps_uppercase_and_feedback_at_35x30() {
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let mut git = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    assert!(git
        .args(["init", "-q"])
        .arg(repo.path())
        .status()
        .unwrap()
        .success());
    let data = home.path().join(".claude-self-reflect");
    let keep = data.join("csr-companion");
    fs::create_dir_all(&keep).unwrap();
    fs::write(keep.join("bridge.json"), r#"{"on":true}"#).unwrap();
    let dream = serde_json::json!({"kind":"dream","id":"one","line":"Test recall","session":SID,"repo":repo.path().canonicalize().unwrap(),"at":1});
    fs::write(keep.join("dreams.jsonl"), format!("{dream}\n")).unwrap();
    rusqlite::Connection::open(data.join("csr-engine.db"))
        .unwrap()
        .execute_batch(include_str!("../fixtures/companion/home.sql"))
        .unwrap();
    let mut pane = Pane::start_at(
        home,
        true,
        &[("CSR_COMPANION_PIXELS", "0")],
        repo.path(),
        35,
    );
    let (drain, stop) = pane.master.take().unwrap();
    stop.store(true, Ordering::Relaxed);
    let mut tty = drain.join().unwrap();
    let mut send = |bytes: &[u8]| {
        tty.write_all(bytes).unwrap();
        tty.flush().unwrap();
        thread::sleep(Duration::from_millis(150));
        let _ = std::io::copy(&mut tty, &mut std::io::sink());
    };
    send(b"G");
    send(b"\r");
    send(b"\r");
    send(b"QAqX\x7f");
    send(b"\r");
    let read = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_csr-engine"))
            .env("HOME", pane.home.path())
            .current_dir(repo.path())
            .args(["companion", "goals"])
            .args(args)
            .output()
            .unwrap();
        if out.status.success() {
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
        } else {
            serde_json::json!({"error": String::from_utf8_lossy(&out.stderr)})
        }
    };
    // The pane saves after the key. On a busy machine that is later than the pause after a key,
    // and the first save makes the store, which cannot be read until all its tables are there.
    let saved = |args: &[&str], field: &str, want: &str| {
        let start = std::time::Instant::now();
        loop {
            let got = read(args);
            let one = if got.is_array() { &got[0] } else { &got };
            if one[field] == want {
                return one.clone();
            }
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "{args:?}: {field} is not {want:?} in {got}"
            );
            thread::sleep(Duration::from_millis(50));
        }
    };
    let id = saved(&["list"], "title", "QAq")["id"].to_string();
    send(b"\r");
    send(b"\x1b[B");
    send(b"\r");
    send(b" PASS");
    send(b"\r");
    saved(&["show", &id], "title", "QAq PASS");
    send(b"\r");
    send(b"\x1b[B");
    send(b"\x1b[B");
    send(b"\r");
    saved(&["show", &id], "feedback", "rejected");
    send(b"\r");
    send(b"\x1b[B");
    send(b"\r");
    send(b"\r");
    send(b" AGAIN");
    send(b"\r");
    let converted = saved(&["list"], "title", "Test recall AGAIN");
    assert_eq!(converted["shared"], false);
    send(b"\x1b");
    assert!(pane.child.try_wait().unwrap().is_none());
}
