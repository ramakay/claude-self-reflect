//! The Codex compactor through the real binary: what Codex starts, what it reads back, and that a
//! run started by Stop lives on its own, ends by itself and never speaks into the session.

use serde_json::{json, Value};
use std::{
    io::Write,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Command, Stdio},
};

const NATIVE_KEY: &str = "model_post_turn_compact_threshold_percent";

const THREAD: &str = "01a2ae3a-c318-79f3-bfc5-b760e8094fbe";

struct Home {
    dir: tempfile::TempDir,
    rollout: PathBuf,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let day = dir.path().join("codex/sessions/2026/12/25");
        std::fs::create_dir_all(&day).unwrap();
        let rollout = day.join(format!("rollout-2026-12-25T09-23-36-{THREAD}.jsonl"));
        let this = Self { dir, rollout };
        this.line(
            1,
            "session_meta",
            json!({"id": THREAD, "cwd": "/w/demo", "originator": "codex-tui"}),
        );
        this.line(
            2,
            "event_msg",
            json!({"type": "task_started", "turn_id": "t1", "model_context_window": 258_400}),
        );
        this.line(
            3,
            "event_msg",
            json!({"type": "item_completed", "item": {"type": "UserMessage",
                "content": [{"type": "text", "text": "Never edit part3.txt. Check the spelling."}]}}),
        );
        this.tokens(4, 190_000);
        this
    }
    /// A record `second` seconds into a minute that ends now: who compacted is told by the time.
    fn line(&self, second: u32, kind: &str, payload: Value) {
        let at = chrono::Utc::now() - chrono::Duration::seconds(60 - i64::from(second));
        let stamp = at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&self.rollout)
            .unwrap();
        writeln!(
            file,
            r#"{{"timestamp":"{stamp}","type":"{kind}","payload":{payload}}}"#
        )
        .unwrap();
    }
    fn tokens(&self, second: u32, used: u64) {
        self.line(
            second,
            "event_msg",
            json!({"type": "token_count", "info": {"model_context_window": 258_400,
                "last_token_usage": {"total_tokens": used}}}),
        );
    }
    fn engine(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_csr-engine"));
        command
            .env("HOME", self.dir.path())
            .env("CODEX_HOME", self.dir.path().join("codex"))
            .env("CSR_NO_AGY", "1")
            .env_remove("CSR_NO_CODEX_COMPACT")
            .current_dir(self.dir.path());
        command
    }
    /// One hook as Codex starts it; what it printed.
    fn hook(&self, event: &str, more: Value) -> String {
        let mut input = json!({"session_id": THREAD, "turn_id": "t1", "cwd": "/w/demo",
            "transcript_path": self.rollout});
        for (key, value) in more.as_object().unwrap() {
            input[key] = value.clone();
        }
        let mut child = self
            .engine()
            .args(["companion", "bridge", "hook", "codex", event])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{event}");
        String::from_utf8(out.stdout).unwrap()
    }
    fn state(&self) -> Value {
        let path = format!(".claude-self-reflect/csr-companion/codex-compact/codex:{THREAD}.json");
        let text = std::fs::read_to_string(self.dir.path().join(path)).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    fn native_config(&self) -> PathBuf {
        self.dir.path().join("codex/config.toml")
    }

    fn choose_native(&self, mode: &str, version: &str) -> std::process::Output {
        let bin = self.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let codex = bin.join("codex");
        std::fs::write(
            &codex,
            format!("#!/bin/sh\nprintf '%s\\n' 'codex-cli {version}'\n"),
        )
        .unwrap();
        std::fs::set_permissions(&codex, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path =
            std::env::join_paths([bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")]).unwrap();
        self.engine()
            .env("PATH", path)
            .args(["companion", "bridge", "codex-compact", "set", mode])
            .output()
            .unwrap()
    }
}

#[test]
fn native_auto_owns_only_its_inserted_config_line_and_can_undo() {
    let home = Home::new();
    let config = home.native_config();
    let original = "# owner's comment\nmodel = 'gpt-6-luna'\n[features]\nhooks = true # keep\n";
    std::fs::write(&config, original).unwrap();
    let chosen = home.choose_native("auto", "0.180.0");
    assert!(chosen.status.success());
    let written = std::fs::read_to_string(&config).unwrap();
    let parsed: toml::Value = toml::from_str(&written).unwrap();
    assert_eq!(parsed[NATIVE_KEY].as_integer(), Some(70));
    assert!(written.contains(original));
    let backup = std::fs::read_dir(config.parent().unwrap())
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("config.toml.csr-native-compact-")
        })
        .unwrap()
        .path();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), original);
    assert_eq!(
        std::fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let line = String::from_utf8_lossy(&chosen.stdout);
    let err = String::from_utf8_lossy(&chosen.stderr);
    assert!(format!("{line}{err}").contains(NATIVE_KEY));
    assert!(home.hook("stop", json!({})).is_empty());
    assert_ne!(home.state()["state"], "manual_only");
    assert!(home.choose_native("ask", "0.180.0").status.success());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
}
